// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

use alloy_chains::NamedChain;
use alloy_json_rpc::RpcError;
use alloy_network::Ethereum;
use alloy_primitives::{hex, keccak256, Address, Bloom, Bytes, TxHash, B256, U256};
use alloy_provider::{Provider, ProviderBuilder};
use alloy_sol_types::{sol, SolCall, SolValue};
use cctp_rs::{
    AttestationFailureKind, CctpError, CctpTransferAsset, CctpV2Bridge, MintResult,
    ParsedV2Message, PollingConfig, V2BurnSelector, V2TransferSubmissionError,
    CCTP_V2_MESSAGE_TRANSMITTER_MAINNET as TRANSMITTER,
    CCTP_V2_TOKEN_MESSENGER_MAINNET as MESSENGER, ETHEREUM_USDC_ADDRESS,
};
use rstest::rstest;
use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockBuilder, MockServer, Request, ResponseTemplate};

include!("fixtures/attested_v2.rs");

sol! {
    function usedNonces(bytes32 nonce) returns (uint256);
    function receiveMessage(bytes message, bytes attestation) returns (bool);
    function depositForBurn(uint256 amount, uint32 destinationDomain, bytes32 mintRecipient,
        address burnToken, bytes32 destinationCaller, uint256 maxFee, uint32 minFinalityThreshold);
}

const TX: TxHash = TxHash::repeat_byte(0x12);
const FROM: Address = Address::repeat_byte(0xaa);
const NONCE: B256 = B256::repeat_byte(0x42);
const MINT_TX: TxHash = TxHash::repeat_byte(0x54);
const ATT: [u8; 65] = [0x22; 65];

fn bridge(
    source: &str,
    dest: &str,
    iris: Option<&str>,
    chain: NamedChain,
) -> CctpV2Bridge<impl Provider<Ethereum> + Clone> {
    let connect = |url: &str| {
        ProviderBuilder::new()
            .disable_recommended_fillers()
            .connect_http(url.parse().unwrap())
    };
    let builder = CctpV2Bridge::builder()
        .source_chain(NamedChain::Mainnet)
        .destination_chain(chain)
        .source_provider(connect(source))
        .destination_provider(connect(dest))
        .recipient(FROM);
    if let Some(iris) = iris {
        builder.api_url_override(iris.parse().unwrap()).build()
    } else {
        builder.build()
    }
}

fn iris_request() -> MockBuilder {
    Mock::given(method("GET"))
        .and(path("/v2/messages/0"))
        .and(query_param("transactionHash", TX.to_string()))
}

fn burn(message: &[u8], attestation: &[u8]) -> Value {
    json!({
        "status": "complete", "message": hex::encode_prefixed(message),
        "eventNonce": hex::encode_prefixed(&message[12..44]),
        "attestation": hex::encode_prefixed(attestation), "cctpVersion": 2,
    })
}

fn target() -> Vec<u8> {
    let mut message = ATTESTED_MESSAGE.to_vec();
    message[12..44].copy_from_slice(NONCE.as_slice());
    message[343] = 3; // executed fee
    message[375] = 7; // expiration block
    message.extend_from_slice(b"target hook");
    message
}

fn source_log(address: Address, message: &[u8]) -> Value {
    let mut template = message.to_vec();
    template[12..44].fill(0);
    template[144..148].fill(0);
    template[312..376].fill(0);
    json!({"address": address, "topics": [keccak256(b"MessageSent(bytes)")],
        "data": hex::encode_prefixed(Bytes::from(template).abi_encode()), "logIndex": "0x8d"})
}

fn receipt(logs: [Value; 3]) -> Value {
    json!({"transactionHash": TX, "status": "0x1", "from": FROM, "blockNumber": "0x1",
        "gasUsed": "0x5208", "cumulativeGasUsed": "0x5208", "logsBloom": Bloom::ZERO,
        "logs": logs})
}

async fn rpc_response(server: &MockServer, name: &'static str, outcome: Value, n: u64) {
    Mock::given(method("POST"))
        .and(path("/"))
        .and(move |r: &Request| r.body_json::<Value>().unwrap()["method"] == name)
        .respond_with(move |r: &Request| {
            let body: Value = r.body_json().unwrap();
            let mut reply = outcome.clone();
            reply["jsonrpc"] = json!("2.0");
            reply["id"] = body["id"].clone();
            ResponseTemplate::new(200).set_body_json(reply)
        })
        .up_to_n_times(n)
        .expect(n)
        .mount(server)
        .await;
}

