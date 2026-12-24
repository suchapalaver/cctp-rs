// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Exercise both public receipt readers against logs from multiple contracts.

use alloy_chains::NamedChain;
use alloy_primitives::{keccak256, Address, Bloom, Bytes, TxHash};
use alloy_provider::ProviderBuilder;
use alloy_sol_types::SolValue;
use alloy_transport::mock::Asserter;
use cctp_rs::{
    Cctp, CctpError, CctpV1, CctpV2Bridge, CCTP_V2_MESSAGE_TRANSMITTER_MAINNET,
    CCTP_V2_MESSAGE_TRANSMITTER_TESTNET,
};
use rstest::rstest;
use serde_json::json;

enum Version {
    V1,
    V2,
}

enum Event {
    First,
    Second,
    Unrelated,
    OtherVersion,
    MalformedUnrelated,
    OtherTopic,
}
use Event::*;

#[rstest]
#[case::transmitter_only(&[First], true)]
#[case::unrelated_first(&[Unrelated, First], true)]
#[case::unrelated_last(&[First, Unrelated], true)]
#[case::unrelated_only(&[Unrelated], false)]
#[case::other_version(&[OtherVersion, First], true)]
#[case::filter_before_decode(&[MalformedUnrelated, First], true)]
#[case::wrong_topic(&[OtherTopic], false)]
#[case::first_matching_log(&[OtherTopic, First, Second], true)]
#[tokio::test]
async fn selects_source_transmitter_event(
    #[case] events: &[Event],
    #[case] has_match: bool,
    #[values(Version::V1, Version::V2)] version: Version,
    #[values(NamedChain::Mainnet, NamedChain::Sepolia)] source: NamedChain,
) {
    // Keep the raw builder's destination fixed. A source-only lookup must
    // select the testnet transmitter for Sepolia even though Base is mainnet.
    let destination = NamedChain::Base;
    let v1 = source.message_transmitter_address().unwrap();
    let v2 = if source == NamedChain::Sepolia {
        CCTP_V2_MESSAGE_TRANSMITTER_TESTNET
    } else {
        CCTP_V2_MESSAGE_TRANSMITTER_MAINNET
    };
    // Both versions emit the same topic. Only the configured version counts.
    let (transmitter, other_version) = match version {
        Version::V1 => (v1, v2),
        Version::V2 => (v2, v1),
    };
    let unrelated = Address::repeat_byte(0x77);
    let topic = keccak256(b"MessageSent(bytes)");
    let encode = |bytes: &[u8]| Bytes::from(Bytes::copy_from_slice(bytes).abi_encode());
    let logs: Vec<_> = events
        .iter()
        .map(|event| {
            let (address, signature, data) = match event {
                First => (transmitter, topic, encode(b"first")),
                Second => (transmitter, topic, encode(b"second")),
                Unrelated => (unrelated, topic, encode(b"unrelated")),
                OtherVersion => (other_version, topic, encode(b"other version")),
                MalformedUnrelated => (unrelated, topic, Bytes::from_static(&[0xff])),
                OtherTopic => (transmitter, keccak256(b"Other(bytes)"), encode(b"other")),
            };
            json!({"address": address, "topics": [signature], "data": data})
        })
        .collect();
    let tx = TxHash::repeat_byte(1);
    let rpc = Asserter::new();
    rpc.push_success(&json!({
        "transactionHash": tx, "status": "0x1", "from": Address::ZERO,
        "blockNumber": "0x1", "gasUsed": "0x5208", "cumulativeGasUsed": "0x5208",
        "logsBloom": Bloom::ZERO, "logs": logs
    }));
    let provider = ProviderBuilder::new().connect_mocked_client(rpc);
    let unused = ProviderBuilder::new().connect_mocked_client(Default::default());
    let result = match version {
        Version::V1 => {
            Cctp::builder()
                .source_chain(source)
                .destination_chain(destination)
                .source_provider(provider)
                .destination_provider(unused)
                .recipient(Address::ZERO)
                .build()
                .get_message_sent_event(tx)
                .await
        }
        Version::V2 => {
            CctpV2Bridge::builder()
                .source_chain(source)
                .destination_chain(destination)
                .source_provider(provider)
                .destination_provider(unused)
                .recipient(Address::ZERO)
                .build()
                .get_message_sent_event(tx)
                .await
        }
    };
    if has_match {
        assert_eq!(result.unwrap(), (b"first".to_vec(), keccak256(b"first")));
    } else {
        assert!(
            matches!(result, Err(CctpError::MessageSentEventMissing { tx_hash }) if tx_hash == tx)
        );
    }
}
