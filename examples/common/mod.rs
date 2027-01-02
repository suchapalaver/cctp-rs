// SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
// SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
//
// SPDX-License-Identifier: Apache-2.0
//! Shared preflight and receipt observation for the two opt-in testnet examples.

mod checkpoint;
pub mod funded_v2;
mod mint_attempt;
mod restart;
mod restart_policy;
#[cfg(test)]
mod restart_process;

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, Write},
    path::Path,
    process::ExitCode,
    time::Duration,
};

use alloy_chains::NamedChain;
use alloy_eips::eip2718::Encodable2718;
use alloy_network::EthereumWallet;
use alloy_primitives::{Address, TxHash, U256};
use alloy_provider::{
    fillers::{FillProvider, TxFiller},
    PendingTransactionBuilder, Provider, ProviderBuilder,
};
use alloy_rpc_types::{TransactionReceipt, TransactionRequest};
use alloy_signer_local::PrivateKeySigner;
use cctp_rs::{
    AttestationBytes, CctpError, CctpV2, CctpV2Bridge, Erc20Contract, FinalityThreshold,
    MintResult, PollingConfig, ReceiptPolling, TransferMode,
};
use funded_v2::{
    format_eth_balance, format_usdc_balance, redacted_rpc_url, tx_url, FundedV2Error,
    FundedV2Route, DEFAULT_TRANSFER_AMOUNT, MIN_NATIVE_BALANCE_WEI,
};
use restart::Phase;
use serde::Serialize;
use url::Url;

const FAST_FEE_BUFFER_PERCENT: u32 = 20;
// Five minutes of scheduled sleeps plus one minute for all destination reads.
const RECEIPT_TIMEOUT: Duration = Duration::from_secs(360);

pub(crate) enum IrisEndpoint {
    Sandbox,
    #[cfg(test)]
    Loopback(Url),
}

impl IrisEndpoint {
    fn override_url(&self) -> Option<Url> {
        match self {
            Self::Sandbox => None,
            #[cfg(test)]
            Self::Loopback(url) => Some(url.clone()),
        }
    }

    fn check(&self, url: &Url) -> Result<(), FundedV2Error> {
        let allowed = match self {
            Self::Sandbox => url.host_str() == Some("iris-api-sandbox.circle.com"),
            #[cfg(test)]
            Self::Loopback(expected) => url == expected,
        };
        if !allowed {
            return Err(FundedV2Error::UnexpectedIrisHost);
        }
        Ok(())
    }
}

pub async fn run(finality: FinalityThreshold) -> ExitCode {
    dotenvy::dotenv().ok();
    report_result(validate(finality, env::args_os().skip(1), &IrisEndpoint::Sandbox).await)
}

fn report_result(result: Result<(), FundedV2Error>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Provider errors may contain credential-bearing URLs or raw RPC payloads.
            match error {
                FundedV2Error::Cctp(CctpError::Rpc(_)) => eprintln!("RPC request failed"),
                FundedV2Error::Cctp(CctpError::Contract(_)) => eprintln!("Contract call failed"),
                FundedV2Error::Cctp(CctpError::Network(error)) => match error.status() {
                    Some(status) => eprintln!("Iris request failed with HTTP {status}"),
                    None => eprintln!("Could not reach Iris"),
                },
                other => eprintln!("{other}"),
            }
            ExitCode::FAILURE
        }
    }
}