async fn requests(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| r.body_json().unwrap())
        .collect()
}

fn nonce_status(used: bool) -> Value {
    json!({"result": format!("0x{:064x}", u8::from(used))})
}

fn assert_receipt_read(req: &Value) {
    assert_eq!(req["method"], "eth_call");
    assert_eq!(req["params"][0]["to"], json!(TRANSMITTER));
    assert_eq!(
        req["params"][0]["input"],
        hex::encode_prefixed(usedNoncesCall { nonce: NONCE }.abi_encode())
    );
}

#[derive(Clone, Copy)]
enum SubmissionCase {
    SourceReplyFailed,
    AttestationFailed,
    DestinationSendFailed,
    Success,
}

const AMOUNT: U256 = U256::from_limbs([1_000_000, 0, 0, 0]);
const SOURCE_SEND_ERROR: i64 = -32001;
const MINT_SEND_ERROR: i64 = -32002;

fn submission_message() -> [u8; 376] {
    let mut message = ATTESTED_MESSAGE;
    message[152..184].copy_from_slice(ETHEREUM_USDC_ADDRESS.into_word().as_slice());
    message[184..216].copy_from_slice(FROM.into_word().as_slice());
    message[248..280].copy_from_slice(FROM.into_word().as_slice());
    message
}

async fn submission_servers(case: SubmissionCase) -> (MockServer, MockServer, MockServer) {
    let (source, iris, destination) = tokio::join!(
        MockServer::start(),
        MockServer::start(),
        MockServer::start()
    );
    let source_reply = match case {
        SubmissionCase::SourceReplyFailed => {
            json!({"error": {"code": SOURCE_SEND_ERROR, "message": "source RPC refused the request"}})
        }
        _ => json!({"result": TX}),
    };
    rpc_response(&source, "eth_sendTransaction", source_reply, 1).await;

    let iris_messages = match case {
        SubmissionCase::SourceReplyFailed => None,
        SubmissionCase::AttestationFailed => Some(json!([{"status": "failed"}])),
        _ => Some(json!([burn(&submission_message(), &ATT)])),
    };
    if let Some(messages) = iris_messages {
        iris_request()
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"messages": messages})))
            .expect(1)
            .mount(&iris)
            .await;
    }

    let destination_reply = match case {
        SubmissionCase::DestinationSendFailed => Some(json!({"error": {
            "code": MINT_SEND_ERROR, "message": "destination RPC refused the request"
        }})),
        SubmissionCase::Success => Some(json!({"result": MINT_TX})),
        _ => None,
    };
    if let Some(reply) = destination_reply {
        rpc_response(&destination, "eth_sendTransaction", reply, 1).await;
    }
    (source, iris, destination)
}

async fn assert_submission_requests(
    case: SubmissionCase,
    source: &MockServer,
    iris: &MockServer,
    destination: &MockServer,
) {
    let burns = requests(source).await;
    assert_eq!(burns.len(), 1);
    assert_eq!(burns[0]["method"], "eth_sendTransaction");
    let burn = &burns[0]["params"][0];
    assert_eq!(burn["to"], json!(MESSENGER));
    assert_eq!(burn["from"], json!(FROM));
    assert_eq!(
        burn["input"],
        hex::encode_prefixed(
            depositForBurnCall {
                amount: AMOUNT,
                destinationDomain: 11,
                mintRecipient: FROM.into_word(),
                burnToken: ETHEREUM_USDC_ADDRESS,
                destinationCaller: B256::ZERO,
                maxFee: U256::ZERO,
                minFinalityThreshold: 2000,
            }
            .abi_encode()
        )
    );

    assert_eq!(
        iris.received_requests().await.unwrap().len(),
        usize::from(!matches!(case, SubmissionCase::SourceReplyFailed))
    );
    let destination_calls = requests(destination).await;
    if matches!(
        case,
        SubmissionCase::DestinationSendFailed | SubmissionCase::Success
    ) {
        assert_eq!(destination_calls.len(), 1);
        assert_eq!(destination_calls[0]["method"], "eth_sendTransaction");
        let mint = &destination_calls[0]["params"][0];
        assert_eq!(mint["to"], json!(TRANSMITTER));
        assert_eq!(mint["from"], json!(FROM));
        assert_eq!(
            mint["input"],
            hex::encode_prefixed(
                receiveMessageCall {
                    message: Bytes::copy_from_slice(&submission_message()),
                    attestation: Bytes::copy_from_slice(&ATT),
                }
                .abi_encode()
            )
        );
    } else {
        assert!(destination_calls.is_empty());
    }
}

