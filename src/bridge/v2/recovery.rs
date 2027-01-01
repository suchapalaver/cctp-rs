// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use super::{select_v2_attestation, CctpV2, MintResult, V2AttestationOutcome};
use crate::contracts::message_transmitter::MessageTransmitter::MessageSent;
use crate::error::{CctpError, Result};
use crate::protocol::AttestationBytes;
use crate::{AttestationStatus, CctpV2 as _, ParsedV2Message, PollingConfig, V2Message};
use alloy_network::Ethereum;
use alloy_primitives::{Address, TxHash, B256};
use alloy_provider::Provider;
use alloy_sol_types::SolEvent;
use serde::Deserialize;

/// Identifies one CCTP v2 burn within an already-submitted source transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum V2BurnSelector {
    /// Zero-based position in the receipt's full `logs` array, including unrelated logs.
    /// This is not the RPC's block-wide `logIndex`. Use this before the canonical nonce
    /// is known. Identical source templates require [`Self::Nonce`] instead.
    ReceiptLogIndex(usize),
    /// The nonzero canonical `bytes32` nonce assigned by Circle, not the event's zero placeholder.
    Nonce(B256),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryResponse {
    source_tx_hash: TxHash,
    messages: Vec<RecoveryMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoveryMessage {
    // A hex v2 eventNonce can identify a row even without canonical message bytes.
    event_nonce: Option<String>,
    #[serde(flatten)]
    payload: V2Message,
}

impl<P: Provider<Ethereum> + Clone> CctpV2<P> {
    /// Poll Iris for the canonical attestation of one burn in an existing source transaction.
    ///
    /// Selection does not depend on response order or on which sibling is ready first.
    /// A receipt-log lookup matches the immutable message bytes from the configured source
    /// transmitter, including the hook. If two logs have identical immutable bytes, it rejects
    /// the lookup rather than guessing; use a known canonical nonce. A nonce lookup does not
    /// require source RPC and disambiguates even otherwise identical burns. Both paths validate
    /// the source and destination domains before returning bytes.
    ///
    /// An absent target (including a pending entry without usable identity) is polled until
    /// the configured budget is exhausted. A matching failed entry is reported immediately.
    /// Does not submit any transaction. Use this with [`Self::wait_for_receive`] for
    /// relayer-managed transfers, including Forwarding Service burns.
    pub async fn get_burn_attestation(
        &self,
        tx_hash: TxHash,
        selector: V2BurnSelector,
        polling: PollingConfig,
    ) -> Result<(Vec<u8>, AttestationBytes)> {
        let template = match selector {
            V2BurnSelector::ReceiptLogIndex(index) => {
                Some(self.burn_log_template(tx_hash, index).await?)
            }
            V2BurnSelector::Nonce(nonce) if nonce.is_zero() => {
                return Err(CctpError::PlaceholderNonce);
            }
            V2BurnSelector::Nonce(_) => None,
        };

        self.poll_attestation(tx_hash, polling, |response: RecoveryResponse| {
            if response.source_tx_hash != tx_hash {
                return Err(CctpError::V2BurnIdentityMismatch { tx_hash });
            }
            let count = response.messages.len();
            let mut matches = response
                .messages
                .into_iter()
                .filter(|entry| match selector {
                    V2BurnSelector::ReceiptLogIndex(_) => entry
                        .payload
                        .message
                        .as_deref()
                        .zip(template.as_deref())
                        .is_some_and(|(message, template)| same_burn(message, template)),
                    V2BurnSelector::Nonce(nonce) => {
                        entry.event_nonce.as_deref().and_then(|s| s.parse().ok()) == Some(nonce)
                            || entry
                                .payload
                                .message
                                .as_deref()
                                .and_then(|bytes| wire_nonce(bytes))
                                == Some(nonce)
                    }
                });
            let Some(mut entry) = matches.next() else {
                return Ok((count, V2AttestationOutcome::Pending));
            };
            if matches.next().is_some() {
                return Err(CctpError::AmbiguousV2Burn { tx_hash });
            }

            // Iris documents `0x` as an unavailable message. Do not mistake that
            // pending wire sentinel for an empty complete message.
            if matches!(
                entry.payload.status,
                AttestationStatus::Pending | AttestationStatus::PendingConfirmations
            ) && entry
                .payload
                .message
                .as_ref()
                .is_some_and(|bytes| bytes.is_empty())
            {
                entry.payload.message = None;
            }
            let outcome = select_v2_attestation(&[entry.payload.into_state()]);
            if let V2AttestationOutcome::Ready { message, .. } = &outcome {
                let parsed = ParsedV2Message::parse(message)?;
                let nonce = parsed.header().nonce();
                if nonce.is_zero() {
                    return Err(CctpError::PlaceholderNonce);
                }
                if matches!(selector, V2BurnSelector::Nonce(expected) if expected != nonce)
                    || entry
                        .event_nonce
                        .as_deref()
                        .and_then(|s| s.parse::<B256>().ok())
                        .is_some_and(|event_nonce| event_nonce != nonce)
                {
                    return Err(CctpError::V2BurnIdentityMismatch { tx_hash });
                }
                self.validate_recovery_route(&parsed)?;
            }
            Ok((count, outcome))
        })
        .await
    }

    /// Resume an existing burn by polling its exact attestation and submitting a destination
    /// mint only if the nonce is unused. Never approves tokens or submits a source transaction.
    ///
    /// Persist the source transaction hash and burn selector, and reuse the same route on
    /// restart. The attested message determines the mint recipient, not the builder's recipient.
    /// If a relayer wins the race, this returns [`MintResult::AlreadyRelayed`] only on a
    /// positive nonce read. [`MintResult::Minted`] means submitted, not confirmed: repeated
    /// calls while a destination submission is still pending can submit another mint attempt.
    /// Track a returned mint transaction hash before retrying. For forwarded transfers, use
    /// [`Self::get_burn_attestation`] and [`Self::wait_for_receive`] instead of self-relaying.
    pub async fn resume_burn(
        &self,
        tx_hash: TxHash,
        selector: V2BurnSelector,
        polling: PollingConfig,
        from: Address,
    ) -> Result<MintResult> {
        if self.transfer_mode.is_forwarding() {
            return Err(CctpError::ForwardingServiceSelfRelayUnsupported);
        }
        let (message, attestation) = self
            .get_burn_attestation(tx_hash, selector, polling)
            .await?;
        self.mint_if_needed(message, attestation, from).await
    }

    async fn burn_log_template(&self, tx_hash: TxHash, index: usize) -> Result<Vec<u8>> {
        let transmitter = self.source_chain.message_transmitter_v2_address()?;
        let receipt = self
            .source_provider
            .get_transaction_receipt(tx_hash)
            .await?
            .ok_or(CctpError::TransactionNotFound { tx_hash })?;
        if receipt.transaction_hash != tx_hash || !receipt.status() {
            return Err(CctpError::V2BurnIdentityMismatch { tx_hash });
        }
        let is_message_sent = |log: &&alloy_rpc_types::Log| {
            !log.removed
                && log.address() == transmitter
                && log.topic0() == Some(&MessageSent::SIGNATURE_HASH)
        };
        let logs = receipt.inner.logs();
        let log = logs
            .get(index)
            .filter(is_message_sent)
            .ok_or(CctpError::V2BurnLogMissing { tx_hash, index })?;
        let template = MessageSent::abi_decode_data(&log.data().data)?.0;
        let parsed = ParsedV2Message::parse(&template)?;
        if !parsed.header().has_placeholder_nonce() {
            return Err(CctpError::V2BurnIdentityMismatch { tx_hash });
        }
        self.validate_recovery_route(&parsed)?;
        for sibling in logs
            .iter()
            .enumerate()
            .filter_map(|(i, log)| (i != index && is_message_sent(&log)).then_some(log))
        {
            let bytes = MessageSent::abi_decode_data(&sibling.data().data)?.0;
            if same_burn(&bytes, &template) {
                return Err(CctpError::AmbiguousV2Burn { tx_hash });
            }
        }
        Ok(template.to_vec())
    }

    fn validate_recovery_route(&self, message: &ParsedV2Message) -> Result<()> {
        let expected = self.source_chain.cctp_v2_domain_id()?;
        let actual = message.header().source_domain();
        if expected != actual {
            return Err(CctpError::SourceDomainMismatch { expected, actual });
        }
        let expected = self.destination_domain_id()?;
        let actual = message.header().destination_domain();
        if expected != actual {
            return Err(CctpError::DestinationDomainMismatch { expected, actual });
        }
        Ok(())
    }
}

fn wire_nonce(message: &[u8]) -> Option<B256> {
    message.get(12..44).map(B256::from_slice)
}

// Circle changes the nonce, executed finality, executed fee and expiration block.
// Compare all other bytes (including header/body versions and the full hook),
// rather than treating a route, recipient or amount as burn identity.
fn same_burn(message: &[u8], template: &[u8]) -> bool {
    message.len() >= 376
        && message.len() == template.len()
        && message[..12] == template[..12]
        && message[44..144] == template[44..144]
        && message[148..312] == template[148..312]
        && message[376..] == template[376..]
}
