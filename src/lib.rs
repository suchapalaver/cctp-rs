// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! # cctp-rs
//!
//! A production-ready Rust SDK for Circle's Cross-Chain Transfer Protocol (CCTP).
//!
//! This library provides a safe, ergonomic interface for bridging Circle assets
//! across multiple blockchain networks using Circle's CCTP infrastructure.
//!
//! **EURC is metadata only.** Do not approve or send EURC through the USDC
//! messenger. Circle uses a [separate service](https://developers.circle.com/cctp/expanded-assets).
//!
//! ## Choosing an API
//!
//! | Task                                                | Type                                |
//! |-----------------------------------------------------|-------------------------------------|
//! | Bridge USDC                                        | [`CctpV2Bridge`]                    |
//! | Inspect an existing V1 burn                         | [`Cctp`]                            |
//! | Check for an existing relay before self-submitting  | [`CctpV2Bridge::mint_if_needed`]    |
//! | Wait for any relayer (cheapest happy path)          | [`CctpV2Bridge::wait_for_receive_with_policy`] |
//! | Inspect a v2 message as serializable JSON           | [`ParsedV2MessageSummary`]          |
//! | Look up chain config without a provider             | [`CctpV1`] / [`CctpV2`] traits      |
//! | Drive contracts directly                            | [`TokenMessengerV2Contract`] etc.   |
//!
//! For longer-form guidance and the full list of footguns see `AGENTS.md` in
//! the repository.
//!
//! ## Quick Start (V2, recommended)
//!
//! ```rust,no_run
//! use cctp_rs::{CctpV2Bridge, CctpError, CctpV2Route, PollingConfig, TransferMode};
//! use alloy_chains::NamedChain;
//! use alloy_primitives::{FixedBytes, U256};
//!
//! # async fn example() -> Result<(), CctpError> {
//! # use alloy_provider::ProviderBuilder;
//! // V2 bridge with fast transfer support
//! let eth_provider = ProviderBuilder::new().connect("http://localhost:8545").await?;
//! let linea_provider = ProviderBuilder::new().connect("http://localhost:8546").await?;
//! let route = CctpV2Route::new(NamedChain::Mainnet, NamedChain::Linea)?;
//!
//! let bridge = CctpV2Bridge::from_route(route)
//!     .source_provider(eth_provider)
//!     .destination_provider(linea_provider)
//!     .recipient("0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?)
//!     .transfer_mode(TransferMode::Fast { max_fee: U256::from(100) })
//!     .build();
//!
//! // V2 uses transaction hash directly and returns both message and attestation
//! let burn_tx_hash = FixedBytes::from([0u8; 32]);
//! let (message, attestation) = bridge.get_attestation(
//!     burn_tx_hash,
//!     PollingConfig::fast_transfer(),  // Optimized for fast transfers
//! ).await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Inspect an existing V1 transfer
//!
//! [Circle disabled V1 burns on EVM chains](https://developers.circle.com/cctp/migration-from-v1-to-v2)
//! on December 1, 2026. Use [`CctpV2Bridge`] for new transfers. Existing V1
//! burns still use V1 contracts and message hashes. Circle requires changes
//! to a V1 mint recipient or destination caller before January 12, 2027.
//!
//! ```rust,no_run
//! use cctp_rs::{Cctp, CctpError, PollingConfig};
//! use alloy_chains::NamedChain;
//! use alloy_primitives::FixedBytes;
//!
//! # async fn example() -> Result<(), CctpError> {
//! # use alloy_provider::ProviderBuilder;
//! // Set up providers and create bridge
//! let eth_provider = ProviderBuilder::new().connect("http://localhost:8545").await?;
//! let arb_provider = ProviderBuilder::new().connect("http://localhost:8546").await?;
//!
//! let bridge = Cctp::builder()
//!     .source_chain(NamedChain::Mainnet)
//!     .destination_chain(NamedChain::Arbitrum)
//!     .source_provider(eth_provider)
//!     .destination_provider(arb_provider)
//!     .recipient("0x742d35Cc6634C0532925a3b844Bc9e7595f8fA0d".parse()?)
//!     .build();
//!
//! // Get message from burn transaction, then fetch attestation
//! let burn_tx_hash = FixedBytes::from([0u8; 32]);
//! let (message, message_hash) = bridge.get_message_sent_event(burn_tx_hash).await?;
//! let attestation = bridge.get_attestation(message_hash, PollingConfig::default()).await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Direct Contract Access
//!
//! For advanced use cases, you can use the contract wrappers directly:
//!
//! ```rust,no_run
//! use cctp_rs::{TokenMessengerV2Contract, MessageTransmitterV2Contract};
//! use alloy_primitives::address;
//! use alloy_provider::ProviderBuilder;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let provider = ProviderBuilder::new().connect("http://localhost:8545").await?;
//! let contract_address = address!("9f3B8679c73C2Fef8b59B4f3444d4e156fb70AA5");
//!
//! // Create contract wrapper
//! let token_messenger = TokenMessengerV2Contract::new(contract_address, provider);
//! # Ok(())
//! # }
//! ```
//!
//! ## Features
//!
//! - **Type-safe contract interactions** using Alloy
//! - **Multi-chain support** for mainnet and testnet networks
//! - **Comprehensive error handling** with detailed error types
//! - **Builder pattern** for intuitive API usage
//! - **Agent-friendly protocol inspection** with serializable v2 message parsing
//! - **Extensive test coverage** ensuring reliability
//!
//! ## Public API
//!
//! - [`AttestationResponse`] and [`AttestationStatus`] - Circle's Iris API attestation types
//! - [`Cctp`] and [`CctpV2Bridge`] - V1 transfer lookup and V2 bridging, respectively
//! - [`CctpV1`] and [`CctpV2`] - Traits for chain-specific configurations
//! - [`PollingConfig`] - Configuration for attestation polling behavior
//! - [`TransferMode`] - Selects which v2 burn variant (standard / fast / with hook) the bridge sends
//! - [`CctpTransferAsset`], [`CctpV2Route`], [`ForwardingServiceRoute`], [`RestrictedDestinationCaller`], and [`UsdcAmount`] - Shared application primitives for asset, route, forwarding, caller, and amount validation
//! - [`FeeBps`], [`TransferFee`], [`ForwardingTransferFee`], and [`ForwardingBurnPlan`] - Live Iris fee responses and checked transfer amounts
//! - [`ParsedV2Message`] and [`ParsedV2MessageSummary`] - Parse canonical v2 messages into serializable structs
//! - [`ParseMessageError`] - Error type for canonical v2 message parsing
//! - [`InvalidDestinationCaller`], [`InvalidDomainId`], and [`InvalidFinalityThreshold`] - Typed primitive-construction errors
//! - [`CctpError`], [`AmountError`], [`ConfigError`], and [`Result`] - Error types for error handling
//! - Contract wrappers for direct contract interaction:
//!   - v1: [`TokenMessengerContract`], [`MessageTransmitterContract`]
//!   - v2: [`TokenMessengerV2Contract`], [`MessageTransmitterV2Contract`]
//! - `sol!`-generated modules for decoding raw event logs against the canonical ABI:
//!   - v1: [`TokenMessenger`], [`MessageTransmitter`]
//!   - v2: [`TokenMessengerV2`], [`MessageTransmitterV2`]
//!
//! For example, to decode a v2 `DepositForBurn` event log:
//!
//! ```rust,no_run
//! use cctp_rs::TokenMessengerV2::DepositForBurn;
//! use alloy_sol_types::SolEvent;
//!
//! # fn example(log: &alloy_primitives::Log) -> Result<(), alloy_sol_types::Error> {
//! let _topic = DepositForBurn::SIGNATURE_HASH;
//! let _decoded = DepositForBurn::decode_log(log)?;
//! # Ok(())
//! # }
//! ```

