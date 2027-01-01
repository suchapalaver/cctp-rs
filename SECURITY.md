# Security policy

## Report a problem

[Report a vulnerability privately](https://github.com/suchapalaver/cctp-rs/security/advisories/new).
Use this channel for unexpected approvals, possible loss of funds, incorrect
transfer status, compromised artifacts and other security concerns.

Include the crate version, affected API, network, expected behavior and a
minimal reproduction using synthetic data. Redact wallet identifiers and RPC
URLs. Never send keys, seed phrases, credentials or signed transactions.
Do not move funds to demonstrate a problem.

## EURC safety notice

[Read the guidance for 7.2.0 through 9.1.0](https://github.com/suchapalaver/cctp-rs/issues/235).
Stop EURC execution and [upgrade to 9.1.1](https://github.com/suchapalaver/cctp-rs/security/advisories/GHSA-vrc2-5pwr-2735).
Review any source-chain allowance granted to the USDC
messenger. A failed burn can leave a successful approval in place. Upgrading
the library cannot revoke an allowance. The notice tracks affected releases
and corrective packages. Check the resolved version in your lockfile.

## How maintainers handle an incident

1. **Triage and contain.** Assign an owner and record the timeline. Prioritize
   ongoing exposure, unintended authorization, incorrect settlement reports
   and release compromise. Preserve a private record of sensitive evidence.
   Warn users promptly when they can take protective action. Provide a safe
   workaround even if the fix is pending.
2. **Establish impact.** Inspect checksum-verified published crates, signed
   tags, examples and downstream tools. Identify affected versions, networks,
   prerequisites, persistent effects and recovery options. Separate observed
   behavior from possible harm. Reproduce with isolated RPC and HTTP mocks.
   Coordinate with affected maintainers privately where appropriate.
3. **Correct and review.** Use a signed topic branch and PR. Keep emergency
   patches small and evaluate each supported release line independently.
   Test rejection before signing or network access, preserve legitimate
   flows and obtain independent review. Check compatibility with the published
   version. Explain any behavior change in the changelog.
4. **Verify the package.** Review the packaged files, locked and fresh
   dependency graphs and unfiltered RustSec results. Run the release dry run.
   Follow [the repository release rules](AGENTS.md#dependency-audits-and-releases)
   for any existing exception. A green CI run cannot authorize risk acceptance.
   Verify the exact signed tag, published checksum and downstream resolution.
   Remove any one-release acceptance immediately after use.
5. **Disclose and follow up.** Publish the affected ranges, workarounds,
   residual risks and verified fixed versions in the
   [GitHub advisory](https://docs.github.com/en/code-security/security-advisories/working-with-repository-security-advisories/about-repository-security-advisories)
   and release notes. Assess [RustSec submission](https://rustsec.org/contributing.html)
   and CVE eligibility. Consider [yanking](https://doc.rust-lang.org/cargo/commands/cargo-yank.html)
   only after weighing downstream breakage and replacement availability.
   Existing lockfiles can retain yanked versions. Record root cause, corrective
   actions and the evidence needed to close each item.

## Before advertising an executable asset route

Verify both directions against Circle's current deployment, token, spender,
entry contract, fee and domain trust documentation. Compare calldata with
independently sourced vectors. Exercise failure and recovery paths. Before
claiming end-to-end support, record an authorized funded testnet round trip
and verify the destination outcome. Keep address lookup, simulated dispatch,
proof coverage and live transfer evidence distinct. If execution remains
unverified, expose metadata only and reject unsafe execution locally.
