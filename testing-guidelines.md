# Testing cctp-rs

Start with the failure a caller would observe. Pick the smallest test that
can reproduce it, and get the expected result from a source independent of
the code under test.

## Which test should I write?

| Question | Test to use | Example |
| --- | --- | --- |
| What should happen for one important input? | Write a focused example beside the implementation. Check the exact value or typed error and its fields. | A zero polling interval returns `CctpError::InvalidConfig(ConfigError::PollingIntervalZero)`. |
| Do several named inputs exercise the same rule? | Use an `rstest` table with one assertion pattern and a descriptive name per case. | Compare supported and unsupported source chains for Fast Transfer. |
| Does a rule hold across a large input space? | Use a property test with an independent calculation or invariant. | For a forwarding quote, the planned burn must cover the recipient and fees, and one unit less must fall short. |
| Does the exact representation matter? | Use an `insta` snapshot for stable, reviewable output. Inspect the diff before accepting changes. | Pin the Iris host, path and query string. Exclude credentials and volatile values. |
| Does behavior depend on a sequence of external responses? | Drive the real client against a local HTTP or RPC mock. Check requests, outcomes and forbidden calls. | Return pending then complete from Iris, or verify that an invalid route fails before RPC. |
| Must a safety rule hold for every modeled state? | Prove it in Lean and exercise the Rust implementation with generated correspondence vectors. | A placeholder burn event cannot authorize a mint. |
| Do the SDK and model agree with Circle? | Compare each separately with the reviewed authority snapshot. | Check a domain ID, token address or directional capability. |
| Has an external service changed? | Use an ignored, read-only live smoke test. | Check that sandbox and mainnet Iris fee responses still decode. |
| Can a real transfer settle? | Use an explicitly authorized funded testnet run. | Observe approval, burn, canonical attestation and destination receipt or an already-relayed outcome. |

Keep short wire examples inline when spelling, field presence or JSON types
are the point. In an Iris fee response, `"high": "59052"` and `"high": 59052`
exercise different inputs. An `rstest` case can contain either literal.
Serializing the SDK type to build both fixtures could hide a wire mismatch.
Share a fixture when multiple tests need the same larger payload or its
provenance matters.

## Test behavior, not diagnostic prose

Use types for commands, states, and outcomes in test helpers. Convert to text
at the CLI or wire boundary so the test still exercises the real parser.
Assert on text only when the text itself is the contract.

Use a typed error and its fields for library failures. In subprocess tests,
check the exit code and observable effects (RPC requests, writes, or saved
files). Keep stdout and stderr in assertion messages for debugging; don't
use fragments of their prose to identify outcomes. For URLs, inspect the
scheme, host, path and query instead of searching the serialized URL.

The required Clippy check rejects `str::contains`, `str::starts_with`, and
`str::ends_with` via `clippy.toml`, including on `String` and across multiline
assertions in the targets Clippy checks. Rustdoc examples still need review;
CI does not run Clippy over their bodies. Collection membership such as
`Vec::contains` is unaffected.
An actual text contract (for example, a credential must not appear anywhere
in a diagnostic) or intentional production text parsing can use a narrowly
scoped `#[expect(clippy::disallowed_methods, reason = "...")]`. Prefer exact
comparisons or snapshots for documented display formats. Don't work around
the lint with a regex or another spelling of a substring check on prose: the
compiler guard covers the named methods, not every equivalent expression.

## Make property failures reproducible

Follow the [fee properties](src/protocol/amount_fee_properties.rs) and
[parser properties](src/protocol/message_parser_properties.rs).

1. Set `RngSeed::Fixed` and an explicit case budget. Existing suites
   use 512 cases. Keep `FileFailurePersistence::WithSource("regressions")`
   so Proptest saves failing seeds beside the source file for replay.
2. Generate valid inputs directly and include boundary values. For invalid
   inputs, change one condition at a time. Prefer strategies that preserve
   the intended condition while shrinking. Heavy filtering can exhaust the
   rejection budget or obscure the smallest failing case.
3. Keep expectations independent. For example, select the expected fee
   from the generated low, medium and high inputs. Calling
   `ForwardingFee::at` on both sides would hide a swapped tier. Sample
   fieldless protocol enums with `enum_strategy` and iterate explicitly when every
   variant must run in each test.
4. On failure, save the test name, seed and smallest failing input. Rerun
   the failing test with the same lockfile and strategy. Turn the shrunk
   input into a named regression test, confirm it fails before the fix,
   then run it and the original property after the fix. Review any generated
   `.regressions` file for sensitive data before committing it.

## Keep the sources of truth separate

Property tests sample Rust behavior. Lean proves statements about its model.
Correspondence tests compare Rust with model outputs on selected inputs.
Both implementations can share a mistake, so keep the
[Circle authority snapshot](scripts/fixtures/circle_cctp_protocol_snapshot.json)
independent of Rust and Lean. Property tests complement both the proofs and
the authority checks.

For model changes, follow the [Lean guide](verification/README.md) to build
the proofs, regenerate vectors and review the fixture diff. Check the
[verification claims](verification/architecture.md) when coverage changes.
Treat live protocol drift as a prompt to investigate and track an issue.
Review the published changes before refreshing the snapshot.

## Run the right checks

**Pull requests and pushes to main.** Keep the default suite deterministic.
Local mock servers need loopback access. Tests must run without external
services, wallets or credentials. Run these commands from the repository root.

```sh
cargo test --locked --all-features
cargo test --locked --lib amount_fee_properties
cargo test --locked --test authority_oracle --test lean_model_correspondence
python3 -B -m unittest discover -s scripts/tests -p 'test_*.py'
```

The first command includes the next two focused Rust suites. The Python
suite checks maintenance scripts and the links to this guide.

**Live services.** Mark tests that call external APIs with `#[ignore]`.
Keep local mock tests enabled by default. The scheduled and
manual Live CCTP Fee Smoke workflow runs the `live_` tests in
[transfer_fees.rs](tests/transfer_fees.rs) without a wallet. Run just those
tests locally with the same filter.

```sh
cargo test --locked --test transfer_fees live_ --all-features -- --ignored
```

**Funded testnets.** Keep these runs out of CI. Follow the
[testnet instructions](README.md#live-testnet-testing) with a dedicated
testnet wallet. Keep keys and RPC credentials in an untracked local
environment and redact them from logs, fixtures and PRs. Set
`EXECUTE_TRANSFER=false` for the preflight, which still reads balances
from live RPC endpoints. Verify the networks, recipient, amount and gas
before setting `EXECUTE_TRANSFER=true` for a single authorized command.
The examples check token allowance and may submit an approval during
that execution.