mod bridge;
mod chain;
mod contracts;
mod error;
mod primitives;
mod protocol;
mod provider;

// Public API - minimal surface for 1.0.0 stability
pub use bridge::{
    batch_token_state, Cctp, CctpBridge, CctpV2 as CctpV2Bridge, MintResult, PollingConfig,
    ReceiptPolling, TokenState, TransferMode, V2BurnSelector,
};
pub use chain::addresses::{
    ARBITRUM_SEPOLIA_USDC_ADDRESS, ARBITRUM_USDC_ADDRESS, AVALANCHE_FUJI_USDC_ADDRESS,
    AVALANCHE_USDC_ADDRESS, BASE_EURC_ADDRESS, BASE_SEPOLIA_EURC_ADDRESS,
    BASE_SEPOLIA_USDC_ADDRESS, BASE_USDC_ADDRESS, CCTP_V2_MESSAGE_TRANSMITTER_MAINNET,
    CCTP_V2_MESSAGE_TRANSMITTER_TESTNET, CCTP_V2_TOKEN_MESSENGER_MAINNET,
    CCTP_V2_TOKEN_MESSENGER_TESTNET, ETHEREUM_EURC_ADDRESS, ETHEREUM_SEPOLIA_EURC_ADDRESS,
    ETHEREUM_SEPOLIA_USDC_ADDRESS, ETHEREUM_USDC_ADDRESS, HYPEREVM_USDC_ADDRESS,
    LINEA_USDC_ADDRESS, OPTIMISM_SEPOLIA_USDC_ADDRESS, OPTIMISM_USDC_ADDRESS,
    POLYGON_AMOY_USDC_ADDRESS, POLYGON_USDC_ADDRESS, SEI_USDC_ADDRESS, SONIC_USDC_ADDRESS,
    UNICHAIN_USDC_ADDRESS,
};
pub use chain::{CctpV1, CctpV2, FastTransferFee};
pub use contracts::{
    erc20::Erc20Contract,
    message_transmitter::{MessageTransmitter, MessageTransmitterContract},
    token_messenger::{TokenMessenger, TokenMessengerContract},
    v2::{
        MessageTransmitterV2, MessageTransmitterV2Contract, TokenMessengerV2,
        TokenMessengerV2Contract,
    },
};
pub use error::{
    AmountError, AttestationFailureKind, CctpError, ConfigError, InvalidDestinationCaller, Result,
    V2TransferSubmissionError,
};
pub use primitives::{
    CctpTransferAsset, CctpV2Route, ForwardingServiceHookData, ForwardingServiceRoute,
    RestrictedDestinationCaller, UsdcAmount,
};
pub use protocol::{
    AttestationBytes, AttestationResponse, AttestationStatus, BurnMessageV2, DomainId,
    FastTransferAllowance, FeeBps, FinalityThreshold, ForwardingBurnPlan, ForwardingFee,
    ForwardingFeeLevel, ForwardingTransferFee, InvalidDomainId, InvalidFinalityThreshold,
    InvalidIrisTimestamp, IrisTimestamp, MessageHeader, ParseMessageError, ParsedV2Message,
    ParsedV2MessageSummary, TransferFee, V2AttestationResponse, V2Message,
};
pub use provider::{
    calculate_gas_price_with_buffer, estimate_gas_with_buffer, ProviderConfig,
    ProviderConfigBuilder, DEFAULT_GAS_BUFFER_PERCENT, DEFAULT_RETRY_ATTEMPTS,
    DEFAULT_TIMEOUT_SECS,
};

// Public module for advanced users who need custom instrumentation
pub mod spans;
