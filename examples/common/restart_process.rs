// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Exercise the real example CLI handler in fresh OS processes with mock HTTP/RPC.
//! The Iris override exists only in test builds; no funded endpoints or keys are used.

use std::{
    env, fs,
    process::{Child, Command, ExitCode, Output, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use alloy_consensus::{Transaction, TxEnvelope};
use alloy_eips::eip2718::Decodable2718;
use alloy_primitives::{hex, keccak256, Address, Bloom, Bytes, TxHash, B256, U256};
use alloy_signer_local::PrivateKeySigner;
use alloy_sol_types::{sol, SolCall, SolValue};
use cctp_rs::{
    CctpError, FinalityThreshold, CCTP_V2_MESSAGE_TRANSMITTER_TESTNET as TRANSMITTER,
    CCTP_V2_TOKEN_MESSENGER_TESTNET as MESSENGER, ETHEREUM_SEPOLIA_USDC_ADDRESS,
};
use serde_json::{json, Value};
use wiremock::{
    matchers::{method, path, query_param},
    Mock, MockServer, Request, ResponseTemplate,
};

use super::{funded_v2::FundedV2Error, report_result, test_dir::TestDir, validate, IrisEndpoint};

include!("../../tests/fixtures/attested_v2.rs");

sol! {
    function depositForBurn(uint256 amount, uint32 destinationDomain, bytes32 mintRecipient,
        address burnToken, bytes32 destinationCaller, uint256 maxFee, uint32 minFinalityThreshold);
    function receiveMessage(bytes message, bytes attestation) returns (bool);
    function usedNonces(bytes32 nonce) returns (uint256);
}

const KEY: &str = "0x0000000000000000000000000000000000000000000000000000000000000001";
const BURN: TxHash = TxHash::repeat_byte(0x33);
const NONCE: B256 = B256::repeat_byte(0x77);
const ATTESTATION: [u8; 65] = [0xa5; 65];
const TIMEOUT: Duration = Duration::from_secs(12);
const PENDING: u8 = 0;
const REVERTED: u8 = 1;
const INCLUDED: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Outcome {
    Success,
    NotSettled,
    Pending,
    Reverted,
    SubmissionUnknown,
    PreparationFailed,
    ContractFailed,
    JournalExists,
    OtherError,
}

impl From<&Result<(), FundedV2Error>> for Outcome {
    fn from(result: &Result<(), FundedV2Error>) -> Self {
        match result {
            Ok(()) => Self::Success,
            Err(FundedV2Error::CheckpointNotSettled) => Self::NotSettled,
            Err(FundedV2Error::MintPending { .. }) => Self::Pending,
            Err(FundedV2Error::MintReverted { .. }) => Self::Reverted,
            Err(FundedV2Error::MintSubmissionUnknown) => Self::SubmissionUnknown,
            Err(FundedV2Error::MintPreparationFailed) => Self::PreparationFailed,
            Err(FundedV2Error::Cctp(CctpError::Contract(_))) => Self::ContractFailed,
            Err(FundedV2Error::CheckpointMintJournalExists) => Self::JournalExists,
            Err(_) => Self::OtherError,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ChildReport {
    test_cli_outcome: Outcome,
}

#[tokio::test]
#[ignore = "spawned only by restart process scenarios"]
async fn run_cli_child() {
    let Some(command) = env::var_os("CCTP_TEST_COMMAND") else {
        return;
    };
    let loopback_url = |name| {
        let url: url::Url = env::var(name).unwrap().parse().unwrap();
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host_str(), Some("127.0.0.1"));
        url
    };
    let _ = loopback_url("SOURCE_RPC_URL");
    let _ = loopback_url("DESTINATION_RPC_URL");
    let iris = loopback_url("CCTP_TEST_IRIS");
    let args = [command, "burn.json".into()];
    let result = validate(
        FinalityThreshold::Standard,
        args.into_iter(),
        &IrisEndpoint::Loopback(iris),
    )
    .await;
    // Test-only channel for the typed outcome; the real CLI still prints and exits as usual.
    let report = ChildReport {
        test_cli_outcome: Outcome::from(&result),
    };
    let status = report_result(result);
    println!("{}", serde_json::to_string(&report).unwrap());
    std::process::exit(if status == ExitCode::SUCCESS { 0 } else { 1 });
}

#[derive(Clone, Copy)]
enum MintReply {
    Hash,
    AmbiguousError,
    WrongHash,
    RelayerWins,
    RelayerWinsDuringEstimate,
    DelayedHash,
}

struct Fixture {
    home: TestDir,
    source: MockServer,
    dest: MockServer,
    iris: MockServer,
    receipt_status: Arc<AtomicU8>,
    nonce_used: Arc<AtomicBool>,
    nonce_reads: Arc<AtomicUsize>,
    positive_nonce_reads: Arc<AtomicUsize>,
    fail_nonce_read: Arc<AtomicUsize>,
    fail_estimate: Arc<AtomicBool>,
    received_mint: Arc<Mutex<Option<TxHash>>>,
}

impl Fixture {
    async fn new(mint_reply: MintReply) -> Self {
        let home = TestDir::new();
        let (source, dest, iris) = tokio::join!(
            MockServer::start(),
            MockServer::start(),
            MockServer::start()
        );
        let owner = KEY.parse::<PrivateKeySigner>().unwrap().address();
        let mut message = ATTESTED_MESSAGE;
        message[8..12].copy_from_slice(&6_u32.to_be_bytes()); // Base Sepolia domain
        message[12..44].copy_from_slice(NONCE.as_slice());
        message[184..216].copy_from_slice(owner.into_word().as_slice());
        let mut template = message;
        template[12..44].fill(0);
        template[144..148].fill(0);
        let log = json!({"address": TRANSMITTER, "topics": [keccak256(b"MessageSent(bytes)")],
            "data": hex::encode_prefixed(Bytes::copy_from_slice(&template).abi_encode()), "logIndex": "0x13"});
        Mock::given(method("GET"))
            .and(path("/v2/messages/0"))
            .and(query_param("transactionHash", BURN.to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"sourceTxHash": BURN,
                "messages": [{"status": "complete", "message": hex::encode_prefixed(message),
                "eventNonce": NONCE, "attestation": hex::encode_prefixed(ATTESTATION)}]})),
            )
            .mount(&iris)
            .await;
        let receipt_status = Arc::new(AtomicU8::new(PENDING));
        let nonce_used = Arc::new(AtomicBool::new(false));
        let nonce_reads = Arc::new(AtomicUsize::new(0));
        let positive_nonce_reads = Arc::new(AtomicUsize::new(0));
        let fail_nonce_read = Arc::new(AtomicUsize::new(0));
        let fail_estimate = Arc::new(AtomicBool::new(false));
        let received_mint = Arc::new(Mutex::new(None));
        let journal = home.path().join("burn.json.mint");
        for (server, is_source) in [(&source, true), (&dest, false)] {
            let log = log.clone();
            let journal = journal.clone();
            let receipt_status = receipt_status.clone();
            let nonce_used = nonce_used.clone();
            let nonce_reads = nonce_reads.clone();
            let positive_nonce_reads = positive_nonce_reads.clone();
            let fail_nonce_read = fail_nonce_read.clone();
            let fail_estimate = fail_estimate.clone();
            let received_mint = received_mint.clone();
            Mock::given(method("POST")).and(path("/")).respond_with(move |request: &Request| {
                let req: Value = request.body_json().unwrap();
                let rpc_error = |message: &str| ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0", "id": req["id"], "error": {"code": -32000, "message": message},
                }));
                let params = &req["params"];
                let mut reply = json!({"jsonrpc": "2.0", "id": req["id"]});
                reply["result"] = match req["method"].as_str().unwrap() {
                    "eth_chainId" => json!(if is_source { "0xaa36a7" } else { "0x14a34" }),
                    "eth_getTransactionCount" => json!("0x0"),
                    "eth_getBalance" => json!("0x1000000000000000"),
                    "eth_blockNumber" => json!("0x1"),
                    "eth_estimateGas" if !is_source && matches!(mint_reply, MintReply::RelayerWinsDuringEstimate) => {
                        nonce_used.store(true, Ordering::Relaxed);
                        return rpc_error("execution reverted: nonce already used");
                    }
                    "eth_estimateGas" if !is_source && fail_estimate.load(Ordering::Relaxed) => {
                        return rpc_error("temporary gas estimation failure");
                    }
                    "eth_estimateGas" => json!("0x100000"),
                    "eth_feeHistory" => json!({"oldestBlock": "0x1", "baseFeePerGas": ["0x10", "0x10"],
                        "gasUsedRatio": [0.5], "reward": [["0x1"]]}),
                    "eth_call" => {
                        let call = &params[0];
                        let input = call.get("input").or_else(|| call.get("data")).unwrap();
                        if call["to"] == json!(TRANSMITTER) {
                            assert!(!is_source);
                            assert_eq!(input, &hex::encode_prefixed(usedNoncesCall { nonce: NONCE }.abi_encode()));
                            let used = nonce_used.load(Ordering::Relaxed);
                            let read = nonce_reads.fetch_add(1, Ordering::Relaxed) + 1;
                            if read == fail_nonce_read.load(Ordering::Relaxed) {
                                return rpc_error("temporary nonce read failure");
                            }
                            if used {
                                positive_nonce_reads.fetch_add(1, Ordering::Relaxed);
                            }
                            json!(format!("0x{:064x}", u8::from(used)))
                        } else {
                            assert!(matches!(input.as_str().unwrap().get(..10), Some("0x70a08231" | "0xdd62ed3e")));
                            json!(format!("0x{:064x}", 1_000_000_u64))
                        }
                    }
                    "eth_getTransactionReceipt" if is_source => {
                        assert_eq!(params, &json!([BURN]));
                        receipt(BURN, owner, "0x1", vec![log.clone()])
                    }
                    "eth_getTransactionReceipt" => {
                        let mint = received_mint.lock().unwrap().expect("mint was submitted");
                        assert_eq!(params, &json!([mint]));
                        match receipt_status.load(Ordering::Relaxed) {
                            PENDING => Value::Null,
                            REVERTED => receipt(mint, owner, "0x0", vec![]),
                            _ => receipt(mint, owner, "0x1", vec![]),
                        }
                    }
                    "eth_sendRawTransaction" => {
                        let wire = hex::decode(params[0].as_str().unwrap()).unwrap();
                        let tx = TxEnvelope::decode_2718(&mut wire.as_slice()).unwrap();
                        assert_eq!(tx.chain_id(), Some(if is_source { 11_155_111 } else { 84_532 }));
                        if is_source {
                            assert_eq!(tx.to(), Some(MESSENGER));
                            assert_eq!(tx.input().as_ref(), depositForBurnCall {
                                amount: U256::from(1_000_000), destinationDomain: 6,
                                mintRecipient: owner.into_word(), burnToken: ETHEREUM_SEPOLIA_USDC_ADDRESS,
                                destinationCaller: B256::ZERO, maxFee: U256::ZERO, minFinalityThreshold: 2000,
                            }.abi_encode());
                            json!(BURN)
                        } else {
                            assert_eq!(tx.to(), Some(TRANSMITTER));
                            assert_eq!(tx.input().as_ref(), receiveMessageCall {
                                message: Bytes::copy_from_slice(&message), attestation: Bytes::copy_from_slice(&ATTESTATION),
                            }.abi_encode());
                            // The write intent must already be visible when the RPC receives the send.
                            assert!(fs::read(&journal).unwrap().is_empty());
                            let mint = *tx.tx_hash();
                            *received_mint.lock().unwrap() = Some(mint);
                            match mint_reply {
                                MintReply::Hash => json!(mint),
                                MintReply::WrongHash => json!(TxHash::repeat_byte(0xff)),
                                MintReply::RelayerWinsDuringEstimate => panic!("must not send after failed estimation"),
                                MintReply::AmbiguousError => return rpc_error("submission outcome unavailable"),
                                MintReply::RelayerWins => {
                                    nonce_used.store(true, Ordering::Relaxed);
                                    return rpc_error("execution reverted: nonce already used");
                                }
                                MintReply::DelayedHash => return ResponseTemplate::new(200)
                                    .set_delay(TIMEOUT * 3)
                                    .set_body_json(json!({"jsonrpc":"2.0", "id":req["id"], "result": mint})),
                            }
                        }
                    }
                    other => return ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0", "id":req["id"],
                        "error":{"code":-32601,"message":format!("unexpected mock RPC method {other}")}})),
                };
                ResponseTemplate::new(200).set_body_json(reply)
            }).mount(server).await;
        }
        Self {
            home,
            source,
            dest,
            iris,
            receipt_status,
            nonce_used,
            nonce_reads,
            positive_nonce_reads,
            fail_nonce_read,
            fail_estimate,
            received_mint,
        }
    }

    fn spawn(&self, phase: &str) -> Child {
        Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "common::restart_process::run_cli_child",
                "--nocapture",
            ])
            .env_clear()
            .env("CCTP_TEST_COMMAND", phase)
            .env("CCTP_TEST_IRIS", self.iris.uri())
            .env(
                "TESTNET_PRIVATE_KEY",
                if phase == "verify" { "" } else { KEY },
            )
            .env(
                "EXECUTE_TRANSFER",
                if phase == "verify" { "false" } else { "true" },
            )
            .env("SOURCE_CHAIN", "sepolia")
            .env("DESTINATION_CHAIN", "base-sepolia")
            .env("SOURCE_RPC_URL", self.source.uri())
            .env("DESTINATION_RPC_URL", self.dest.uri())
            .current_dir(self.home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    async fn run(&self, phase: &str, expected: Outcome) {
        expect_exit(self.spawn(phase), expected).await;
    }

    async fn verify(&self, used: bool) {
        let reads = self.nonce_reads.load(Ordering::Relaxed);
        let positive_reads = self.positive_nonce_reads.load(Ordering::Relaxed);
        self.run(
            "verify",
            if used {
                Outcome::Success
            } else {
                Outcome::NotSettled
            },
        )
        .await;
        assert!(self.nonce_reads.load(Ordering::Relaxed) > reads);
        assert_eq!(
            self.positive_nonce_reads.load(Ordering::Relaxed) > positive_reads,
            used
        );
    }

    async fn resume_waiting_at(&self, milestone: &str, reached: impl Fn() -> bool) -> Child {
        let mut child = self.spawn("resume");
        let done = wait_until(|| child.try_wait().unwrap().is_some() || reached()).await;
        if done && child.try_wait().unwrap().is_none() && reached() {
            return child;
        }
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!("resume did not reach {milestone}: {}", output_text(&output));
    }

    async fn interrupt_resume_at(&self, milestone: &str, reached: impl Fn() -> bool) {
        let mut child = self.resume_waiting_at(milestone, reached).await;
        child.kill().unwrap();
        child.wait().unwrap();
    }

    async fn interrupt_after_hash_saved(&self) {
        let journal = self.home.path().join("burn.json.mint");
        self.interrupt_resume_at("recorded mint hash", || {
            let Some(mint) = *self.received_mint.lock().unwrap() else {
                return false;
            };
            fs::read_to_string(&journal).is_ok_and(|data| {
                serde_json::from_str::<Value>(&data).is_ok_and(|v| v["mint"] == json!(mint))
            })
        })
        .await;
    }

    async fn burn_once(&self) {
        self.run("burn-only", Outcome::Success).await;
        self.assert_sends(1, 0).await;
        assert!(self.iris.received_requests().await.unwrap().is_empty());
    }

    async fn assert_one_send_per_chain(&self) {
        self.assert_sends(1, 1).await;
    }

    async fn assert_sends(&self, source_sends: usize, destination_sends: usize) {
        for (chain, server, expected) in [
            ("source", &self.source, source_sends),
            ("destination", &self.dest, destination_sends),
        ] {
            let sends = rpc_count(server, is_rpc_send).await;
            assert_eq!(sends, expected, "{chain} RPC write count");
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "Count every Ethereum send method, not just the ones the mock implements"
)]
fn is_rpc_send(method: &str) -> bool {
    method.starts_with("eth_send")
}

async fn rpc_count(server: &MockServer, matches: impl Fn(&str) -> bool) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| {
            request
                .body_json::<Value>()
                .is_ok_and(|body| body["method"].as_str().is_some_and(&matches))
        })
        .count()
}

