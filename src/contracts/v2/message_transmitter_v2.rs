// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! `MessageTransmitterV2` contract bindings and wrapper
//!
//! This module contains the Alloy-generated contract bindings for the CCTP v2
//! `MessageTransmitter` contract, which handles cross-chain message verification
//! and reception with finality-aware processing.

use alloy_network::Ethereum;
use alloy_primitives::{Address, Bytes, U256};
use alloy_provider::Provider;
use alloy_rpc_types::TransactionRequest;
use alloy_sol_types::sol;
use tracing::{debug, info};

use crate::protocol::DomainId;
use MessageTransmitterV2::MessageTransmitterV2Instance;

// Keep the public contract wrapper's Alloy error type while allowing the
// bridge to distinguish an unexpected uint256 from a malformed ABI response.
pub(crate) enum NonceReadError {
    Contract(alloy_contract::Error),
    UnexpectedStatus(U256),
}

impl From<NonceReadError> for crate::CctpError {
    fn from(error: NonceReadError) -> Self {
        match error {
            NonceReadError::Contract(error) => Self::Contract(error),
            NonceReadError::UnexpectedStatus(status) => Self::UnexpectedNonceStatus { status },
        }
    }
}

/// The CCTP v2 Message Transmitter contract wrapper
///
/// Handles message verification and reception with support for different
/// finality levels (Fast Transfer vs Standard).
pub struct MessageTransmitterV2Contract<P: Provider<Ethereum>> {
    instance: MessageTransmitterV2Instance<P>,
}

impl<P: Provider<Ethereum>> MessageTransmitterV2Contract<P> {
    /// Create a new `MessageTransmitterV2Contract`
    pub fn new(address: Address, provider: P) -> Self {
        debug!(
            contract_address = %address,
            event = "message_transmitter_v2_contract_initialized"
        );
        Self {
            instance: MessageTransmitterV2Instance::<P>::new(address, provider),
        }
    }

    /// Create transaction request for receiving a cross-chain message with attestation
    ///
    /// # Arguments
    ///
    /// * `message` - The canonical message bytes signed by Circle, including the assigned nonce
    /// * `attestation` - Circle's attestation signature for the message
    /// * `from_address` - Address that will submit the transaction
    ///
    /// # Finality Handling
    ///
    /// v2 contracts handle different finality levels:
    /// - Fast Transfer messages (threshold 1000) trigger `handleReceiveUnfinalizedMessage`
    /// - Standard messages (threshold 2000) trigger `handleReceiveFinalizedMessage`
    ///
    /// The receiving contract must implement the appropriate handler interface.
    pub fn receive_message_transaction(
        &self,
        message: Bytes,
        attestation: Bytes,
        from_address: Address,
    ) -> TransactionRequest {
        info!(
            message_len = message.len(),
            attestation_len = attestation.len(),
            from_address = %from_address,
            contract_address = %self.instance.address(),
            version = "v2",
            event = "receive_message_v2_transaction_created"
        );

        self.instance
            .receiveMessage(message, attestation)
            .from(from_address)
            .into_transaction_request()
    }

    /// Create transaction request for sending a generic cross-chain message
    ///
    /// v2 adds support for sending arbitrary messages, not just token burns.
    ///
    /// # Arguments
    ///
    /// * `from_address` - Address initiating the message send
    /// * `destination_domain` - CCTP domain ID for destination chain
    /// * `recipient` - Recipient address on destination chain
    /// * `message_body` - Arbitrary message data
    /// * `destination_caller` - Optional authorized caller on destination (0x0 = anyone)
    /// * `min_finality_threshold` - 1000 (fast) or 2000 (standard)
    pub fn send_message_transaction(
        &self,
        from_address: Address,
        destination_domain: DomainId,
        recipient: Address,
        message_body: Bytes,
        destination_caller: Address,
        min_finality_threshold: u32,
    ) -> TransactionRequest {
        info!(
            from_address = %from_address,
            destination_domain = %destination_domain,
            recipient = %recipient,
            message_len = message_body.len(),
            destination_caller = %destination_caller,
            finality_threshold = min_finality_threshold,
            contract_address = %self.instance.address(),
            version = "v2",
            event = "send_message_v2_transaction_created"
        );

        self.instance
            .sendMessage(
                destination_domain.as_u32(),
                recipient.into_word(),
                destination_caller.into_word(),
                min_finality_threshold,
                message_body,
            )
            .from(from_address)
            .into_transaction_request()
    }

