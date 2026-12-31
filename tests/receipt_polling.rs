// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Receipt polling starts with an attested message. The source confirmation
//! estimate must not drive the cadence of destination nonce reads.

use std::time::Duration;

use alloy_chains::NamedChain;
use alloy_primitives::{Address, B256, U256};
use alloy_provider::ProviderBuilder;
use alloy_transport::mock::Asserter;
use cctp_rs::{CctpError, CctpV2, CctpV2Bridge, ReceiptPolling, TransferMode};
use rstest::rstest;
use tokio::time::{timeout, Instant};

#[path = "fixtures/attested_v2.rs"]
mod attested_v2;

#[derive(Clone, Copy, Debug)]
enum Receipt {
    Immediate,
    AfterFirstRead,
    Never,
    ProviderError,
}

#[rstest]
#[case::hyperevm_to_ethereum(NamedChain::Hyperliquid, NamedChain::Mainnet, TransferMode::Standard)]
#[case::base_to_ethereum(NamedChain::Base, NamedChain::Mainnet, TransferMode::Fast { max_fee: U256::ONE })]
#[case::ethereum_to_linea(NamedChain::Mainnet, NamedChain::Linea, TransferMode::Standard)]
#[case::ethereum_to_arc(NamedChain::Mainnet, NamedChain::Arc, TransferMode::Standard)]
#[case::ethereum_to_base(NamedChain::Mainnet, NamedChain::Base, TransferMode::Fast { max_fee: U256::ONE })]
#[tokio::test(start_paused = true)]
async fn receipt_defaults_are_independent_of_finality(
    #[case] source: NamedChain,
    #[case] destination: NamedChain,
    #[case] mode: TransferMode,
    #[values(
        Receipt::Immediate,
        Receipt::AfterFirstRead,
        Receipt::Never,
        Receipt::ProviderError
    )]
    receipt: Receipt,
) {
    let mut message = attested_v2::ATTESTED_MESSAGE;
    let domain = |chain: NamedChain| chain.cctp_v2_domain_id().unwrap().as_u32().to_be_bytes();
    message[4..8].copy_from_slice(&domain(source));
    message[8..12].copy_from_slice(&domain(destination));
    let finality = mode.finality_threshold().as_u32().to_be_bytes();
    message[140..144].copy_from_slice(&finality);
    message[144..148].copy_from_slice(&finality);

    let rpc = Asserter::new();
    let used = B256::from(U256::ONE);
    let (calls, seconds) = match receipt {
        Receipt::Immediate => {
            rpc.push_success(&used);
            (1, 0)
        }
        Receipt::AfterFirstRead => {
            rpc.push_success(&B256::ZERO);
            rpc.push_success(&used);
            (2, 5)
        }
        Receipt::Never => {
            for _ in 0..60 {
                rpc.push_success(&B256::ZERO);
            }
            (60, 300)
        }
        Receipt::ProviderError => {
            rpc.push_failure_msg("destination unavailable");
            (1, 0)
        }
    };
    let source_rpc = Asserter::new();
    let provider = |mock| {
        ProviderBuilder::new()
            .disable_recommended_fillers()
            .connect_mocked_client(mock)
    };
    let bridge = CctpV2Bridge::builder()
        .source_chain(source)
        .destination_chain(destination)
        .source_provider(provider(source_rpc.clone()))
        .destination_provider(provider(rpc.clone()))
        .recipient(Address::ZERO)
        .transfer_mode(mode)
        .build();
    let start = Instant::now();
    let result = timeout(
        Duration::from_secs(301),
        bridge.wait_for_receive_with_policy(&message, ReceiptPolling::Default),
    )
    .await
    .expect("immediate RPC replies must fit within the five-minute interval budget");
    match receipt {
        Receipt::Immediate | Receipt::AfterFirstRead => result.unwrap(),
        Receipt::Never => assert!(matches!(result, Err(CctpError::ReceiveTimeout))),
        Receipt::ProviderError => assert!(matches!(result, Err(CctpError::Contract(_)))),
    }
    assert_eq!(start.elapsed(), Duration::from_secs(seconds));
    assert!(source_rpc.requests().is_empty());
    let reads = rpc.requests();
    assert_eq!(reads.len(), calls);
    assert!(reads.iter().all(|req| req.method() == "eth_call"));
}
