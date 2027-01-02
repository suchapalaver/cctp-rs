// SPDX-FileCopyrightText: 2027 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Keep the scoped tracing subscriber in its own test binary. Parallel library
//! tests can register the same callsites under a different dispatcher (#245).

use std::sync::{Arc, Mutex};

use alloy_chains::NamedChain;
use alloy_primitives::{Address, Bytes, TxHash, B256};
use alloy_provider::ProviderBuilder;
use alloy_rpc_types::TransactionRequest;
use alloy_sol_types::{sol, SolCall};
use alloy_transport::mock::Asserter;
use cctp_rs::{
    CctpError, CctpV2Bridge, MintResult, PollingConfig,
    CCTP_V2_MESSAGE_TRANSMITTER_MAINNET as TRANSMITTER,
};
use tracing::field::{Field, Visit};
use tracing_subscriber::{layer::Context, layer::SubscriberExt, Layer, Registry};

include!("fixtures/attested_v2.rs");

sol! {
    function usedNonces(bytes32 nonce) returns (uint256);
    function receiveMessage(bytes message, bytes attestation) returns (bool);
}

#[derive(Default)]
struct EventFields {
    id: String,
    evidence: Option<String>,
}

impl Visit for EventFields {
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}

    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "event" => self.id = value.to_owned(),
            "evidence" => self.evidence = Some(value.to_owned()),
            _ => (),
        }
    }
}

struct Capture(Arc<Mutex<Vec<EventFields>>>);

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let mut fields = EventFields::default();
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields);
    }
}

#[tokio::test(start_paused = true)]
async fn submitted_mint_then_timeout_does_not_report_receipt_in_traces() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let _subscriber =
        tracing::subscriber::set_default(Registry::default().with(Capture(events.clone())));
    let source = Asserter::new();
    let destination = Asserter::new();
    let mint_hash = TxHash::repeat_byte(1);
    destination.push_success(&B256::ZERO); // Preflight reports unused.
    destination.push_success(&mint_hash);
    destination.push_success(&B256::ZERO); // Receipt check still reports unused.
    let provider = |asserter| {
        ProviderBuilder::new()
            .disable_recommended_fillers()
            .connect_mocked_client(asserter)
    };
    let bridge = CctpV2Bridge::builder()
        .source_chain(NamedChain::Mainnet)
        .destination_chain(NamedChain::Linea)
        .source_provider(provider(source.clone()))
        .destination_provider(provider(destination.clone()))
        .recipient(Address::ZERO)
        .build();
    let attestation = vec![0x22; 65];
    let sender = Address::repeat_byte(0xaa);
    let result = bridge
        .mint_if_needed(ATTESTED_MESSAGE.to_vec(), attestation.clone(), sender)
        .await
        .unwrap();
    assert_eq!(result, MintResult::Minted(mint_hash));
    let wait = bridge
        .wait_for_receive(
            &ATTESTED_MESSAGE,
            Some(PollingConfig::try_new(1, 1).unwrap()),
        )
        .await;
    assert!(matches!(wait, Err(CctpError::ReceiveTimeout)));

    assert!(source.requests().is_empty());
    let calls = destination.requests();
    let methods: Vec<_> = calls.iter().map(|call| call.method()).collect();
    assert_eq!(methods, ["eth_call", "eth_sendTransaction", "eth_call"]);
    let nonce =
        alloy_primitives::b256!("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
    for call in [&calls[0], &calls[2]] {
        let (tx, _): (TransactionRequest, serde::de::IgnoredAny) =
            serde_json::from_str(call.params().unwrap().get()).unwrap();
        assert_eq!(tx.to, Some(TRANSMITTER.into()));
        assert_eq!(
            tx.input.input().unwrap().as_ref(),
            usedNoncesCall { nonce }.abi_encode()
        );
    }
    let (mint,): (TransactionRequest,) =
        serde_json::from_str(calls[1].params().unwrap().get()).unwrap();
    assert_eq!(mint.to, Some(TRANSMITTER.into()));
    assert_eq!(mint.from, Some(sender));
    assert_eq!(
        mint.input.input().unwrap().as_ref(),
        receiveMessageCall {
            message: Bytes::copy_from_slice(&ATTESTED_MESSAGE),
            attestation: Bytes::from(attestation),
        }
        .abi_encode()
    );

    let events = events.lock().unwrap();
    let evidence: Vec<_> = events
        .iter()
        .filter(|event| {
            event.evidence.is_some()
                || matches!(
                    event.id.as_str(),
                    "mint_transaction_sent"
                        | "mint_if_needed_successful"
                        | "message_received_confirmed"
                        | "wait_for_receive_timeout"
                )
        })
        .map(|event| (event.id.as_str(), event.evidence.as_deref()))
        .collect();
    assert_eq!(
        evidence,
        [
            ("mint_transaction_sent", Some("submission_hash")),
            ("mint_if_needed_successful", Some("submission_hash")),
            ("wait_for_receive_timeout", None),
        ]
    );
}
