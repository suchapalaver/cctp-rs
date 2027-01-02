// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Exercise the real example CLI handler in fresh OS processes with mock HTTP/RPC.
//! The Iris override exists only in test builds; no funded endpoints or keys are used.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, Output, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        mpsc, Arc, Condvar, Mutex,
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

use super::{funded_v2::FundedV2Error, report_result, validate, IrisEndpoint};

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
    CheckpointExistsOrUnavailable,
    CheckpointUnreadable,
    JournalExists,
    JournalUnavailable,
    WrongDestinationNetwork,
    EvidenceExists,
    EvidenceMissing,
    EvidenceInvalid,
    EvidenceMismatch,
    EvidenceWriteFailed,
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
            Err(FundedV2Error::CheckpointCreate) => Self::CheckpointExistsOrUnavailable,
            Err(FundedV2Error::CheckpointRead) => Self::CheckpointUnreadable,
            Err(FundedV2Error::CheckpointMintJournalExists) => Self::JournalExists,
            Err(FundedV2Error::MintJournalUnavailable) => Self::JournalUnavailable,
            Err(FundedV2Error::WrongNetwork {
                chain: alloy_chains::NamedChain::BaseSepolia,
                expected: 84_532,
                actual: 11_155_111,
            }) => Self::WrongDestinationNetwork,
            Err(FundedV2Error::CheckpointReceiptEvidenceExists) => Self::EvidenceExists,
            Err(FundedV2Error::ReceiptEvidenceMissing) => Self::EvidenceMissing,
            Err(FundedV2Error::ReceiptEvidenceInvalid) => Self::EvidenceInvalid,
            Err(FundedV2Error::ReceiptEvidenceMismatch) => Self::EvidenceMismatch,
            Err(FundedV2Error::ReceiptEvidenceWrite) => Self::EvidenceWriteFailed,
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
    if env::var_os("SOURCE_RPC_URL").is_some() {
        let _ = loopback_url("SOURCE_RPC_URL");
    }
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

#[derive(Clone, Copy, Debug)]
enum CliPhase {
    BurnOnly,
    Resume,
    RecordEvidence,
    Verify,
}

impl CliPhase {
    fn argument(self) -> &'static str {
        match self {
            Self::BurnOnly => "burn-only",
            Self::Resume => "resume",
            Self::RecordEvidence => "record-evidence",
            Self::Verify => "verify",
        }
    }
}

use CliPhase::{BurnOnly, RecordEvidence, Resume, Verify};

#[derive(Clone, Copy)]
enum MintReply {
    Hash,
    AmbiguousError,
    WrongHash,
    RelayerWins,
    RelayerWinsDuringEstimate,
    DelayedHash,
}

#[derive(Default)]
struct PreflightGate {
    arrived: Mutex<usize>,
    ready: Condvar,
}

impl PreflightGate {
    fn wait_for_peer(&self) -> bool {
        let mut arrived = self.arrived.lock().unwrap();
        *arrived += 1;
        self.ready.notify_all();
        let (arrived, _) = self
            .ready
            .wait_timeout_while(arrived, TIMEOUT, |arrived| *arrived < 2)
            .unwrap();
        *arrived == 2
    }
}

struct MintRace {
    competitor: MockServer,
    preflight: Arc<PreflightGate>,
    reply_release: Arc<Mutex<mpsc::Receiver<()>>>,
}

#[derive(Default)]
struct FixtureOptions<'a> {
    burn_accepted: Option<Arc<AtomicBool>>,
    mint_race: Option<&'a MintRace>,
}

struct Fixture {
    home: tempfile::TempDir,
    source: MockServer,
    dest: MockServer,
    iris: MockServer,
    receipt_status: Arc<AtomicU8>,
    nonce_used: Arc<AtomicBool>,
    nonce_reads: Arc<AtomicUsize>,
    positive_nonce_reads: Arc<AtomicUsize>,
    fail_nonce_read: Arc<AtomicUsize>,
    invalid_nonce_status: Arc<AtomicBool>,
    fail_estimate: Arc<AtomicBool>,
    received_mint: Arc<Mutex<Option<TxHash>>>,
}

impl Fixture {
    async fn new(mint_reply: MintReply) -> Self {
        Self::with_options(mint_reply, FixtureOptions::default()).await
    }

