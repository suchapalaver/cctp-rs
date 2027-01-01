// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Local burn identity and read-only receipt evidence for the testnet CLI.

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use alloy_chains::NamedChain;
use alloy_primitives::{keccak256, Address, Bytes, TxHash, B256};
use cctp_rs::{CctpV2, CctpV2Route, ParsedV2Message};
use serde::{Deserialize, Serialize};

use super::funded_v2::{chain_from_env, testnet_route, FundedV2Error, FundedV2Route};
use super::mint_attempt::MintJournal;
use super::{record_dir, sync_json_record, sync_record_dir};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BurnCheckpoint {
    source: u64,
    destination: u64,
    pub(super) owner: Address,
    pub(super) burn: TxHash,
}

impl BurnCheckpoint {
    pub(super) fn load(path: &Path) -> Result<Self, FundedV2Error> {
        let file = File::open(path).map_err(|_| FundedV2Error::CheckpointRead)?;
        serde_json::from_reader(io::BufReader::new(file)).map_err(|_| FundedV2Error::CheckpointRead)
    }

    pub(super) fn check_route(&self, route: CctpV2Route) -> Result<(), FundedV2Error> {
        if (self.source, self.destination)
            != (
                route.source_chain().into(),
                route.destination_chain().into(),
            )
        {
            return Err(FundedV2Error::CheckpointMismatch);
        }
        Ok(())
    }

    /// Read-only commands default to the saved route but reject conflicting overrides.
    pub(super) fn configured_route(&self) -> Result<CctpV2Route, FundedV2Error> {
        let source =
            NamedChain::try_from(self.source).map_err(|_| FundedV2Error::CheckpointMismatch)?;
        let destination = NamedChain::try_from(self.destination)
            .map_err(|_| FundedV2Error::CheckpointMismatch)?;
        let route = testnet_route(
            chain_from_env("SOURCE_CHAIN", source)?,
            chain_from_env("DESTINATION_CHAIN", destination)?,
        )?;
        self.check_route(route)?;
        Ok(route)
    }

    pub(super) fn save_evidence(
        &self,
        checkpoint: &Path,
        route: CctpV2Route,
        canonical: &[u8],
    ) -> Result<B256, FundedV2Error> {
        let path = evidence_path(checkpoint);
        let nonce = validated_nonce(route, canonical)?;
        // Reject a conflicting recorded mint, or an I/O error that prevents checking for one.
        MintJournal::for_checkpoint(checkpoint, self.burn, nonce).check_evidence_identity()?;
        match self.load_saved_nonce(checkpoint, route) {
            Ok(saved) => return sync_matching_nonce(&path, saved, nonce),
            Err(FundedV2Error::ReceiptEvidenceMissing) => (),
            Err(error) => return Err(error),
        }
        self.publish_evidence(checkpoint, route, canonical, nonce)
    }

    fn publish_evidence(
        &self,
        checkpoint: &Path,
        route: CctpV2Route,
        canonical: &[u8],
        nonce: B256,
    ) -> Result<B256, FundedV2Error> {
        let path = evidence_path(checkpoint);
        let evidence = ReceiptEvidence {
            burn: *self,
            message_hash: keccak256(canonical),
            message: Bytes::copy_from_slice(canonical),
        };
        // Publish a complete record without replacing evidence another process may have saved.
        let temporary = tempfile::NamedTempFile::new_in(record_dir(&path))
            .map_err(|_| FundedV2Error::ReceiptEvidenceWrite)?;
        sync_json_record(temporary.as_file(), &evidence)
            .map_err(|_| FundedV2Error::ReceiptEvidenceWrite)?;
        let saved = match temporary.persist_noclobber(&path) {
            Ok(_) => nonce,
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                match self.load_saved_nonce(checkpoint, route) {
                    // A dangling link or disappearing entry blocked publication; there is no winner to reuse.
                    Err(FundedV2Error::ReceiptEvidenceMissing) => {
                        return Err(FundedV2Error::ReceiptEvidenceWrite);
                    }
                    result => result?,
                }
            }
            Err(_) => return Err(FundedV2Error::ReceiptEvidenceWrite),
        };
        sync_matching_nonce(&path, saved, nonce)
    }

    pub(super) fn load_saved_nonce(
        &self,
        checkpoint: &Path,
        route: CctpV2Route,
    ) -> Result<B256, FundedV2Error> {
        let file = File::open(evidence_path(checkpoint)).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => FundedV2Error::ReceiptEvidenceMissing,
            _ => FundedV2Error::ReceiptEvidenceInvalid,
        })?;
        let evidence: ReceiptEvidence = serde_json::from_reader(io::BufReader::new(file))
            .map_err(|_| FundedV2Error::ReceiptEvidenceInvalid)?;
        if &evidence.burn != self {
            return Err(FundedV2Error::ReceiptEvidenceMismatch);
        }
        if evidence.message_hash != keccak256(&evidence.message) {
            return Err(FundedV2Error::ReceiptEvidenceInvalid);
        }
        validated_nonce(route, &evidence.message)
    }
}

fn sync_matching_nonce(path: &Path, saved: B256, current: B256) -> Result<B256, FundedV2Error> {
    if saved != current {
        return Err(FundedV2Error::ReceiptEvidenceMismatch);
    }
    sync_record_dir(path).map_err(|_| FundedV2Error::ReceiptEvidenceWrite)?;
    Ok(saved)
}

