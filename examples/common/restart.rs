// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use std::{
    env,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

use alloy_network::EthereumWallet;
use alloy_primitives::{keccak256, Address, TxHash};
use alloy_rpc_types::TransactionReceipt;
use cctp_rs::{CctpV2, CctpV2Bridge, MintResult, PollingConfig, V2BurnSelector};
use serde::{Deserialize, Serialize};

use super::funded_v2::{tx_url, FundedV2Error, FundedV2Route};
use super::{confirm_destination, confirm_source, connect_route, read_signer};

pub(super) enum Phase {
    Full,
    BurnOnly(PathBuf),
    Resume(PathBuf),
    Verify(PathBuf),
}

impl Phase {
    pub(super) fn parse() -> Result<Self, FundedV2Error> {
        let mut args = env::args_os().skip(1);
        let Some(command) = args.next() else {
            return Ok(Self::Full);
        };
        let path = args
            .next()
            .filter(|p| !p.is_empty())
            .ok_or(FundedV2Error::InvalidPhase)?;
        if args.next().is_some() {
            return Err(FundedV2Error::InvalidPhase);
        }
        match command.to_str() {
            Some("burn-only") => Ok(Self::BurnOnly(path.into())),
            Some("resume") => Ok(Self::Resume(path.into())),
            Some("verify") => Ok(Self::Verify(path.into())),
            _ => Err(FundedV2Error::InvalidPhase),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct BurnCheckpoint {
    source: u64,
    destination: u64,
    owner: Address,
    burn: TxHash,
}

pub(super) fn reserve_checkpoint(path: &Path) -> Result<File, FundedV2Error> {
    File::create_new(path).map_err(|_| FundedV2Error::CheckpointCreate)
}

pub(super) fn save_checkpoint(
    mut file: File,
    route: &FundedV2Route,
    owner: Address,
    burn: TxHash,
) -> Result<(), FundedV2Error> {
    let saved = BurnCheckpoint {
        source: route.source_chain().into(),
        destination: route.destination_chain().into(),
        owner,
        burn,
    };
    serde_json::to_writer(&mut file, &saved).map_err(|_| FundedV2Error::CheckpointWrite)?;
    file.write_all(b"\n")
        .and_then(|()| file.sync_all())
        .map_err(|_| FundedV2Error::CheckpointWrite)
}

#[derive(Clone, Copy)]
pub(super) enum RecoveryMode {
    Resume,
    Verify,
}

pub(super) async fn recover(
    route: &FundedV2Route,
    path: &Path,
    polling: PollingConfig,
    mode: RecoveryMode,
) -> Result<(), FundedV2Error> {
    let input = File::open(path).map_err(|_| FundedV2Error::CheckpointRead)?;
    let saved: BurnCheckpoint = serde_json::from_reader(std::io::BufReader::new(input))
        .map_err(|_| FundedV2Error::CheckpointRead)?;
    let source_chain = route.source_chain();
    let destination_chain = route.destination_chain();
    if (saved.source, saved.destination) != (source_chain.into(), destination_chain.into()) {
        return Err(FundedV2Error::CheckpointMismatch);
    }
    let wallet = match mode {
        RecoveryMode::Resume => {
            let signer = read_signer()?;
            if saved.owner != signer.address() {
                return Err(FundedV2Error::CheckpointMismatch);
            }
            EthereumWallet::from(signer)
        }
        // An empty wallet cannot sign even if receipt state changes during replay.
        RecoveryMode::Verify => EthereumWallet::default(),
    };
    let [source, destination] = connect_route(route, saved.owner, wallet).await?;
    let bridge = CctpV2Bridge::from_route(route.route)
        .source_provider(source.clone())
        .destination_provider(destination)
        .recipient(saved.owner)
        .build();
    if bridge.api_url().host_str() != Some("iris-api-sandbox.circle.com") {
        return Err(FundedV2Error::UnexpectedIrisHost);
    }
    let receipt = confirm_source(&source, saved.burn).await?;
    let transmitter = source_chain.message_transmitter_v2_address()?;
    let selector = receipt_selector(&receipt, transmitter, saved.burn)?;
    println!("Recovering burn {} ({selector:?})", saved.burn);
    let verify = matches!(mode, RecoveryMode::Verify);
    if verify {
        let (message, _) = bridge
            .get_burn_attestation(saved.burn, selector, polling)
            .await?;
        if !bridge.is_message_received(&message).await? {
            return Err(FundedV2Error::CheckpointNotSettled);
        }
    }
    match bridge
        .resume_burn(saved.burn, selector, polling, saved.owner)
        .await?
    {
        MintResult::AlreadyRelayed => {
            println!("AlreadyRelayed: destination reports the exact nonce as used")
        }
        MintResult::Minted(tx) if !verify => {
            println!("Mint submitted: {tx} ({})", tx_url(destination_chain, tx));
            let (message, _) = bridge
                .get_burn_attestation(saved.burn, selector, polling)
                .await?;
            confirm_destination(&bridge, &message).await?;
        }
        MintResult::Minted(_) => return Err(FundedV2Error::CheckpointNotSettled),
    }
    println!(
        "PASSED: {destination_chain} reports receipt for burn {}.",
        saved.burn
    );
    Ok(())
}

fn receipt_selector(
    receipt: &TransactionReceipt,
    transmitter: Address,
    tx_hash: TxHash,
) -> Result<V2BurnSelector, FundedV2Error> {
    let signature = keccak256(b"MessageSent(bytes)");
    let mut indexes = receipt.inner.logs().iter().enumerate().filter(|(_, log)| {
        !log.removed && log.address() == transmitter && log.topic0() == Some(&signature)
    });
    match (indexes.next(), indexes.next()) {
        (Some((index, _)), None) => Ok(V2BurnSelector::ReceiptLogIndex(index)),
        _ => Err(FundedV2Error::CheckpointBurnLog { tx_hash }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case::one_cctp_log(&[false, true], Some(1))]
    #[case::foreign_logs_only(&[false], None)]
    #[case::ambiguous_burn(&[true, false, true], None)]
    fn checkpoint_selects_only_a_unique_source_transmitter_log(
        #[case] emitters: &[bool],
        #[case] expected: Option<usize>,
    ) {
        let transmitter = Address::repeat_byte(0x11);
        let tx = TxHash::repeat_byte(0x22);
        let logs: Vec<_> = emitters
            .iter()
            .map(|matches| {
                serde_json::json!({
                    "address": if *matches { transmitter } else { Address::ZERO },
                    "topics": [keccak256(b"MessageSent(bytes)")],
                    "data": "0x", "logIndex": "0x29",
                })
            })
            .collect();
        let receipt = serde_json::from_value(serde_json::json!({
            "transactionHash": tx, "status": "0x1", "from": Address::ZERO,
            "gasUsed": "0x5208", "cumulativeGasUsed": "0x5208",
            "logsBloom": alloy_primitives::Bloom::ZERO, "logs": logs,
        }))
        .unwrap();
        let actual = receipt_selector(&receipt, transmitter, tx);
        match expected {
            Some(index) => assert_eq!(actual.unwrap(), V2BurnSelector::ReceiptLogIndex(index)),
            None => assert!(
                matches!(actual, Err(FundedV2Error::CheckpointBurnLog { tx_hash }) if tx_hash == tx)
            ),
        }
    }
}
