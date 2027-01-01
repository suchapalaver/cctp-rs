// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! Inspect a V2 USDC route without an RPC connection or a wallet.
//!
//! Run with `cargo run --example basic_bridge`.

use alloy_chains::NamedChain;
use cctp_rs::{CctpError, CctpTransferAsset, CctpV2, CctpV2Route};

fn main() -> Result<(), CctpError> {
    let asset = CctpTransferAsset::Usdc;
    let route = CctpV2Route::for_asset(NamedChain::Mainnet, NamedChain::Arbitrum, asset)?;
    let source = route.source_chain();
    let destination = route.destination_chain();

    println!("CCTP V2 USDC from {source} to {destination}");
    println!("Source USDC: {}", route.source_token_address(asset)?);
    println!(
        "Destination USDC: {}",
        route.destination_token_address(asset)?
    );
    println!("Destination domain: {}", route.destination_domain_id()?);
    println!(
        "Fast Transfer available: {}",
        source.supports_fast_transfer()?
    );
    Ok(())
}
