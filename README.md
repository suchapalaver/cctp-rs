# cctp-rs

[![Crates.io](https://img.shields.io/crates/v/cctp-rs.svg)](https://crates.io/crates/cctp-rs)
[![Documentation](https://docs.rs/cctp-rs/badge.svg)](https://docs.rs/cctp-rs)
[![License](https://img.shields.io/crates/l/cctp-rs.svg)](LICENSE)
[![Build Status](https://img.shields.io/github/actions/workflow/status/suchapalaver/cctp-rs/ci.yml?branch=main)](https://github.com/suchapalaver/cctp-rs/actions)
[![REUSE status](https://api.reuse.software/badge/github.com/suchapalaver/cctp-rs)](https://api.reuse.software/info/github.com/suchapalaver/cctp-rs)

Rust SDK for Circle's Cross-Chain Transfer Protocol (CCTP). Bridge USDC across supported EVM networks and inspect CCTP messages.

> **EURC warning.** Do not use this SDK to approve, burn or transfer EURC. Its USDC messenger is the wrong spender for Circle’s [non-USDC transfer service](https://developers.circle.com/cctp/expanded-assets). [Review existing approvals and affected versions](https://github.com/suchapalaver/cctp-rs/issues/235). See [EURC execution limits](#eurc-execution-limits).

cctp-rs is independently maintained community Rust tooling. It is not official
Circle software, and protocol currency work is tracked publicly in the
[CCTP protocol currency roadmap](https://github.com/suchapalaver/cctp-rs/issues/35).

## Requirements

- Rust 1.94.1 or newer.

## Features

- 🚀 **Type-safe** contract interactions using Alloy
- 🔄 **Bridge SDK** for 21 v2-capable EVM mainnet chains plus 21 USDC
  testnets, with EURC address metadata for Ethereum and Base. The **protocol parser**
  currently implements all 31 domain IDs in Circle's current CCTP
  domain table
- 📦 **Builder pattern** for intuitive API usage
- ⚡ **CCTP v2 support** with earlier source attestation on Fast Transfer routes
- 🤝 **Relayer-aware** APIs for permissionless v2 relay handling
- 🎯 **Programmable hooks** for advanced use cases
- 🔍 **Comprehensive observability** with OpenTelemetry integration
- 🤖 **Agent/tooling-friendly message inspection** with serializable v2 parsers

## Supported Chains

cctp-rs has two layers with different coverage. Read both before
choosing an integration path.

- **Bridge SDK** — Use `CctpV2Bridge` for new burns and relays.
  Use `Cctp` only for [existing V1 transfers](#cctp-v1-legacy).
  The V2 chains listed below are
  the chains where `NamedChain::supports_cctp_v2()` returns `true`.
- **Protocol parser** — `ParsedV2Message`, `ParsedV2MessageSummary`,
  and the `DomainId` enum recognize all 31 domain IDs in Circle's
  current CCTP domain table, including non-EVM domains.
  Parsing a domain is independent of whether the bridge SDK can route
  to or from it. Non-EVM body address words are preserved as raw
  `bytes32` values; EVM address projections are exposed only when the
  source or destination domain uses the EVM padding convention.

### Bridge SDK — supported chains

Chains returning `true` from `NamedChain::supports_cctp_v2()`:

#### Mainnet

- Ethereum, Arbitrum, Base, Optimism, Avalanche, Polygon, Unichain
- Linea, Sonic, Sei, HyperEVM, World Chain, Monad, XDC, Ink, Plume, Arc,
  Injective EVM, Pharos, Cronos, Plasma (v2-only chains)

#### Testnet

- Sepolia, Arbitrum Sepolia, Base Sepolia, Optimism Sepolia
- Avalanche Fuji, Polygon Amoy, Unichain Sepolia, Linea Sepolia
- Sonic Testnet, Sei Testnet, HyperEVM Testnet
- World Chain Sepolia, Monad Testnet, XDC Apothem, Ink Sepolia, Plume Testnet
- Arc Testnet, Injective Testnet, Pharos Testnet, Cronos Testnet, Plasma Testnet

### Bridge SDK — supported assets

- **USDC** — asset-aware helpers resolve Circle-published EVM token
  addresses for every bridge-supported v2 chain listed above.
- **EURC** — address metadata for Ethereum, Base and their Sepolia networks.
  A successful route lookup only confirms the SDK has metadata. See
  [EURC execution limits](#eurc-execution-limits).
- **USYC** — represented explicitly as `CctpTransferAsset::Usyc`, but
  rejected by `CctpV2Bridge` today because Circle documents USYC only for
  Ethereum and BNB Smart Chain, while this bridge SDK does not currently
  route BNB Smart Chain.

Prefer `burn_asset`, `approve_asset`, `ensure_asset_approval`, and
`transfer_asset` for USDC so the SDK can validate the route and resolve
token addresses. The raw `burn`, `approve`, `ensure_approval`, and
`transfer` methods still accept explicit ERC-20 addresses for advanced
contract workflows.

### CCTP domain route-support matrix

Every row below is a Standard Transfer source and destination in Circle's
current table. Fast is a source capability; Forwarding is a destination
capability. `CctpV2::supports_fast_transfer()` and
`supports_forwarding_service()` expose those directional capabilities for
bridge-enabled chains. `ForwardingServiceRoute` turns the destination
capability into a validated route and canonical hook instead of leaving it as
an unchecked boolean. Official testnets inherit their mainnet row except where
Circle documents an exception.

| Domain | Chain | Alloy `NamedChain` | Fast | Forwarding | Bridge SDK decision |
|---:|---|---|:---:|:---:|---|
| 0 | Ethereum | Yes | Yes | Yes | Enabled |
| 1 | Avalanche | Yes | N/A | Yes | Enabled |
| 2 | OP Mainnet | Yes | Yes | Yes | Enabled |
| 3 | Arbitrum | Yes | Yes | Yes | Enabled |
| 5 | Solana | No EVM variant | Yes | Yes | Parser-only: non-EVM address and transaction model |
| 6 | Base | Yes | Yes | Yes | Enabled |
| 7 | Polygon PoS | Yes | N/A | Yes | Enabled |
| 8 | Sui | No EVM variant | N/A | No | Parser-only: non-EVM address and transaction model |
| 9 | Aptos | No EVM variant | N/A | No | Parser-only: non-EVM address and transaction model |
| 10 | Unichain | Yes | Yes | Yes | Enabled |
| 11 | Linea | Yes | Yes | Yes | Enabled |
| 12 | Codex | Missing | Yes | Yes | Parser-only: blocked by missing `NamedChain` variant |
| 13 | Sonic | Yes | N/A | Yes | Enabled |
| 14 | World Chain | Yes | Yes | Yes | Enabled |
| 15 | Monad | Yes | N/A | Yes | Enabled |
| 16 | Sei | Yes | N/A | Yes | Enabled |
| 17 | BNB Smart Chain | Yes | N/A | No | Parser-only: Circle supports USYC, not USDC |
| 18 | XDC | Yes | N/A | Yes | Enabled |
| 19 | HyperEVM | Yes | N/A | Yes | Enabled |
| 21 | Ink | Yes | Yes | Yes | Enabled |
| 22 | Plume | Yes | Yes | Yes | Enabled |
| 25 | Starknet | No EVM variant | Yes | No | Parser-only: non-EVM address and transaction model |
| 26 | Arc | Yes | N/A | Yes | Enabled |
| 27 | Stellar | No EVM variant | N/A | No | Parser-only: distinct address/precision and inbound forwarding requirements |
| 28 | EDGE | Missing | Yes | Yes | Parser-only: missing `NamedChain`; contracts are also non-unified |
| 29 | Injective | Yes | N/A | No | Enabled |
| 30 | Morph | Missing | Yes | No | Parser-only: blocked by missing `NamedChain` variant |
| 31 | Pharos | Yes | N/A | No | Enabled |
| 32 | Cronos | Yes | N/A | Yes | Enabled |
| 33 | Plasma | Yes | N/A | Yes | Enabled |
| 37 | X Layer | Missing | Yes | Yes | Parser-only: blocked by missing `NamedChain` variant |

Parser-only domains remain available through `DomainId` and
`ParsedV2MessageSummary` for indexing, analytics, and wallet inspection. The
bridge builder rejects them. To change a decision, follow
[AGENTS.md → Adding chain support](AGENTS.md#adding-chain-support).

### Protocol currency roadmap

Circle's current
[supported blockchains and domains](https://developers.circle.com/crosschain-transfers/supported-blockchains)
docs list 31 current CCTP domain IDs through X Layer (37), plus the
V1 legacy-only Noble (4) domain. The parser table tracks
the current 31-domain CCTP table; bridge routing remains a separate,
validated support boundary.

The [public roadmap](https://github.com/suchapalaver/cctp-rs/issues/35)
links the decisions behind the route matrix and tracks protocol changes.
The bridge supports EVM forwarding. Stellar remains parser-only because its
inbound `CctpForwarder` flow needs a different recipient and caller encoding.
Use `get_fast_transfer_allowance()` for USDC. Non-USDC Iris fee and
allowance endpoints remain tracked in
[#53](https://github.com/suchapalaver/cctp-rs/issues/53).

Maintainers can run the drift check locally with:

```bash
python3 scripts/check_cctp_protocol_drift.py
```

The scheduled/manual `CCTP Protocol Drift` workflow runs the same command
against Circle's published Markdown docs and compares the domain table, V1
legacy-only table, token availability, transfer and forwarding capabilities,
upfront fees, non-USDC deployments, CCTP v2 contracts, and USDC/EURC identifiers
with the checked-in authority snapshot. A deployment flag alone does not
establish SDK support for a token or route. Normal Rust CI independently checks
the Lean executable tables and production SDK APIs against that offline snapshot.

A failed scheduled check opens one GitHub issue. A changed failure adds a
comment with the new run link. Identical failures stay quiet, and the next
successful scheduled check closes the issue. Manual runs leave issues alone.
Review any differences before refreshing the snapshot and track SDK changes
separately before advertising new protocol support.

### EURC execution limits

[Circle's EURC guide](https://developers.circle.com/cctp/expanded-assets/quickstarts/transfer-eurc-base-to-arc)
requires approval of the source token's `TokenManager` and execution through
`CrossChainTokenService`. This SDK uses `TokenMessengerV2` for USDC. Do not
pass an EURC address to the raw wrappers or use a USDC allowance check to
decide whether EURC can be transferred. An approval transaction may succeed
even if the subsequent transfer cannot. Versions 7.2.0 through 9.1.0
can submit requests to the USDC messenger even through asset-aware helpers.

In [9.1.1](https://crates.io/crates/cctp-rs/9.1.1), `CctpV2Bridge` rejects
EURC before RPC in its allowance, approval, burn and transfer helpers.
This includes raw addresses recognized as EURC on the source chain.
The list is static. Unknown addresses
and direct contract calls remain the caller's responsibility. Existing EURC
address lookups still work. Use a trusted wallet to inspect or revoke existing
EURC allowances. The bridge also blocks zero-value EURC approvals.

The USDC fee and Fast Transfer allowance helpers do not implement the
non-USDC quote and allowance APIs. Supplying a custom `maxFee` cannot change
the spender, entry contract or fee currency. Track integration in
[#219](https://github.com/suchapalaver/cctp-rs/issues/219).

### CCTP v1 (Legacy)

[Circle disabled V1 `depositForBurn`](https://developers.circle.com/cctp/migration-from-v1-to-v2)
on December 1, 2026, except on Noble, which is outside this EVM SDK.
**Use `CctpV2Route` and `CctpV2Bridge` for new transfers.** Do not approve
a V1 messenger or submit a V1 burn. The deprecated V1 builders still encode
calldata for compatibility. They do not check on-chain availability.

`CctpV1::is_supported()` now returns `false` for every `NamedChain`.
For an existing burn, keep its original V1 contract addresses and
[look up its attestation by message hash](#fetching-a-v1-attestation).
Call the relevant metadata accessor directly. Do not use burn eligibility
to gate recovery or initiate another burn.

**V1 replacement deadline.** Circle requires any change to the mint
recipient or destination caller **before January 12, 2027**. See the
[migration guide](https://developers.circle.com/cctp/migration-from-v1-to-v2)
for `replaceDepositForBurn`. This deadline applies to replacement only.

## Quick Start

Upgrading from 8.x? See the [9.0.0 migration notes](https://github.com/suchapalaver/cctp-rs/blob/v9.0.0/CHANGELOG.md#900---2026-12-12)
for changes to fee calculations, polling, parsed messages, and error handling.

To validate a USDC route without a wallet or network connection, add these
dependencies to your `Cargo.toml` and run the example with `cargo run`.

```toml
[dependencies]
cctp-rs = "9"
alloy-chains = "0.2"
```

```rust
use alloy_chains::NamedChain;
use cctp_rs::{CctpError, CctpTransferAsset, CctpV2Route};

fn main() -> Result<(), CctpError> {
    let route = CctpV2Route::for_asset(
        NamedChain::Mainnet,
        NamedChain::Base,
        CctpTransferAsset::Usdc,
    )?;
    println!("Source domain: {}", route.source_domain_id()?);
    println!("Destination domain: {}", route.destination_domain_id()?);
    Ok(())
}
```

### Fetching a V1 attestation

The bridge examples also use `alloy-primitives` 1.7 and `alloy-provider` 2.5.
Pass the transaction hash of an existing burn. For V1, extract the message
from the source receipt before polling Iris.

```rust
use alloy_primitives::TxHash;
use alloy_provider::Provider;
use cctp_rs::{AttestationBytes, Cctp, CctpError, PollingConfig};

async fn v1_attestation<P: Provider + Clone>(
    bridge: &Cctp<P>,
    burn_tx_hash: TxHash,
) -> Result<(Vec<u8>, AttestationBytes), CctpError> {
    let (message, hash) = bridge.get_message_sent_event(burn_tx_hash).await?;
    let attestation = bridge.get_attestation(hash, PollingConfig::default()).await?;
    Ok((message, attestation))
}
```

### Bridging USDC with V2

Build a bridge with a validated route. For an existing burn, use the canonical
message returned by Iris. The on-chain V2 message has a zeroed nonce.

```rust
use alloy_chains::NamedChain;
use alloy_primitives::{Address, TxHash};
use alloy_provider::Provider;
use cctp_rs::{CctpError, CctpV2Bridge, CctpV2Route, PollingConfig, ReceiptPolling, TransferMode};

async fn wait_for_standard_transfer<P: Provider + Clone>(
    source: P,
    destination: P,
    recipient: Address,
    burn_tx_hash: TxHash,
) -> Result<(), CctpError> {
    let route = CctpV2Route::new(NamedChain::Mainnet, NamedChain::Linea)?;
    let bridge = CctpV2Bridge::from_route(route)
        .source_provider(source)
        .destination_provider(destination)
        .recipient(recipient)
        .transfer_mode(TransferMode::Standard)
        .build();

    let (message, _) = bridge
        .get_attestation(burn_tx_hash, PollingConfig::default())
        .await?;
    bridge.wait_for_receive_with_policy(&message, ReceiptPolling::Default).await?;
    Ok(())
}
```

### Resume an existing V2 burn

Use `submit_transfer_asset` instead of `transfer_asset` if an error must carry
progress: `V2TransferSubmissionError::burn_tx_hash()` preserves the known
source hash when attestation or the mint step fails. A missing hash does not
prove that the source RPC did not broadcast. Inspect transaction history
before retrying an ambiguous send.

If you need to recover after cancellation or process death, call `burn_asset`
separately and persist its returned hash before polling Iris. The convenience
method returns progress only when it finishes; it does not write a checkpoint.
On restart, rebuild the same route. Check the old mint attempt before calling
`resume_burn`; do not call `transfer` or `burn` again for that burn:

```rust,ignore
use cctp_rs::{PollingConfig, V2BurnSelector};

let selector = V2BurnSelector::ReceiptLogIndex(index_in_receipt_logs);
let result = bridge
    .resume_burn(burn_tx_hash, selector, PollingConfig::default(), mint_sender)
    .await?;
```

The index is zero-based in the **full receipt `logs` array**, not the
block-wide `logIndex` RPC field. Use the `MessageSent` log from the configured
source V2 transmitter. The index refers to the receipt currently served by the
source RPC, so do not assume it still identifies the same burn after a reorg.
If you have previously recorded the canonical nonce from Iris, prefer
`V2BurnSelector::Nonce(nonce)` in that case. A known nonce also works for
identical burns in a batch, where selection by receipt log is ambiguous. Unlike the legacy
`get_attestation` lookup, neither selector takes a ready sibling just because
it appears first. If the source receipt is not available yet, retry recovery
with the same hash rather than burning again.

Recovery never approves tokens or submits another burn. `AlreadyRelayed`
means the destination reports the exact nonce as used. `Minted(tx_hash)` only
means the mint was submitted. Persist that hash and track its receipt:
restarting while a mint is still pending can submit another destination
transaction, although CCTP permits only one successful mint per nonce. The
[opt-in testnet example](TESTNET_VALIDATION.md#verify-restart-recovery-in-separate-processes)
shows how to guard retries with a local mint journal; the SDK does not persist
that state for you. For Circle Forwarding Service or another relayer-managed transfer, use
`get_burn_attestation` followed by `wait_for_receive` instead of self-relaying.

### Fast Transfer Fees (V2)

Fast transfers require a `maxFee` cap in burn-token atomic units. The built-in
live fee helpers currently use Circle's USDC fee endpoint, where fees are
dynamic and route-aware. Fetch the live USDC route fee from Circle Iris before
constructing your fast-transfer mode. Do not use
`NamedChain::fast_transfer_fee_bps()` for production quotes; that helper is
chain-level static metadata and currently reports `FastTransferFee::Unknown`
for Fast-capable sources until static fee tables are deliberately sourced.

Fast Transfer availability is a **source-chain capability**, not a property of
every CCTP v2 deployment. The bridge SDK currently supports Fast Transfer burns
from Ethereum, Arbitrum, Base, OP Mainnet, Unichain, Linea, World Chain, Ink,
and Plume (plus supported testnets). Circle marks the other bridge sources N/A
because their Standard Transfer attestation is already fast. Query
`source_chain.supports_fast_transfer()` before presenting a fast option; fast
fee/timing helpers and burn submission return
`CctpError::FastTransferUnsupported` for an N/A source without making an RPC
call. Those chains remain fully available for Standard Transfer and as Fast
Transfer destinations.

```rust
use cctp_rs::{CctpError, CctpV2, CctpV2Bridge, TransferMode};
use alloy_primitives::U256;
use alloy_provider::Provider;

async fn fast_mode_with_live_fee<P: Provider + Clone>(
    bridge: &CctpV2Bridge<P>,
) -> Result<TransferMode, CctpError> {
    let amount = U256::from(10_500_000u64); // 10.5 USDC, 6 decimals
    if !bridge.source_chain().supports_fast_transfer()? {
        return Ok(TransferMode::Standard);
    }

    let allowance = bridge.get_fast_transfer_allowance().await?;
    if !allowance.is_sufficient_for(amount) {
        return Ok(TransferMode::Standard);
    }

    let max_fee = bridge
        .calculate_fast_transfer_max_fee(amount, 20) // 20% buffer
        .await?;

    Ok(TransferMode::Fast { max_fee })
}
```

The live lookup methods are no-wallet, no-RPC HTTP calls against Iris:
`get_transfer_fees()` returns every route entry,
`get_fast_transfer_fee()` and `get_standard_transfer_fee()` select a finality
threshold, `calculate_fast_transfer_max_fee()` converts the Fast Transfer fee
into an amount-denominated cap with your selected buffer, and
`get_fast_transfer_allowance()` returns Circle's current global USDC Fast
Transfer allowance in atomic units. Check allowance before selecting
`TransferMode::Fast`; if the source is N/A or allowance is insufficient, use
`TransferMode::Standard` (or wait for allowance replenishment when applicable).
Funded transfer execution remains separate: after computing `maxFee`, pass it
into `TransferMode::Fast { max_fee }` before calling burn/transfer helpers.

### Standard Transfer fee switch (V2)

Circle's [fee documentation](https://developers.circle.com/cctp/concepts/fees)
currently publishes Standard Transfer at zero cost, but newer
`TokenMessengerV2` deployments can activate an on-chain fee switch. The SDK
models this as a source-deployment capability because calling
`getMinFeeAmount(uint256)` on an older deployment reverts. Sei is the only
currently supported bridge source with this selector.

On Sei, query the contract immediately before submitting a burn, select a cap
that covers the returned minimum, and opt in explicitly:

```rust
let amount = U256::from(10_500_000u64);
let max_fee = bridge
    .get_min_standard_transfer_fee_amount(amount)
    .await?;
let mode = TransferMode::StandardWithFee { max_fee };
```

Use `StandardWithFeeAndHook { max_fee, hook_data }` for the corresponding hook
call. Existing `Standard` and `StandardWithHook` modes deliberately keep
sending a zero `maxFee`; fee-switch modes on older deployments fail with
`CctpError::StandardTransferFeeSwitchUnsupported` before any RPC request.

### Agent Tooling: Inspect a Canonical V2 Message

Tooling layers usually need structured JSON instead of raw message bytes. `ParsedV2Message`
and `ParsedV2MessageSummary` parse the canonical message returned by Circle's v2 API
into serializable Rust types.

Parsing failures return the non-exhaustive `ParseMessageError` enum, so callers
can distinguish truncation, unsupported versions, unknown source/destination
domains, and non-canonical EVM body words without parsing display text. Use
`parse`, not a lossy optional decode adapter; v9 removes the redundant
`MessageHeader::decode`, `BurnMessageV2::decode`, and
`ParsedV2Message::decode` methods.

The parser is strict about the current Circle CCTP v2 wire format: both the
message header and burn body must use version `1`. Future format revisions are
reported as unsupported instead of being decoded with today's field offsets.

`DomainId` values in serialized summaries use `snake_case` strings. Future releases may
add new domain variants, so older tooling should treat unknown domain strings as a
forward-compatibility case.

Header and burn-body address-like fields are exposed in two layers:
canonical `*_bytes` fields always carry the 32-byte wire value, while EVM
address fields such as `sender`, `mint_recipient`, and `message_sender` are
optional and omitted for non-EVM domains.

[`is_fast_transfer()` follows Circle's finality rules](https://developers.circle.com/cctp/references/technical-guide#finality-thresholds).
A requested minimum of 1000 or less is Fast, and a higher minimum is
Standard. A request for 1 is still Fast when executed at 2000. The parser
preserves the raw minimum. `requested_finality()` returns an enum only for
exactly 1000 and 2000, so it returns `None` for 1.

Use `ParsedV2Message::is_fast_transfer()` for the transfer kind. A Fast
Transfer can have a zero fee cap and a Standard Transfer can have a nonzero
cap. Use `BurnMessageV2::has_nonzero_max_fee()` to inspect the cap and
`BurnMessageV2::new_with_max_fee()` to construct a fee-capped body. The legacy
body-only `BurnMessageV2::is_fast_transfer()` and `new_with_fast_transfer()`
APIs remain available as source-compatible aliases, but their body-only
semantics cannot determine finality.

```rust
use cctp_rs::{CctpV2Bridge, ParsedV2MessageSummary, PollingConfig};

async fn inspect_v2_message<P: alloy_provider::Provider + Clone>(
    bridge: &CctpV2Bridge<P>,
    burn_tx_hash: alloy_primitives::TxHash,
) -> Result<(), Box<dyn std::error::Error>> {
    let (message, _attestation) = bridge
        .get_attestation(burn_tx_hash, PollingConfig::fast_transfer())
        .await?;

    let summary = ParsedV2MessageSummary::parse(&message)?;
    let json = serde_json::to_string_pretty(&summary)?;

    println!("{json}");
    Ok(())
}
```

## Architecture

The library is organized into several key modules:

- **`bridge`** - Core CCTP bridge implementation
- **`chain`** - Chain-specific configurations and support
- **`attestation`** - Attestation response types from Circle's Iris API
- **`protocol`** - Serializable protocol types, live fee response types, and canonical v2 message parsing
- **`error`** - Comprehensive error types for proper error handling
- **`contracts`** - Type-safe bindings for TokenMessenger and MessageTransmitter

## Formal Verification

The protocol parser, route constructor, and attestation/mint decision
lifecycle's core invariants — domain ID conversions, finality thresholds,
transfer-mode dispatch, bridge route validity, canonical v2 message layout,
and safe permissionless-relayer outcomes — are modeled in Lean 4 with
machine-checked proofs. The model generates correspondence fixtures that the
Rust test suite replays against the production parser, route tables, and Iris
selection logic, so drift at those correspondence boundaries fails CI.
External liveness, Iris authenticity, RPC truth, and deployed contract behavior
remain explicitly trusted.

See [`verification/README.md`](verification/README.md) for exactly what is
proven vs tested vs assumed, how to run the proof checks, and how to update
the model when protocol parsing changes. See
[`verification/architecture.md`](verification/architecture.md) for the
resource-graph review process used to keep verification claims tied to the
protocol implementation and external Circle authority.

## Error Handling

cctp-rs provides detailed error types for different failure scenarios:

`AttestationResponse`, `V2AttestationResponse`, and `V2Message` are public raw
Iris wire DTOs retained for compatibility and direct response inspection; their
field combinations are not validated application state. Bridge polling
normalizes them immediately and rejects missing, empty, or status-inconsistent
payloads through `AttestationFailureKind`. A future major release may expose
the validated state directly and narrow construction of the raw DTOs.

Configuration failures carry a typed `ConfigError`, so applications can match
the category without parsing display text. Both enums are non-exhaustive:

```rust
use cctp_rs::{CctpError, ConfigError, PollingConfig};

let max_attempts = 30;
let poll_interval_secs = 5;
match PollingConfig::try_new(max_attempts, poll_interval_secs) {
    Ok(config) => println!("Interval budget: {}s", config.total_timeout_secs()),
    Err(CctpError::InvalidConfig(ConfigError::PollingMaxAttemptsZero)) => {
        println!("At least one polling attempt is required");
    }
    Err(CctpError::InvalidConfig(ConfigError::PollingIntervalZero)) => {
        println!("Polling intervals cannot be zero");
    }
    Err(error) => println!("Configuration failed: {error}"),
}
```

Amount failures likewise carry a typed `AmountError`. Decimal parsing groups
incidental syntax branches by caller action, while fee-relationship failures
retain the atomic values involved:

```rust
use cctp_rs::{AmountError, CctpError, UsdcAmount};

match UsdcAmount::parse_decimal("1.0000001") {
    Ok(amount) => println!("Atomic units: {}", amount.atomic()),
    Err(CctpError::InvalidAmount(AmountError::TooManyDecimalPlaces { actual })) => {
        println!("USDC supports six decimal places, got {actual}");
    }
    Err(CctpError::InvalidAmount(AmountError::Zero)) => {
        println!("Transfer amount must be positive");
    }
    Err(error) => println!("Amount validation failed: {error}"),
}
```

```rust
use cctp_rs::{CctpError, PollingConfig};

// V1 example
match bridge.get_attestation(message_hash, PollingConfig::default()).await {
    Ok(attestation) => println!("Success: {} bytes", attestation.len()),
    Err(CctpError::AttestationTimeout) => println!("Timeout waiting for attestation"),
    Err(CctpError::UnsupportedChain(chain)) => println!("Chain {chain:?} not supported"),
    Err(e) => println!("Other error: {}", e),
}

// V2 example (returns both message and attestation)
match v2_bridge.get_attestation(tx_hash, PollingConfig::fast_transfer()).await {
    Ok((message, attestation)) => {
        println!("Message: {} bytes", message.len());
        println!("Attestation: {} bytes", attestation.len());
    }
    Err(CctpError::AttestationTimeout) => println!("Timeout waiting for attestation"),
    Err(e) => println!("Error: {}", e),
}
```

## Advanced Usage

### Custom Polling Configuration

`PollingConfig` limits attempts. `total_timeout_secs()` multiplies the attempt
count by the interval and excludes time spent waiting for responses. Both
Iris clients sleep for five minutes in place of the normal interval on HTTP
429. A destination provider can leave a receipt read pending indefinitely.

```rust
use cctp_rs::PollingConfig;

// V1: Allow 20 attempts with 30-second intervals
let attestation = bridge.get_attestation(
    message_hash,
    PollingConfig::try_new(20, 30)?,
).await?;

// V2: Use preset for fast transfers (5 second intervals)
let (message, attestation) = v2_bridge.get_attestation(
    tx_hash,
    PollingConfig::fast_transfer(),
).await?;

// V2: Or customize for your needs
let (message, attestation) = v2_bridge.get_attestation(
    tx_hash,
    PollingConfig::try_new(60, 10)?,
).await?;

// Show the same policy you pass to the bridge.
let policy = cctp_rs::ReceiptPolling::Default;
let config = policy.resolve();
println!(
    "{} receipt checks every {}s, up to {}s of scheduled sleeps",
    config.max_attempts(), config.poll_interval_secs(), config.total_timeout_secs(),
);
let wait = v2_bridge.wait_for_receive_with_policy(&message, policy);
tokio::time::timeout(std::time::Duration::from_secs(360), wait).await??;
```

#### Destination receipt polling

`ReceiptPolling::Default` checks immediately, then sleeps five
seconds after each unused reply, including the last. Standard and Fast
transfers use the same 60-check limit. This schedules up to five minutes of
sleeps and at most 60 destination reads per wait. RPC time is additional.
An RPC error stops the wait immediately.

Use `wait_for_receive_with_policy` to name the schedule at the call site.
Call `policy.resolve()` to inspect the effective `PollingConfig`.

| Receipt policy | Attempts | Interval |
|---|---|---|
| `ReceiptPolling::Default` | 60 | 5 seconds |
| `ReceiptPolling::MaxAttempts(count)` | `count` (`NonZeroU32`) | 5 seconds |
| `ReceiptPolling::IntervalSecs(seconds)` | 60 | `seconds` (`NonZeroU64`) |
| `ReceiptPolling::Custom(config)` | From `config` | From `config` |

The existing `wait_for_receive(&message, None)` uses `ReceiptPolling::Default`.
`Some(config)` uses `ReceiptPolling::Custom(config)`. In particular,
`Some(PollingConfig::default())` requests the attestation preset of 30
attempts at 60-second intervals.

In the example above the first `?` on the timeout call propagates Tokio's
`Elapsed` if the six-minute deadline expires. The second propagates SDK
errors, including `CctpError::ReceiveTimeout` after 60 unused replies and
their sleeps. Either timeout leaves the outcome uncertain.

**Upgrading from 9.0.2 or earlier.** The old default used destination
confirmation estimates, so Standard transfers to Ethereum could sleep for
19 hours. The new cadence increases RPC frequency on slow routes and
reduces it on routes that previously polled every second. Explicit
configurations keep their timing. To retain the old Standard Ethereum
schedule, pass `Some(PollingConfig::try_new(60, 1_140)?)`.

If your application self-relays after a timeout, review when it asks
for a signature or spends destination gas. That can happen much sooner.
Waiting is read-only. Recheck receipt for the original message before
recovery and use `mint_if_needed` for an authorized self-relay. Never repeat
the burn because a receipt check timed out.

### Chain Configuration

```rust
use cctp_rs::{CctpV1, CctpV2};
use alloy_chains::NamedChain;

// Get v1 chain-specific information
let chain = NamedChain::Arbitrum;
let confirmation_time = chain.confirmation_average_time_seconds()?; // Standard: 19 minutes
let domain_id = chain.cctp_domain_id()?;
let token_messenger = chain.token_messenger_address()?;

println!("Arbitrum V1 confirmation time: {} seconds", confirmation_time);

// Get v2 attestation times (choose based on transfer mode)
let fast_time = chain.fast_transfer_confirmation_time_seconds()?;     // ~8 seconds
let standard_time = chain.standard_transfer_confirmation_time_seconds()?; // ~19 minutes

println!("V2 Fast Transfer: {} seconds", fast_time);
println!("V2 Standard Transfer: {} seconds", standard_time);
```

### Circle Forwarding Service (V2)

For bridge-supported EVM destinations, `ForwardingServiceRoute` validates that
Circle accepts the destination and constructs the canonical composable
version-1 `cctp-forward` hook. Use `get_forwarding_fees()` immediately before
the burn: the response keeps the percentage protocol fee distinct from
Circle's fixed low/medium/high forwarding tiers.

This example uses a bridge with a Fast-capable source. It checks the global
allowance against the full burn amount, including fees.

```rust
use alloy_primitives::U256;
use cctp_rs::{FinalityThreshold, ForwardingFeeLevel, TransferMode};

let route = bridge.forwarding_service_route()?;
let recipient_amount = U256::from(10_000_000_u64); // 10 USDC
let quote = bridge
    .get_forwarding_fees()
    .await?
    .into_iter()
    .find(|fee| fee.finality() == Some(FinalityThreshold::Fast))
    .ok_or("No Fast Transfer forwarding quote for this route")?;
let burn_plan = quote.minimum_burn_plan(recipient_amount, ForwardingFeeLevel::Medium)?;
let allowance = bridge.get_fast_transfer_allowance().await?;
if !allowance.is_sufficient_for(burn_plan.burn_amount()) {
    return Err("Insufficient Fast Transfer allowance".into());
}
let mode = TransferMode::FastForwarded {
    max_fee: burn_plan.max_fee(),
    hook_data: route.hook_data(),
};
```

Pass `mode` when building the bridge for the same route, then burn
`burn_plan.burn_amount()`. The plan computes the percentage fee on the final
burn amount and includes the fixed forwarding fee. It returns the smallest
burn and cap that cover the recipient amount at that quote. Circle recommends
the medium tier or higher. The generic Forwarding Service requires the all-zero,
permissionless `destinationCaller`, which the high-level bridge already
preserves.

Do not call `transfer()` or `transfer_asset()` with a forwarding mode: those
helpers self-submit the destination mint, while the Forwarding Service makes
Circle the relayer. They return `ForwardingServiceSelfRelayUnsupported` before
the source burn. Call `burn()` or `burn_asset()`, fetch the canonical message
with `get_attestation()`, and use `wait_for_receive()` to observe Circle's
destination mint.

Stellar's `CctpForwarder` is a different Soroban flow, not a destination served
by Circle's generic Forwarding Service. It requires seven-decimal USDC amounts,
validated Stellar `G`/`C`/`M` strkeys, the full forwarder contract ID in both
`mintRecipient` and `destinationCaller`, and a Soroban `mint_and_forward`
submission. This EVM SDK deliberately leaves that flow out of scope and keeps
Stellar parser-only rather than offering a partial API that can strand funds.

### Restricted Destination Callers (V2)

High-level `CctpV2Bridge` burns deliberately keep `destinationCaller` at the
all-zero word so any relayer can complete the transfer. Advanced contract
flows can opt into a restricted caller through
`TokenMessengerV2Contract::deposit_for_burn_restricted_transaction` or
`deposit_for_burn_with_hooks_restricted_transaction`.

Construct the caller with `RestrictedDestinationCaller::new(bytes32)` so the
full protocol word is retained without coupling the type to EVM forever. The
constructor rejects zero because CCTP assigns zero the distinct meaning
“permissionless.” For the currently supported EVM flow,
`RestrictedDestinationCaller::from_evm_address` performs the required
left-padding.

A wrong restricted caller can permanently strand funds. Circle's ordinary
Forwarding Service does not support wrapper-contract flows with
`destinationCaller` set. Stellar is a separate case: Circle requires both the
mint recipient and destination caller to be the full 32-byte `CctpForwarder`
contract ID and requires its documented hook encoding. These direct builders
still accept an EVM `Address` mint recipient and therefore do not claim to
implement that Stellar/Soroban flow.

### Relayer-Aware Patterns (V2)

CCTP v2 is **permissionless** - anyone can relay a message once Circle's attestation is available. Third-party relayers (Synapse, LI.FI, etc.) actively monitor for burns and may complete transfers before your application does. This is a feature, not a bug!

Pass the canonical burn message returned by `get_attestation` to all three
patterns below. Before RPC, `mint`, `mint_if_needed`, `is_message_received`
and `wait_for_receive` parse the full message, reject the zero nonce from a
source `MessageSent` event, then compare the header destination with the
configured bridge destination. If you supply your own message, a mismatch
returns `CctpError::DestinationDomainMismatch` with the expected and actual
domains. A match alone cannot verify the RPC network or authenticate the
attestation. Mainnet and testnet can share a domain ID.

Receipt checks query the destination contract's `usedNonces` mapping.
The destination must return one ABI word containing `0` (unused) or `1`
(used). Other values stop receipt checks, polling and mint preflight with
`CctpError::UnexpectedNonceStatus`. If a recheck after a failed submission
returns an invalid response, `mint_if_needed` preserves the submission error.

A used nonce is an observation from the configured destination RPC. It does
not identify who relayed the message or establish finalized settlement.
A mint transaction hash is weaker evidence: the transaction can still be
pending or revert. A receipt-polling timeout means no positive observation
was made during that wait; it does not cancel a submission or authorize a retry.

`mint` submits directly without a prior nonce check. `mint_if_needed` checks
first and, after a possible relay error, requires a positive recheck before
reporting `AlreadyRelayed`. It does not resend within one call; a later call
can submit again while the original attempt is pending.
`CctpError::is_already_relayed()` is a hint to check the nonce, not receipt evidence. `transfer` and `transfer_asset` burn,
fetch attestation, and call raw `mint`; they return hashes without checking
receipt. Prefer the step-by-step flow when you need to retain the source burn
hash even if a later step fails.

#### Option A: Wait to Observe Receipt (Recommended)

These examples assume an existing Fast Transfer burn. For a Standard Transfer,
use `PollingConfig::default()` when fetching the attestation.

```rust
use alloy_primitives::TxHash;
use alloy_provider::Provider;
use cctp_rs::{CctpError, CctpV2Bridge, PollingConfig, ReceiptPolling};

async fn wait_for_transfer<P: Provider + Clone>(
    bridge: &CctpV2Bridge<P>,
    burn_tx: TxHash,
) -> Result<(), CctpError> {
    let (message, _attestation) = bridge.get_attestation(
        burn_tx,
        PollingConfig::fast_transfer(),
    ).await?;

    bridge.wait_for_receive_with_policy(&message, ReceiptPolling::Default).await?;
    println!("Destination RPC reports the attested nonce as used");
    Ok(())
}
```

#### Option B: Self-Relay with Graceful Handling

If you want to try minting yourself but handle relayer races:

```rust
use alloy_primitives::{Address, TxHash};
use alloy_provider::Provider;
use cctp_rs::{CctpError, CctpV2Bridge, MintResult, PollingConfig, ReceiptPolling};

async fn self_relay<P: Provider + Clone>(
    bridge: &CctpV2Bridge<P>,
    burn_tx: TxHash,
    from: Address,
) -> Result<(), CctpError> {
    let (message, attestation) = bridge.get_attestation(
        burn_tx,
        PollingConfig::fast_transfer(),
    ).await?;

    let result = bridge.mint_if_needed(message.clone(), attestation, from).await?;
    // AlreadyRelayed already required a positive nonce read.
    if let MintResult::Minted(tx) = result {
        // Persist this hash before waiting so a timeout does not lose it.
        println!("Mint submitted: {tx}");
        bridge.wait_for_receive_with_policy(&message, ReceiptPolling::Default).await?;
    }
    println!("Destination RPC reports the attested nonce as used");
    Ok(())
}
```

#### Option C: Check Status Manually

```rust
if bridge.is_message_received(&message).await? {
    println!("Destination RPC reports the attested nonce as used");
} else {
    println!("Destination RPC reports the attested nonce as unused");
}
```

#### Reading v2 mint traces

The structured `event` IDs are unchanged. `mint_transaction_sent`,
`mint_if_needed_successful`, and `full_transfer_completed` carry
`evidence = "submission_hash"`: they do not indicate destination execution.
`mint_skipped_already_relayed`, `mint_raced_by_relayer`, and
`message_received_confirmed` carry `evidence = "used_nonce"`: the destination
RPC reported the nonce as used. In particular, `mint_raced_by_relayer` does not
identify the relayer. The `CctpError::AlreadyRelayed` display text describes a
possible race; match the error variant, not its wording.

## Examples

Check out the [`examples/`](examples/) directory for complete working examples:

### CCTP v2 Examples

- [`v2_integration_validation.rs`](examples/v2_integration_validation.rs) - Comprehensive v2 validation (no network required)
- [`v2_asset_support.rs`](examples/v2_asset_support.rs) - Asset-aware route and token-address validation (no network required)
- [`v2_standard_transfer.rs`](examples/v2_standard_transfer.rs) - Standard transfer with finality
- [`v2_fast_transfer.rs`](examples/v2_fast_transfer.rs) - Opt-in testnet validation for Fast Transfer
- [`testnet_validation.rs`](examples/testnet_validation.rs) - Opt-in funded, chain-configurable testnet transfer harness
- [`basic_bridge.rs`](examples/basic_bridge.rs) - Inspect a V2 USDC route offline
- [`multi_chain.rs`](examples/multi_chain.rs) - List validated V2 USDC destinations offline

### CCTP v1 Examples (Legacy)

- [`attestation_monitoring.rs`](examples/attestation_monitoring.rs) - Simulate attestation monitoring for an existing burn

Start with [offline validation](#integration-validation). The
[live testnet examples](#live-testnet-testing) require a testnet wallet.

## Contributing

[Report security issues privately](SECURITY.md#report-a-problem).

Contributions are welcome! Please feel free to submit a Pull Request.

1. Fork the repository
2. Create your feature branch (`git checkout -b feature/amazing-feature`)
3. Commit your changes (`git commit -m 'feat: add some amazing feature'`)
4. Push to the branch (`git push origin feature/amazing-feature`)
5. Open a Pull Request

Routine maintainer and agent changes also go through pull requests. Direct
pushes to `main` are not part of the normal maintenance path; branch protection
requires review and required checks before merge.

Maintainer commits should be signed before opening a pull request. The protected
`main` branch requires verified signatures and uses squash merges only, so the
commit that lands on `main` is GitHub-signed while preserving a linear history.
Do not use rebase merge for this repository.

## Testing

See the [testing guidelines](testing-guidelines.md) for choosing tests,
reproducing failures and deciding which checks belong in CI.

### Default test suite

```bash
cargo test --locked --all-features
```

The default tests use local mock servers and require no external services.
They cover the following behavior.

- Contract method selection logic
- Domain ID resolution and mapping
- Configuration validation
- URL construction for Circle's Iris API
- Error handling and edge cases
- Cross-chain compatibility
- Fast transfer support
- Hooks integration

### Integration Validation

Check v2 configuration and asset support without a wallet or live RPC calls.

```bash
cargo run --example v2_integration_validation
cargo run --example v2_asset_support
```

The `v2_integration_validation` example validates:

- Chain support matrix (21 v2-capable mainnet chain families plus 21 testnets)
- Domain ID mappings against Circle's official values
- Contract address consistency (unified v2 addresses)
- Bridge configuration variations (standard, fast, hooks)
- API endpoint construction (mainnet vs testnet)
- Fast transfer support and fee structures
- Error handling for unsupported chains
- Cross-chain compatibility

### Live Fee Smoke Testing

The `Live CCTP Fee Smoke` GitHub Actions workflow runs weekly and can be
started manually before a release. It calls only no-wallet Iris fee endpoints,
not funded transfer flows, and stays out of default PR/push CI.

For a cheap local pre-release drift check against Circle's Iris fee endpoints
that does not require wallets, RPC endpoints, or funded accounts:

```bash
cargo test --test transfer_fees live_ --all-features -- --ignored --nocapture
```

These opt-in tests query both the Sepolia -> Base Sepolia sandbox route and the
Ethereum -> Base mainnet route (`/v2/burn/USDC/fees/0/6` on each Iris host),
verify the responses decode as CCTP v2 transfer fees, check that Iris returns a
Fast Transfer threshold, and confirm both Iris hosts expose the global USDC Fast
Transfer allowance endpoint (`/v2/fastBurn/USDC/allowance`).

### Live Testnet Testing

For opt-in pre-release validation on testnet:

1. Copy `.env.example` to `.env`.
2. Set `TESTNET_PRIVATE_KEY` and either `TESTNET_API_KEY` or full RPC URL overrides.
3. Optionally set `SOURCE_CHAIN` and `DESTINATION_CHAIN`. Defaults are `arbitrum-sepolia` -> `base-sepolia`; built-in aliases are `sepolia`, `arbitrum-sepolia`, `base-sepolia`, `optimism-sepolia`, `avalanche-fuji`, and `polygon-amoy`. For the Fast Transfer example, choose `sepolia`, `arbitrum-sepolia`, `base-sepolia`, or `optimism-sepolia` as the source; Avalanche Fuji and Polygon Amoy are Standard-only sources but remain valid destinations.
4. Fund the wallet with native testnet gas token on both chains and source-chain USDC from [Circle's faucet](https://faucet.circle.com).
5. Check balances and configuration with transaction submission disabled.

```bash
EXECUTE_TRANSFER=false cargo run --example v2_fast_transfer
```

6. Execute the funded fast-transfer path only when ready.

```bash
EXECUTE_TRANSFER=true cargo run --example v2_fast_transfer
```

To check a different route without submitting a transfer, override both chains.

```bash
EXECUTE_TRANSFER=false \
SOURCE_CHAIN=sepolia \
DESTINATION_CHAIN=base-sepolia \
cargo run --example v2_fast_transfer
```

For Standard Transfer, use `EXECUTE_TRANSFER=false cargo run --example testnet_validation`
to preflight the same settings. Set the flag to `true` for a single run only
when ready to submit. Both examples verify the RPC chain IDs and balances.
With execution enabled, they require successful source receipts for any
approval and the burn, then fetch the canonical message from Iris.
After `mint_if_needed`, they poll the destination using the same canonical
message. They report success only after the configured RPC reports that nonce
as used, without claiming who relayed it or that it is finalized. See the
[validation guide](TESTNET_VALIDATION.md) for limits and recovery after a timeout.

Both examples refuse mainnet routes. Set
`SOURCE_USDC_ADDRESS` or `DESTINATION_USDC_ADDRESS` only when testing a supported
testnet before its USDC address has been added to the example allowlist.

CI runs the examples' unit tests with mock providers. Funded transfers run
manually outside CI. The separate Live CCTP Fee Smoke
workflow only reads Iris fee and allowance endpoints.

## License

This project is licensed under the Apache License 2.0 - see the [LICENSE](LICENSE) file for details.

## Acknowledgments

- [Circle](https://www.circle.com/) for creating CCTP
- [Alloy](https://github.com/alloy-rs) for the excellent Ethereum libraries
- The Rust community for amazing tools and support

## Resources

- [CCTP Documentation](https://developers.circle.com/stablecoins/cctp-getting-started)
- [API Reference](https://docs.rs/cctp-rs)
- [GitHub Repository](https://github.com/suchapalaver/cctp-rs)
