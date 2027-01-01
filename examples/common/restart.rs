// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use std::{
    ffi::OsString,
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

use alloy_network::EthereumWallet;
use alloy_primitives::{keccak256, Address, Bytes, TxHash};
use alloy_rpc_types::TransactionReceipt;
use cctp_rs::{
    AttestationBytes, CctpError, CctpV2, CctpV2Bridge, MessageTransmitterV2Contract,
    ParsedV2Message, PollingConfig, V2BurnSelector, DEFAULT_TIMEOUT_SECS,
};
use serde::{Deserialize, Serialize};

use super::funded_v2::{tx_url, FundedV2Error, FundedV2Route};
use super::mint_attempt::MintJournal;
use super::restart_policy::{
    after_journal, after_nonce, check_recorded_receipt, MintAction, NonceAction, RecoveryMode,
};
use super::{
    confirm_destination, confirm_source, connect_route, read_signer, sync_json_record,
    IrisEndpoint, TestnetProvider,
};

pub(super) enum Phase {
    Full,
    BurnOnly(PathBuf),
    Resume(PathBuf),
    Verify(PathBuf),
}

impl Phase {
    pub(super) fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, FundedV2Error> {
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
    MintJournal::ensure_absent_for(path)?;
    File::create_new(path).map_err(|_| FundedV2Error::CheckpointCreate)
}

pub(super) fn save_checkpoint(
    file: File,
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
    sync_json_record(file, &saved).map_err(|_| FundedV2Error::CheckpointWrite)
}

pub(super) async fn recover(
    route: &FundedV2Route,
    path: &Path,
    polling: PollingConfig,
    mode: RecoveryMode,
    iris: &IrisEndpoint,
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
        .destination_provider(destination.clone())
        .recipient(saved.owner)
        .maybe_api_url_override(iris.override_url())
        .build();
    iris.check(&bridge.api_url())?;
    let receipt = confirm_source(&source, saved.burn).await?;
    let transmitter = source_chain.message_transmitter_v2_address()?;
    let selector = receipt_selector(&receipt, transmitter, saved.burn)?;
    println!("Recovering burn {} ({selector:?})", saved.burn);
    let (message, attestation) = bridge
        .get_burn_attestation(saved.burn, selector, polling)
        .await?;
    let already_relayed = match after_nonce(mode, bridge.is_message_received(&message).await)? {
        NonceAction::ReportReceipt => true,
        NonceAction::ReadJournal => {
            recover_unused(&bridge, &destination, path, &saved, &message, attestation).await?
        }
    };
    if already_relayed {
        println!("AlreadyRelayed: destination reports the exact nonce as used");
    } else {
        confirm_destination(&bridge, &message).await?;
    }
    println!(
        "PASSED: {destination_chain} reports receipt for burn {}.",
        saved.burn
    );
    Ok(())
}

// Returns true only when the nonce was observed as used; otherwise the caller waits.
async fn recover_unused<P: TestnetProvider>(
    bridge: &CctpV2Bridge<P>,
    destination: &P,
    path: &Path,
    saved: &BurnCheckpoint,
    message: &[u8],
    attestation: AttestationBytes,
) -> Result<bool, FundedV2Error> {
    let nonce = ParsedV2Message::parse(message)
        .map_err(CctpError::from)?
        .header()
        .nonce();
    let journal = MintJournal::for_checkpoint(path, saved.burn, nonce);
    let chain = *bridge.destination_chain();
    match after_journal(journal.inspect()?)? {
        MintAction::InspectReceipt(tx_hash) => {
            println!(
                "Checking recorded mint: {tx_hash} ({})",
                tx_url(chain, tx_hash)
            );
            let receipt = destination
                .get_transaction_receipt(tx_hash)
                .await
                .map_err(CctpError::from)?;
            check_recorded_receipt(
                tx_hash,
                receipt.map(|receipt| (receipt.transaction_hash, receipt.status())),
            )?;
            Ok(false)
        }
        MintAction::ClaimAttempt => {
            let transmitter = MessageTransmitterV2Contract::new(
                bridge.message_transmitter_v2_contract()?,
                destination,
            );
            let request = transmitter.receive_message_transaction(
                Bytes::copy_from_slice(message),
                attestation.into(),
                saved.owner,
            );
            let signed = match destination.prepare_signed(request).await {
                Ok(signed) => signed,
                // Estimation can fail if a relayer consumed the nonce while we were preparing.
                Err(_) if receipt_observed(bridge, message).await => return Ok(true),
                Err(error) => return Err(error),
            };
            if bridge.is_message_received(message).await? {
                return Ok(true);
            }
            println!(
                "Prepared mint transaction: {} ({})",
                signed.hash,
                tx_url(chain, signed.hash)
            );
            // All fallible preparation is done. The exclusive claim guards only broadcast.
            let attempt = journal.begin()?;
            match destination.send_raw_transaction(&signed.bytes).await {
                Ok(pending) if *pending.tx_hash() == signed.hash => {
                    let tx_hash = signed.hash;
                    attempt.record(tx_hash)?;
                    println!("Mint submitted: {tx_hash} ({})", tx_url(chain, tx_hash));
                    Ok(false)
                }
                _ => {
                    // A failed send or mismatched reply can hide a broadcast. Only a positive nonce read can
                    // establish receipt; a negative or unavailable read does not allow retry.
                    if receipt_observed(bridge, message).await {
                        Ok(true)
                    } else {
                        Err(FundedV2Error::MintSubmissionUnknown)
                    }
                }
            }
        }
    }
}

async fn receipt_observed<P: TestnetProvider>(bridge: &CctpV2Bridge<P>, message: &[u8]) -> bool {
    let receipt_check = tokio::time::timeout(
        Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        bridge.is_message_received(message),
    )
    .await;
    let Ok(nonce_read) = receipt_check else {
        return false;
    };
    nonce_read.unwrap_or(false)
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