fn assert_submission_cause(case: SubmissionCase, cause: CctpError) {
    match case {
        SubmissionCase::SourceReplyFailed => assert!(matches!(
            cause, CctpError::Rpc(RpcError::ErrorResp(payload)) if payload.code == SOURCE_SEND_ERROR
        )),
        SubmissionCase::AttestationFailed => assert!(matches!(
            cause,
            CctpError::AttestationFailed(AttestationFailureKind::ApiReportedFailed)
        )),
        SubmissionCase::DestinationSendFailed => assert!(matches!(
            cause, CctpError::Rpc(RpcError::ErrorResp(payload)) if payload.code == MINT_SEND_ERROR
        )),
        SubmissionCase::Success => panic!("expected success, got {cause:?}"),
    }
}

#[rstest]
#[case::source_failure(SubmissionCase::SourceReplyFailed)]
#[case::iris_failure(SubmissionCase::AttestationFailed)]
#[case::destination_failure(SubmissionCase::DestinationSendFailed)]
#[case::success(SubmissionCase::Success)]
#[tokio::test]
async fn legacy_transfer_asset_keeps_its_original_result(#[case] case: SubmissionCase) {
    let (source, iris, destination) = submission_servers(case).await;
    let result = bridge(
        &source.uri(),
        &destination.uri(),
        Some(&iris.uri()),
        NamedChain::Linea,
    )
    .transfer_asset(CctpTransferAsset::Usdc, AMOUNT, FROM)
    .await;
    assert_submission_requests(case, &source, &iris, &destination).await;
    if matches!(case, SubmissionCase::Success) {
        assert_eq!(result.unwrap(), (TX, MINT_TX));
    } else {
        assert_submission_cause(case, result.unwrap_err());
    }
}

#[rstest]
#[case::source_failure(SubmissionCase::SourceReplyFailed)]
#[case::iris_failure(SubmissionCase::AttestationFailed)]
#[case::destination_failure(SubmissionCase::DestinationSendFailed)]
#[case::success(SubmissionCase::Success)]
#[tokio::test]
async fn transfer_submission_retains_the_known_burn_hash_and_original_cause(
    #[case] case: SubmissionCase,
) {
    let (source, iris, destination) = submission_servers(case).await;
    let result = bridge(
        &source.uri(),
        &destination.uri(),
        Some(&iris.uri()),
        NamedChain::Linea,
    )
    .submit_transfer_asset(CctpTransferAsset::Usdc, AMOUNT, FROM)
    .await;
    assert_submission_requests(case, &source, &iris, &destination).await;
    if matches!(case, SubmissionCase::Success) {
        assert_eq!(result.unwrap(), (TX, MINT_TX));
        return;
    }

    let error = result.unwrap_err();
    assert_eq!(
        error.burn_tx_hash(),
        (!matches!(case, SubmissionCase::SourceReplyFailed)).then_some(TX)
    );
    let cause = match (case, error) {
        (SubmissionCase::SourceReplyFailed, V2TransferSubmissionError::NoBurnHash { source })
        | (
            SubmissionCase::AttestationFailed,
            V2TransferSubmissionError::Attestation { source, .. },
        )
        | (
            SubmissionCase::DestinationSendFailed,
            V2TransferSubmissionError::MintSubmission { source, .. },
        ) => source,
        (_, error) => panic!("unexpected submission stage: {error:?}"),
    };
    assert_submission_cause(case, *cause);
}

#[tokio::test]
async fn pending_attestation_exhausts_recovery_without_destination_rpc() {
    let (source, iris, destination) = tokio::join!(
        MockServer::start(),
        MockServer::start(),
        MockServer::start()
    );
    iris_request()
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "sourceTxHash": TX,
            "messages": [{"status": "pending_confirmations", "message": "0x",
                "attestation": "PENDING", "eventNonce": NONCE}]
        })))
        .expect(1)
        .mount(&iris)
        .await;
    let result = bridge(
        &source.uri(),
        &destination.uri(),
        Some(&iris.uri()),
        NamedChain::Linea,
    )
    .resume_burn(
        TX,
        V2BurnSelector::Nonce(NONCE),
        PollingConfig::try_new(1, 1).unwrap(),
        FROM,
    )
    .await;

    assert!(matches!(result, Err(CctpError::AttestationTimeout)));
    assert_eq!(iris.received_requests().await.unwrap().len(), 1);
    assert!(requests(&source).await.is_empty());
    assert!(requests(&destination).await.is_empty());
}

