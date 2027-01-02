# Verification architecture review

This document is the durable review surface for cctp-rs formal verification.
`verification/README.md` remains the operator guide: what is proven, how to run
the checks, and how to update the Lean model. This file answers a different
question: what resources make up the verification system, how those resources
depend on each other, and where trust can drift.

The goal is useful verification of this CCTP implementation. The current Lean
slice improves trust in protocol parsing. It does not prove that the whole SDK,
the bridge flow, Circle Iris, relayers, RPC providers, contract deployments, or
published chain metadata are correct.

## Research baseline

The review model is intentionally borrowed from infrastructure and formal
methods practice rather than local preference.

- Terraform's dependency graph treats resources, provider configuration, state,
  diffs, explicit dependencies, orphan resources, and cycle checks as first-class
  planning concepts:
  <https://developer.hashicorp.com/terraform/internals/graph>
- Terraform state maps configuration resources to real remote objects and tracks
  metadata needed for future operations:
  <https://docs.hashicorp.com/terraform/language/state/purpose>
- Mitchell Hashimoto and Armon Dadgar's Terraform design discussion is the
  source for treating graph execution as a deliberately chosen model after
  imperative, finite-state-machine, and actor-style alternatives:
  <https://www.hashicorp.com/en/resources/terraform-fireside-chat-with-mitchell-and-armon>
- Circle's CCTP technical guide is the protocol authority for message structure,
  nonces, Iris attestation, finality thresholds, fees, hooks, and API endpoints:
  <https://developers.circle.com/cctp/references/technical-guide>
- Circle's fee guide is the route-fee authority for Fast Transfer and Standard
  Transfer fee-switch behavior:
  <https://developers.circle.com/cctp/concepts/fees>
- Lean 4 provides machine-checked theorem statements and proof objects, with
  executable definitions usable as reference models:
  <https://docs.lean-lang.org/theorem_proving_in_lean4/>
- TLA+ is the reference lens for precise high-level state-machine design before
  code-level proof:
  <https://lamport.azurewebsites.net/tla/high-level-view.html>
- Alloy is the reference lens for lightweight relational modeling, graph-shaped
  design review, and automated counterexample feedback:
  <https://softwareabstractions.org/>
- CompCert is the reference lens for explicit correspondence between source
  semantics and executable behavior:
  <https://compcert.org/man/>
- QuickCheck is the reference lens for property-based and state-machine testing
  against executable specifications:
  <https://research.chalmers.se/en/publication/154999>

## Engagement model

Expert-panel memos in this repository must be honest about evidence.

- A **published-work panel** names real experts only as lenses grounded in their
  public work. It does not invent quotes, private feedback, or endorsement.
- A **direct-review panel** records actual feedback from named reviewers only
  when the feedback is public or the reviewer has approved the attribution.
- A **role panel** is used when names would imply unavailable endorsement; for
  example, "Circle protocol maintainer" or "Lean proof reviewer".

Every memo should include:

1. Decision under review.
2. Resource graph impact.
3. Current evidence.
4. Expert lens A critique.
5. Expert lens B critique.
6. Synthesis.
7. Action or issue link.

## Graph vocabulary

The verification graph uses these resource kinds:

| Kind | Meaning |
|---|---|
| `provider` | External authority or toolchain trusted by the crate: Circle docs, contracts, Iris, alloy-rs, rustc, Lean, CI, RustSec. |
| `rust_resource` | Rust type, function, module, or test boundary whose behavior is part of a protocol claim. |
| `lean_resource` | Lean definition, theorem, executable model, or generator. |
| `generated_resource` | Artifact emitted from another resource, such as Lean correspondence fixtures. |
| `claim_resource` | README, rustdoc, release note, or issue claim visible to users or maintainers. |
| `policy_resource` | CI job, deny-list, PR template, release rule, or review checklist. |

The graph uses these edge types:

