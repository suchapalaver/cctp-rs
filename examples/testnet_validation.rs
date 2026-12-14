// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! Manual Testnet Validation for CCTP v2
//!
//! This example validates a standard-finality CCTP v2 USDC transfer.
//! The default run checks the RPC networks and balances without submitting transactions.
//! Both examples share the execution and confirmation steps in `common/mod.rs`.
//!
//! Default route: Arbitrum Sepolia -> Base Sepolia. Override with
//! `SOURCE_CHAIN` and `DESTINATION_CHAIN`.
//!
//! Environment variables (set these in .env file):
//! - `TESTNET_PRIVATE_KEY`: Your wallet private key (must start with 0x)
//! - `TESTNET_API_KEY`: Alchemy API key used when RPC URL overrides are not set
//! - `SOURCE_CHAIN`: (optional) Source chain alias, for example `arbitrum-sepolia`
//! - `DESTINATION_CHAIN`: (optional) Destination chain alias, for example `base-sepolia`
//! - `SOURCE_RPC_URL`: (optional) Full source RPC URL override
//! - `DESTINATION_RPC_URL`: (optional) Full destination RPC URL override
//! - chain-specific RPC overrides such as `ARBITRUM_SEPOLIA_RPC_URL` or `BASE_SEPOLIA_RPC_URL`
//! - `SOURCE_USDC_ADDRESS`: (optional) Source USDC override for new testnets
//! - `DESTINATION_USDC_ADDRESS`: (optional) Destination USDC override for new testnets
//! - `EXECUTE_TRANSFER=true`: Required to submit approval, burn, and mint transactions
//!
//! Run with: `cargo run --example testnet_validation`

mod common;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    common::run(cctp_rs::FinalityThreshold::Standard).await
}
