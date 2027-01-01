// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Exercise the real example CLI handler in fresh OS processes with mock HTTP/RPC.
//! The Iris override exists only in test builds; no funded endpoints or keys are used.

use std::{
    env, fs,
    path::PathBuf,
    process::{Child, Command, ExitCode, Output, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use alloy_consensus::{Transaction, TxEnvelope};
use alloy_eips::eip2718::Decodable2718;
use alloy_primitives::{hex, keccak256, Address, Bloom, Bytes, TxHash, B256, U256};
use alloy_signer_local::PrivateKeySigner;
use alloy_sol_types::{sol, SolCall, SolValue};
use cctp_rs::{
    FinalityThreshold, CCTP_V2_MESSAGE_TRANSMITTER_TESTNET as TRANSMITTER,
    CCTP_V2_TOKEN_MESSENGER_TESTNET as MESSENGER, ETHEREUM_SEPOLIA_USDC_ADDRESS,
};
use serde_json::{json, Value};
use wiremock::{
    matchers::{method, path, query_param},
    Mock, MockServer, Request, ResponseTemplate,
};

use super::{run_cli, IrisEndpoint};

include!("../../tests/fixtures/attested_v2.rs");

sol! {
    function depositForBurn(uint256 amount, uint32 destinationDomain, bytes32 mintRecipient,
        address burnToken, bytes32 destinationCaller, uint256 maxFee, uint32 minFinalityThreshold);
    function receiveMessage(bytes message, bytes attestation) returns (bool);
    function usedNonces(bytes32 nonce) returns (uint256);
}

const KEY: &str = "0x0000000000000000000000000000000000000000000000000000000000000001";
const BURN: TxHash = TxHash::repeat_byte(0x33);
const MINT: TxHash = TxHash::repeat_byte(0x44);
const NONCE: B256 = B256::repeat_byte(0x77);
const ATTESTATION: [u8; 65] = [0xa5; 65];
const TIMEOUT: Duration = Duration::from_secs(12);
const PENDING: u8 = 0;
const REVERTED: u8 = 1;
const SETTLED: u8 = 2;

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
    let status = run_cli(
        FinalityThreshold::Standard,
        args.into_iter(),
        IrisEndpoint::Loopback(iris),
    )
    .await;
    std::process::exit(if status == ExitCode::SUCCESS { 0 } else { 1 });
}

#[derive(Clone, Copy)]
enum MintReply {
    Hash,
    AmbiguousError,
    DelayedHash,
}

struct Fixture {
    home: PathBuf,
    source: MockServer,
    dest: MockServer,
    iris: MockServer,
    state: Arc<AtomicU8>,
    mint_received: Arc<AtomicBool>,
}

impl Fixture {
    async fn new(mint_reply: MintReply) -> Self {
        static DIR: AtomicUsize = AtomicUsize::new(0);
        let home = env::temp_dir().join(format!(
            "cctp-restart-{}-{}",
            std::process::id(),
            DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&home).unwrap();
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
        let state = Arc::new(AtomicU8::new(PENDING));
        let mint_received = Arc::new(AtomicBool::new(false));
        let journal = home.join("burn.json.mint");
        for (server, is_source) in [(&source, true), (&dest, false)] {
            let log = log.clone();
            let journal = journal.clone();
            let dest_state = state.clone();
            let mint_received = mint_received.clone();
            Mock::given(method("POST")).and(path("/")).respond_with(move |request: &Request| {
                let req: Value = request.body_json().unwrap();
                let status = dest_state.load(Ordering::Relaxed);
                let params = &req["params"];
                let mut reply = json!({"jsonrpc": "2.0", "id": req["id"]});
                reply["result"] = match req["method"].as_str().unwrap() {
                    "eth_chainId" => json!(if is_source { "0xaa36a7" } else { "0x14a34" }),
                    "eth_getTransactionCount" => json!("0x0"),
                    "eth_getBalance" => json!("0x1000000000000000"),
                    "eth_blockNumber" => json!("0x1"),
                    "eth_estimateGas" => json!("0x100000"),
                    "eth_feeHistory" => json!({"oldestBlock": "0x1", "baseFeePerGas": ["0x10", "0x10"],
                        "gasUsedRatio": [0.5], "reward": [["0x1"]]}),
                    "eth_call" => {
                        let call = &params[0];
                        let input = call.get("input").or_else(|| call.get("data")).unwrap();
                        if call["to"] == json!(TRANSMITTER) {
                            assert!(!is_source);
                            assert_eq!(input, &hex::encode_prefixed(usedNoncesCall { nonce: NONCE }.abi_encode()));
                            json!(format!("0x{:064x}", u8::from(status == SETTLED)))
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
                        assert_eq!(params, &json!([MINT]));
                        match status {
                            PENDING => Value::Null,
                            REVERTED => receipt(MINT, owner, "0x0", vec![]),
                            _ => receipt(MINT, owner, "0x1", vec![]),
                        }
                    }
                    "eth_sendRawTransaction" => {
                        let wire = hex::decode(params[0].as_str().unwrap()).unwrap();
                        let tx = TxEnvelope::decode_2718(&mut wire.as_slice()).unwrap();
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
                            mint_received.store(true, Ordering::Release);
                            match mint_reply {
                                MintReply::Hash => json!(MINT),
                                MintReply::AmbiguousError => return ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0", "id": req["id"],
                                    "error": {"code": -32000, "message": "submission outcome unavailable"}})),
                                MintReply::DelayedHash => return ResponseTemplate::new(200)
                                    .set_delay(TIMEOUT * 3)
                                    .set_body_json(json!({"jsonrpc":"2.0", "id":req["id"], "result": MINT})),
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
            state,
            mint_received,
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
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    async fn run(&self, phase: &str, succeeds: bool, expected: &str) {
        let mut child = self.spawn(phase);
        let done = tokio::time::timeout(TIMEOUT, async {
            while child.try_wait().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        if !done {
            let _ = child.kill();
        }
        let output = child.wait_with_output().unwrap();
        let text = output_text(&output);
        assert!(done, "{phase} timed out: {text}");
        assert_eq!(output.status.success(), succeeds, "{phase}: {text}");
        assert!(text.contains(expected), "{phase}: {text}");
    }

    async fn interrupt_resume_at(&self, milestone: &str, reached: impl Fn() -> bool) {
        let mut child = self.spawn("resume");
        let reached = tokio::time::timeout(TIMEOUT, async {
            loop {
                if child.try_wait().unwrap().is_some() {
                    break false;
                }
                if reached() {
                    break true;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or(false);
        let killed = child.kill();
        let output = child.wait_with_output().unwrap();
        assert!(
            reached,
            "resume did not reach {milestone}: {}",
            output_text(&output)
        );
        killed.unwrap();
    }

    async fn burn_once(&self) {
        self.run("burn-only", true, "Burn confirmed and checkpoint saved")
            .await;
        assert!(self.iris.received_requests().await.unwrap().is_empty());
    }

    async fn assert_one_send_per_chain(&self) {
        for server in [&self.source, &self.dest] {
            let sends = server
                .received_requests()
                .await
                .unwrap()
                .into_iter()
                .filter(|req| {
                    req.body_json::<Value>().is_ok_and(|req| {
                        req["method"]
                            .as_str()
                            .is_some_and(|method| method.starts_with("eth_send"))
                    })
                })
                .count();
            assert_eq!(sends, 1);
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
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
    let journal = fixture.home.join("burn.json.mint");
    fixture
        .interrupt_resume_at("recorded mint hash", || {
            fs::read_to_string(&journal).is_ok_and(|data| {
                serde_json::from_str::<Value>(&data).is_ok_and(|v| v["mint"] == json!(MINT))
            })
        })
        .await;

    fixture
        .run("resume", false, "is pending or not visible")
        .await;
    fixture.state.store(REVERTED, Ordering::Relaxed);
    fixture
        .run("resume", false, "reverted; no automatic resubmission")
        .await;
    fixture.state.store(SETTLED, Ordering::Relaxed);
    fixture.run("resume", true, "AlreadyRelayed").await;
    fixture.run("verify", true, "AlreadyRelayed").await;
    fixture.assert_one_send_per_chain().await;
}

#[tokio::test]
async fn restart_does_not_retry_an_ambiguous_submission() {
    let fixture = Fixture::new(MintReply::AmbiguousError).await;
    fixture.burn_once().await;
    for _ in 0..2 {
        fixture
            .run("resume", false, "mint submission outcome unknown")
            .await;
    }
    fixture.assert_one_send_per_chain().await;
}

#[tokio::test]
async fn restart_does_not_resend_when_process_dies_before_the_mint_reply() {
    let fixture = Fixture::new(MintReply::DelayedHash).await;
    fixture.burn_once().await;
    fixture
        .interrupt_resume_at("validated mint request at the RPC", || {
            fixture.mint_received.load(Ordering::Acquire)
        })
        .await;
    assert!(fs::read(fixture.home.join("burn.json.mint"))
        .unwrap()
        .is_empty());

    fixture
        .run("resume", false, "mint submission outcome unknown")
        .await;
    fixture.state.store(SETTLED, Ordering::Relaxed);
    fixture.run("verify", true, "AlreadyRelayed").await;
    fixture.assert_one_send_per_chain().await;
}
