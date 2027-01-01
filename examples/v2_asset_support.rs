// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Demonstrates CCTP v2 asset-aware route validation without RPC.

use alloy_chains::NamedChain;
use cctp_rs::{CctpError, CctpTransferAsset, CctpV2Route};

fn main() -> Result<(), CctpError> {
    let usdc_route = CctpV2Route::for_asset(
        NamedChain::Mainnet,
        NamedChain::Linea,
        CctpTransferAsset::Usdc,
    )?;
    println!(
        "USDC source token on {}: {}",
        usdc_route.source_chain(),
        usdc_route.source_token_address(CctpTransferAsset::Usdc)?
    );

    let expanded_usdc_route = CctpV2Route::for_asset(
        NamedChain::World,
        NamedChain::Plasma,
        CctpTransferAsset::Usdc,
    )?;
    println!(
        "USDC route {} -> {} resolves destination token {}",
        expanded_usdc_route.source_chain(),
        expanded_usdc_route.destination_chain(),
        expanded_usdc_route.destination_token_address(CctpTransferAsset::Usdc)?
    );

    let eurc_route = CctpV2Route::for_asset(
        NamedChain::Mainnet,
        NamedChain::Base,
        CctpTransferAsset::Eurc,
    )?;
    println!(
        "EURC metadata only (transfers unsupported) on {}: {}",
        eurc_route.source_chain(),
        eurc_route.source_token_address(CctpTransferAsset::Eurc)?
    );

    let unmodeled_eurc_route = CctpV2Route::for_asset(
        NamedChain::Mainnet,
        NamedChain::Avalanche,
        CctpTransferAsset::Eurc,
    )
    .expect_err("EURC is modeled only for Ethereum <-> Base CCTP routes");
    println!("Rejected unmodeled EURC route: {unmodeled_eurc_route}");

    let usyc_route = CctpV2Route::for_asset(
        NamedChain::Mainnet,
        NamedChain::Base,
        CctpTransferAsset::Usyc,
    )
    .expect_err("USYC depends on BNB routing, which this bridge SDK does not support");
    println!("Rejected USYC route: {usyc_route}");

    Ok(())
}