    async fn with_options(mint_reply: MintReply, options: FixtureOptions<'_>) -> Self {
        let home = tempfile::tempdir().unwrap();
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
        let invalid_nonce_status = Arc::new(AtomicBool::new(false));
        let fail_estimate = Arc::new(AtomicBool::new(false));
        let received_mint = Arc::new(Mutex::new(None));
        let journal = home.path().join("burn.json.mint");
        let endpoints = [(&source, true), (&dest, false)]
            .into_iter()
            .chain(options.mint_race.map(|race| (&race.competitor, false)));
        for (server, is_source) in endpoints {
            let log = log.clone();
            let journal = journal.clone();
            let receipt_status = receipt_status.clone();
            let nonce_used = nonce_used.clone();
            let nonce_reads = nonce_reads.clone();
            let positive_nonce_reads = positive_nonce_reads.clone();
            let fail_nonce_read = fail_nonce_read.clone();
            let invalid_nonce_status = invalid_nonce_status.clone();
            let fail_estimate = fail_estimate.clone();
            let received_mint = received_mint.clone();
            let burn_accepted = options.burn_accepted.clone();
            let mint_race = options.mint_race.filter(|_| !is_source);
            let preflight = mint_race.map(|race| race.preflight.clone());
            let reply_release = mint_race.map(|race| race.reply_release.clone());
            let endpoint_nonce_reads = AtomicUsize::new(0);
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
                            // Independent mock servers let both synchronous responders hold
                            // the final preflight reply before either client claims the journal.
                            if preflight.as_ref().is_some_and(|gate| {
                                let read_number = endpoint_nonce_reads.fetch_add(1, Ordering::Relaxed) + 1;
                                if read_number != 2 {
                                    return false;
                                }
                                assert!(!journal.exists(), "preflight arrived after a claim");
                                !gate.wait_for_peer()
                            }) {
                                return rpc_error("peer did not reach the mint preflight");
                            }
                            if read == fail_nonce_read.load(Ordering::Relaxed) {
                                return rpc_error("temporary nonce read failure");
                            }
                            let status = if invalid_nonce_status.load(Ordering::Relaxed) { 2 } else { u8::from(used) };
                            if status == 1 {
                                positive_nonce_reads.fetch_add(1, Ordering::Relaxed);
                            }
                            json!(format!("0x{status:064x}"))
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
                            if burn_accepted.as_ref().is_some_and(|accepted| !accepted.swap(true, Ordering::Relaxed)) {
                                return ResponseTemplate::new(200)
                                    .set_delay(TIMEOUT * 3)
                                    .set_body_json(json!({"jsonrpc":"2.0", "id":req["id"], "result": BURN}));
                            }
                            json!(BURN)
                        } else {
                            assert_eq!(tx.to(), Some(TRANSMITTER));
                            assert_eq!(tx.input().as_ref(), receiveMessageCall {
                                message: Bytes::copy_from_slice(&message), attestation: Bytes::copy_from_slice(&ATTESTATION),
                            }.abi_encode());
                            // The write intent must already be visible when the RPC receives the send.
                            assert!(fs::read(&journal).unwrap().is_empty());
                            let mint = *tx.tx_hash();
                            if let Some(release) = &reply_release {
                                let release = release.lock().unwrap();
                                *received_mint.lock().unwrap() = Some(mint);
                                // Unlike the crash fixture, this reply stays held through verify.
                                if release.recv_timeout(TIMEOUT * 3).is_err() {
                                    return rpc_error("mint reply hold ended without release");
                                }
                                return ResponseTemplate::new(200).set_body_json(json!({
                                    "jsonrpc": "2.0", "id": req["id"], "result": mint,
                                }));
                            }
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
            invalid_nonce_status,
            fail_estimate,
            received_mint,
        }
    }

    fn command(&self, phase: CliPhase) -> Command {
        self.child_command(Command::new(env::current_exe().unwrap()), phase)
    }

