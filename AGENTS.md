# AGENTS.md

Guidance for AI coding agents working in this repository. This is the canonical
agent-facing file; `CLAUDE.md` points here.

## What this crate is

A Rust SDK for Circle's Cross-Chain Transfer Protocol (CCTP) with two
layers that have different coverage:

- **Bridge SDK** (`CctpV2Bridge` and the `CctpV2` trait) burns modeled assets
  and relays attestations. Both chains must support V2 according to
  `NamedChain::supports_cctp_v2()`. USDC covers 21 v2-capable mainnet chain families
  and 21 testnet networks (7 v1 families plus 14 v2-only families: Linea,
  Sonic, Sei, HyperEVM, World Chain, Monad, XDC, Ink, Plume, Arc, Injective,
  Pharos, Cronos, and Plasma), plus EURC on Circle's initial Ethereum <-> Base
  routes.
- **Protocol parser** (`DomainId`, `ParsedV2Message`,
  `ParsedV2MessageSummary`) — recognizes all 31 domain IDs in Circle's
  current CCTP domain table, including non-EVM domains (Solana, Sui,
  Aptos, Starknet, Stellar). Parsing is independent of whether the bridge SDK
  can route to or from a given domain; see the README's
  "CCTP domain route-support matrix" for the parse-only decisions.

