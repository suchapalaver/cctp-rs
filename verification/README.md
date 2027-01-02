# CCTP invariant verification (Lean 4)

This directory contains a Lean 4 model of the security-critical CCTP v2
protocol invariants the SDK encodes in Rust, machine-checked proofs about
that model, and a generator for correspondence fixtures consumed by the
Rust test suite (`tests/lean_model_correspondence.rs`).

The approach follows the layered-redundancy strategy described in Vitalik
Buterin's ["A shallow dive into formal
verification"](https://vitalik.eth.limo/general/2026/05/18/fv.html): the
goal is **not** "Lean proves the SDK correct". The goal is to specify the
highest-risk invariants redundantly — through Rust types, a readable
executable spec, Lean proofs, generated test vectors, and explicit
trust-boundary documentation — so that a regression has to slip past
several independent layers at once. See issue
[#11](https://github.com/suchapalaver/cctp-rs/issues/11).

For the broader architecture review process — including the Terraform-style
resource graph, expert-panel memo format, and current claim ledger — see
[`architecture.md`](architecture.md).

## Verified slices: scope

| Invariant | Lean module | Rust module covered |
|---|---|---|
| `DomainId` ↔ `u32` is a bijection on exactly the 31 modeled IDs; `is_evm` classification | `CctpSpec/Domain.lean` | `src/protocol/domain_id.rs` |
| `FinalityThreshold` ↔ `u32` accepts exactly 1000 (fast) and 2000 (standard) | `CctpSpec/Finality.lean` | `src/protocol/finality.rs` |
| `TransferMode` dispatch: fast variants ⇔ threshold 1000; uncapped standard variants send zero `maxFee`; explicit fee caps and hooks are preserved; only typed forwarding variants select Circle forwarding | `CctpSpec/TransferMode.lean` | `src/bridge/transfer_mode.rs` |
| Bridge route validity: both chains are supported, source ≠ destination, environments match, and every valid endpoint maps to a modeled `DomainId`; executable Fast/Forwarding and USDC/EURC support tables feed the independent authority check | `CctpSpec/Route.lean` | `src/chain/v2.rs`, `src/primitives.rs` (`CctpV2Route`, `CctpTransferAsset`) |
| V2 attestation/mint lifecycle safety: placeholder events cannot authorize mint; normalized Iris entries have exactly one modeled operational class; usable canonical attestations outrank every sibling and valid pending siblings outrank malformed/failed entries; mint requires an unused destination nonce; `AlreadyRelayed` requires a positive nonce read | `CctpSpec/Lifecycle.lean` | `src/protocol/attestation.rs`, `src/bridge/v2.rs` (`get_attestation`, `is_message_received`, `mint_if_needed`) |
| A checked trace binds the decoded row, preflight and recheck nonce observations, and mint payload to one source/destination route | `CctpSpec/MintIdentity.lean` | Related production boundaries: exact-row validation in `src/bridge/v2/recovery.rs`, nonce read and mint in `src/bridge/v2.rs`; not full trace correspondence |
| Big-endian field codec round-trips; `bytes32` EVM-address words are canonical (12 zero leading bytes) | `CctpSpec/Bytes.lean` | `src/protocol/message.rs` (`decode_address_word`, field codecs) |
| Canonical v2 message structure: header (148 B), burn body (≥ 228 B), domain-aware body-word validation; transfer kind comes only from requested header finality and is independent of body `maxFee` | `CctpSpec/Message.lean` | `src/protocol/message.rs` (`MessageHeader`, `BurnMessageV2`, `ParsedV2Message`) |

The two central theorems, proved at header, body, and full-message level:

- **Round-trip**: `decode (encode m) = some m` for every well-formed `m`
  (`Message.decode_encode`).
- **Canonicality**: `decode raw = some m → encode m = raw`
  (`Message.encode_of_decode`), with the corollary that the parser is
  injective on accepted inputs (`Message.decode_injective`). This is what
  makes rejecting non-zero address padding a security property: no two
  distinct raw byte strings — which would hash to different on-chain
  message hashes — can parse to the same value.

## Layout

```
verification/
├── lean-toolchain          # pinned Lean version (elan format)
├── lakefile.toml           # lake build config: CctpSpec lib + gen_vectors exe
├── CctpSpec.lean           # library root
├── CctpSpec/
│   ├── Bytes.lean          # BE codec + bytes32 address-word canonicality
│   ├── Domain.lean         # DomainId model + conversion theorems
│   ├── Route.lean          # bridge chain table + route-validity theorems
│   ├── Lifecycle.lean      # attestation/mint state machine + safety theorems
│   ├── MintIdentity.lean   # checked payload, chain and nonce observations
│   ├── Finality.lean       # FinalityThreshold model + conversion theorems
│   ├── TransferMode.lean   # TransferMode dispatch model + theorems
│   ├── Message.lean        # header/body/message codec + round-trip/canonicality
│   └── Fixtures.lean       # self-checking fixture construction
└── Main.lean               # gen_vectors entry point

tests/fixtures/lean/cctp_v2_vectors.json   # committed generator output
tests/lean_model_correspondence.rs         # Rust side of the correspondence
```

## Running the checks

With [elan](https://github.com/leanprover/elan) (any platform — the
toolchain version is pinned by `lean-toolchain`):

```sh
cd verification
lake build          # type-checks the model and re-checks every proof
```

On NixOS / with nix, `elan` is available in the dev shell (`nix develop`),
or use nixpkgs' Lean directly (must match `lean-toolchain`):

```sh
cd verification
nix shell nixpkgs#lean4 nixpkgs#gcc -c lake build
```

Regenerate the fixtures after changing the model:

```sh
cd verification
lake exe gen_vectors > ../tests/fixtures/lean/cctp_v2_vectors.json
```

Run the Rust side:

```sh
cargo nextest run --test lean_model_correspondence --all-features
```

CI (`.github/workflows/lean.yml`) builds the proofs and fails if the
committed fixtures differ from freshly generated ones, so the fixture file
cannot drift from the model. The normal Rust CI runs the correspondence
test, including the library-unit correspondence tests in `bridge::v2`, so the
production parser, route tables, and Iris selection drift at the covered
correspondence boundaries fails CI. The broader lifecycle transition model is
connected to production by the deterministic branch tests described below,
not by a runtime state object.

## Independent authority oracle

Lean-generated fixtures establish that Rust agrees with the model, but they
cannot detect shared wrongness when both implementations encode the same bad
interpretation. `scripts/fixtures/circle_cctp_protocol_snapshot.json` is a
separate, versioned authority artifact captured from Circle's published domain,
capability, CCTP contract-address, USDC-address, and EURC-address tables. It is
not generated from Lean, Rust tables, or Lean correspondence fixtures.

`tests/authority_oracle.rs` consumes that artifact twice through separate test
paths:

1. It compares the authority domain and reviewed network mappings with Lean's
   executable `domain_vectors` and `chain_vectors` output.
2. It compares the same authority data directly with production Rust domain,
   bridge-support, environment, capability, token-address, and CCTP v2
   contract-address APIs.

Normal CI uses only the committed snapshot and remains deterministic and
offline. The scheduled/manual protocol-drift workflow independently fetches
all four Circle pages and fails when their canonical tables differ. Maintainers
can review and refresh the published portion explicitly:

```sh
python3 scripts/check_cctp_protocol_drift.py
python3 scripts/check_cctp_protocol_drift.py \
  --refresh-snapshot --as-of YYYY-MM-DD
cargo test --test authority_oracle --all-features
```

The snapshot distinguishes published authority from maintainer policy with
field-level provenance. This layer reduces Lean/Rust common-mode table errors;
it does not prove that Circle's documentation is correct, that the reviewed SDK
scope is the only safe policy, or that deployed bytecode matches published
addresses.

## Lifecycle verification technique and boundary

The lifecycle slice uses a staged combination:

1. An executable Lean finite-state model specifies the valid transitions from
   burn submission through canonical attestation lookup, destination nonce
   inspection, mint submission, and both permissionless-relayer outcomes.
2. `runLifecycle` evaluates any finite trace from `burnSubmitted`. Lean
   proves that a mint submission must follow an Iris completion from the
   waiting state, then an unused-nonce observation, in that order. A trace
   with no completion cannot submit, however many pending replies it has.
   A successful trace with a pending reply followed by completion checks
   that the proof is not vacuous. This is safety, not a liveness promise.
3. The generator emits the exhaustive 11-state × 13-event matrix and every
   Iris selection input through arrays of length two (273 scenarios). Length
   two covers every pairwise precedence interaction in the production
   selector; payload-presence booleans mean missing or non-empty bytes. Rust
   property tests independently generate missing, present-empty, and arbitrary
   non-empty payloads for every v1/v2 status, then exercise longer sibling
   lists and reorderings. They pin the operational outcome class and the
   documented first-usable/first-malformed content selection. Proptest uses
   fixed seeds, prints shrunk inputs, and persists minimal regressions beside
   the source test when a property fails.
4. Rust correspondence tests replay those selection verdicts against the
   production `select_v2_attestation` helper used by `get_attestation`.
   Deterministic HTTP and RPC tests exercise the real `get_attestation`,
   `is_message_received`, and `mint_if_needed` paths.

The abstract trace proof assumes events refer to one selected burn and
configured destination. `MintIdentity.lean` checks submission and recheck
observations for a known nonce. It takes a single already-selected Iris
row. Selector readiness alone is insufficient: the full message must decode,
match the source and destination domains and exact nonzero nonce, and carry
the same payload that will be submitted. The unused read must match the
same nonce and destination **chain**, not just a domain shared by mainnet and
testnet. The example traces include a valid submission and reject malformed
nonempty bytes, a zero nonce, a different nonce or environment, and an
attestation taken from another row.

A `possibleRelayError` moves the model to `awaitingRelayRecheck`, not to
`alreadyRelayed`. A used-nonce observation on the bound chain can report
receipt at preflight or on recheck. On recheck, an unused or unavailable
response leaves the attempt failed. A returned hash reaches `mintSubmitted`,
a terminal outcome for this invocation, not receipt evidence. The proofs
check valid and rejected traces for both relay paths.

The Rust tests independently check that `mint_if_needed` rechecks after a
candidate relay error, requires a single ABI word encoding 1 for the exact
nonce to return `AlreadyRelayed`, and preserves the original submission error
when a recheck returns 0, is invalid, fails, or times out. Lean models the
classification of these RPC observations, not the original error payload or
the 30-second deadline. A loopback test also checks that pending Iris
exhaustion returns `AttestationTimeout` before destination RPC.

These are separate evidence layers. A freshly generated matrix can faithfully
encode a wrong transition, and a Lean proof over the right model can coexist
with a wrong Rust branch. Tests of the selector and individual SDK branches
are not [whole-trace Rust correspondence](https://github.com/suchapalaver/cctp-rs/issues/186).
Neither layer proves that Iris chose the correct source-transaction row, that
an attestation is authentic, that the configured RPC serves the stated chain,
or that retries or concurrent invocations are safe.

TLA+ or Alloy would add another model translation without expanding the useful
state space for this finite decision system, so they are not used in this
slice. Iris currently exposes `failed` without a machine-readable reason that
distinguishes expiry. The model represents expiry explicitly as a protocol
outcome, while production correspondence stops at the observable `failed`
category. Iris classification and authenticity remain assumed.

## The redundancy layers

Mapped to the checklist in issue #11:

1. **Type system and memory safety (Rust).** Already enforced in
   production, independent of this directory: `DomainId` and
   `FinalityThreshold` are closed enums so invalid wire values cannot be
   represented; `TransferMode` makes invalid fee/finality/hook combinations
   unrepresentable; `CctpV2Route::new` is a fallible constructor rejecting
   unsupported chains, self-routes, and mainnet/testnet mixes; `UsdcAmount`
   confines six-decimal parsing to one boundary; parser rejection categories
   are exact `ParseMessageError` variants correspondence-tested against Lean,
   while standalone conversions use `InvalidDomainId` and
   `InvalidFinalityThreshold`.
   Memory safety is Rust's; the crate contains no `unsafe`.
2. **Lean specification and proof.** The modules above. All proofs are
   `sorry`-free and re-checked by `lake build` in CI.
3. **Readable reference implementation.** The Lean model doubles as the
   executable reference: `Message.decode`/`Message.encode`, `isValidRoute`,
   `lifecycleStep`, and `selectAttestation` are written for clarity and
   actually execute — the fixture generator runs them on every relevant
   vector.
4. **Tests and examples.** The generator emits message accept/reject vectors,
   exhaustive modeled chain-pair route verdicts, lifecycle transitions, Iris
   selection scenarios, and chain/domain classifications. Rust tests replay
   them against the production parser, route constructor, and attestation
   selector. Message vectors are self-checked against the model during
   generation. A separate deterministic Proptest suite generates arbitrary
   message fields and malformed wire mutations, shrinks counterexamples, and
   persists regression seeds; this explores the production implementation but
   does not strengthen or replace the Lean proofs.
5. **Equivalence/correspondence checking.** The same fixture tests are the
   equivalence check between production Rust and the reference model: finite
   parser edge cases plus the exhaustive Cartesian product of every modeled
   bridge/unsupported chain value.
6. **Security properties.** Canonicality (above) is the security property:
   accepting a non-canonical recipient word is unreachable in the model,
   and the fixtures pin the production parser to the same behavior. The
   zero-nonce footgun is modeled as `hasPlaceholderNonce` and exercised by
   the `solana_source_placeholder_nonce` vector.
7. **End-to-end interaction invariants.** Route construction and the
   attestation/mint decision lifecycle are inside the model/correspondence
   boundary. External liveness, Iris authenticity, RPC truth, deployed
   contract behavior, and transaction inclusion remain assumed.
8. **AI-assisted proof workflow.** See below.
9. **Trusted computing base.** See below.
10. **Process and documentation.** The proven/tested/assumed table below
    is part of the review checklist for protocol-parsing changes
    (see Maintenance).

## Proven vs tested vs assumed

**Proven** (Lean theorems, re-checked by CI on every change under
`verification/`):

| Claim | Theorem |
|---|---|
| `DomainId` u32 conversion round-trips and is canonical/injective on exactly the 31 modeled IDs | `DomainId.fromU32_toU32`, `DomainId.toU32_of_fromU32`, `DomainId.toU32_injective` |
| Solana, Sui, Aptos, Starknet, and Stellar are exactly the non-EVM domains | `DomainId.isEvm_eq_false_iff` |
| `FinalityThreshold` accepts exactly 1000/2000, fast = 1000, standard = 2000 | `FinalityThreshold.fromU32_toU32`, `toU32_of_fromU32`, `toU32_fast`, `toU32_standard` |
| Fast transfer modes — and only they — request threshold 1000; modes without an explicit cap send zero `maxFee`; hook variants preserve hook data; forwarding is limited to typed Standard/Fast forwarding variants | `TransferMode.finality_wire_value`, `maxFee_eq_zero_of_no_explicit_fee_cap`, `hookData_isSome_iff`, `isForwarding_iff` |
| Valid routes have supported endpoints with modeled domains, distinct chains, matching environments, and symmetric validity | `Chain.domainId_isSome_eq_supportsCctpV2`, `valid_route_domains`, `valid_route_source_ne_destination`, `valid_route_same_environment`, `valid_route_symmetric` |
| USDC support has exactly the bridge-support boundary; EURC support cannot escape that boundary | `Chain.supportsUsdc_eq_supportsCctpV2`, `Chain.supportsEurc_implies_supportsCctpV2` |
| Only a header with the all-zero placeholder nonce enters the source-event state; that state cannot submit mint; mint submission requires the canonical-attestation/unused-destination path; pre-received and race-lost paths converge to already relayed; terminal failure/outcome states cannot transition | `observe_source_event_iff_placeholder`, `placeholder_event_cannot_submit_mint`, `mint_submitted_only_from_required`, `mint_required_only_after_destination_unused`, `already_relayed_paths`, `terminal_states_do_not_transition` |
| Any usable complete Iris entry selects ready; without one, any pending entry keeps polling | `usable_complete_selects_ready`, `pending_selected_when_no_usable` |
| Big-endian field encoding round-trips; every byte string is the canonical encoding of its value | `natOfBe_beBytes`, `beBytes_natOfBe` |
| `bytes32` EVM-address words decode iff canonically zero-padded, and decoding is strict | `decodeAddressWord_encodeAddressWord`, `encodeAddressWord_of_decode` |
| Full-message parsing requires supported header/body version 1 and EVM padding only where the header's source/destination domains are EVM; non-EVM body words are preserved raw | `MessageHeader.WellFormed`, `BurnBody.WellFormed`, `Message.bodyWordsValid`, `Message.decode_encode`, `Message.encode_of_decode` |
| A parsed message requests Fast Transfer exactly when its raw minimum is at most 1000. Executed finality and all burn-body fields, including fees and hooks, are independent of this classification. | `Message.isFastTransfer_iff_min_le_1000`, `Message.isFastTransfer_execution_independent`, `Message.isFastTransfer_body_independent` |
| Header, burn body, and full message decode∘encode = id on well-formed version-1 values | `MessageHeader.decode_encode`, `BurnBody.decode_encode`, `Message.decode_encode` |
| Accepted raw bytes re-encode byte-for-byte (strict canonical parser); parser injective on accepted inputs | `MessageHeader.encode_of_decode`, `BurnBody.encode_of_decode`, `Message.encode_of_decode`, `Message.decode_injective` |

**Tested** (Lean-generated fixtures replayed against production Rust, plus
the existing unit suite):

| Claim | Where |
|---|---|
| Production `DomainId::from_u32` / `is_evm` / serde names match the model over domains 0–38 and sentinels | `domain_id_conversion_matches_lean_model` |
| Production `FinalityThreshold::from_u32` matches the model | `finality_threshold_conversion_matches_lean_model` |
| Production `TransferMode` dispatch matches the model | `transfer_mode_dispatch_matches_lean_model` |
| Production bridge support, `NamedChain::is_testnet`, and chain→domain mappings match the model; parser-only domains are outside the bridge-chain image | `chain_classification_matches_lean_model` |
| `CctpV2Route::new` matches the model over every pair of modeled supported and unsupported chains | `route_validity_matches_lean_model` |
| Production Iris normalization/selection matches the Lean model for empty, every singleton, and every ordered pair of modeled missing/non-empty status/data combinations | `bridge::v2::tests::lifecycle_model_correspondence::iris_selection_matches_lean_model` |
| Generated v1/v2 wire states partition into the exact typed operational category; arbitrary longer v2 sibling lists preserve Ready > Pending > Malformed > Failed > Empty precedence under reordering | `protocol::attestation::tests`, `bridge::v2::tests::select_v2_attestation` property suites |
| Synthetic RPC tests check the exact `usedNonces` calldata for `is_message_received`, `wait_for_receive`, and `mint_if_needed`, reject malformed and placeholder messages before RPC, and cover timeout, prior relay, submission, nonce races, and unrelated failures | `bridge::v2::tests::mint_if_needed_lifecycle` |
| Real v1/v2 `get_attestation` HTTP polling rejects status-inconsistent and present-but-empty payloads with typed errors; v2 preserves complete/valid-pending/malformed/failed multi-message precedence | `tests/attestation_normalization.rs`, `tests/v2_multi_message_attestation.rs` |
| Production parser accepts the model's accept vectors with identical fields, re-encodes byte-for-byte, hashes to `keccak256(raw)` | `accepted_messages_parse_to_lean_model_fields` |
| Header, full-message and summary Fast flags agree with Lean at 0, 1, 999, 1000, 1001, 2000 and the largest u32. Rust also checks JSON output and exact enum conversion while varying execution and hooks. | `accepted_messages_parse_to_lean_model_fields`, `fast_request_uses_the_raw_minimum`, `test_transfer_kind_uses_requested_finality_not_max_fee` |
| Production parser rejects the model's reject vectors, including unsupported header/body versions, naming the offending field or version | `rejected_messages_fail_to_parse` |
| Independently generated canonical headers, burn bodies, and full messages preserve every field and re-encode byte-for-byte; generated truncations, unsupported versions, unknown domains, and non-canonical EVM words return the exact typed parser error without panicking | `src/protocol/message_parser_properties.rs` |
| Real Circle Iris message (Arbitrum→Base) parses identically in model and production | first accept vector |
| Non-EVM source/destination body words are retained as `bytes32`, with EVM address projections omitted from summaries where misleading | `solana_source_placeholder_nonce`, `starknet_destination_caller_set`, and `stellar_source_standard_transfer` vectors; `src/protocol/message.rs` unit tests |
| Lean executable domain/network tables and production Rust independently match the committed Circle authority snapshot, including bidirectional membership, environments, bridge/parse-only classification, capabilities, USDC/EURC addresses, and v2 contract addresses | `tests/authority_oracle.rs`; mismatch-injection test proves each comparator rejects a changed input |

**Assumed** (outside the model; documented, not checked here):

| Assumption | Notes |
|---|---|
| `keccak256` (alloy implementation) is correct | The model does not define hashing; the Rust test checks `message_hash() == keccak256(raw)` using alloy itself. |
| Alloy's `NamedChain` variants, equality, and `is_testnet()` classification are correct | Lean pins this crate's expected classification; correspondence tests detect drift but do not verify Alloy. |
| Circle Iris authentically returns the canonical message; the on-chain `MessageSent` event has a zeroed nonce | The model prevents the placeholder-event state from authorizing mint and tests selection of Iris data, but cannot verify Circle's signature service or the source RPC. |
| Iris `failed` means expired vs another terminal cause | Iris does not expose a machine-readable reason in the response modeled by this crate. Lean represents expiry explicitly; Rust correspondence maps only the observable `failed` category. |
| Destination RPC reports the true nonce status | Rust checks the length and value of the response. A well-formed 0 or 1 can still misrepresent the current contract state. |
| Finality timing, fee quotes, relayer behavior, RPC providers | Out of scope for these slices. |
| Circle's published tables and the reviewed SDK-policy mapping are correct | The independent oracle makes this assumption explicit and detects repository drift from the captured authority; it cannot establish that the authority or its human interpretation matches deployed reality. |

## Trusted computing base

Everything below is **unverified** and trusted:

- **Alloy** (primitives, providers, contract bindings), its `keccak256`, and
  `alloy_chains::NamedChain` identity/environment behavior.
- **reqwest / tokio / HTTP stack** and Circle Iris itself.
- **Chain RPC providers, relayers, and the CCTP contracts' bytecode.**
- **rustc / LLVM and the Lean 4 compiler, kernel, and `lake`** — a
  miscompilation or kernel bug is outside every layer here.
- **The correspondence gap**: Lean models *a specification of* the Rust
  code, not the Rust code. The fixture tests narrow this gap empirically;
  they cannot close it. The independent authority oracle catches shared
  domain/network/capability/address-table mistakes relative to the captured
  authority, but shared semantic mistakes outside that artifact remain
  possible.
- **The property-testing gap**: generated Rust cases exercise arbitrary message
  fields, hook lengths, fee words, malformed wire mutations, attestation payload
  bytes, present-empty values, and longer sibling arrays beyond the finite Lean
  fixtures. Fixed seeds make runs deterministic, while persisted shrunk
  regressions can be promoted into named examples. These tests provide
  reproducible counterexamples, not proofs, and cannot establish parser
  correctness for every input, Iris authenticity, liveness, or deployed-contract
  behavior.
- **Hardware, OS, CI infrastructure.**

## Formal-verification failure modes (and mitigations)

- **Proving the wrong theorem.** The highest risk. Mitigation: theorem
  statements are deliberately short and human-reviewable; this README names
  each one and what it is supposed to mean; PR review for changes under
  `verification/` must read the *statements*, not the proofs.
- **Weakening the proof target.** A PR could relax `WellFormed` or a
  decoder check and the proofs would still pass. Mitigation: the fixture
  diff in CI — weakening the model changes the generated vectors or the
  model's verdicts, which shows up as a fixture diff and a failing Rust
  correspondence test.
- **Fixture staleness.** The committed JSON could be edited by hand or
  left stale. Mitigation: CI regenerates and `git diff --exit-code`s it;
  the generator self-checks every vector against the model before emitting.
- **Spec/implementation divergence on unexercised inputs.** Fixtures are
  finite. Mitigation: vectors target the boundaries the proofs identify
  (length cutoffs, padding bytes, domain-table gaps, max values); extend
  them when a new edge case is found rather than only fixing the code.
- **Silent scope shrinkage.** "Verified" drifting into marketing.
  Mitigation: the proven/tested/assumed table above is the only claim
  surface; README and AGENTS.md link here instead of restating it.

## AI-assisted proof workflow

AI tooling (Claude or similar) may draft Lean specs, proofs, and fixtures.
The controls that make that safe:

- **Humans review theorem statements and model definitions** — the
  `def`s and `theorem` signatures in `CctpSpec/` are the trust surface.
  Proof *bodies* need less scrutiny: the Lean kernel checks them.
- **CI re-checks everything** (`lake build` + fixture diff + Rust
  correspondence) on every PR touching `verification/`, so an AI-generated
  change cannot weaken the target without a visible diff in model
  definitions, fixtures, or both.
- **No proof-surface escape hatches** may be committed: `sorry`/`admit`
  (holes), `axiom` (assumption without proof), `native_decide` (trusts the
  compiled evaluator instead of the kernel), or `@[implemented_by]` (swaps
  the executable behind a definition, which would let the fixture generator
  diverge from the verified model). `lake build` only warns on `sorry`, so
  CI greps for all of these and fails hard. Two near-misses are *not* on
  the deny list because the toolchain itself rejects them: Lean 3's
  `constant` command does not exist in Lean 4 (any use is a syntax error,
  so `lake build` fails), and its successor `opaque` requires an
  `Inhabited`/`Nonempty` witness, so `opaque h : False`-style unproven
  assumptions do not elaborate. Any `.lean` change runs the full
  `lake build` in CI, so unparseable or non-elaborating declarations
  cannot land even though the grep does not name them.

## Maintenance

When **adding a CCTP domain** (see also AGENTS.md "Adding chain support"):

1. Add the variant to `DomainId` in `verification/CctpSpec/Domain.lean`
   (constructor, `toU32`, `fromU32`, `jsonName`, and `isEvm` if non-EVM).
   The conversion theorems re-prove automatically (`cases`-based); a typo
   in the table fails `lake build`.
2. Extend `domainSweep` in `Fixtures.lean` if the new ID exceeds 27.
3. Regenerate fixtures (command above) and commit the diff.
4. `cargo nextest run --test lean_model_correspondence` — it fails until
   the Rust `DomainId` table agrees with the model.

When **changing v2 bridge chain support** (`src/chain/v2.rs`): update the
closed chain table, environment classification, and domain mapping in
`CctpSpec/Route.lean`; re-run `lake build`; regenerate the fixtures; and run
the Rust correspondence test. A parser-only domain needs no `Chain` variant
unless it becomes representable at the bridge route boundary.

When **changing v2 attestation selection or mint race handling**
(`src/bridge/v2.rs`): update `CctpSpec/Lifecycle.lean`, re-check the theorem
statements, regenerate fixtures, and run both the lifecycle-filtered library
tests and the deterministic `v2_multi_message_attestation` integration test.
When changing raw Iris DTO normalization (`src/protocol/attestation.rs`), also
run `tests/attestation_normalization.rs`; present-but-empty payloads are tested
in Rust because the Lean presence abstraction distinguishes only missing from
non-empty bytes.

When **changing message parsing** (`src/protocol/message.rs`): change the
model in `CctpSpec/Message.lean` to match, re-prove (`lake build`),
regenerate fixtures, and update the proven/tested/assumed table if the
contract itself moved. If a proof becomes unprovable, that is the point —
the change broke round-trip or canonicality, and the PR should explain why
that is acceptable before weakening the theorem.

When **only Rust internals change** (no wire-format change): nothing to do
here; the correspondence test keeps passing.

## Roadmap (next slices, in rough priority order)

1. **`UsdcAmount` decimal parsing**: six-decimal grammar, overflow, and
   display round-trip.
2. **Live non-EVM samples**: add captured Circle Iris fixtures for Solana or
   Starknet once available, so the modeled raw-word behavior is pinned to
   real cross-domain traffic in addition to synthetic vectors.