    fn child_command(&self, mut command: Command, phase: CliPhase) -> Command {
        let writes = matches!(phase, BurnOnly | Resume);
        command
            .args([
                "--ignored",
                "--exact",
                "common::restart_process::run_cli_child",
                "--nocapture",
            ])
            .env_clear()
            .env("CCTP_TEST_COMMAND", phase.argument())
            .env("CCTP_TEST_IRIS", self.iris.uri())
            .env("TESTNET_PRIVATE_KEY", if writes { KEY } else { "" })
            .env("EXECUTE_TRANSFER", if writes { "true" } else { "false" })
            .env("SOURCE_CHAIN", "sepolia")
            .env("DESTINATION_CHAIN", "base-sepolia")
            .env("SOURCE_RPC_URL", self.source.uri())
            .env("DESTINATION_RPC_URL", self.dest.uri())
            .current_dir(self.home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn spawn(&self, phase: CliPhase) -> Child {
        self.command(phase).spawn().unwrap()
    }

    fn seed_legacy_mint(&self, nonce: B256) {
        fs::write(
            self.home.path().join("burn.json.mint"),
            serde_json::to_vec(&json!({
                "burn": BURN, "nonce": nonce, "mint": TxHash::repeat_byte(0x99),
            }))
            .unwrap(),
        )
        .unwrap();
    }

    async fn make_origin_unavailable(&self) {
        for (verb, server) in [("POST", &self.source), ("GET", &self.iris)] {
            Mock::given(method(verb))
                .respond_with(ResponseTemplate::new(503))
                .with_priority(1)
                .mount(server)
                .await;
        }
    }

    async fn run(&self, phase: CliPhase, expected: Outcome) {
        expect_exit(self.spawn(phase), expected).await;
    }

    async fn verify(&self, used: bool) {
        self.verify_at(&self.dest, used).await;
    }

    async fn verify_at(&self, destination: &MockServer, used: bool) {
        let reads = self.nonce_reads.load(Ordering::Relaxed);
        let positive_reads = self.positive_nonce_reads.load(Ordering::Relaxed);
        let child = self
            .command(Verify)
            .env("DESTINATION_RPC_URL", destination.uri())
            .spawn()
            .unwrap();
        expect_exit(
            child,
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

    async fn child_waiting_at(
        &self,
        phase: CliPhase,
        milestone: &str,
        reached: impl Fn() -> bool,
    ) -> Child {
        let mut child = self.spawn(phase);
        let done = wait_until(|| child.try_wait().unwrap().is_some() || reached()).await;
        if done && child.try_wait().unwrap().is_none() && reached() {
            return child;
        }
        let _ = child.kill();
        let output = child.wait_with_output().unwrap();
        panic!(
            "{phase:?} did not reach {milestone}: {}",
            output_text(&output)
        );
    }

    async fn interrupt_at(&self, phase: CliPhase, milestone: &str, reached: impl Fn() -> bool) {
        let mut child = self.child_waiting_at(phase, milestone, reached).await;
        child.kill().unwrap();
        child.wait().unwrap();
    }

    async fn interrupt_after_hash_saved(&self) {
        let journal = self.home.path().join("burn.json.mint");
        self.interrupt_at(Resume, "recorded mint hash", || {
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
        self.run(BurnOnly, Outcome::Success).await;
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

async fn collect_child(mut child: Child) -> Output {
    let done = wait_until(|| child.try_wait().unwrap().is_some()).await;
    if !done {
        let _ = child.kill();
    }
    let output = child.wait_with_output().unwrap();
    assert!(done, "child timed out: {}", output_text(&output));
    output
}

async fn expect_exit(child: Child, expected: Outcome) {
    assert_outcome(&collect_child(child).await, expected);
}

fn assert_outcome(output: &Output, expected: Outcome) {
    let text = output_text(output);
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

// Compare persisted files without assuming an evidence filename or serialization format.
fn saved_files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                dirs.push(path);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().into(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    files
}

#[rstest::rstest]
#[case::used(true, Outcome::Success)]
#[case::unused(false, Outcome::NotSettled)]
#[tokio::test]
async fn verify_saved_burn_with_source_and_iris_unavailable(
    #[case] used: bool,
    #[case] expected: Outcome,
) {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.interrupt_after_hash_saved().await;

    // Leave the unavailable endpoints listening so the test can detect any request to them.
    fixture.make_origin_unavailable().await;
    let source_requests = fixture.source.received_requests().await.unwrap().len();
    let iris_requests = fixture.iris.received_requests().await.unwrap().len();
    let checkpoint = saved_files(fixture.home.path());
    fixture.nonce_used.store(used, Ordering::Relaxed);
    let nonce_reads = fixture.nonce_reads.load(Ordering::Relaxed);
    let positive_reads = fixture.positive_nonce_reads.load(Ordering::Relaxed);

    // This child has no signing key; the destination mock validates the exact nonce calldata.
    let output = collect_child(fixture.spawn(Verify)).await;
    let text = output_text(&output);
    fixture.assert_one_send_per_chain().await;
    assert_eq!(
        saved_files(fixture.home.path()),
        checkpoint,
        "verification changed persisted files: {text}"
    );
    assert_eq!(
        (
            fixture.source.received_requests().await.unwrap().len(),
            fixture.iris.received_requests().await.unwrap().len()
        ),
        (source_requests, iris_requests),
        "verification contacted the source RPC or Iris: {text}",
    );
    assert!(
        fixture.nonce_reads.load(Ordering::Relaxed) > nonce_reads,
        "verification did not read the destination nonce: {text}"
    );
    assert_eq!(
        fixture.positive_nonce_reads.load(Ordering::Relaxed) > positive_reads,
        used,
        "unexpected destination evidence: {text}"
    );
    assert_outcome(&output, expected);
}

#[tokio::test]
async fn legacy_checkpoint_can_record_evidence_without_a_signer_or_chain_write() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.seed_legacy_mint(NONCE);
    let initial = saved_files(fixture.home.path());
    fixture.run(Verify, Outcome::EvidenceMissing).await;
    assert_eq!(saved_files(fixture.home.path()), initial);
    let dest_requests = fixture.dest.received_requests().await.unwrap().len();
    fixture.run(RecordEvidence, Outcome::Success).await;
    let mut recorded = saved_files(fixture.home.path());
    assert!(recorded.remove(Path::new("burn.json.receipt")).is_some());
    assert_eq!(recorded, initial);
    assert_eq!(
        fixture.dest.received_requests().await.unwrap().len(),
        dest_requests
    );
    fixture.assert_sends(1, 0).await;

    fixture.make_origin_unavailable().await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    let child = fixture
        .command(Verify)
        .env_remove("SOURCE_RPC_URL")
        .env_remove("SOURCE_CHAIN")
        .env_remove("DESTINATION_CHAIN")
        .spawn()
        .unwrap();
    expect_exit(child, Outcome::Success).await;
    assert_eq!(fixture.positive_nonce_reads.load(Ordering::Relaxed), 1);
    fixture.assert_sends(1, 0).await;
}

#[tokio::test]
async fn legacy_mint_nonce_conflict_prevents_saving_receipt_evidence() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.seed_legacy_mint(B256::repeat_byte(0x88));
    let before = saved_files(fixture.home.path());
    // Even a positive read for the freshly selected nonce must not supersede the old attempt.
    fixture.nonce_used.store(true, Ordering::Relaxed);
    fixture.run(RecordEvidence, Outcome::EvidenceMismatch).await;
    fixture.run(Resume, Outcome::EvidenceMismatch).await;
    fixture.run(Verify, Outcome::EvidenceMissing).await;
    assert_eq!(saved_files(fixture.home.path()), before);
    fixture.assert_sends(1, 0).await;
}

#[cfg(unix)]
#[rstest::rstest]
#[case::open_error(false)]
#[case::read_error(true)]
#[tokio::test]
async fn unreadable_mint_journal_blocks_resume_but_not_verification(#[case] directory: bool) {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.run(RecordEvidence, Outcome::Success).await;
    let files = saved_files(fixture.home.path());
    let journal = fixture.home.path().join("burn.json.mint");
    let target = Path::new("burn.json.mint");
    if directory {
        // On Unix the directory opens for reading, but reading its bytes fails.
        fs::create_dir(&journal).unwrap();
    } else {
        // A self-referential symlink forces a real open error even as root.
        std::os::unix::fs::symlink(target, &journal).unwrap();
    }
    fixture.nonce_used.store(true, Ordering::Relaxed);

    fixture
        .run(RecordEvidence, Outcome::JournalUnavailable)
        .await;
    fixture.run(Resume, Outcome::JournalUnavailable).await;
    assert_eq!(fixture.nonce_reads.load(Ordering::Relaxed), 0);
    fixture.make_origin_unavailable().await;
    fixture.verify(true).await;
    fixture.assert_sends(1, 0).await;
    if directory {
        assert!(fs::read_dir(&journal).unwrap().next().is_none());
    } else {
        assert_eq!(fs::read_link(&journal).unwrap(), target);
    }
    for (path, original) in files {
        assert_eq!(fs::read(fixture.home.path().join(path)).unwrap(), original);
    }
}

#[rstest::rstest]
#[case::torn("torn", Outcome::EvidenceInvalid)]
#[case::bad_checksum("checksum", Outcome::EvidenceInvalid)]
#[case::placeholder_nonce("placeholder", Outcome::EvidenceInvalid)]
#[case::wrong_burn("burn", Outcome::EvidenceMismatch)]
#[case::wrong_route("route", Outcome::EvidenceMismatch)]
#[tokio::test]
async fn verify_rejects_invalid_saved_evidence_without_rpc(
    #[case] corruption: &str,
    #[case] expected: Outcome,
) {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.run(RecordEvidence, Outcome::Success).await;
    let path = fixture.home.path().join("burn.json.receipt");
    if corruption == "torn" {
        fs::write(&path, b"{\"burn\":").unwrap();
    } else {
        let mut evidence: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        match corruption {
            "burn" => evidence["burn"]["burn"] = json!(TxHash::repeat_byte(0x99)),
            "checksum" => evidence["message_hash"] = json!(B256::ZERO),
            "placeholder" | "route" => {
                let mut message = hex::decode(evidence["message"].as_str().unwrap()).unwrap();
                if corruption == "placeholder" {
                    message[12..44].fill(0);
                } else {
                    message[8..12].copy_from_slice(&11_u32.to_be_bytes()); // Linea, not Base
                }
                evidence["message_hash"] = json!(keccak256(&message));
                evidence["message"] = json!(hex::encode_prefixed(message));
            }
            _ => unreachable!("unknown evidence test case"),
        }
        fs::write(&path, serde_json::to_vec(&evidence).unwrap()).unwrap();
    }
    fixture.make_origin_unavailable().await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    let checkpoint = saved_files(fixture.home.path());
    let dest_requests = fixture.dest.received_requests().await.unwrap().len();
    fixture.run(Verify, expected).await;
    assert_eq!(
        fixture.dest.received_requests().await.unwrap().len(),
        dest_requests
    );
    assert_eq!(saved_files(fixture.home.path()), checkpoint);
    fixture.assert_sends(1, 0).await;
}

#[rstest::rstest]
#[case::destination_read_error(false)]
#[case::invalid_nonce_status(true)]
#[tokio::test]
async fn verify_fails_closed_when_destination_status_is_unavailable(#[case] invalid_status: bool) {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.run(RecordEvidence, Outcome::Success).await;
    fixture.make_origin_unavailable().await;
    if invalid_status {
        fixture.invalid_nonce_status.store(true, Ordering::Relaxed);
    } else {
        fixture.fail_nonce_read.store(1, Ordering::Relaxed);
    }
    let checkpoint = saved_files(fixture.home.path());
    fixture.run(Verify, Outcome::ContractFailed).await;
    assert_eq!(fixture.nonce_reads.load(Ordering::Relaxed), 1);
    assert_eq!(saved_files(fixture.home.path()), checkpoint);
    fixture.assert_sends(1, 0).await;
}

#[tokio::test]
async fn verify_rejects_the_wrong_destination_network_before_reading_the_nonce() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.run(RecordEvidence, Outcome::Success).await;
    fixture.make_origin_unavailable().await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(|request: &Request| {
            let req: Value = request.body_json().unwrap();
            assert_eq!(req["method"], "eth_chainId");
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0", "id": req["id"], "result": "0xaa36a7", // Sepolia
            }))
        })
        .with_priority(1)
        .mount(&fixture.dest)
        .await;
    let checkpoint = saved_files(fixture.home.path());
    let before = fixture.dest.received_requests().await.unwrap().len();
    fixture.run(Verify, Outcome::WrongDestinationNetwork).await;
    let requests = fixture.dest.received_requests().await.unwrap();
    let methods: Vec<_> = requests[before..]
        .iter()
        .map(|request| request.body_json::<Value>().unwrap()["method"].clone())
        .collect();
    assert_eq!(methods, [json!("eth_chainId")]);
    assert_eq!(saved_files(fixture.home.path()), checkpoint);
    fixture.assert_sends(1, 0).await;
}

#[tokio::test]
async fn a_later_unused_nonce_is_unconfirmed_and_does_not_authorize_another_mint() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.interrupt_after_hash_saved().await;
    let saved = saved_files(fixture.home.path());
    let source_requests = fixture.source.received_requests().await.unwrap().len();
    let iris_requests = fixture.iris.received_requests().await.unwrap().len();

    fixture.nonce_used.store(true, Ordering::Relaxed);
    fixture.verify(true).await;
    assert_eq!(saved_files(fixture.home.path()), saved);
    fixture.nonce_used.store(false, Ordering::Relaxed);
    fixture.verify(false).await;
    assert_eq!(saved_files(fixture.home.path()), saved);
    assert_eq!(
        (
            fixture.source.received_requests().await.unwrap().len(),
            fixture.iris.received_requests().await.unwrap().len(),
        ),
        (source_requests, iris_requests)
    );
    fixture.assert_one_send_per_chain().await;

    // An unused read does not clear the earlier broadcast attempt.
    let reads_before_resume = fixture.nonce_reads.load(Ordering::Relaxed);
    fixture.run(Resume, Outcome::Pending).await;
    assert_eq!(
        fixture.nonce_reads.load(Ordering::Relaxed),
        reads_before_resume + 1
    );
    assert_eq!(saved_files(fixture.home.path()), saved);
    fixture.assert_one_send_per_chain().await;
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
        fixture.run(Resume, expected).await;
        assert_eq!(rpc_count(&fixture.dest, is_receipt).await, before + 1);
    }
    fixture.receipt_status.store(INCLUDED, Ordering::Relaxed);
    let reads_before = fixture.nonce_reads.load(Ordering::Relaxed);
    // A successful receipt is not settlement: the process must still be polling the unused nonce.
    let waiting = fixture
        .child_waiting_at(Resume, "nonce polling after a successful receipt", || {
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
    fixture.run(Resume, Outcome::Success).await;
    fixture.verify(true).await;
    fixture.assert_one_send_per_chain().await;
}

#[cfg(unix)]
#[tokio::test]
async fn resume_cannot_start_a_mint_if_receipt_publication_fails() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    let initial = saved_files(fixture.home.path());
    let evidence = fixture.home.path().join("burn.json.receipt");
    let missing = Path::new("missing-evidence");
    // Reading follows the link and finds no evidence. Atomic publication must not replace it.
    std::os::unix::fs::symlink(missing, &evidence).unwrap();
    let before = fixture.dest.received_requests().await.unwrap().len();

    let output = collect_child(fixture.spawn(Resume)).await;
    let requests = fixture.dest.received_requests().await.unwrap();
    let methods: Vec<_> = requests[before..]
        .iter()
        .map(|request| request.body_json::<Value>().unwrap()["method"].clone())
        .collect();
    // The chain-ID preflight is permitted; no nonce read, estimation, or send is.
    assert_eq!(methods, [json!("eth_chainId")]);
    assert_eq!(fixture.iris.received_requests().await.unwrap().len(), 1);
    fixture.assert_sends(1, 0).await;
    assert_eq!(fs::read_link(&evidence).unwrap(), missing);
    fs::remove_file(&evidence).unwrap();
    assert_eq!(saved_files(fixture.home.path()), initial);
    assert_outcome(&output, Outcome::EvidenceWriteFailed);

    // With the obstacle removed, a fresh process can resume the same burn normally.
    fixture.interrupt_after_hash_saved().await;
    fixture.assert_one_send_per_chain().await;
    fixture.make_origin_unavailable().await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    fixture.verify(true).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires strace and ptrace access for real directory fsync fault injection"]
async fn resume_requires_directory_sync_even_if_receipt_is_already_visible() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    let traces = tempfile::tempdir().unwrap();
    let trace_path = traces.path().join("fsync.log");
    let directory = fixture.home.path().canonicalize().unwrap();
    let checkpoint = directory.join("burn.json");
    let evidence = directory.join("burn.json.receipt");
    let journal = directory.join("burn.json.mint");
    let original_checkpoint = fs::read(&checkpoint).unwrap();
    let mut original_evidence = None;

    // First resume syncs the staged file before the directory. The next finds the published
    // record already visible and must still sync its directory before trusting it for resume.
    for occurrence in [2, 1] {
        let before = fixture.dest.received_requests().await.unwrap().len();
        let mut strace = Command::new("strace");
        strace
            .args(["-f", "-y", "-e", "trace=fsync", "-e"])
            .arg(format!("inject=fsync:error=EIO:when={occurrence}"))
            .arg("-o")
            .arg(&trace_path)
            .arg("--")
            .arg(env::current_exe().unwrap());
        let child = fixture.child_command(strace, Resume).spawn().unwrap();
        expect_exit(child, Outcome::EvidenceWriteFailed).await;

        // Check the injected failure hit the directory descriptor, not the staged file.
        let trace = fs::read_to_string(&trace_path).unwrap();
        let faulted_paths: Vec<_> = trace
            .lines()
            .filter(|line| line.split_ascii_whitespace().last() == Some("(INJECTED)"))
            .map(|line| {
                let (_, fd) = line.split_once("fsync(").unwrap();
                let (_, path) = fd.split_once('<').unwrap();
                Path::new(path.split_once('>').unwrap().0)
            })
            .collect();
        assert_eq!(faulted_paths, [directory.as_path()], "{trace}");
        let requests = fixture.dest.received_requests().await.unwrap();
        let methods: Vec<_> = requests[before..]
            .iter()
            .map(|request| request.body_json::<Value>().unwrap()["method"].clone())
            .collect();
        assert_eq!(methods, [json!("eth_chainId")]);
        fixture.assert_sends(1, 0).await;
        assert!(!journal.exists());
        assert_eq!(fs::read(&checkpoint).unwrap(), original_checkpoint);
        let published = fs::read(&evidence).unwrap();
        if let Some(original) = &original_evidence {
            assert_eq!(&published, original);
        } else {
            original_evidence = Some(published);
        }
    }

    fixture.verify(false).await;
    assert!(!journal.exists());
    fixture.interrupt_after_hash_saved().await;
    fixture.assert_one_send_per_chain().await;
    assert_eq!(fs::read(evidence).unwrap(), original_evidence.unwrap());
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
            Resume,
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
        fixture.run(Resume, Outcome::SubmissionUnknown).await;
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
    fixture.run(Resume, Outcome::Success).await;
    assert!(fixture.positive_nonce_reads.load(Ordering::Relaxed) > 0);
    fixture.verify(true).await;
    fixture.assert_one_send_per_chain().await;
}

#[tokio::test]
async fn relayer_winning_during_preparation_does_not_arm_or_send() {
    let fixture = Fixture::new(MintReply::RelayerWinsDuringEstimate).await;
    fixture.burn_once().await;
    fixture.run(Resume, Outcome::Success).await;
    assert!(fixture.positive_nonce_reads.load(Ordering::Relaxed) > 0);
    assert!(!fixture.home.path().join("burn.json.mint").exists());
    fixture.assert_sends(1, 0).await;
}

#[rstest::rstest]
#[case::mint_journal("burn.json.mint", Outcome::JournalExists)]
#[case::receipt_evidence("burn.json.receipt", Outcome::EvidenceExists)]
#[tokio::test]
async fn orphaned_sidecar_blocks_a_new_burn(#[case] name: &str, #[case] expected: Outcome) {
    let fixture = Fixture::new(MintReply::Hash).await;
    let sidecar = fixture.home.path().join(name);
    fs::write(&sidecar, b"old data").unwrap();
    fixture.run(BurnOnly, expected).await;
    assert_eq!(fs::read(sidecar).unwrap(), b"old data");
    assert!(!fixture.home.path().join("burn.json").exists());
    fixture.assert_sends(0, 0).await;
}

#[tokio::test]
async fn verify_unused_nonce_does_not_prepare_or_submit() {
    let fixture = Fixture::new(MintReply::Hash).await;
    fixture.burn_once().await;
    fixture.run(RecordEvidence, Outcome::Success).await;
    fixture.verify(false).await;
    assert!(!fixture.home.path().join("burn.json.mint").exists());
    assert_eq!(
        rpc_count(&fixture.dest, |method| method == "eth_estimateGas").await,
        0
    );
    fixture.assert_sends(1, 0).await;
}

#[tokio::test]
async fn restart_does_not_reburn_when_process_dies_before_the_source_reply() {
    let burn_accepted = Arc::new(AtomicBool::new(false));
    let fixture = Fixture::with_options(
        MintReply::Hash,
        FixtureOptions {
            burn_accepted: Some(burn_accepted.clone()),
            ..FixtureOptions::default()
        },
    )
    .await;
    fixture
        .interrupt_at(BurnOnly, "validated source burn at the RPC", || {
            burn_accepted.load(Ordering::Relaxed)
        })
        .await;
    let reserved = saved_files(fixture.home.path());
    assert_eq!(
        reserved,
        BTreeMap::from([(PathBuf::from("burn.json"), vec![])])
    );
    fixture.assert_sends(1, 0).await;

    let retry = collect_child(fixture.spawn(BurnOnly)).await;
    fixture.assert_sends(1, 0).await;
    assert_eq!(saved_files(fixture.home.path()), reserved);
    assert_outcome(&retry, Outcome::CheckpointExistsOrUnavailable);
    fixture.run(Resume, Outcome::CheckpointUnreadable).await;
    assert_eq!(saved_files(fixture.home.path()), reserved);
    fixture.assert_sends(1, 0).await;
    assert!(fixture.iris.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn live_resumes_race_for_one_mint_and_verify_while_the_reply_is_pending() {
    struct Contender(Option<Child>);

    impl Contender {
        fn has_exited(&mut self) -> bool {
            self.0.as_mut().unwrap().try_wait().unwrap().is_some()
        }

        fn stop(&mut self) {
            let _ = self.0.as_mut().unwrap().kill();
        }

        fn output(mut self) -> Output {
            self.0.take().unwrap().wait_with_output().unwrap()
        }
    }

    impl Drop for Contender {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    let (release, reply_release) = mpsc::channel();
    let race = MintRace {
        competitor: MockServer::start().await,
        preflight: Arc::default(),
        reply_release: Arc::new(Mutex::new(reply_release)),
    };
    let fixture = Fixture::with_options(
        MintReply::Hash,
        FixtureOptions {
            mint_race: Some(&race),
            ..FixtureOptions::default()
        },
    )
    .await;
    // On unwind, disconnect the reply gate before tearing down either mock server.
    let release_reply = release;
    fixture.burn_once().await;
    let mint_sends = || async {
        rpc_count(&fixture.dest, is_rpc_send).await + rpc_count(&race.competitor, is_rpc_send).await
    };
    let mut first = Contender(Some(fixture.spawn(Resume)));
    let mut second = Contender(Some(
        fixture
            .command(Resume)
            .env("DESTINATION_RPC_URL", race.competitor.uri())
            .spawn()
            .unwrap(),
    ));

    let _ = wait_until(|| first.has_exited() || second.has_exited()).await;
    let (mut winner, loser, verify_rpc) = match (first.has_exited(), second.has_exited()) {
        (false, true) => (first, second, &race.competitor),
        (true, false) => (second, first, &fixture.dest),
        _ => {
            first.stop();
            second.stop();
            drop(release_reply);
            let first = first.output();
            let second = second.output();
            assert_eq!(
                mint_sends().await,
                1,
                "destination broadcasts during the race"
            );
            panic!(
                "expected one claim loser and one pending mint: first:\n{}\nsecond:\n{}",
                output_text(&first),
                output_text(&second),
            );
        }
    };
    assert!(wait_until(|| fixture.received_mint.lock().unwrap().is_some()).await);
    assert_eq!(fixture.nonce_reads.load(Ordering::Relaxed), 4);
    assert_eq!(*race.preflight.arrived.lock().unwrap(), 2);
    assert_outcome(&loser.output(), Outcome::SubmissionUnknown);
    assert!(!winner.has_exited());
    let pending = saved_files(fixture.home.path());
    assert_eq!(
        pending.get(Path::new("burn.json.mint")).map(Vec::as_slice),
        Some(&[][..])
    );

    fixture.make_origin_unavailable().await;
    let source_requests = fixture.source.received_requests().await.unwrap().len();
    let iris_requests = fixture.iris.received_requests().await.unwrap().len();
    // The winning endpoint is blocked holding the mint reply; the other endpoint shares
    // the same nonce state and can answer verification without unblocking the send.
    fixture.verify_at(verify_rpc, false).await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    fixture.verify_at(verify_rpc, true).await;
    assert!(!winner.has_exited());
    assert!(matches!(
        race.reply_release.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ));
    drop(winner);
    release_reply.send(()).unwrap();

    assert_eq!(saved_files(fixture.home.path()), pending);
    assert_eq!(
        fixture.source.received_requests().await.unwrap().len(),
        source_requests
    );
    assert_eq!(
        fixture.iris.received_requests().await.unwrap().len(),
        iris_requests
    );
    assert_eq!(rpc_count(&fixture.source, is_rpc_send).await, 1);
    assert_eq!(mint_sends().await, 1);
}

#[tokio::test]
async fn restart_does_not_resend_when_process_dies_before_the_mint_reply() {
    let fixture = Fixture::new(MintReply::DelayedHash).await;
    fixture.burn_once().await;
    fixture
        .interrupt_at(Resume, "validated mint request at the RPC", || {
            fixture.received_mint.lock().unwrap().is_some()
        })
        .await;
    assert!(fs::read(fixture.home.path().join("burn.json.mint"))
        .unwrap()
        .is_empty());

    fixture.run(Resume, Outcome::SubmissionUnknown).await;
    fixture.make_origin_unavailable().await;
    fixture.verify(false).await;
    fixture.nonce_used.store(true, Ordering::Relaxed);
    fixture.verify(true).await;
    fixture.assert_one_send_per_chain().await;
}
