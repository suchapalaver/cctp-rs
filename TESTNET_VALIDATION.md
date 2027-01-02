# Validate a CCTP v2 transfer on testnet

The [Standard](examples/testnet_validation.rs) and [Fast](examples/v2_fast_transfer.rs)
examples use the [same validation code](examples/common/mod.rs). Each funded run
burns 1 testnet USDC and uses the signing wallet as the destination recipient.
Fast Transfer fees can reduce the amount received.

## Prepare a dedicated test wallet

1. Copy `.env.example` to `.env`. Keep the file private. Set
   `TESTNET_PRIVATE_KEY` to a test-only key, even for the balance check.
   Keep `EXECUTE_TRANSFER` out of the file.
2. Choose the route. The defaults are Arbitrum Sepolia to Base Sepolia.
   See [Live Testnet Testing](README.md#live-testnet-testing) for supported
   `SOURCE_CHAIN` and `DESTINATION_CHAIN` aliases and Fast source restrictions.
3. Set `SOURCE_RPC_URL` and `DESTINATION_RPC_URL` to the corresponding HTTP
   endpoints, or configure `TESTNET_API_KEY` for the built-in Alchemy URLs.
   Both providers must report the expected chain ID.
4. Obtain at least 1 USDC on the source from [Circle's faucet](https://faucet.circle.com/)
   and native gas tokens on both networks. The examples check for at least
   0.001 native token on each chain. Actual gas costs vary.

### Optional overrides

For each side of the route, the examples use the first configured endpoint
in this order.

1. `SOURCE_RPC_URL` or `DESTINATION_RPC_URL` for that side.
2. A full URL for the selected chain in `ARBITRUM_SEPOLIA_RPC_URL`,
   `BASE_SEPOLIA_RPC_URL`, `SEPOLIA_RPC_URL`, `OPTIMISM_SEPOLIA_RPC_URL`,
   `AVALANCHE_FUJI_RPC_URL` or `POLYGON_AMOY_RPC_URL`.
3. An Alchemy endpoint built from `TESTNET_API_KEY`.

When switching routes, clear any full URLs that still point at the old route.
Use `SOURCE_USDC_ADDRESS` or `DESTINATION_USDC_ADDRESS` only to override
the built-in USDC address for a supported testnet. Verify the address before
authorizing a transfer.

## Run one mode

First run a read-only preflight. Replace `testnet_validation` with
`v2_fast_transfer` in both commands to test Fast Transfer.

```sh
EXECUTE_TRANSFER=false cargo run --locked --example testnet_validation
```

Confirm the route, token addresses, balances and recipient in the output.
Only when ready to spend testnet tokens, enable submission for one invocation.

```sh
EXECUTE_TRANSFER=true cargo run --locked --example testnet_validation
```

## Verify restart recovery in separate processes

Run the read-only preflight above first. For Ethereum Sepolia → Base Sepolia,
set `SOURCE_CHAIN=sepolia` and `DESTINATION_CHAIN=base-sepolia`. Use the same
route and wallet for `burn-only` and `resume`. Use a fresh checkpoint path
for a new transfer only.

**If `burn-only` fails after it may have submitted the burn, stop.** An empty
checkpoint or missing reply does not mean no burn happened. Keep the original
checkpoint and inspect the source wallet's transaction history. Do not burn
again with the same path or a new one.

```sh
# 1. Approve if needed, burn 1 testnet USDC, save the burn hash, and exit.
EXECUTE_TRANSFER=true cargo run --locked --example testnet_validation -- burn-only "$HOME/cctp-sepolia-burn.json"

# 2. In a fresh process, recover that exact burn and wait for destination receipt.
EXECUTE_TRANSFER=true cargo run --locked --example testnet_validation -- resume "$HOME/cctp-sepolia-burn.json"

# 3. Observe the exact nonce using the destination RPC only. Expect AlreadyRelayed.
EXECUTE_TRANSFER=false cargo run --locked --example testnet_validation -- verify "$HOME/cctp-sepolia-burn.json"
```

The checkpoint contains the source/destination chain IDs, public wallet address,
and original burn hash, not credentials. `burn-only` reserves it before any
submission and refuses to overwrite it or reuse a path with an existing mint
journal or receipt-evidence file. It saves the hash before waiting for confirmation and does not
contact Iris or mint. `resume` reads the source receipt, requires a single
`MessageSent` from the V2 transmitter, and selects its exact Iris attestation.
Before any possible mint, it saves the validated canonical message and its
burn/route binding in `burn.json.receipt`. It does not save the attestation or
private key. This evidence is only for observation; `resume` still selects
fresh attestation data before deciding whether to submit.

`verify` uses the saved route, the `.receipt` file, and the destination RPC
settings. It doesn't need a key, a source RPC URL, or Iris, and it doesn't
write files or submit transactions. Use the original checkpoint path. Do not
resume from a copy, hard link, or file symlink: sidecar names are derived from
the supplied path, and another name can miss the original mint journal. A
positive result means the configured
destination RPC reported the exact nonce as used, not that the transfer was
finalized or that a particular wallet minted it. If a later `verify` reports
the nonce as unused, treat receipt as unconfirmed. Keep the checkpoint and
sidecars and inspect the original burn and any known mint. A changed reply
is not by itself evidence of a reorg or permission to submit again.
Destination-only verification cannot detect a later source-chain reorg.

For older checkpoints without a `.receipt` file, record the evidence once
while the source RPC and Iris are available. This reads the chain without
signing or sending anything and writes only the local receipt evidence:

```sh
EXECUTE_TRANSFER=false cargo run --locked --example testnet_validation -- record-evidence "$HOME/cctp-sepolia-burn.json"
```

If the evidence is corrupt, or the newly attested nonce conflicts with saved
evidence or a recorded mint, stop and check the original transaction and route
first. Neither command overwrites a conflicting record. If the mint journal
produces an I/O error on open or read (other than a missing file on open),
`resume` and `record-evidence` stop before any destination nonce check or mint. `verify` does not read the
journal and can still report receipt when the saved evidence is valid. To
recover from a damaged evidence file, archive only that file and rerun
`record-evidence` after verifying the burn. Never remove the mint journal to
force a retry. A checksum detects corruption; these are still trusted local
files, not proof against a modified filesystem.

`resume` prepares and signs the mint locally and rechecks the destination
nonce before it creates a journal next to the checkpoint (`burn.json.mint`
for `burn.json`). A preparation or nonce-read failure before that point
submits nothing and leaves no new journal, so it can be retried. The journal
is armed immediately before broadcast and records the returned mint hash
against the burn and canonical nonce only if it matches the signed transaction.
Keep the journal alongside the checkpoint for retries.
If the exact nonce is already used, recovery reports `AlreadyRelayed` and
`PASSED`. Otherwise `resume` checks the recorded transaction and does not
resubmit while it is pending, missing from the RPC, or reverted. An incomplete
journal means submission may have happened. Keep the journal and inspect the
wallet's destination transaction history. If the output shows a prepared
transaction hash, use it as a lookup hint, not proof of broadcast. If the
mint settles, run `verify` with the original checkpoint. If you cannot establish what happened, stop:
absence from one RPC is not proof that the mint was never broadcast. Do not
delete the journal to force a retry. This guard covers attempts made by this
example with its journal intact; it does not track mints submitted by older
versions or other callers.

A live run can pass if a third party relays first; that does not verify that
this wallet signed a destination mint.

### Reproduce the directory-sync failure without funded endpoints

On Linux with `strace` and permission to trace child processes, run the local
fault test below. It uses loopback mocks and no real keys or funds:

```sh
cargo test --locked --example testnet_validation \
  common::restart_process::resume_requires_directory_sync_even_if_receipt_is_already_visible \
  -- --ignored --exact
```

The test injects `EIO` into the directory `fsync` after `.receipt` is visible,
then injects it again on retry. Neither failure permits mint preparation or
broadcast. This tests error handling, not power-loss durability.

## Interpret the result

- The Fast example checks the global Iris allowance before approval and quotes
  the route fee with a 20% buffer just before the burn.
- If token approval is needed, the example waits for its successful receipt
  before burning. It waits for the burn receipt before polling Iris. Each
  source transaction has a three-minute confirmation timeout.
- Both examples print the burn hash and Iris URL. The bridge uses the attested
  message to check for a prior relay before attempting a mint.
- `Mint submitted` means the RPC returned a transaction hash. Check the
  transaction receipt to learn whether that transaction executed or reverted.
- `PASSED` means the configured destination RPC reported the attested nonce
  as used. It does not identify the sender or prove finality. When the
  examples wait for receipt, they check immediately, then sleep five seconds
  after each unused reply, up to 60 checks. A separate six-minute deadline
  covers receipt reads, not the preceding mint preflight or submission.

If an operation times out, **do not repeat the burn**. Check the printed
transaction hashes in the corresponding explorers. For a successful burn,
use the original burn hash to [retrieve the attestation and check receipt](README.md#relayer-aware-patterns-v2).
A timeout can occur while a transaction or relay is still pending.

Record the commit, route, mode, hashes, prior relay or mint submission, and
final result. Remove credentials and private RPC URLs before sharing logs.