async fn validate(
    finality: FinalityThreshold,
    args: impl Iterator<Item = OsString>,
    iris: &IrisEndpoint,
) -> Result<(), FundedV2Error> {
    let phase = Phase::parse(args)?;
    let authorized = env::var("EXECUTE_TRANSFER").as_deref() == Ok("true");
    if matches!(phase, Phase::BurnOnly(_) | Phase::Resume(_)) && !authorized {
        return Err(FundedV2Error::PhaseNotAuthorized);
    }
    let polling = match finality {
        FinalityThreshold::Standard => PollingConfig::default(),
        FinalityThreshold::Fast => PollingConfig::fast_transfer(),
    };
    match &phase {
        Phase::Verify(path) => return restart::verify(path).await,
        Phase::RecordEvidence(path) => return restart::record_evidence(path, polling, iris).await,
        Phase::Full | Phase::BurnOnly(_) | Phase::Resume(_) => (),
    }
    let route = FundedV2Route::from_env()?;
    let source_chain = route.source_chain();
    let destination_chain = route.destination_chain();
    if finality == FinalityThreshold::Fast && !source_chain.supports_fast_transfer()? {
        return Err(CctpError::FastTransferUnsupported { source_chain }.into());
    }
    println!("{finality} from {source_chain} to {destination_chain}");
    if let Phase::Resume(path) = &phase {
        return restart::recover(&route, path, polling, iris).await;
    }

    let signer = read_signer()?;
    let owner = signer.address();
    let [source, destination] = connect_route(&route, owner, EthereumWallet::from(signer)).await?;

    let amount = U256::from(DEFAULT_TRANSFER_AMOUNT);
    println!("Checking testnet gas and USDC balances");
    let ((source_gas, source_usdc), (destination_gas, _)) = tokio::try_join!(
        balances(&source, source_chain, route.source_usdc_address, owner),
        balances(
            &destination,
            destination_chain,
            route.destination_usdc_address,
            owner
        ),
    )?;
    let min_gas = U256::from(MIN_NATIVE_BALANCE_WEI);
    if source_gas < min_gas || destination_gas < min_gas || source_usdc < amount {
        return Err(FundedV2Error::InsufficientFunds);
    }

    if !authorized {
        println!("Dry run complete. Set EXECUTE_TRANSFER=true to burn 1 testnet USDC.");
        return Ok(());
    }

    let bridge_for = |mode| {
        CctpV2Bridge::from_route(route.route)
            .source_provider(source.clone())
            .destination_provider(destination.clone())
            .recipient(owner)
            .transfer_mode(mode)
            .maybe_api_url_override(iris.override_url())
            .build()
    };
    let standard = bridge_for(TransferMode::Standard);
    iris.check(&standard.api_url())?;
    println!(
        "Domains: {} to {}",
        source_chain.cctp_v2_domain_id()?.as_u32(),
        standard.destination_domain_id()?.as_u32()
    );
    println!(
        "TokenMessenger: {}",
        standard.token_messenger_v2_contract()?
    );
    println!(
        "MessageTransmitter: {}",
        standard.message_transmitter_v2_contract()?
    );
    if finality == FinalityThreshold::Fast {
        println!("Checking the Iris Fast Transfer allowance");
        let allowance = standard.get_fast_transfer_allowance().await?;
        if !allowance.is_sufficient_for(amount) {
            return Err(FundedV2Error::InsufficientFastAllowance {
                available: allowance.allowance,
                required: amount,
            });
        }
    }
    // Reserve the checkpoint before any approval or burn; refuse to overwrite it.
    let checkpoint = if let Phase::BurnOnly(path) = phase {
        Some(checkpoint::reserve(&path)?)
    } else {
        None
    };
    println!("Checking approval for 1 testnet USDC");
    if let Some(tx) = standard
        .ensure_approval(route.source_usdc_address, owner, amount)
        .await?
    {
        println!("Approval submitted: {tx} ({})", tx_url(source_chain, tx));
        confirm_source(&source, tx).await?;
    }

    // Fetch the route quote after any wait for approval.
    let bridge = match finality {
        FinalityThreshold::Standard => standard,
        FinalityThreshold::Fast => {
            println!("Requesting the Fast Transfer fee from Iris");
            let max_fee = standard
                .calculate_fast_transfer_max_fee(amount, FAST_FEE_BUFFER_PERCENT)
                .await?;
            println!("Fast max fee: {max_fee} atomic USDC units");
            bridge_for(TransferMode::Fast { max_fee })
        }
    };

    println!("Submitting burn on {source_chain}");
    let burn = bridge
        .burn(amount, owner, route.source_usdc_address)
        .await?;
    println!("Burn submitted: {burn} ({})", tx_url(source_chain, burn));
    let burn_only = checkpoint.is_some();
    if let Some(file) = checkpoint {
        checkpoint::save(file, &route, owner, burn)?;
    }
    confirm_source(&source, burn).await?;
    if burn_only {
        println!(
            "Burn confirmed and checkpoint saved. Exiting without contacting Iris or minting."
        );
        return Ok(());
    }

    println!("Polling Iris at {}", bridge.create_url(burn)?);
    let (message, attestation) = bridge.get_attestation(burn, polling).await?;
    println!("Checking relay on {destination_chain}");
    relay_and_confirm(&bridge, message, attestation, owner).await?;
    println!(
        "PASSED: {destination_chain} reports receipt of the attested message for burn {burn}."
    );
    Ok(())
}