    /// Check if a message has been received (anti-replay protection)
    ///
    /// Pass the 32-byte nonce from the attested [`crate::MessageHeader`] directly
    /// to `usedNonces`. A message hash is a different key. The transmitter
    /// reserves zero as used, so callers must exclude event placeholders.
    /// [`crate::CctpV2Bridge::is_message_received`] validates the full message.
    ///
    /// Only one ABI word encoding 0 (unused) or 1 (used) is valid. An unexpected
    /// numeric status returns [`alloy_contract::Error::AbiError`].
    pub async fn is_message_received(
        &self,
        nonce: [u8; 32],
    ) -> Result<bool, alloy_contract::Error> {
        self.read_nonce(nonce).await.map_err(|error| match error {
            NonceReadError::Contract(error) => error,
            NonceReadError::UnexpectedStatus(status) => alloy_sol_types::Error::type_check_fail(
                &status.to_be_bytes::<32>(),
                "usedNonces status (0 or 1)",
            )
            .into(),
        })
    }

    pub(crate) async fn read_nonce(&self, nonce: [u8; 32]) -> Result<bool, NonceReadError> {
        let call = self.instance.usedNonces(nonce.into());
        let data = call.call_raw().await.map_err(NonceReadError::Contract)?;
        // Alloy decodes a valid prefix. Reject trailing bytes and keep its
        // original errors for empty and truncated responses.
        if data.len() > 32 {
            return Err(NonceReadError::Contract(
                alloy_sol_types::Error::BufferNotEmpty.into(),
            ));
        }
        let nonce_status = call.decode_output(data).map_err(NonceReadError::Contract)?;
        let is_received = match nonce_status {
            U256::ZERO => false,
            U256::ONE => true,
            other => return Err(NonceReadError::UnexpectedStatus(other)),
        };

        debug!(
            nonce = ?nonce,
            nonce_status = %nonce_status,
            is_received,
            event = "is_message_received_checked"
        );

        Ok(is_received)
    }

    /// Returns the contract address
    pub fn address(&self) -> Address {
        *self.instance.address()
    }
}

sol!(
    #[allow(clippy::too_many_arguments)]
    #[allow(missing_docs)]
    #[sol(rpc)]
    MessageTransmitterV2,
    "abis/v2/message_transmitter_v2.json"
);

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_provider::ProviderBuilder;
    use alloy_transport::mock::Asserter;
    use rstest::rstest;

    async fn read(reply: Vec<u8>) -> Result<bool, alloy_contract::Error> {
        let rpc = Asserter::new();
        rpc.push_success(&Bytes::from(reply));
        let provider = ProviderBuilder::new().connect_mocked_client(rpc);
        MessageTransmitterV2Contract::new(Address::ZERO, provider)
            .is_message_received([1; 32])
            .await
    }

    #[rstest]
    #[case::unused(U256::ZERO, Some(false))]
    #[case::used(U256::ONE, Some(true))]
    #[case::unexpected(U256::from(2), None)]
    #[case::max(U256::MAX, None)]
    #[tokio::test]
    async fn only_zero_and_one_are_nonce_statuses(
        #[case] status: U256,
        #[case] expected: Option<bool>,
    ) {
        let result = read(status.to_be_bytes::<32>().to_vec()).await;
        match expected {
            Some(used) => assert_eq!(result.unwrap(), used),
            None => assert!(matches!(result, Err(alloy_contract::Error::AbiError(_)))),
        }
    }

    #[tokio::test]
    async fn nonce_status_requires_one_complete_word() {
        let used = U256::ONE.to_be_bytes::<32>();
        assert!(matches!(
            read(vec![]).await,
            Err(alloy_contract::Error::ZeroData(..))
        ));
        for reply in [
            used[1..].to_vec(),
            [used.as_slice(), &[0]].concat(),
            [used; 2].concat(),
        ] {
            assert!(matches!(
                read(reply).await,
                Err(alloy_contract::Error::AbiError(_))
            ));
        }
    }
}