#[derive(Clone, Copy)]
enum Scenario {
    SubmittedThenSettled,
    SubmittedStillPending,
    RaceWon,
    StillUnused,
    RecheckFailed,
}

#[rstest]
#[case::restart_after_mint_settles(Scenario::SubmittedThenSettled)]
#[case::restart_while_mint_is_pending(Scenario::SubmittedStillPending)]
#[case::relayer_wins_during_send(Scenario::RaceWon)]
#[case::unrelated_account_nonce_error(Scenario::StillUnused)]
#[case::failed_recheck_preserves_send_error(Scenario::RecheckFailed)]
#[tokio::test]
async fn resumes_exact_log_over_http_and_json_rpc(#[case] scenario: Scenario) {
    let (iris, source, dest) = (
        MockServer::start().await,
        MockServer::start().await,
        MockServer::start().await,
    );
    let target = target();
    let mut sibling = target.clone();
    sibling[12..44].fill(0x41);
    *sibling.last_mut().unwrap() = b'!'; // Same route, recipient and amount; different hook.
    let selected_log = source_log(TRANSMITTER, &target);
    let log = V2BurnSelector::ReceiptLogIndex(2);
    let still_pending = matches!(scenario, Scenario::SubmittedStillPending);
    let source_reads = if still_pending { 2 } else { 1 };
    rpc_response(&source, "eth_getTransactionReceipt", json!({"result": receipt([
        source_log(Address::repeat_byte(3), &target), source_log(TRANSMITTER, &sibling), selected_log,
    ])}), source_reads).await;
    let restart = matches!(
        scenario,
        Scenario::SubmittedThenSettled | Scenario::SubmittedStillPending
    );
    iris_request().respond_with(ResponseTemplate::new(200).set_body_json(json!({"sourceTxHash": TX,
        "messages": [burn(&sibling, &[0x11; 65]), {"status": "pending_confirmations", "message": "0x", "attestation": "PENDING", "eventNonce": NONCE}]
    }))).up_to_n_times(1).expect(1).mount(&iris).await;
    iris_request()
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"sourceTxHash": TX,
                "messages": [burn(&target, &ATT), burn(&sibling, &[0x11; 65])]
            })),
        )
        .expect(if restart { 2 } else { 1 })
        .mount(&iris)
        .await;

    rpc_response(&dest, "eth_call", nonce_status(false), 1).await;
    let send_error = "sender account nonce already used";
    rpc_response(
        &dest,
        "eth_sendTransaction",
        if restart {
            json!({"result": MINT_TX})
        } else {
            json!({"error": {"code": -32000, "message": send_error}})
        },
        1,
    )
    .await;
    rpc_response(
        &dest,
        "eth_call",
        match scenario {
            Scenario::SubmittedThenSettled | Scenario::RaceWon => nonce_status(true),
            Scenario::SubmittedStillPending | Scenario::StillUnused => nonce_status(false),
            Scenario::RecheckFailed => {
                json!({"error": {"code": -32000, "message": "read unavailable"}})
            }
        },
        1,
    )
    .await;

    let build = || {
        bridge(
            &source.uri(),
            &dest.uri(),
            Some(&iris.uri()),
            NamedChain::Linea,
        )
    };
    let polling = PollingConfig::try_new(2, 1).unwrap();
    let retry_tx = TxHash::repeat_byte(0x55);
    if still_pending {
        rpc_response(&dest, "eth_sendTransaction", json!({"result": retry_tx}), 1).await;
    }
    let result = build().resume_burn(TX, log, polling, FROM).await;
    match scenario {
        Scenario::SubmittedThenSettled => {
            assert_eq!(result.unwrap(), MintResult::Minted(MINT_TX));
            // A fresh bridge, using only persisted source identity, does not submit again once used.
            assert_eq!(
                build()
                    .resume_burn(TX, V2BurnSelector::Nonce(NONCE), polling, FROM)
                    .await
                    .unwrap(),
                MintResult::AlreadyRelayed
            );
        }
        Scenario::SubmittedStillPending => {
            assert_eq!(result.unwrap(), MintResult::Minted(MINT_TX));
            // The second read still reports unused, so a fresh bridge submits again.
            assert_eq!(
                build().resume_burn(TX, log, polling, FROM).await.unwrap(),
                MintResult::Minted(retry_tx)
            );
        }
        Scenario::RaceWon => assert_eq!(result.unwrap(), MintResult::AlreadyRelayed),
        Scenario::StillUnused | Scenario::RecheckFailed => {
            let error = result.unwrap_err();
            assert!(
                matches!(&error, CctpError::Rpc(RpcError::ErrorResp(payload))
                    if payload.code == -32000 && payload.message == send_error),
                "expected the original RPC submission error, got {error:?}"
            );
        }
    }

    let source_calls = requests(&source).await;
    assert_eq!(source_calls.len(), source_reads as usize);
    for request in source_calls {
        assert_eq!(request["method"], "eth_getTransactionReceipt");
        assert_eq!(request["params"], json!([TX]));
    }
    let dest_calls = requests(&dest).await;
    assert_eq!(dest_calls.len(), if still_pending { 4 } else { 3 });
    assert_receipt_read(&dest_calls[0]);
    assert_eq!(dest_calls[1]["method"], "eth_sendTransaction");
    let mint = &dest_calls[1]["params"][0];
    assert_eq!(mint["to"], json!(TRANSMITTER));
    assert_eq!(mint["from"], json!(FROM));
    assert_eq!(
        mint["input"],
        hex::encode_prefixed(
            receiveMessageCall {
                message: target.into(),
                attestation: ATT.to_vec().into()
            }
            .abi_encode()
        )
    );
    assert_receipt_read(&dest_calls[2]);
    if still_pending {
        assert_eq!(dest_calls[3]["method"], "eth_sendTransaction");
        assert_eq!(dest_calls[3]["params"], dest_calls[1]["params"]);
    }
}

