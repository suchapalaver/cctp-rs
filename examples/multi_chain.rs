// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! List USDC destinations from Ethereum and Sepolia using the SDK's V2 route checks.
//!
//! Run with `cargo run --example multi_chain`.

use alloy_chains::NamedChain;
use cctp_rs::{CctpError, CctpTransferAsset, CctpV2, CctpV2Route};

fn main() -> Result<(), CctpError> {
    for source in [NamedChain::Mainnet, NamedChain::Sepolia] {
        println!(
            "CCTP V2 USDC routes from {source} (standard confirmation estimate {}s)",
            source.standard_transfer_confirmation_time_seconds()?
        );
        for &destination in NamedChain::VARIANTS {
            if let Ok(route) = CctpV2Route::for_asset(source, destination, CctpTransferAsset::Usdc)
            {
                println!(
                    "  {destination} (domain {})",
                    route.destination_domain_id()?,
                );
            }
        }
    }
    Ok(())
}