[V1 EVM burns are retired](README.md#cctp-v1-legacy). `CctpV1::is_supported()`
returns false for all `NamedChain` values. Preserve historical lookups for
existing burns. Never recommend a new V1 approval or burn.

The Lean model also covers the v2 bridge route constructor and the
attestation/mint decision lifecycle. It proves safety properties over an
executable state machine and generated correspondence vectors; it does not
prove external liveness, Iris authenticity, RPC truth, or deployed contract
behavior.

## When to use what

| Task | Reach for | Notes |
|---|---|---|
| Bridge USDC on a modern chain | `CctpV2Bridge` | The default. Permissionless mint — see relayer-race note below. |
| Bridge EURC on Ethereum <-> Base | `CctpV2Bridge::burn_asset` / `transfer_asset` with `CctpTransferAsset::Eurc` | Standard mode is modeled now; Circle's public Iris fee endpoint remains USDC-only. |
| Inspect an existing V1 burn | `Cctp` | Extract the V1 message and query its attestation by message hash. |
| Submit a burn and let any relayer complete it | `CctpV2Bridge::wait_for_receive` | Cheapest happy path. |
| Submit a burn and try to self-relay | `CctpV2Bridge::mint_if_needed` | Returns `MintResult::AlreadyRelayed` if a relayer beat you. **Do not use raw `mint`** unless you've checked. |
| Check if a transfer already completed | `CctpV2Bridge::is_message_received` | Returns `bool`. |
| Inspect a v2 message as JSON | `ParsedV2MessageSummary::parse` | Returns `ParseMessageError`, not `CctpError`; non-EVM body words stay in `*_bytes` fields. |
| Drive contracts directly (custom hooks, batch flows) | `TokenMessengerV2Contract` / `MessageTransmitterV2Contract` | Bridge types wrap these. |
| Look up chain config without a provider | `CctpV1` / `CctpV2` traits on `NamedChain` | Pure functions: domain id, addresses, confirmation times. |
| Tune attestation polling | `PollingConfig::fast_transfer()` for v2 fast, `PollingConfig::default()` otherwise | Customize via `try_new`, `try_with_max_attempts`, or `try_with_poll_interval_secs`. |
| Tune destination receipt polling | `CctpV2Bridge::wait_for_receive_with_policy` | Use `ReceiptPolling::Default` for 60 attempts at five-second intervals. Show the schedule with `policy.resolve()`. |

## Footguns

- **V2 on-chain messages have a zeroed nonce.** The `MessageSent` event you read
  from the burn receipt is *not* the canonical message. Always use the message
  returned by `CctpV2Bridge::get_attestation`, which fetches the canonical
  version from Circle's Iris API.
- **V2 is permissionless.** Third-party relayers (Synapse, LI.FI, others) watch
  for burns and may complete the mint before you do. Prefer `mint_if_needed`
  over `mint`; the former returns `MintResult::AlreadyRelayed` instead of
  surfacing a confusing on-chain revert.
- **`recipient` is `bytes32`, not `address`.** It's the 20-byte address
  left-padded to 32 bytes. The builder accepts an `Address` and handles padding;
  if you go around the builder, do the padding yourself.
- **Restricted `destinationCaller` is an advanced contract flow.** High-level
  bridge burns remain permissionless. Direct callers can use
  `RestrictedDestinationCaller` with the restricted
  `TokenMessengerV2Contract` transaction builders; the type preserves the
  full protocol `bytes32` word and rejects zero. A wrong value can permanently
  strand funds. Ordinary Forwarding Service hooks do not support a restricted
  wrapper caller; Stellar's separate `CctpForwarder` flow requires its full
  32-byte contract ID as both mint recipient and destination caller. The
  current restricted transaction builders still take an EVM `Address` mint
  recipient. Stellar remains parser-only under the scope decided in #30.
- **Mainnet vs testnet hit different Iris hosts** (`iris-api.circle.com` vs
  `iris-api-sandbox.circle.com`). Selection is automatic from the chain — but
  if you stub the API in tests, stub both.
- **Asset-aware helpers are the validated path.** `burn`, `approve`,
  `ensure_approval`, and `transfer` are raw token-address contract wrappers for
  advanced flows. Prefer `burn_asset`, `approve_asset`,
  `ensure_asset_approval`, and `transfer_asset` when moving modeled CCTP assets
  so unsupported asset/chain pairs fail before RPC.
- **Non-USDC fee endpoints are not published yet.** Circle documents
  `/v2/burn/USDC/fees` and `/v2/fastBurn/USDC/allowance`; EURC fee helpers must
  return `TransferFeeEndpointUnavailable` until Circle publishes an EURC Iris
  fee endpoint.
- **Fast Transfer allowance is global.** `get_fast_transfer_allowance()` checks
  Circle's USDC allowance pool for the selected Iris environment, not a
  source/destination route. Compare it with the planned burn amount before using
  `TransferMode::Fast`; use Standard Transfer or wait if allowance is
  insufficient.
- **The Standard Transfer fee switch is deployment-specific.** Circle
  currently exposes `getMinFeeAmount(uint256)` on Sei only; calling it on older
  `TokenMessengerV2` deployments reverts. Use
  `get_min_standard_transfer_fee_amount()` and `StandardWithFee` (or
  `StandardWithFeeAndHook`) only when the source capability check succeeds.
  Legacy `Standard` modes continue to send a zero `maxFee`.
- **Fast Transfer capability belongs to the source chain.** Ethereum,
  Arbitrum, Base, OP Mainnet, Unichain, Linea, World Chain, Ink, and Plume are
  Fast-capable sources in the current bridge set. Circle marks the other
  bridge-enabled chains N/A when Standard Transfer is already fast. They remain
  valid Standard Transfer sources and Fast Transfer destinations. Check
  `supports_fast_transfer()` before offering a fast mode; fast-only metadata
  and burns return `FastTransferUnsupported` for N/A sources before RPC.
- **Forwarding Service capability belongs to the destination chain.** Use
  `ForwardingServiceRoute` to validate an EVM route and construct Circle's
  canonical version-1 hook, and `get_forwarding_fees()` immediately before the
  burn to quote the fixed forwarding fee plus protocol fee. Use
  `ForwardingTransferFee::minimum_burn_plan()` to construct the related checked
  `maxFee` and burn amount together; it solves the percentage fee against the
  final burn amount so the cap cannot underquote the grossed-up transfer. Select
  `TransferMode::StandardForwarded` or `FastForwarded`; high-level bridge burns
  keep `destinationCaller` permissionless as Circle requires. Injective
  and Pharos remain valid direct bridge destinations but do not support
  forwarding. Stellar's separate `CctpForwarder`/Soroban flow remains outside
  the EVM bridge surface. Forwarding modes use `burn`/`burn_asset` followed by
  `wait_for_receive`; `transfer`/`transfer_asset` reject them before the burn
  because those helpers self-submit the destination mint.
- **Parser address projections are domain-aware.** `ParsedV2MessageSummary`
  always exposes canonical 32-byte `*_bytes` fields. EVM-shaped `Address`
  projections are `None` for non-EVM source or destination domains so tooling
  does not mistake a trailing-20-byte slice for an address.
- **Parser versions are strict.** Header and burn-body versions must be `1`.
  Do not decode future CCTP v2 format revisions with today's field offsets;
  return `ParseMessageError` until the new layout is modeled and tested.

## Public API map

All exports live in `src/lib.rs` under `pub use`. Quick map for navigation:

| Type / function | Purpose | Source |
|---|---|---|
| `Cctp`, `CctpBridge` | V1 bridge struct + trait | `src/bridge/cctp.rs`, `src/bridge/bridge_trait.rs` |
| `CctpV2Bridge` (re-export of `CctpV2`) | V2 bridge with fast-transfer support | `src/bridge/v2.rs` |
| `MintResult` | `Minted(TxHash)` / `AlreadyRelayed` | `src/bridge/v2.rs` |
| `PollingConfig` | Attestation polling tuning | `src/bridge/config.rs` |
| `ReceiptPolling` | V2 destination receipt policy and effective schedule | `src/bridge/config.rs` |
| `TokenState`, `batch_token_state` | ERC-20 allowance/balance helpers | `src/bridge/` |
| `CctpTransferAsset`, `CctpV2Route`, `ForwardingServiceRoute`, `RestrictedDestinationCaller`, `UsdcAmount` | Asset, route, forwarding, restricted-caller, and amount primitives | `src/primitives.rs` |
| `CctpV1`, `CctpV2` traits | Chain config on `NamedChain` | `src/chain/config.rs`, `src/chain/v2.rs` |
| `FastTransferFee` | `Known(FeeBps)` / `Unknown` — static per-chain fee metadata; not current route quotes | `src/chain/v2.rs` |
| `FeeBps`, `TransferFee`, `ForwardingTransferFee`, `ForwardingBurnPlan`, `FastTransferAllowance`, `IrisTimestamp` | Live Iris route-fee, forwarding-fee, checked burn-plan, and allowance response types | `src/protocol/fees.rs` |
| `CCTP_V2_*_MAINNET/TESTNET`, `*_USDC_ADDRESS`, `*_EURC_ADDRESS` | Unified v2 contract addresses and native token addresses | `src/chain/addresses.rs` |
| `TokenMessengerContract`, `MessageTransmitterContract` | V1 contract wrappers | `src/contracts/` |
| `TokenMessengerV2Contract`, `MessageTransmitterV2Contract` | V2 contract wrappers | `src/contracts/v2/` |
| `Erc20Contract` | Minimal ERC-20 wrapper | `src/contracts/erc20.rs` |
| `AttestationResponse`, `AttestationStatus`, `V2AttestationResponse` | Iris API response types | `src/protocol/attestation.rs` |
| `ParsedV2Message`, `ParsedV2MessageSummary`, `BurnMessageV2`, `MessageHeader`, `V2Message` | Canonical v2 message parsing | `src/protocol/message.rs` |
| `DomainId`, `FinalityThreshold` | Protocol constants | `src/protocol/` |
| `CctpError`, `AmountError`, `ConfigError`, `InvalidDestinationCaller`, `Result`, `ParseMessageError` | Error types | `src/error.rs`, `src/protocol/message.rs` |
| `ProviderConfig*`, `estimate_gas_with_buffer`, `calculate_gas_price_with_buffer` | Provider tuning helpers | `src/provider.rs` |
| `spans` module | OpenTelemetry instrumentation hooks | `src/spans.rs` |

## Project structure

`src/lib.rs` defines the public SDK surface. Bridge logic lives in `src/bridge/`
(`cctp.rs` for v1, `v2.rs` for v2, `config.rs` for polling, `bridge_trait.rs`
for the shared trait). Chain metadata is in `src/chain/`, protocol parsing and
types in `src/protocol/`, contract wrappers in `src/contracts/`, and shared
errors in `src/error.rs`. Runnable samples go in `examples/`, contract ABI
JSON in `abis/`, and CI/release automation in `.github/workflows/`. The Lean 4
model of the protocol invariants lives in `verification/` (see
`verification/README.md`); it generates `tests/fixtures/lean/cctp_v2_vectors.json`,
which `tests/lean_model_correspondence.rs` replays against the production
parser. Lifecycle correspondence also runs inside the `src/bridge/v2.rs` unit
suite so it can exercise the private production selector used by
`get_attestation`.

## Build, test, and development commands

If `cc` is missing on a Nix host, run Cargo through the repository's
development shell. For the authority and correspondence checks, run
`nix develop -c cargo test --locked --all-features --test authority_oracle --test lean_model_correspondence`.

- `cargo build --all-targets --all-features` — builds library, tests, examples.
- `cargo test --all-features --verbose` — runs the full test suite.
- `cargo test --doc --all-features --verbose` — checks doctests.
- `cargo clippy --all-targets --all-features -- -D warnings` — matches the CI lint gate.
- `cargo fmt --all -- --check` — verifies formatting; `cargo fmt` applies fixes.
- `cargo build --example v2_integration_validation` — validates a representative v2 example.
- `rust-toolchain.toml` pins the repository's development compiler and is also
  consumed by `flake.nix`; update it deliberately when advancing the contributor
  toolchain. `Cargo.toml`'s `rust-version` remains the independent public MSRV,
  enforced by the `Minimum Supported Rust` CI job.
- `pipx run reuse lint` — SPDX/REUSE compliance check. If the tool cannot
  import an encoding detector in the local environment, use
  `pipx run --spec 'reuse[charset-normalizer]' reuse lint`.
- `python3 scripts/check_cctp_protocol_drift.py` — compares Circle's
  published CCTP domain, token, V1 legacy-only, capability, CCTP v2 contract,
  and USDC/EURC address tables with the checked-in authority snapshot plus
  local `DomainId` and docs counts. Refresh reviewed published fields with
  `--refresh-snapshot --as-of YYYY-MM-DD`; never automate acceptance of the
  resulting diff.
- `cd verification && lake build` — re-checks the Lean proofs (toolchain pinned
  by `verification/lean-toolchain`; install via elan, or nix:
  `nix shell nixpkgs#lean4 nixpkgs#gcc -c lake build`).
- `cd verification && lake exe gen_vectors > ../tests/fixtures/lean/cctp_v2_vectors.json`
  — regenerates the Lean correspondence fixtures (commit the diff).
- The `Fresh Dependencies` workflow is separate from locked CI. It runs on a
  schedule or manually, performs `cargo update` only in the ephemeral runner
  workspace, and checks the newest dependency graph allowed by `Cargo.toml`
  with `cargo check`, `cargo audit`, and `cargo deny`. Treat failures there as
  dependency-drift signals, not as evidence that the committed `Cargo.lock` CI
  path is broken.
- The `Nix Flake Freshness` workflow is separate from locked CI. It updates
  flake inputs only in the ephemeral runner workspace, validates the refreshed
  flake, and fails when the newest committed direct input is over 30 days old
  or the refreshed graph is incompatible. Ordinary upstream movement does not
  fail the workflow. Treat a stale-input failure as a prompt for a signed
  topic-branch lockfile refresh; the workflow deliberately does not create
  unsigned automation commits. The flake declares x86_64 and aarch64 Linux
  plus aarch64 Darwin outputs; nixos-unstable dropped x86_64-darwin in 26.11.
- The `CCTP Protocol Drift` workflow is separate from locked CI. It runs on a
  schedule or manually, fetches Circle's supported-chain, CCTP-contract,
  USDC-address, and EURC-address Markdown pages, and flags domain, token, V1
  legacy-only, capability, and address drift. Locked CI remains offline and
  checks both Lean executable output and production Rust against the committed
  authority snapshot. Scheduled failures open an incident issue and changed
  failures add a comment. The next successful scheduled check closes it.
  Manual runs leave issues alone. File or update an issue before changing
  parser, bridge, asset, address, or capability support.
- GitHub Actions workflows pin `ubuntu-24.04` rather than `ubuntu-latest` so
  CI/runtime drift is deliberate. Do not move runner images as part of unrelated
  changes; validate toolchain, Lean, release, protocol drift, live smoke,
  security, and dependency-refresh workflows together when changing the runner
  baseline.

## Coding style and naming

Rust 2021. Follow `rustfmt` output and keep `clippy` warning-free. `snake_case`
for functions and modules, `PascalCase` for types and traits, `SCREAMING_SNAKE_CASE`
for constants. Prefer explicit error types like `Result<T, CctpError>` over
generic wrappers, and document public APIs with `///`. New Rust source files
should preserve the SPDX header pattern; markdown and config files are covered
by `REUSE.toml` annotations instead.

## REUSE and provenance

This repository is independently maintained from an upstream codebase. Treat
REUSE metadata as provenance, not just a lint target:

- Keep inherited `SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.` notices on
  inherited files. Do not replace upstream copyright notices just because the
  upstream project is archived or this repository is maintained separately.
- For new files, use the current copyright holder in the SPDX header or
  `REUSE.toml` annotation. For materially modified inherited files, add an
  additional `SPDX-FileCopyrightText` line for the new contribution holder
  while preserving the inherited line.
- For files covered by broad `REUSE.toml` annotations, split or add annotations
  when provenance differs instead of making every generated or documentation
  file appear to share the same origin.
- Keep `Apache-2.0` unless there is an explicit relicensing decision. Agents
  may only update licensing metadata to describe existing provenance; do not
  relicense inherited work.
- Run the REUSE check after changing headers, `REUSE.toml`, license files, or
  generated assets that need annotation coverage.

## Testing

Most tests live inline under `#[cfg(test)]` beside the code they verify. Use
`rstest` for parameterized cases and `insta` when snapshotting stable URL or
message output. Test business logic, parsing edge cases, and protocol
regressions — avoid trivial tests that only restate Rust or dependency
behavior. See the [testing guidelines](testing-guidelines.md) for choosing
tests, reproducing property failures, and keeping live checks separate.

## Commits and pull requests

Recent history follows Conventional Commit prefixes (`fix:`, `refactor:`,
`build:`, `style:`, `release:`). Keep subjects imperative, lowercase after the
prefix, and outcome-focused (what users gain, not which files changed). PRs
should complete `.github/pull_request_template.md`. Changes that affect chain
support must include address, domain ID, and attestation-flow validation
details.

All commits created by maintainers or agents must be signed. Use the repo/user
GPG configuration or `git commit -S`; do not disable signing to get around a
pinentry problem. If signing fails, fix the GPG/TTY environment and retry.

Do not push routine changes directly to `main`, including maintenance,
dependency, documentation, and release-prep work. Use a topic branch and a pull
request so branch protection can require review and status checks before the
change lands. `main` requires verified signatures and a linear history. The
approved landing path is a GitHub squash merge, which creates a verified
GitHub-signed commit on `main`; do not use GitHub rebase merge or merge commits.
If an admin override is needed because the author cannot approve their own PR,
use squash merge only, after required checks pass. Emergency bypasses require an
explicit maintainer decision and a follow-up issue/comment explaining what was
bypassed and why.

Historical note: PR #60 was merged before signature protection was enabled and
created unsigned commit `c02df971d1e11b1390e1df81fe06caa103952833`. Do not
force-push to rewrite it; the forward fix is the repository setting and process
above.

## Adding chain support

1. Add addresses to `src/chain/addresses.rs`.
2. Add the domain ID to `src/protocol/domain_id.rs`.
3. Implement the trait in `src/chain/config.rs` (v1) or `src/chain/v2.rs` (v2).
4. Add confirmation times for fast and standard v2 transfers.
5. Update the prose counts and chain lists in `README.md` and
   `AGENTS.md` so the docs stay in sync with what the parser and
   bridge actually cover:
   - Every new `DomainId` variant bumps the domain ID count quoted in
     both files ("all 31 domain IDs in Circle's current CCTP domain
     table") and updates the README's protocol currency roadmap.
   - If `NamedChain::supports_cctp_v2()` returns `true` for the new
     chain, bump the v2-capable chain family count in this file
     (currently "21 v2-capable chain families (7 v1 chain families
     plus 14 v2-only families)") and the bridge SDK mainnet/testnet count in the
     README's "Features" line, then add the chain to the
     "Mainnet" or "Testnet" list under `Bridge SDK — supported
     chains`.
   - If the new domain is parse-only (no `supports_cctp_v2()` entry),
     add it to the README's `CCTP domain route-support matrix` instead.
6. Add the domain to the Lean model: new `DomainId` constructor plus
   `toU32`/`fromU32`/`jsonName` (and `isEvm` if non-EVM) entries in
   `verification/CctpSpec/Domain.lean`. If the chain becomes bridge-supported,
   also add its support, environment, and domain mapping to
   `verification/CctpSpec/Route.lean`. Then run `lake build`, regenerate the
   fixtures, and run `tests/lean_model_correspondence.rs`; correspondence fails
   until the Rust and Lean tables agree — see `verification/README.md`.

## Dependency audits and releases

- Run `cargo audit` from the checkout being reviewed. When comparing other
  lockfiles, use an empty working directory and absolute `--file` paths.
  Check the JSON report's `settings.ignore`. The working directory selects
  the audit configuration, even when the lockfile is elsewhere.
- CI reports all findings. The known vulnerability in
  `crypto-bigint 0.5.5` ([#96](https://github.com/suchapalaver/cctp-rs/issues/96))
  remains visible. Track [Alloy #4445](https://github.com/alloy-rs/alloy/issues/4445)
  and verify the released signing graph before retiring the exception.
  A passing regression check does not mean a clean audit.
  `paste 1.0.15` remains a build dependency through `syn-solidity` (#57).
  `chrono` (#162) and `derivative` must remain absent from the all-target,
  all-feature dependency tree. Review the raw report before any release.
- Manual release runs are dry runs. A tag push blocks publication while
  RUSTSEC-2026-0387 remains, unless a maintainer explicitly accepts it for
  that tag and commit. Record the rationale in the release PR. Only after
  that decision may the maintainer set the repository variable
  `RUSTSEC_2026_0387_ACCEPTED_RELEASE` to `refs/tags/vX.Y.Z@<full commit SHA>`.
  Remove the value after the release. New vulnerabilities always block.
  The CLI pins the shared action to a reviewed SDK commit. Advance that pin
  when changing policy.

## Security and configuration

Never commit private keys or API keys. Copy `.env.example` to `.env` for
testnet work and keep overrides local. When adding chain support, double-check
contract addresses, domain IDs, and any example code that exercises the new
path.

## External dependencies

- **Alloy** — Ethereum interaction (providers, primitives, contract bindings).
- **Circle Iris API** — Attestation service. Mainnet: `iris-api.circle.com`.
  Testnet: `iris-api-sandbox.circle.com`.
- **Contract ABIs** — `abis/`, bound via the `sol!` macro.