#[tokio::test]
async fn identical_templates_require_nonce_and_never_guess_by_order() {
    let (iris, source, dest) = (
        MockServer::start().await,
        MockServer::start().await,
        MockServer::start().await,
    );
    let target = target();
    let mut sibling = target.clone();
    sibling[12..44].fill(0x41);
    let log = source_log(TRANSMITTER, &target);
    rpc_response(
        &source,
        "eth_getTransactionReceipt",
        json!({"result": receipt([
            log.clone(), log, source_log(Address::repeat_byte(3), &target),
        ])}),
        1,
    )
    .await;
    let bridge = bridge(
        &source.uri(),
        &dest.uri(),
        Some(&iris.uri()),
        NamedChain::Linea,
    );
    let polling = PollingConfig::try_new(1, 1).unwrap();
    assert!(matches!(
        bridge
            .resume_burn(TX, V2BurnSelector::ReceiptLogIndex(1), polling, FROM)
            .await,
        Err(CctpError::AmbiguousV2Burn { tx_hash: TX })
    ));
    assert!(iris.received_requests().await.unwrap().is_empty());
    for entries in [
        [burn(&sibling, &[0x11; 65]), burn(&target, &ATT)],
        [burn(&target, &ATT), burn(&sibling, &[0x11; 65])],
    ] {
        let mock = iris_request()
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"sourceTxHash": TX, "messages": entries})),
            )
            .expect(1)
            .mount_as_scoped(&iris)
            .await;
        assert_eq!(
            bridge
                .get_burn_attestation(TX, V2BurnSelector::Nonce(NONCE), polling)
                .await
                .unwrap(),
            (target.clone(), ATT.to_vec())
        );
        drop(mock);
    }
    assert_eq!(requests(&source).await.len(), 1);
    assert!(requests(&dest).await.is_empty());
}