| Edge | Meaning |
|---|---|
| `implements` | Rust behavior implements a protocol or API concept. |
| `mirrors` | One table/model intentionally mirrors another source of truth. |
| `proves` | A theorem establishes a property over a modeled resource. |
| `generates` | One artifact mechanically produces another. |
| `tests` | A test compares observed behavior with expected behavior. |
| `documents` | A claim describes another resource. |
| `trusts` | Correctness depends on an unverified external provider or tool. |
| `blocks_merge` | CI or review policy prevents drift from landing. |
| `observes` | A check samples a live or generated external state. |
| `drifts_from` | Current repo state is known not to match an authority. |

Failure modes:

- **Drift**: an external authority changes and the mirrored Rust, Lean, fixture,
  docs, or CI resource does not change with it.
- **Orphan resource**: a proof, fixture, doc claim, or issue remains in the repo
  without a current source, consumer, owner, or release decision.
- **Shared wrongness**: the model and implementation agree with each other but
  both disagree with the protocol authority.
- **Scope inflation**: a parser proof is described as whole-SDK verification.
- **Hidden assumption**: a runtime dependency such as Iris, RPC, relayers, or
  contract bytecode is trusted but not named in the claim surface.

## Current resource graph

| Resource | Kind | Important edges | Status |
|---|---|---|---|
| Circle CCTP technical guide | `provider` | trusted by message parser, finality, Iris, nonce, and hook claims | Trusted authority; not controlled here. |
| Circle CCTP fee and capability guides | `provider` | trusted by fee, fee-switch, Fast source, and Forwarding destination capability and quote-shape claims | Trusted authority; capability drift checked by the protocol snapshot, while forwarding quote decoding is HTTP-tested against the documented response shape. |
| Circle CCTP contract and stablecoin address guides | `provider` | source the v2 contract, USDC, and EURC address tables in the authority snapshot | Published authority; scheduled drift observes changes, but deployed bytecode and RPC truth remain outside this graph. |
| `scripts/fixtures/circle_cctp_protocol_snapshot.json` | `authority_resource` | independently captures Circle tables plus explicitly identified maintainer bridge-scope policy; consumed separately by Lean and Rust oracle checks | Versioned schema with field-level provenance; not generated from Lean or Rust. |
| `src/protocol/domain_id.rs` | `rust_resource` | implements Circle domain IDs; mirrored by `Domain.lean`; documented by README/rustdoc | Tested against Lean fixtures; current domain-table drift handled by the parser/model/doc graph. |
| `verification/CctpSpec/Domain.lean` | `lean_resource` | mirrors Rust domain table; proves conversion canonicality | Proven for all currently modeled IDs. |
| `verification/CctpSpec/Finality.lean` | `lean_resource` | mirrors `FinalityThreshold`; proves accepted wire values | Proven for 1000 and 2000. |
| `verification/CctpSpec/TransferMode.lean` | `lean_resource` | mirrors transfer-mode dispatch; proves fee/finality/hook relationships | Proven for current Rust mode vocabulary. |
| `verification/CctpSpec/Bytes.lean` and `Message.lean` | `lean_resource` | model CCTP v2 bytes and messages; prove round-trip and canonicality | Proven inside the parser slice. |
| `verification/CctpSpec/Fixtures.lean` | `lean_resource` | generates fixture JSON; self-checks accept/reject vectors | CI-checked by Lean workflow. |
| `tests/fixtures/lean/cctp_v2_vectors.json` | `generated_resource` | generated by Lean; consumed by Rust correspondence tests | Freshness enforced by CI. |
| `tests/lean_model_correspondence.rs` | `rust_resource` | tests Rust parser behavior against Lean fixture verdicts | Narrows, but does not close, the spec/implementation gap. |
| `src/protocol/message_parser_properties.rs` | `rust_resource` | independently generates canonical message values and targeted malformed wire mutations against the production parser | Deterministic, shrinking evidence for byte-exact round trips and exact typed failures across all modeled domains; complements rather than proves the Lean correspondence. |
| `tests/authority_oracle.rs` | `rust_resource` | compares the independent authority artifact separately with Lean executable outputs and production Rust APIs | Blocks shared Lean/Rust table mistakes relative to the captured authority; mutation coverage pins both comparator paths. |
| `.github/actions/rustsec` | `policy_resource` | compares raw findings with the reviewed dependency baseline and gates publication separately | CI permits the known #96 finding with a warning. The audit does not determine exploitability. |
| `.github/workflows/lean.yml` | `policy_resource` | blocks merge on proof errors, fixture drift, and proof-surface escape hatches | Required status check surface. |
| Pull Request API Compatibility CI job | `policy_resource` | compares the candidate Rust API with its actual merge base and blocks unapproved SemVer regressions; a maintainer-reviewed `semver-major-approved` label changes the release type without skipping analysis | Required pull-request signal; independent of the published-release comparison. |
| `verification/README.md` | `claim_resource` | documents proven/tested/assumed scope | Primary claim boundary for verification. |
| `README.md`, rustdoc, `AGENTS.md` | `claim_resource` | document public SDK and verification claims | Must link back to `verification/README.md` and this file when claims change. |
| GitHub-hosted Ubuntu 24.04 runners | `provider` | trusted by CI, Lean, release, protocol drift, live smoke, security, and dependency-refresh workflows | Explicit runner baseline; changes should be reviewed as CI maintenance. |
| Iris fee and Fast Transfer allowance helpers | `rust_resource` | observe Circle Iris fee and allowance endpoints; document Fast vs Standard transfer preflight | Mock-tested for decoding and HTTP errors; live smoke tests are opt-in. |
| `ForwardingServiceRoute`, forwarding hook data, and Iris forwarding quotes | `rust_resource` | compose existing route/capability policy with Circle's version-1 `cctp-forward` frame and `?forward=true` quote shape; feed existing hook transfer modes while preserving a zero `destinationCaller` | Route rejection, exact hook bytes, quote decoding, and fee composition are Rust-tested. Circle service liveness and destination execution remain trusted. Stellar's distinct non-EVM `CctpForwarder`/Soroban flow is explicitly out of scope. |
| Iris attestation wire normalization | `rust_resource` | converts public raw v1/v2 DTOs into exclusive ready, pending, failed, or malformed operational states before bridge decisions; feeds the v2 selector modeled by `Lifecycle.lean` | Missing, empty, and status-inconsistent payloads are deterministic HTTP-tested and property-checked across arbitrary payloads and longer reordered sibling lists; legacy raw DTO shapes remain public for compatibility. Iris authenticity and future wire behavior remain trusted. |
| `CctpV2Route` and chain config | `rust_resource` | implements route validity, directional capabilities, and supported-chain/domain policy; route validity is mirrored by `Route.lean` | The 21-mainnet/21-testnet bridge table is checked exhaustively against the Lean model; Fast and Forwarding capabilities are snapshot-tested against Circle. Alloy `NamedChain` behavior remains trusted; parse-only decisions are recorded in the README matrix. |
| `verification/CctpSpec/Route.lean` | `lean_resource` | mirrors bridge chain support, environment, domain mapping, directional capabilities, modeled asset support, and `CctpV2Route::new` validity | Proves valid endpoints map to modeled domains, differ, share an environment, and remain valid when reversed; executable capability/asset tables are independently authority-tested. |
| `CctpTransferAsset` and asset-aware bridge helpers | `rust_resource` | implement bridge asset policy and token-address lookup; trust Circle token address tables and asset rollout docs | Rust tests check rejection of known source-chain EURC addresses before messenger RPC. The authority snapshot covers published addresses. EURC service compatibility remains unverified ([#219](https://github.com/suchapalaver/cctp-rs/issues/219)). |
| `CctpV2Bridge` attestation/mint lifecycle | `rust_resource` | implements burn/Iris/receive behavior; mirrored by `Lifecycle.lean`; deterministic HTTP/RPC tests observe the production boundary | Decision safety is modeled and correspondence-tested; external liveness, Iris authenticity, RPC truth, contract execution, and mint confirmation remain trusted. |
| `verification/CctpSpec/Lifecycle.lean` | `lean_resource` | models placeholder event, canonical attestation selection, destination receipt, mint submission, and relayer-race transitions | Proves terminal-state safety, ordered mint authorization, and the positive-read requirement for relay success over finite invocation traces; generates exhaustive state/event and bounded-exhaustive Iris-selection vectors. |
| `verification/CctpSpec/MintIdentity.lean` | `lean_resource` | checks observations before forwarding them to `lifecycleStep` | Binds mint calldata and preflight/recheck reads to the decoded selected row, exact destination chain, and nonce. A candidate relay error cannot produce a receipt without a positive bound recheck. Assumes exact row selection and truthful RPC observations. |
| Live protocol drift check | `policy_resource` | observes Circle domains, tokens, capabilities, non-USDC deployments, CCTP contract addresses, and USDC/EURC identifiers | Scheduled failures open an issue, changed failures add a comment, and scheduled recovery closes it. Manual runs are read-only. Maintainers review snapshot refreshes. Ordinary PR CI remains offline. |

## Claim ledger

Use this ledger when reviewing verification-related PRs.

| Claim class | Current answer |
|---|---|
| Proven | The Lean message model classifies a raw minimum of at most 1000 as Fast, independently of executed finality, fees and hooks. Exact enum conversion still accepts only 1000 and 2000. |
| Tested | Rust replays Lean message vectors on both sides of the Fast boundary. Separate wire tests check the serialized flag, raw bytes and exact enum conversion. Circle's [finality rules](https://developers.circle.com/cctp/references/technical-guide#finality-thresholds) supply the boundary. |
| Proven | Domain/finality conversion canonicality, transfer-mode dispatch properties, bridge route validity, attestation/mint decision safety over the modeled lifecycle, big-endian codecs, bytes32 EVM address canonicality, and CCTP v2 parser round-trip/canonicality over the Lean model. |
| Tested | Rust parser acceptance and exact typed rejection-category correspondence with Lean-generated fixtures; independently generated parser round trips and targeted malformed-wire rejection across every modeled domain, arbitrary fields, fee words, and boundary hook lengths; route-table and normalized Iris-selection correspondence; property-generated v1/v2 normalization partitions plus longer-list selection and reordering invariance; independent Lean/authority and Rust/authority agreement for domains, environments, bridge scope, directional capabilities, modeled asset addresses, and v2 contract addresses; exhaustive modeled chain-pair correspondence and exhaustive lifecycle state/event fixture coverage; deterministic HTTP/RPC coverage of `get_attestation` (including missing, empty, and status-inconsistent Iris payloads), the exact `usedNonces` key in receipt polling and mint preflight, and rejection of malformed or placeholder burn messages before destination RPC; generated-fixture freshness; fee/allowance helpers. |
| Tested | V2 `usedNonces` accepts exactly one ABI word encoding 0 (unused) or 1 (used). RPC tests cover 2, the largest uint256, empty, truncated and trailing data. Unexpected values stop direct reads, polling and mint preflight. |
| Tested | Paused-clock RPC tests distinguish exhausted receipt attempts, a delayed positive read and a caller deadline interrupting a pending read. The provider controls read latency. The Lean model makes no timing guarantee. A paused-clock test also observes a returned mint hash followed by a receipt timeout and checks that the v2 trace records submission evidence, never a used nonce ([#183](https://github.com/suchapalaver/cctp-rs/issues/183)). |
| Tested | `mint_if_needed_lifecycle::receipt_defaults_are_independent_of_finality` checks the default destination read cadence and request count for Standard and Fast routes, including immediate and second-read success, exhaustion and provider errors. Timing assertions use paused time and immediate mock responses. |
| Tested | Rust checks the parsed V2 destination against the bridge domain after rejecting placeholder nonces. The lifecycle tests cover both directions of a Base/Linea mismatch for `mint`, `mint_if_needed`, `is_message_received` and `wait_for_receive` with zero RPC calls. The Lean route proof covers configured endpoints only. |
| Tested | After a suspected relay race, `mint_if_needed` rechecks the same attested nonce on the destination. RPC tests verify the transaction sender, transmitter, message and attestation, require 1 for `AlreadyRelayed`, and check that an unused, invalid, failed or timed-out recheck preserves the submission error. |
| Proven | Lean models candidate relay error and destination recheck as separate events. Receipt requires a positive bound nonce read, and an unused or unavailable recheck cannot turn a failed submission into success. Lean does not classify raw error strings or prove preservation of the Rust error payload. |
| Tested | `src/chain/config.rs` checks that no `NamedChain` advertises new V1 burns. Legacy lookups remain available independently. Raw ABI encoders and deprecated builders still construct calldata. The SDK cannot prevent downstream submission ([#218](https://github.com/suchapalaver/cctp-rs/issues/218)). |
| Tested | `tests/message_sent_event.rs` checks that V1 and V2 extract the first matching event from the configured source transmitter and ignore other emitters before decoding. Receipt accuracy is trusted. V2 minting still requires the canonical Iris message. |
| Tested | `tests/v2_burn_recovery.rs` drives exact V2 recovery by source receipt log or canonical nonce through HTTP and JSON-RPC. It covers reordered and pending entries, ambiguous identity, no source writes, destination receipt checks, and the possibility of another mint attempt while the first is pending. The same suite checks that `submit_transfer_asset` returns the exact known burn hash after Iris or destination submission errors, preserves the typed cause, and never burns again ([#244](https://github.com/suchapalaver/cctp-rs/issues/244)). A read-only mainnet smoke checked live multi-burn selection; a funded Sepolia → Base Sepolia run checked restart and replay in separate processes ([#223](https://github.com/suchapalaver/cctp-rs/issues/223)). A pending-Iris exhaustion test also checks that `resume_burn` returns `AttestationTimeout` before any destination RPC. The Lean trace proof rules out submission without completion independently of fixture regeneration ([#184](https://github.com/suchapalaver/cctp-rs/issues/184)), but does not model receipt-to-Iris correlation, restart persistence, or reorgs. |
| Tested | `scripts/tests/test_documentation.py` checks the README matrix against the reviewed snapshot for domain IDs, names, bridge decisions, Fast sources and Forwarding destinations. Maintainers review the prose explaining parser-only decisions. |
| Tested | The funded examples use mock RPC tests for chain ID mismatches, reverted source receipts, prior relays and unconfirmed mint submissions. Direct tests cover the CLI recovery decisions and distinguish a missing journal from an empty, torn, or mismatched attempt. A filesystem test checks that only one of two local contenders can claim the same journal. A subprocess test gates both `resume` processes at their last unused-nonce check: on the same intact checkpoint only one mock mint send is observed, and `verify` stays read-only while that send reply is pending ([#238](https://github.com/suchapalaver/cctp-rs/issues/238)). Subprocess tests use loopback HTTP/JSON-RPC for burn, resume, and replay. They distinguish retryable pre-broadcast failures from process death before the mint reply, and a successful transaction receipt from a positive protocol nonce read ([#225](https://github.com/suchapalaver/cctp-rs/issues/225)). These are not power-loss or live-provider guarantees. Live testnet confirmation remains a manual, opt-in check ([#10](https://github.com/suchapalaver/cctp-rs/issues/10)). |
| Tested | The testnet CLI reads saved canonical receipt evidence with only the destination RPC ([#227](https://github.com/suchapalaver/cctp-rs/issues/227)). The subprocess tests cut off the source RPC and Iris, check the exact nonce with no signer or writes, and reject malformed/mismatched evidence and destination read errors. On Unix a dangling sidecar symlink tests failure of no-clobber publication: `resume` stops before a nonce read, mint preparation, journal claim, or broadcast, and can resume the same burn after the obstruction is removed. An opt-in Linux `strace` test injects a real directory `fsync` error after publication and again while resuming with the visible sidecar: neither invocation can mint, and retry succeeds once the directory sync does. These tests do not simulate power loss. A separate subprocess test scripts `used` then `unused` for the same nonce: the later invocation reports receipt as unconfirmed and `resume` does not bypass the recorded mint attempt ([#241](https://github.com/suchapalaver/cctp-rs/issues/241)). This tests changing RPC observations, not an actual reorg. The local checkpoint and evidence are trusted; observing a used nonce is not a finalized-settlement guarantee. |
| Assumed | Circle's captured docs and the reviewed SDK-policy mapping are correct; deployed bytecode matches published addresses; Iris responses are authentic and its undifferentiated `failed` category is classified correctly; Iris returns current fees and allowance; alloy-rs primitives, `keccak256`, and `NamedChain` behavior are correct; contracts, RPC providers, relayers, transaction inclusion, rustc/LLVM, Lean, Lake, GitHub-hosted runners, hardware, and CI behave correctly. |
| Assumed | The destination RPC serves the intended network and reports current contract state accurately. Matching domain IDs cannot verify the RPC chain or authenticate an attestation. A well-formed `usedNonces` response of 0 or 1 can still be stale or incorrect. |
| Stale | The committed authority snapshot can lag Circle between scheduled observations and maintainer refreshes; the drift workflow and #35 roadmap own that window. Non-USDC Iris fee and allowance endpoint drift is tracked by #53. |
| Unowned | Direct external expert review notes do not yet have a template beyond this document. |

## Expert-panel memos

### Artifact Location

Decision: where should the durable review artifact live?

Expert lens A: Terraform graph/state practice, grounded in HashiCorp's internals
docs and Hashimoto/Dadgar's public design discussion, says the artifact must
describe both the graph and the current state mapping. A standalone graph
diagram is not enough because drift is about stale bindings between desired
configuration and external reality.

Expert lens B: Daniel Jackson's Alloy/lightweight-formal-methods lens says the
first artifact should be human-readable and conceptually sharp before it becomes
machine-readable. Premature formalization can preserve the wrong abstraction.

Synthesis: keep this prose-first architecture document as the root review
artifact. Add `verification/resources.toml` only after at least one review cycle
shows which nodes and edges are stable enough to check mechanically.

Action: this file is the first artifact; a manifest is deferred until #41 has
been exercised on at least one implementation slice.

### Expert Representation

Decision: how should expert panels be represented?

Expert lens A: Leslie Lamport's specification lens rewards precise claims over
performative authority. If an expert did not review the repo, the document must
not imply they did.

Expert lens B: Lean/CompCert-style verification practice, using Leonardo de
Moura and Xavier Leroy as public-work lenses, makes the theorem statement and
trusted computing base the review surface. Names are useful only when they point
reviewers to a concrete school of criticism.

Synthesis: use published-work panels for design pressure, role panels for
needed but unavailable feedback, and direct-review panels only when actual
review happened.

Action: every future memo must label which kind of panel it is.

### First Review Target

Decision: should the first review target be the current parser slice or the
next bridge frontier?

Expert lens A: Xavier Leroy's CompCert correspondence lens says existing claims
must first be audited for the exact relation between model and executable
behavior. Otherwise new proofs can stack on an unclear claim boundary.

Expert lens B: John Hughes's QuickCheck/state-machine testing lens says value
rises when the model reaches behavior users actually exercise. For this crate,
the bridge lifecycle is a higher-value operational target than another
parser-only slice.

Synthesis: the parser, route validity, and attestation/mint decision lifecycle
now form the initial verification stack. The next proof slice should follow the
priority order in `verification/README.md` without inflating these safety claims
into external-liveness or whole-bridge verification.

Action: do not add a new proof slice until the PR description says which
resources and edges changed.

### Machine-Readable Graph

Decision: should the resource graph be machine-readable, prose-first, or both?

Expert lens A: Terraform state argues for machine-readable bindings when drift
can be detected mechanically.

Expert lens B: Lamport/Jackson-style modeling practice argues that choosing the
right state space comes before choosing the file format.

Synthesis: prose-first now; machine-readable only for edges that CI can check,
such as Lean fixture freshness, proof escape hatches, domain table parity, or
external Circle doc drift.

Action: if #29 lands a protocol drift check, its checked bindings are candidates
for `verification/resources.toml`.

## Review checklist

For any PR that touches CCTP protocol parsing, bridge behavior, chain metadata,
verification files, CI policy, or public verification claims:

1. Name the changed resources.
2. Name the changed edges.
3. Update the proven/tested/assumed/stale/unowned ledger if the claim boundary
   changed.
4. Run the relevant checks from `verification/README.md`.
5. Link an issue for every real, concrete, harmful, out-of-scope, untracked
   smell found during review.

## Follow-up map

- #35: maintain protocol currency as an ongoing roadmap item.
- #53: track non-USDC Iris fee and allowance endpoints.