async fn expect_exit(mut child: Child, expected: Outcome) {
    let done = wait_until(|| child.try_wait().unwrap().is_some()).await;
    if !done {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    let text = output_text(&output);
    assert!(done, "child timed out: {text}");
    assert_eq!(
        output.status.code(),
        Some(i32::from(expected != Outcome::Success)),
        "{text}"
    );
    let outcomes: Vec<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<ChildReport>(line).ok())
        .map(|report| report.test_cli_outcome)
        .collect();
    assert_eq!(outcomes, [expected], "{text}");
}

async fn wait_until(mut ready: impl FnMut() -> bool) -> bool {
    tokio::time::timeout(TIMEOUT, async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

fn receipt(hash: TxHash, owner: Address, status: &str, logs: Vec<Value>) -> Value {
    json!({"transactionHash": hash, "status": status, "from": owner, "blockNumber": "0x1",
        "gasUsed": "0x5208", "cumulativeGasUsed": "0x5208", "logsBloom": Bloom::ZERO, "logs": logs})
}

fn output_text(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[tokio::test]
async fn restart_tracks_pending_mint_without_resending() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.interrupt_after_hash_saved().await;

    fixture.verify(false).await;
    for (state, expected) in [(PENDING, Outcome::Pending), (REVERTED, Outcome::Reverted)] {
        fixture.receipt_status.store(state, Ordering::Relaxed);
        let is_receipt = |method: &str| method == "eth_getTransactionReceipt";
        let before = rpc_count(&fixture.dest, is_receipt).await;
        fixture.run("resume", expected).await;
        assert_eq!(rpc_count(&fixture.dest, is_receipt).await, before + 1);
    }
    fixture.receipt_status.store(INCLUDED, Ordering::Relaxed);
    let reads_before = fixture.nonce_reads.load(Ordering::Relaxed);
    // A successful receipt is not settlement: the process must still be polling the unused nonce.
    let waiting = fixture
        .resume_waiting_at("nonce polling after a successful receipt", || {
            fixture.nonce_reads.load(Ordering::Relaxed) >= reads_before + 2
        })
        .await;
    let positive_reads = fixture.positive_nonce_reads.load(Ordering::Relaxed);
    fixture.nonce_used.store(true, Ordering::Relaxed);
    expect_exit(waiting, Outcome::Success).await;
    assert!(
        fixture.positive_nonce_reads.load(Ordering::Relaxed) > positive_reads,
        "wait must observe a used nonce before succeeding"
    );
    fixture.run("resume", Outcome::Success).await;
    fixture.verify(true).await;
    fixture.assert_one_send_per_chain().await;
}

#[rstest::rstest]
#[case::second_nonce_read(false)]
#[case::gas_estimation(true)]
#[tokio::test]
async fn restart_can_retry_a_failure_known_to_precede_broadcast(#[case] estimate: bool) {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    if estimate {
        fixture.fail_estimate.store(true, Ordering::Relaxed);
    } else {
        fixture.fail_nonce_read.store(2, Ordering::Relaxed);
    }
    fixture
        .run(
            "resume",
            if estimate {
                Outcome::PreparationFailed
            } else {
                Outcome::ContractFailed
            },
        )
        .await;
    if estimate {
        assert!(rpc_count(&fixture.dest, |method| method == "eth_estimateGas").await > 0);
    } else {
        assert_eq!(fixture.nonce_reads.load(Ordering::Relaxed), 2);
    }
    assert!(fixture.received_mint.lock().unwrap().is_none());
    assert!(
        !fixture.home.path().join("burn.json.mint").exists(),
        "a failed preflight must not arm the journal"
    );

    fixture.fail_estimate.store(false, Ordering::Relaxed);
    fixture.interrupt_after_hash_saved().await;
    fixture.assert_one_send_per_chain().await;
}

#[rstest::rstest]
#[case::send_error(MintReply::AmbiguousError)]
#[case::wrong_returned_hash(MintReply::WrongHash)]
#[tokio::test]
async fn restart_does_not_retry_an_ambiguous_submission(#[case] reply: MintReply) {
    let fixture = Fixture::new(reply).await;
    fixture.burn_once().await;
    for _ in 0..2 {
        fixture.run("resume", Outcome::SubmissionUnknown).await;
    }
    assert!(fs::read(fixture.home.path().join("burn.json.mint"))
        .unwrap()
        .is_empty());
    fixture.assert_one_send_per_chain().await;
}

#[tokio::test]
async fn failed_send_can_only_be_overruled_by_observed_receipt() {
    let fixture = Fixture::new(MintReply::RelayerWins).await;
    fixture.burn_once().await;
    fixture.run("resume", Outcome::Success).await;
    assert!(fixture.positive_nonce_reads.load(Ordering::Relaxed) > 0);
    fixture.verify(true).await;
    fixture.assert_one_send_per_chain().await;
}

#[tokio::test]
async fn relayer_winning_during_preparation_does_not_arm_or_send() {
    let fixture = Fixture::new(MintReply::RelayerWinsDuringEstimate).await;
    fixture.burn_once().await;
    fixture.run("resume", Outcome::Success).await;
    assert!(fixture.positive_nonce_reads.load(Ordering::Relaxed) > 0);
    assert!(!fixture.home.path().join("burn.json.mint").exists());
    fixture.assert_sends(1, 0).await;
}

#[tokio::test]
async fn orphaned_mint_journal_blocks_a_new_burn() {
    let fixture = Fixture::new(MintReply::Hash).await;
    let journal = fixture.home.path().join("burn.json.mint");
    fs::write(&journal, b"old attempt").unwrap();
    fixture.run("burn-only", Outcome::JournalExists).await;
    assert_eq!(fs::read(journal).unwrap(), b"old attempt");
    assert!(!fixture.home.path().join("burn.json").exists());
    fixture.assert_sends(0, 0).await;
}

#[tokio::test]
async fn verify_unused_nonce_does_not_prepare_or_submit() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.verify(false).await;
    assert!(!fixture.home.path().join("burn.json.mint").exists());
    assert_eq!(
        rpc_count(&fixture.dest, |method| method == "eth_estimateGas").await,
        0
    );
    fixture.assert_sends(1, 0).await;
}

#[tokio::test]
async fn restart_does_not_resend_when_process_dies_before_the_mint_reply() {
    let fixture = Fixture::new(MintReply::DelayedHash).await;
    fixture.burn_once().await;
    fixture
        .interrupt_resume_at("validated mint request at the RPC", || {
            fixture.received_mint.lock().unwrap().is_some()
        })
        .await;
    assert!(fs::read(fixture.home.path().join("burn.json.mint"))
        .unwrap()
        .is_empty());

    fixture.run("resume", Outcome::SubmissionUnknown).await;
    fixture.verify(false).await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    fixture.verify(true).await;
    fixture.assert_one_send_per_chain().await;
}
