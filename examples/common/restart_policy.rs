// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Decide one step at a time from evidence already observed; no files or RPC.

use alloy_primitives::TxHash;
use cctp_rs::CctpError;

use super::{funded_v2::FundedV2Error, mint_attempt::JournalState};

#[derive(Clone, Copy)]
pub(super) enum RecoveryMode {
    Resume,
    Verify,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum NonceAction {
    ReportReceipt,
    ReadJournal,
}

pub(super) fn after_nonce(
    mode: RecoveryMode,
    received: Result<bool, CctpError>,
) -> Result<NonceAction, FundedV2Error> {
    match (mode, received?) {
        (_, true) => Ok(NonceAction::ReportReceipt),
        (RecoveryMode::Verify, false) => Err(FundedV2Error::CheckpointNotSettled),
        (RecoveryMode::Resume, false) => Ok(NonceAction::ReadJournal),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MintAction {
    ClaimAttempt,
    InspectReceipt(TxHash),
}

pub(super) fn after_journal(state: JournalState) -> Result<MintAction, FundedV2Error> {
    match state {
        JournalState::Absent => Ok(MintAction::ClaimAttempt),
        JournalState::Unknown => Err(FundedV2Error::MintSubmissionUnknown),
        JournalState::Recorded(hash) => Ok(MintAction::InspectReceipt(hash)),
    }
}

/// A successful transaction receipt permits waiting for the nonce, not claiming it was used.
pub(super) fn check_recorded_receipt(
    expected: TxHash,
    receipt: Option<(TxHash, bool)>,
) -> Result<(), FundedV2Error> {
    let (actual, succeeded) = receipt.ok_or(FundedV2Error::MintPending { tx_hash: expected })?;
    if actual != expected {
        return Err(FundedV2Error::MintSubmissionUnknown);
    }
    if !succeeded {
        return Err(FundedV2Error::MintReverted { tx_hash: expected });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::U256;
    use rstest::rstest;

    const MINT: TxHash = TxHash::repeat_byte(0x22);

    #[rstest]
    #[case(RecoveryMode::Resume)]
    #[case(RecoveryMode::Verify)]
    fn positive_nonce_observation_needs_no_journal(#[case] mode: RecoveryMode) {
        assert_eq!(
            after_nonce(mode, Ok(true)).unwrap(),
            NonceAction::ReportReceipt
        );
    }

    #[rstest]
    #[case(RecoveryMode::Resume)]
    #[case(RecoveryMode::Verify)]
    fn a_nonce_read_error_is_not_evidence_of_an_unused_nonce(#[case] mode: RecoveryMode) {
        let status = U256::from(2);
        let result = after_nonce(mode, Err(CctpError::UnexpectedNonceStatus { status }));
        assert!(
            matches!(result, Err(FundedV2Error::Cctp(CctpError::UnexpectedNonceStatus { status: actual })) if actual == status)
        );
    }

    #[test]
    fn only_resume_can_consult_the_journal_for_an_unused_nonce() {
        assert_eq!(
            after_nonce(RecoveryMode::Resume, Ok(false)).unwrap(),
            NonceAction::ReadJournal
        );
        assert!(matches!(
            after_nonce(RecoveryMode::Verify, Ok(false)),
            Err(FundedV2Error::CheckpointNotSettled)
        ));
    }

    #[test]
    fn only_an_absent_journal_permits_trying_to_claim() {
        assert_eq!(
            after_journal(JournalState::Absent).unwrap(),
            MintAction::ClaimAttempt
        );
        assert_eq!(
            after_journal(JournalState::Recorded(MINT)).unwrap(),
            MintAction::InspectReceipt(MINT)
        );
        assert!(matches!(
            after_journal(JournalState::Unknown),
            Err(FundedV2Error::MintSubmissionUnknown)
        ));
    }

    #[test]
    fn only_a_matching_successful_receipt_permits_waiting_for_the_nonce() {
        assert!(check_recorded_receipt(MINT, Some((MINT, true))).is_ok());
        assert!(matches!(
            check_recorded_receipt(MINT, None),
            Err(FundedV2Error::MintPending { tx_hash: MINT })
        ));
        assert!(matches!(
            check_recorded_receipt(MINT, Some((MINT, false))),
            Err(FundedV2Error::MintReverted { tx_hash: MINT })
        ));
        assert!(matches!(
            check_recorded_receipt(MINT, Some((TxHash::ZERO, true))),
            Err(FundedV2Error::MintSubmissionUnknown)
        ));
    }
}
