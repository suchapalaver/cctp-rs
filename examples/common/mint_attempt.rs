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

    pub(super) fn submitted(
        &self,
        burn: TxHash,
        nonce: B256,
    ) -> Result<Option<TxHash>, FundedV2Error> {
        let file = match File::open(&self.0) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(FundedV2Error::MintJournalUnavailable),
        };
        // An empty or incomplete marker means a process could have submitted a mint.
        let record: SubmittedMint = serde_json::from_reader(io::BufReader::new(file))
            .map_err(|_| FundedV2Error::MintSubmissionUnknown)?;
        if (record.burn, record.nonce) != (burn, nonce) || record.mint.is_zero() {
            return Err(FundedV2Error::MintSubmissionUnknown);
        }
        Ok(Some(record.mint))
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