fn sync_json_record(mut file: &File, record: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut file, record)?;
    file.write_all(b"\n")?;
    file.sync_all()
}

fn record_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn sync_record_dir(path: &Path) -> io::Result<()> {
    // Where directories can be synced, persist the file's directory entry too.
    #[cfg(unix)]
    File::open(record_dir(path))?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn read_signer() -> Result<PrivateKeySigner, FundedV2Error> {
    env::var("TESTNET_PRIVATE_KEY")
        .map_err(|_| FundedV2Error::InvalidSigningKey)?
        .parse()
        .map_err(|_| FundedV2Error::InvalidSigningKey)
}

async fn connect_route(
    route: &FundedV2Route,
    owner: Address,
    wallet: EthereumWallet,
) -> Result<[impl TestnetProvider; 2], FundedV2Error> {
    println!("Sender and recipient: {owner}");
    println!("Source RPC: {}", redacted_rpc_url(&route.source_rpc_url));
    println!(
        "Destination RPC: {}",
        redacted_rpc_url(&route.destination_rpc_url)
    );
    let source = provider(route.source_chain(), &route.source_rpc_url, wallet.clone());
    let destination = provider(
        route.destination_chain(),
        &route.destination_rpc_url,
        wallet,
    );
    tokio::try_join!(
        check_network(&source, route.source_chain()),
        check_network(&destination, route.destination_chain()),
    )?;
    Ok([source, destination])
}

struct PreparedTransaction {
    bytes: Vec<u8>,
    hash: TxHash,
}

trait TestnetProvider: Provider + Clone {
    async fn prepare_signed(
        &self,
        request: TransactionRequest,
    ) -> Result<PreparedTransaction, FundedV2Error>;
}

impl<F: TxFiller, P: Provider + Clone> TestnetProvider for FillProvider<F, P> {
    async fn prepare_signed(
        &self,
        request: TransactionRequest,
    ) -> Result<PreparedTransaction, FundedV2Error> {
        // Run Alloy's normal gas, nonce, chain ID, and wallet fillers without sending.
        let tx = self
            .fill(request)
            .await
            .map_err(|_| FundedV2Error::MintPreparationFailed)?;
        let signed = tx
            .as_envelope()
            .ok_or(FundedV2Error::MintPreparationFailed)?;
        Ok(PreparedTransaction {
            bytes: signed.encoded_2718(),
            hash: *signed.tx_hash(),
        })
    }
}

fn provider(chain: NamedChain, url: &Url, wallet: EthereumWallet) -> impl TestnetProvider {
    // Pin the signing domain even if an endpoint changes after preflight.
    ProviderBuilder::new()
        .disable_recommended_fillers()
        .with_gas_estimation()
        .with_simple_nonce_management()
        .with_chain_id(chain.into())
        .wallet(wallet)
        .connect_http(url.clone())
}

async fn check_network(provider: &impl Provider, chain: NamedChain) -> Result<(), FundedV2Error> {
    let actual = provider
        .get_chain_id()
        .await
        .map_err(|source| FundedV2Error::ChainId { chain, source })?;
    let expected = u64::from(chain);
    if actual != expected {
        return Err(FundedV2Error::WrongNetwork {
            chain,
            expected,
            actual,
        });
    }
    Ok(())
}

async fn balances(
    provider: &impl Provider,
    chain: NamedChain,
    token: Address,
    owner: Address,
) -> Result<(U256, U256), CctpError> {
    let gas = provider.get_balance(owner).await?;
    let usdc = Erc20Contract::new(token, provider)
        .balance_of(owner)
        .await?;
    println!(
        "{chain}: {} native, {} USDC ({token})",
        format_eth_balance(gas),
        format_usdc_balance(usdc)
    );
    Ok((gas, usdc))
}

async fn confirm_source(
    provider: &impl Provider,
    tx_hash: TxHash,
) -> Result<TransactionReceipt, FundedV2Error> {
    let receipt = PendingTransactionBuilder::new(provider.root().clone(), tx_hash)
        .with_timeout(Some(Duration::from_secs(180)))
        .get_receipt()
        .await
        .map_err(|source| FundedV2Error::Receipt { tx_hash, source })?;
    if !receipt.status() {
        return Err(FundedV2Error::Reverted { tx_hash });
    }
    Ok(receipt)
}

async fn relay_and_confirm<P: Provider + Clone>(
    bridge: &CctpV2Bridge<P>,
    message: Vec<u8>,
    attestation: AttestationBytes,
    owner: Address,
) -> Result<(), FundedV2Error> {
    match bridge
        .mint_if_needed(message.clone(), attestation, owner)
        .await?
    {
        MintResult::Minted(tx) => println!(
            "Mint submitted: {tx} ({})",
            tx_url(*bridge.destination_chain(), tx)
        ),
        MintResult::AlreadyRelayed => println!("Destination reports the exact nonce as used"),
    }
    confirm_destination(bridge, &message).await
}

async fn confirm_destination<P: Provider + Clone>(
    bridge: &CctpV2Bridge<P>,
    message: &[u8],
) -> Result<(), FundedV2Error> {
    // A submission hash alone does not establish that the message was received.
    println!("Waiting for the destination to report the exact nonce as used");
    let wait = bridge.wait_for_receive_with_policy(message, ReceiptPolling::Default);
    tokio::time::timeout(RECEIPT_TIMEOUT, wait)
        .await
        .map_err(|_| FundedV2Error::ReceiptDeadline)??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_transport::mock::Asserter;
    use rstest::rstest;
    use tower::Service;

    include!("../../tests/fixtures/attested_v2.rs");

    #[tokio::test]
    #[expect(
        clippy::disallowed_methods,
        reason = "The security contract forbids credentials anywhere in the rendered diagnostic"
    )]
    async fn network_failure_keeps_credentials_out_of_diagnostics() {
        let rpc = Asserter::new();
        rpc.push_failure_msg("provider rejected /v2/secret-token");
        let provider = ProviderBuilder::new().connect_mocked_client(rpc);
        let err = check_network(&provider, NamedChain::Sepolia)
            .await
            .unwrap_err();
        assert!(matches!(err, FundedV2Error::ChainId { .. }));
        assert!(!err.to_string().contains("secret-token"));
    }

    #[tokio::test]
    async fn rejects_a_mainnet_rpc_for_a_testnet_route() {
        let rpc = Asserter::new();
        rpc.push_success(&"0x1");
        let provider = ProviderBuilder::new().connect_mocked_client(rpc);
        assert!(matches!(
            check_network(&provider, NamedChain::Sepolia).await,
            Err(FundedV2Error::WrongNetwork {
                chain: NamedChain::Sepolia,
                actual: 1,
                ..
            })
        ));
    }

    #[rstest]
    #[case::mined("0x1")]
    #[case::reverted("0x0")]
    #[tokio::test]
    async fn source_receipt_must_succeed(#[case] status: &str) {
        let rpc = Asserter::new();
        let tx = TxHash::repeat_byte(0x11);
        let receipt = serde_json::json!({
            "transactionHash": tx, "status": status, "from": Address::ZERO,
            "blockNumber":"0x1", "gasUsed":"0x5208", "cumulativeGasUsed":"0x5208",
            "logs": [], "logsBloom": alloy_primitives::Bloom::ZERO,
        });
        // Alloy checks for an existing receipt before retrieving the confirmed one.
        rpc.push_success(&receipt);
        rpc.push_success(&receipt);
        let provider = ProviderBuilder::new().connect_mocked_client(rpc);
        let result = confirm_source(&provider, tx).await;
        if status == "0x1" {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(FundedV2Error::Reverted {tx_hash}) if tx_hash == tx));
        }
    }

    enum Relay {
        AlreadyReceived,
        Submitted,
        Unconfirmed,
        Stalled,
    }

    #[rstest]
    #[case::submitted_then_received(Relay::Submitted)]
    #[case::prior_relay(Relay::AlreadyReceived)]
    #[case::submitted_but_never_received(Relay::Unconfirmed)]
    #[case::submitted_then_stalled(Relay::Stalled)]
    #[tokio::test(start_paused = true)]
    async fn destination_must_report_receipt(#[case] scenario: Relay) {
        let rpc = Asserter::new();
        let unused = TxHash::ZERO;
        let used = TxHash::from(U256::from(1));
        if matches!(scenario, Relay::AlreadyReceived) {
            rpc.push_success(&used);
        } else {
            rpc.push_success(&unused);
            rpc.push_success(&TxHash::repeat_byte(0x22));
        }
        match scenario {
            Relay::AlreadyReceived | Relay::Stalled => rpc.push_success(&used),
            Relay::Submitted => {
                rpc.push_success(&unused);
                rpc.push_success(&used);
            }
            Relay::Unconfirmed => {
                for _ in 0..60 {
                    rpc.push_success(&unused);
                }
            }
        }
        let mut mock = alloy_transport::mock::MockTransport::new(rpc.clone());
        let stall = matches!(scenario, Relay::Stalled);
        let transport = tower::service_fn(move |req| -> alloy_transport::TransportFut<'static> {
            // Let the preflight and submission finish, then withhold the receipt.
            let withhold = stall && mock.requests().len() == 2;
            let response = mock.call(req);
            if !withhold {
                return response;
            }
            Box::pin(async move {
                response.await?;
                std::future::pending().await
            })
        });
        let provider = ProviderBuilder::new()
            .disable_recommended_fillers()
            .connect_client(alloy_rpc_client::RpcClient::new(transport, true));
        let bridge = CctpV2Bridge::builder()
            .source_chain(NamedChain::Sepolia)
            .destination_chain(NamedChain::LineaSepolia)
            .source_provider(provider.clone())
            .destination_provider(provider)
            .recipient(Address::ZERO)
            .build();

        let start = tokio::time::Instant::now();
        let relay = relay_and_confirm(
            &bridge,
            ATTESTED_MESSAGE.to_vec(),
            vec![0x33; 65],
            Address::ZERO,
        );
        let result = tokio::time::timeout(Duration::from_secs(361), relay)
            .await
            .expect("the example must bound a stalled receipt read");
        match scenario {
            Relay::Stalled => {
                assert!(matches!(result, Err(FundedV2Error::ReceiptDeadline)));
                assert_eq!(start.elapsed(), Duration::from_secs(360));
                let requests = rpc.requests();
                let methods: Vec<_> = requests.iter().map(|req| req.method()).collect();
                assert_eq!(methods, ["eth_call", "eth_sendTransaction", "eth_call"]);
            }
            Relay::Unconfirmed => {
                assert!(matches!(
                    result,
                    Err(FundedV2Error::Cctp(CctpError::ReceiveTimeout))
                ));
                assert_eq!(start.elapsed(), Duration::from_secs(300));
            }
            Relay::AlreadyReceived | Relay::Submitted => result.unwrap(),
        }
        assert!(rpc.read_q().is_empty());
    }
}