#[rstest]
#[case::wrong_tx("wrong_tx")]
#[case::wrong_nonce_in_payload("wrong_nonce")]
#[case::wrong_destination("wrong_destination")]
#[case::duplicate_nonce("duplicate")]
#[case::absent_target("absent")]
#[case::failed_target("failed")]
#[tokio::test]
async fn rejects_unusable_exact_identity_before_destination_rpc(#[case] scenario: &str) {
    let (iris, source, dest) = (
        MockServer::start().await,
        MockServer::start().await,
        MockServer::start().await,
    );
    let mut target = target();
    let mut tx = TX;
    match scenario {
        "wrong_tx" => tx = TxHash::ZERO,
        "wrong_nonce" | "absent" => target[12..44].fill(0x41),
        "wrong_destination" => target[11] = 6, // Base, not Linea
        _ => (),
    }
    let mut entry = burn(&target, &ATT);
    if scenario == "wrong_nonce" {
        entry["eventNonce"] = json!(NONCE);
    }
    let messages = match scenario {
        "duplicate" => vec![entry.clone(), entry],
        "failed" => vec![
            json!({"eventNonce": NONCE, "message": null, "attestation": null, "status": "failed"}),
        ],
        _ => vec![entry],
    };
    iris_request()
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"sourceTxHash": tx, "messages": messages})),
        )
        .expect(1)
        .mount(&iris)
        .await;
    let actual = bridge(
        &source.uri(),
        &dest.uri(),
        Some(&iris.uri()),
        NamedChain::Linea,
    )
    .resume_burn(
        TX,
        V2BurnSelector::Nonce(NONCE),
        PollingConfig::try_new(1, 1).unwrap(),
        FROM,
    )
    .await
    .unwrap_err();
    assert!(
        match scenario {
            "wrong_tx" | "wrong_nonce" =>
                matches!(actual, CctpError::V2BurnIdentityMismatch { tx_hash: TX }),
            "wrong_destination" => matches!(actual, CctpError::DestinationDomainMismatch { .. }),
            "duplicate" => matches!(actual, CctpError::AmbiguousV2Burn { tx_hash: TX }),
            "absent" => matches!(actual, CctpError::AttestationTimeout),
            "failed" => matches!(
                actual,
                CctpError::AttestationFailed(cctp_rs::AttestationFailureKind::ApiReportedFailed)
            ),
            _ => false,
        },
        "{actual:?}"
    );
    assert!(requests(&source).await.is_empty());
    assert!(requests(&dest).await.is_empty());
}

#[tokio::test]
#[ignore = "read-only mainnet Iris and public RPC smoke"]
async fn live_recovers_two_burns_in_one_mainnet_receipt() {
    let source = "https://ethereum-rpc.publicnode.com";
    let tx = "0x0393d76d061aaff7e64ae87bc971ec2b15208285800052b880ac01dccb8ee4b9"
        .parse()
        .unwrap();
    for (index, chain, dest, expected) in [
        (
            28,
            NamedChain::Base,
            "https://mainnet.base.org",
            "0xb723a4aa8fc3f9d90314b6e795830b2e7f8f7536a66989ca203495a765ad737e",
        ),
        (
            37,
            NamedChain::Arbitrum,
            "https://arbitrum-one-rpc.publicnode.com",
            "0x6c8c5f286dcc89fe4a07a960c12990e21fabfcdd6ce48aa378a006b5cc56cc7e",
        ),
    ] {
        let bridge = bridge(source, dest, None, chain);
        let polling = PollingConfig::try_new(1, 1).unwrap();
        let pair = bridge
            .get_burn_attestation(tx, V2BurnSelector::ReceiptLogIndex(index), polling)
            .await
            .unwrap();
        let nonce = ParsedV2Message::parse(&pair.0).unwrap().header().nonce();
        assert_eq!(nonce, expected.parse::<B256>().unwrap());
        assert_eq!(
            pair,
            bridge
                .get_burn_attestation(tx, V2BurnSelector::Nonce(nonce), polling)
                .await
                .unwrap()
        );
        let used = bridge.is_message_received(&pair.0).await.unwrap();
        println!("{chain:?} receipt log {index}: usedNonces({nonce}) = {used}");
    }

    // An independently known settled burn verifies the positive read, without sending a mint.
    let settled_tx = "0x1e5101a7d744377b63ad5f7a5963238dbb242bcd9712e3dce3f9e9b82d8bd4e3"
        .parse()
        .unwrap();
    let settled_nonce = "0x419adac2f62013b1104dcd0ebfd19cf9db812b14453923250f97fb695abe48d7"
        .parse()
        .unwrap();
    let base = bridge(source, "https://mainnet.base.org", None, NamedChain::Base);
    let (message, _) = base
        .get_burn_attestation(
            settled_tx,
            V2BurnSelector::Nonce(settled_nonce),
            PollingConfig::try_new(1, 1).unwrap(),
        )
        .await
        .unwrap();
    assert!(base.is_message_received(&message).await.unwrap());
    println!("Base: usedNonces({settled_nonce}) = true for the settled burn");
}
