// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! Core CCTP bridge implementation
//!
//! This module provides the primary types and functionality for bridging modeled
//! CCTP assets across chains using Circle's Cross-Chain Transfer Protocol
//! (CCTP).

mod bridge_trait;
mod cctp;
mod config;
pub mod multicall;
mod transfer_mode;
mod v2;

pub use bridge_trait::CctpBridge;
pub use cctp::Cctp;
pub use config::{PollingConfig, ReceiptPolling};
pub use multicall::{batch_token_state, TokenState};
pub use transfer_mode::TransferMode;
pub use v2::{CctpV2, MintResult, V2BurnSelector};

use crate::contracts::message_transmitter::MessageTransmitter::MessageSent;
use crate::error::{AttestationFailureKind, CctpError, Result};
use crate::spans;
use alloy_primitives::{keccak256, Address, TxHash, B256};
use alloy_rpc_types::Log;
use alloy_sol_types::SolEvent;
use tracing::error;

// V1 and V2 share the MessageSent(bytes) signature. Check the source
// transmitter before decoding so unrelated logs cannot supply the message.
fn extract_message_sent(
    logs: &[Log],
    source_transmitter: Address,
    tx_hash: TxHash,
) -> Result<(Vec<u8>, B256)> {
    let log = logs
        .iter()
        .find(|log| {
            log.address() == source_transmitter
                && log.topic0() == Some(&MessageSent::SIGNATURE_HASH)
        })
        .ok_or_else(|| {
            spans::record_error_with_context(
                "MessageSentEventNotFound",
                "MessageSent event not found in transaction logs",
                Some(&format!(
                    "None of {} logs matched MessageSent from {source_transmitter}",
                    logs.len()
                )),
            );
            error!(
                available_logs = logs.len(),
                %source_transmitter,
                event = "message_sent_event_not_found"
            );
            CctpError::MessageSentEventMissing { tx_hash }
        })?;
    let message = MessageSent::abi_decode_data(&log.data().data)?.0;
    Ok((message.to_vec(), keccak256(&message)))
}

fn attestation_timeout(config: PollingConfig, elapsed: std::time::Duration) -> CctpError {
    let max_attempts = config.max_attempts();
    let interval_budget_secs = config.total_timeout_secs();
    let total_duration_secs = elapsed.as_secs();
    spans::record_error_with_context(
        "AttestationTimeout",
        &format!("Attestation polling timed out after {max_attempts} attempts"),
        Some(&format!(
            "Elapsed {total_duration_secs}s, configured interval budget {interval_budget_secs}s"
        )),
    );
    error!(
        total_duration_secs,
        interval_budget_secs,
        event = "attestation_timeout"
    );
    CctpError::AttestationTimeout
}

pub(super) fn attestation_api_reported_failed() -> CctpError {
    spans::record_error_with_context(
        "AttestationFailed",
        "Circle API returned failed status for attestation",
        Some("The message may be invalid or the source transaction may have failed"),
    );
    error!(event = "attestation_failed");
    CctpError::AttestationFailed(AttestationFailureKind::ApiReportedFailed)
}

pub(super) fn malformed_attestation_response(kind: AttestationFailureKind) -> CctpError {
    let (error_type, message, context, event) = match kind {
        AttestationFailureKind::AttestationMissing => (
            "AttestationDataMissing",
            "Attestation status is complete but attestation field is null",
            "This indicates an unexpected API response format",
            "attestation_data_missing",
        ),
        AttestationFailureKind::MessageMissing => (
            "MessageDataMissing",
            "Attestation status is complete but message field is null",
            "This indicates an unexpected API response format",
            "message_data_missing",
        ),
        _ => (
            "MalformedAttestationResponse",
            "Iris returned an invalid attestation status/payload combination",
            "The response is not safe to consume",
            "malformed_attestation_response",
        ),
    };
    spans::record_error_with_context(error_type, message, Some(context));
    error!(reason = %kind, event = event);
    CctpError::AttestationFailed(kind)
}
