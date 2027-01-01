// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

use alloy_primitives::{TxHash, B256};
use serde::{Deserialize, Serialize};

use super::{funded_v2::FundedV2Error, sync_json_record};

pub(super) struct MintJournal {
    path: PathBuf,
    burn: TxHash,
    nonce: B256,
}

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
    fn path_for(checkpoint: &Path) -> PathBuf {
        let mut name = checkpoint.as_os_str().to_owned();
        name.push(".mint");
        name.into()
    }

    pub(super) fn ensure_absent_for(checkpoint: &Path) -> Result<(), FundedV2Error> {
        match std::fs::symlink_metadata(Self::path_for(checkpoint)) {
            Ok(_) => Err(FundedV2Error::CheckpointMintJournalExists),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(FundedV2Error::MintJournalUnavailable),
        }
    }

    pub(super) fn for_checkpoint(path: &Path, burn: TxHash, nonce: B256) -> Self {
        Self {
            path: Self::path_for(path),
            burn,
            nonce,
        }
    }

    pub(super) fn inspect(&self) -> Result<JournalState, FundedV2Error> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(JournalState::Absent),
            Err(_) => return Err(FundedV2Error::MintJournalUnavailable),
        };
        // An empty or incomplete marker is evidence of an attempt, not permission to resend.
        let record: serde_json::Result<SubmittedMint> =
            serde_json::from_reader(io::BufReader::new(file));
        Ok(match record {
            Ok(record)
                if (record.burn, record.nonce) == (self.burn, self.nonce)
                    && !record.mint.is_zero() =>
            {
                JournalState::Recorded(record.mint)
            }
            _ => JournalState::Unknown,
        })
    }

    pub(super) fn begin(&self) -> Result<ArmedMint, FundedV2Error> {
        // Only one process may arm this checkpoint. Never truncate an existing attempt.
        let file = File::create_new(&self.path).map_err(|err| {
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
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            File::open(dir)
                .and_then(|dir| dir.sync_all())
                .map_err(|_| FundedV2Error::MintJournalUnavailable)?;
        }
        Ok(ArmedMint {
            file,
            burn: self.burn,
            nonce: self.nonce,
        })
    }
}

impl ArmedMint {
    pub(super) fn record(self, mint: TxHash) -> Result<(), FundedV2Error> {
        let Self { file, burn, nonce } = self;
        sync_json_record(file, &SubmittedMint { burn, nonce, mint })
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
        let checkpoint = dir.path().join("burn.json");
        let journal = MintJournal::for_checkpoint(&checkpoint, BURN, NONCE);
        assert_eq!(journal.inspect().unwrap(), JournalState::Absent);
        let attempt = journal.begin().unwrap();
        assert_eq!(journal.inspect().unwrap(), JournalState::Unknown);
        attempt.record(MINT).unwrap();
        assert_eq!(journal.inspect().unwrap(), JournalState::Recorded(MINT));
        for (burn, nonce) in [(TxHash::ZERO, NONCE), (BURN, B256::ZERO)] {
            let other = MintJournal::for_checkpoint(&checkpoint, burn, nonce);
            assert_eq!(other.inspect().unwrap(), JournalState::Unknown);
        }
        fs::write(&journal.path, b"{\"burn\":").unwrap();
        assert_eq!(journal.inspect().unwrap(), JournalState::Unknown);
    }

    #[test]
    fn only_one_contender_can_claim_the_same_checkpoint() {
        let dir = TestDir::new();
        let checkpoint = dir.path().join("burn.json");
        let ready = Barrier::new(2);
        let claim = || {
            let journal = MintJournal::for_checkpoint(&checkpoint, BURN, NONCE);
            let observed = journal.inspect();
            ready.wait();
            assert_eq!(observed.unwrap(), JournalState::Absent);
            journal.begin()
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
