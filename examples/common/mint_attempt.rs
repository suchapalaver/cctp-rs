// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
};

use alloy_primitives::{TxHash, B256};
use serde::{Deserialize, Serialize};

use super::funded_v2::FundedV2Error;

pub(super) struct MintJournal(PathBuf);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum JournalState {
    Absent,
    Unknown,
    Recorded(TxHash),
}

/// The exclusive, durable marker for a mint attempt whose result is not known yet.
pub(super) struct ArmedMint {
    file: File,
    burn: TxHash,
    nonce: B256,
}

#[derive(Serialize, Deserialize)]
struct SubmittedMint {
    burn: TxHash,
    nonce: B256,
    mint: TxHash,
}

impl MintJournal {
    pub(super) fn for_checkpoint(path: &Path) -> Self {
        let mut name = path.as_os_str().to_owned();
        name.push(".mint");
        Self(name.into())
    }

    pub(super) fn inspect(&self, burn: TxHash, nonce: B256) -> Result<JournalState, FundedV2Error> {
        let file = match File::open(&self.0) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(JournalState::Absent),
            Err(_) => return Err(FundedV2Error::MintJournalUnavailable),
        };
        // An empty or incomplete marker is evidence of an attempt, not permission to resend.
        let record: serde_json::Result<SubmittedMint> =
            serde_json::from_reader(io::BufReader::new(file));
        Ok(match record {
            Ok(record)
                if (record.burn, record.nonce) == (burn, nonce) && !record.mint.is_zero() =>
            {
                JournalState::Recorded(record.mint)
            }
            _ => JournalState::Unknown,
        })
    }

    pub(super) fn begin(&self, burn: TxHash, nonce: B256) -> Result<ArmedMint, FundedV2Error> {
        // Only one process may arm this checkpoint. Never truncate an existing attempt.
        let file = File::create_new(&self.0).map_err(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                FundedV2Error::MintSubmissionUnknown
            } else {
                FundedV2Error::MintJournalUnavailable
            }
        })?;
        file.sync_all()
            .map_err(|_| FundedV2Error::MintJournalUnavailable)?;
        // On Unix, sync the directory entry too before handing the marker to the submitter.
        #[cfg(unix)]
        {
            let dir = self
                .0
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            File::open(dir)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| FundedV2Error::MintJournalUnavailable)?;
        }
        Ok(ArmedMint { file, burn, nonce })
    }
}

impl ArmedMint {
    pub(super) fn record(self, mint: TxHash) -> Result<(), FundedV2Error> {
        let Self {
            mut file,
            burn,
            nonce,
        } = self;
        serde_json::to_writer(&mut file, &SubmittedMint { burn, nonce, mint })
            .map_err(|_| FundedV2Error::MintJournalWrite { tx_hash: mint })?;
        file.write_all(b"\n")
            .and_then(|()| file.sync_all())
            .map_err(|_| FundedV2Error::MintJournalWrite { tx_hash: mint })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::test_dir::TestDir;
    use std::{fs, sync::Barrier, thread};

    const BURN: TxHash = TxHash::repeat_byte(1);
    const NONCE: B256 = B256::repeat_byte(2);
    const MINT: TxHash = TxHash::repeat_byte(3);

    #[test]
    fn missing_marker_is_distinct_from_an_empty_or_torn_marker() {
        let dir = TestDir::new();
        let journal = MintJournal::for_checkpoint(&dir.path().join("burn.json"));
        assert_eq!(journal.inspect(BURN, NONCE).unwrap(), JournalState::Absent);
        let attempt = journal.begin(BURN, NONCE).unwrap();
        assert_eq!(journal.inspect(BURN, NONCE).unwrap(), JournalState::Unknown);
        attempt.record(MINT).unwrap();
        assert_eq!(
            journal.inspect(BURN, NONCE).unwrap(),
            JournalState::Recorded(MINT)
        );
        assert_eq!(
            journal.inspect(TxHash::ZERO, NONCE).unwrap(),
            JournalState::Unknown
        );
        assert_eq!(
            journal.inspect(BURN, B256::ZERO).unwrap(),
            JournalState::Unknown
        );
        fs::write(&journal.0, b"{\"burn\":").unwrap();
        assert_eq!(journal.inspect(BURN, NONCE).unwrap(), JournalState::Unknown);
    }

    #[test]
    fn only_one_contender_can_claim_the_same_checkpoint() {
        let dir = TestDir::new();
        let checkpoint = dir.path().join("burn.json");
        let ready = Barrier::new(2);
        let claim = || {
            let journal = MintJournal::for_checkpoint(&checkpoint);
            let observed = journal.inspect(BURN, NONCE);
            ready.wait();
            assert_eq!(observed.unwrap(), JournalState::Absent);
            journal.begin(BURN, NONCE)
        };
        let attempts = thread::scope(|scope| {
            let a = scope.spawn(claim);
            let b = scope.spawn(claim);
            [a.join().unwrap(), b.join().unwrap()]
        });
        assert_eq!(attempts.iter().filter(|attempt| attempt.is_ok()).count(), 1);
        assert_eq!(
            attempts
                .iter()
                .filter(|attempt| matches!(attempt, Err(FundedV2Error::MintSubmissionUnknown)))
                .count(),
            1
        );
    }
}