fn validated_nonce(route: CctpV2Route, bytes: &[u8]) -> Result<B256, FundedV2Error> {
    let message =
        ParsedV2Message::parse(bytes).map_err(|_| FundedV2Error::ReceiptEvidenceInvalid)?;
    let header = message.header();
    if header.has_placeholder_nonce() {
        return Err(FundedV2Error::ReceiptEvidenceInvalid);
    }
    if (header.source_domain(), header.destination_domain())
        != (
            route.source_chain().cctp_v2_domain_id()?,
            route.destination_chain().cctp_v2_domain_id()?,
        )
    {
        return Err(FundedV2Error::ReceiptEvidenceMismatch);
    }
    Ok(header.nonce())
}

#[derive(Serialize, Deserialize)]
struct ReceiptEvidence {
    burn: BurnCheckpoint,
    message_hash: B256,
    message: Bytes,
}

fn evidence_path(checkpoint: &Path) -> PathBuf {
    let mut name = checkpoint.as_os_str().to_owned();
    name.push(".receipt");
    name.into()
}

pub(super) fn reserve(path: &Path) -> Result<File, FundedV2Error> {
    MintJournal::ensure_absent_for(path)?;
    match std::fs::symlink_metadata(evidence_path(path)) {
        Ok(_) => return Err(FundedV2Error::CheckpointReceiptEvidenceExists),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(FundedV2Error::CheckpointCreate),
    }
    File::create_new(path).map_err(|_| FundedV2Error::CheckpointCreate)
}

pub(super) fn save(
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
    sync_json_record(&file, &saved).map_err(|_| FundedV2Error::CheckpointWrite)
}

#[cfg(test)]
mod tests {
    use super::*;

    include!("../../tests/fixtures/attested_v2.rs");

    #[test]
    fn a_new_iris_nonce_cannot_replace_saved_receipt_evidence() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("burn.json");
        let route = testnet_route(NamedChain::Sepolia, NamedChain::BaseSepolia).unwrap();
        let saved = BurnCheckpoint {
            source: 11_155_111,
            destination: 84_532,
            owner: Address::ZERO,
            burn: TxHash::repeat_byte(1),
        };
        let mut message = ATTESTED_MESSAGE;
        message[11] = 6; // Base domain
        let nonce = saved.save_evidence(&path, route, &message).unwrap();
        let original = std::fs::read(evidence_path(&path)).unwrap();
        message[375] = 1; // Attested expiration can change without changing receipt identity.
        assert_eq!(saved.save_evidence(&path, route, &message).unwrap(), nonce);
        message[12] ^= 0x42;
        assert!(matches!(
            saved.save_evidence(&path, route, &message),
            Err(FundedV2Error::ReceiptEvidenceMismatch)
        ));
        assert_eq!(saved.load_saved_nonce(&path, route).unwrap(), nonce);
        assert_eq!(std::fs::read(evidence_path(&path)).unwrap(), original);
    }

    #[rstest::rstest]
    #[case::same_nonce(false)]
    #[case::different_nonces(true)]
    fn concurrent_publishers_cannot_replace_evidence(#[case] different_nonces: bool) {
        use std::{sync::Barrier, thread};

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("burn.json");
        let route = testnet_route(NamedChain::Sepolia, NamedChain::BaseSepolia).unwrap();
        let saved = BurnCheckpoint {
            source: 11_155_111,
            destination: 84_532,
            owner: Address::ZERO,
            burn: TxHash::repeat_byte(1),
        };
        let mut first = ATTESTED_MESSAGE;
        first[11] = 6; // Base domain
        let mut second = first;
        second[375] = 1; // Distinguish the records even if the nonce is the same.
        if different_nonces {
            second[12] ^= 0x42;
        }
        let ready = Barrier::new(2);
        let publish = |message| {
            let nonce = validated_nonce(route, message).unwrap();
            ready.wait();
            // Both writers have taken the missing-evidence branch. Neither may clobber the winner.
            saved.publish_evidence(&path, route, message, nonce)
        };
        let (a, b) = thread::scope(|scope| {
            let a = scope.spawn(|| publish(&first));
            let b = scope.spawn(|| publish(&second));
            (a.join().unwrap(), b.join().unwrap())
        });
        let winner = saved.load_saved_nonce(&path, route).unwrap();
        let bytes = std::fs::read(evidence_path(&path)).unwrap();
        let record: ReceiptEvidence = serde_json::from_slice(&bytes).unwrap();
        if different_nonces {
            match (a, b) {
                (Ok(nonce), Err(FundedV2Error::ReceiptEvidenceMismatch)) => {
                    assert_eq!(winner, nonce);
                    assert_eq!(record.message.as_ref(), first);
                }
                (Err(FundedV2Error::ReceiptEvidenceMismatch), Ok(nonce)) => {
                    assert_eq!(winner, nonce);
                    assert_eq!(record.message.as_ref(), second);
                }
                results => panic!("expected one publisher and one conflict, got {results:?}"),
            }
        } else {
            assert_eq!((a.unwrap(), b.unwrap()), (winner, winner));
            assert!([first.as_slice(), second.as_slice()].contains(&record.message.as_ref()));
        }
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
