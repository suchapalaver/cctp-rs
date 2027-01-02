-- SPDX-FileCopyrightText: 2025 Semiotic AI, Inc.
-- SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
--
-- SPDX-License-Identifier: Apache-2.0

import CctpSpec
import Lean.Data.Json

/-!
# Correspondence fixture generation

Builds the JSON test vectors consumed by the Rust correspondence test
(`tests/lean_model_correspondence.rs`). Every message vector is checked
against the Lean model during generation: accept vectors must round-trip
through `Message.decode`/`Message.encode`, reject vectors must decode to
`none`. A vector that disagrees with the model aborts generation, so the
committed fixture file can only ever contain the model's own verdicts.

Regenerate with `lake exe gen_vectors > ../tests/fixtures/lean/cctp_v2_vectors.json`
from the `verification/` directory.
-/

namespace CctpSpec.Fixtures

open Lean (Json ToJson toJson)

/-! ## Hex helpers -/

private def hexDigit (n : Nat) : Char :=
  if n < 10 then Char.ofNat ('0'.toNat + n) else Char.ofNat ('a'.toNat + n - 10)

def hexOfBytes (bs : List UInt8) : String :=
  bs.foldl (fun s b => s.push (hexDigit (b.toNat / 16)) |>.push (hexDigit (b.toNat % 16))) "0x"

private def hexVal (c : Char) : Nat :=
  if '0' ≤ c ∧ c ≤ '9' then c.toNat - '0'.toNat
  else if 'a' ≤ c ∧ c ≤ 'f' then c.toNat - 'a'.toNat + 10
  else if 'A' ≤ c ∧ c ≤ 'F' then c.toNat - 'A'.toNat + 10
  else 0

private def ofHexChars : List Char → List UInt8
  | hi :: lo :: rest => UInt8.ofNat (hexVal hi * 16 + hexVal lo) :: ofHexChars rest
  | _ => []

/-- Parses a (known-good) hex literal, with or without a `0x` prefix. -/
def ofHex (s : String) : List UInt8 :=
  let cs := s.toList
  ofHexChars (if s.startsWith "0x" then cs.drop 2 else cs)

/-! ## Byte-string construction helpers -/

/-- A canonical EVM `bytes32` word: 12 zero bytes then the 20-byte address. -/
def evmWord (addr20 : List UInt8) : List UInt8 :=
  List.replicate 12 0 ++ addr20

def zeroWord : List UInt8 := List.replicate 32 0

def repeatByte (b : UInt8) (n : Nat) : List UInt8 := List.replicate n b

/-- Overwrites `patch` into `bs` starting at byte `start`. -/
def setSlice (bs patch : List UInt8) (start : Nat) : List UInt8 :=
  bs.take start ++ patch ++ bs.drop (start + patch.length)

/-! ## Shared addresses (mirrors the Rust unit-test fixtures) -/

def usdcAddr : List UInt8 := ofHex "75faf114eafb1bdbe2f0316df893fd58ce46aa4d"
def usdcAddr2 : List UInt8 := ofHex "a2d2a41577ce14e20a6c2de999a8ec2bd9fe34af"
def addrA : List UInt8 := ofHex "8fe6b999dc680ccfdd5bf7eb0974218be2542daa"
def addrB : List UInt8 := ofHex "7f7d081724f0240c64c9e01cde4626602f9a0192"
def addrC : List UInt8 := ofHex "1234567890abcdef1234567890abcdef12345678"
def solanaTokenWord : List UInt8 := repeatByte 0xcd 32
def solanaSenderWord : List UInt8 := repeatByte 0xef 32
def suiTokenWord : List UInt8 := repeatByte 0x8a 32
def suiSenderWord : List UInt8 := repeatByte 0x8b 32
def starknetRecipientWord : List UInt8 := repeatByte 0x42 32
def stellarTokenWord : List UInt8 := repeatByte 0xac 32
def stellarSenderWord : List UInt8 := repeatByte 0xbe 32

/-- A real canonical CCTP v2 message (Arbitrum → Base, 1 USDC) captured from
Circle Iris; also used in the Rust unit tests in `src/protocol/message.rs`. -/
def realCircleRaw : List UInt8 := ofHex
  "0000000100000003000000062f3cb13cf4a6103f9e3b256495b08c4e05630fcba639565d199ed420a5f2be010000000000000000000000008fe6b999dc680ccfdd5bf7eb0974218be2542daa0000000000000000000000008fe6b999dc680ccfdd5bf7eb0974218be2542daa0000000000000000000000000000000000000000000000000000000000000000000007d0000007d00000000100000000000000000000000075faf114eafb1bdbe2f0316df893fd58ce46aa4d0000000000000000000000007f7d081724f0240c64c9e01cde4626602f9a019200000000000000000000000000000000000000000000000000000000000f42400000000000000000000000007f7d081724f0240c64c9e01cde4626602f9a0192000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000"

/-! ## Message vectors -/

structure AcceptVector where
  name : String
  comment : String
  message : Message

structure RejectVector where
  name : String
  comment : String
  rejectKind : String
  bytes : List UInt8

private def mkHeader (version : Nat) (src dst : DomainId)
    (nonce sender recipient caller : List UInt8) (minFin finExec : Nat) :
    MessageHeader :=
  { version, sourceDomain := src, destinationDomain := dst, nonce, sender,
    recipient, destinationCaller := caller, minFinalityThreshold := minFin,
    finalityThresholdExecuted := finExec }

private def mkBody (version : Nat) (burnToken mintRecipient : List UInt8)
    (amount : Nat) (messageSender : List UInt8)
    (maxFee feeExecuted expirationBlock : Nat) (hookData : List UInt8) :
    BurnBody :=
  { version, burnToken, mintRecipient, amount, messageSender, maxFee,
    feeExecuted, expirationBlock, hookData }

def fastWithHookMessage : Message :=
  { header := mkHeader 1 .ethereum .linea (repeatByte 0x11 32) (evmWord addrA)
      (evmWord addrB) (evmWord addrC) 1000 1000
    body := mkBody 1 (evmWord usdcAddr2) (evmWord addrB) 2500000 (evmWord addrA) 150 25 12345678
      (ofHex "deadbeefcafe") }

/-- Fast finality with no fee cap: finality, not fee presence, determines the
transfer kind. -/
def zeroFeeFastMessage : Message :=
  { header := mkHeader 1 .ethereum .base (repeatByte 0x44 32) (evmWord addrA)
      (evmWord addrB) zeroWord 1000 1000
    body := mkBody 1 (evmWord usdcAddr2) (evmWord addrB) 1000000 (evmWord addrA) 0 0 0 [] }

/-- Standard finality with a deployment fee cap: a nonzero maxFee does not
turn the message into Fast Transfer. -/
def feeSwitchStandardMessage : Message :=
  { header := mkHeader 1 .sei .base (repeatByte 0x55 32) (evmWord addrA)
      (evmWord addrB) zeroWord 2000 2000
    body := mkBody 1 (evmWord usdcAddr2) (evmWord addrB) 1000000 (evmWord addrA) 42 0 0 [] }

def solanaSourceMessage : Message :=
  { header := mkHeader 1 .solana .base zeroWord (repeatByte 0xab 32)
      (evmWord addrB) zeroWord 2000 2000
    body := mkBody 1 solanaTokenWord (evmWord addrB) 1000000 solanaSenderWord 0 0 0 [] }

def suiSourceMessage : Message :=
  { header := mkHeader 1 .sui .base (repeatByte 0x08 32) suiSenderWord
      (evmWord addrB) zeroWord 2000 2000
    body := mkBody 1 suiTokenWord (evmWord addrB) 2000000 suiSenderWord 0 0 0 [] }

def starknetDestinationMessage : Message :=
  { header := mkHeader 1 .ethereum .starknetTestnet (repeatByte 0x22 32)
      (evmWord addrA) (repeatByte 0x42 32) (repeatByte 0x77 32) 1000 2000
    body := mkBody 1 (evmWord usdcAddr2) starknetRecipientWord 1 (evmWord addrA) 0 0 0 [] }

def stellarSourceMessage : Message :=
  { header := mkHeader 1 .stellar .ethereum (repeatByte 0x33 32)
      stellarSenderWord (evmWord addrC) zeroWord 2000 2000
    body := mkBody 1 stellarTokenWord (evmWord addrC) 123456 stellarSenderWord 0 0 0 [] }

def maxValuesMessage : Message :=
  { header := mkHeader 1 .base .avalanche (repeatByte 0xff 32) (evmWord addrC)
      (evmWord addrA) zeroWord 0 1500
    body := mkBody 1 (evmWord usdcAddr2) (evmWord addrA) (2 ^ 256 - 1) (evmWord addrC) (2 ^ 256 - 1)
      (2 ^ 256 - 1) (2 ^ 256 - 1) [0x00] }

def minimalMessage : Message :=
  { header := mkHeader 1 .arbitrum .unichain zeroWord zeroWord zeroWord
      zeroWord 2000 2000
    body := mkBody 1 zeroWord zeroWord 0 zeroWord 0 0 0 [] }

/-- Nonce and destination caller that are zero in every byte but the last.
Pins the all-bytes semantics of the placeholder-nonce and permissionless
flags: a parser that inspected only a prefix of the word would
misclassify both. -/
def almostZeroWord : List UInt8 := List.replicate 31 0 ++ [0x01]

def mixedBoundaryWordsMessage : Message :=
  { header := mkHeader 1 .optimism .polygon almostZeroWord (evmWord addrA)
      (evmWord addrB) almostZeroWord 2000 2000
    body := mkBody 1 (evmWord usdcAddr) (evmWord addrB) 42 (evmWord addrA) 0 0 0 [] }

def acceptVectors : Except String (List AcceptVector) := do
  let realCircle ←
    match Message.decode realCircleRaw with
    | some m =>
      if m.encode == realCircleRaw then
        pure (AcceptVector.mk "real_circle_arbitrum_to_base"
          "Captured from Circle Iris: 1 USDC, Arbitrum to Base, standard finality, permissionless."
          m)
      else
        throw "real Circle message did not re-encode to its raw bytes"
    | none => throw "real Circle message failed to decode in the Lean model"
  pure <| [
    realCircle,
    ⟨"fast_with_hook_ethereum_to_linea",
      "Fast finality requested and executed, destination caller set, fee fields populated, hook data present.",
      fastWithHookMessage⟩,
    ⟨"zero_fee_fast_ethereum_to_base",
      "Fast finality with zero maxFee; transfer kind comes from the header threshold.",
      zeroFeeFastMessage⟩,
    ⟨"fee_switch_standard_sei_to_base",
      "Standard finality with nonzero maxFee; fee presence must not imply Fast Transfer.",
      feeSwitchStandardMessage⟩,
    ⟨"solana_source_placeholder_nonce",
      "Non-EVM source domain: raw 32-byte sender word without EVM padding, all-zero placeholder nonce, permissionless.",
      solanaSourceMessage⟩,
    ⟨"sui_source_standard_transfer",
      "Current non-EVM source domain: raw token and sender words, EVM destination recipient.",
      suiSourceMessage⟩,
    ⟨"starknet_destination_caller_set",
      "Non-EVM destination domain: raw recipient and caller words, fast requested but standard executed.",
      starknetDestinationMessage⟩,
    ⟨"stellar_source_standard_transfer",
      "Non-EVM source domain newly covered by the domain table: raw token and sender words, EVM destination recipient.",
      stellarSourceMessage⟩,
    ⟨"max_values_numeric_fields",
      "Maximum uint256 amounts and fees. The zero minimum requests Fast despite having no exact threshold enum.",
      maxValuesMessage⟩,
    ⟨"minimal_all_zero",
      "Exactly 376 bytes: zero addresses, zero amount, no hook data.",
      minimalMessage⟩,
    ⟨"mixed_boundary_words",
      "Nonce and destination caller zero in all bytes except the last: neither a placeholder nonce nor permissionless, pinning the all-bytes zero check.",
      mixedBoundaryWordsMessage⟩
  ] ++ [1, 999, 1001, 4294967295].map fun minimum =>
    ⟨s!"requested_minimum_{minimum}",
      "Raw requested minimum with a fee cap and hook. Only the minimum determines transfer kind.",
      { fastWithHookMessage with header := { fastWithHookMessage.header with
          minFinalityThreshold := minimum
          finalityThresholdExecuted := if minimum == 1 then 1000 else 2000 } }⟩

def rejectVectors : List RejectVector :=
  let minimal := minimalMessage.encode
  let fwh := fastWithHookMessage.encode
  [
    ⟨"empty", "Zero-length input.", "too_short_header", []⟩,
    ⟨"header_minus_one_byte", "147 bytes: one short of a full header.",
      "too_short_header", List.replicate 147 0⟩,
    ⟨"header_only", "A valid 148-byte header with no body.",
      "too_short_body", minimalMessage.header.encode⟩,
    ⟨"message_minus_one_byte", "375 bytes: one short of the minimum message.",
      "too_short_body", minimal.take 375⟩,
    ⟨"unknown_source_domain_4", "Domain 4 is Noble, currently CCTP V1 legacy-only.",
      "unknown_source_domain", setSlice minimal (beBytes 4 4) 4⟩,
    ⟨"unknown_destination_domain_999", "Domain 999 is far beyond the current table.",
      "unknown_destination_domain", setSlice minimal (beBytes 4 999) 8⟩,
    ⟨"unknown_destination_domain_20", "Domain 20 is a gap in Circle's table.",
      "unknown_destination_domain", setSlice minimal (beBytes 4 20) 8⟩,
    ⟨"unsupported_header_version_7", "Header version 7 is not a supported CCTP v2 wire format.",
      "unsupported_header_version", setSlice minimal (beBytes 4 7) 0⟩,
    ⟨"unsupported_body_version_9", "Burn body version 9 is not a supported CCTP v2 wire format.",
      "unsupported_body_version", setSlice minimal (beBytes 4 9) 148⟩,
    ⟨"non_canonical_burn_token_first_pad_byte",
      "First padding byte of the burn_token word set to 0xff.",
      "non_canonical_burn_token", setSlice fwh [0xff] (148 + 4)⟩,
    ⟨"non_canonical_burn_token_last_pad_byte",
      "Last (12th) padding byte of the burn_token word set to 0x01.",
      "non_canonical_burn_token", setSlice fwh [0x01] (148 + 4 + 11)⟩,
    ⟨"non_canonical_mint_recipient_pad_byte",
      "First padding byte of the mint_recipient word set to 0xff.",
      "non_canonical_mint_recipient", setSlice fwh [0xff] (148 + 36)⟩,
    ⟨"non_canonical_message_sender_pad_byte",
      "First padding byte of the message_sender word set to 0xff.",
      "non_canonical_message_sender", setSlice fwh [0xff] (148 + 100)⟩
  ]

/-! ## Constant-conversion vectors -/

/-- Two past the largest modeled domain ID, derived from the model's own
table (completeness enforced by `DomainId.mem_all`) so the sweep cannot go
stale when a domain is added. -/
def domainSweepBound : Nat :=
  (DomainId.all.map DomainId.toU32).foldl Nat.max 0 + 2

def domainSweep : List Nat :=
  List.range domainSweepBound ++ [100, 999, 4294967295]

def finalitySweep : List Nat :=
  [0, 500, 999, 1000, 1001, 1500, 2000, 2001, 3000, 4294967295]

def transferModes : List TransferMode := [
  .standard,
  .standardWithFee 42,
  .fast 150,
  .standardWithHook (ofHex "deadbeef"),
  .standardWithFeeAndHook 314159 (ofHex "cafe"),
  .fastWithHook 98765432109876543210 [0x00],
  .standardForwarded 58843,
  .fastForwarded 60123
]

/-! ## Route-validity vectors -/

/-- Exhaustive matrix over every modeled chain pair. This covers supported
routes, self-routes, cross-environment routes, and representative unsupported
chains without hand-selecting only the expected verdicts. -/
def routePairs : List (Chain × Chain) :=
  Chain.all.flatMap fun source =>
    Chain.all.map fun destination => (source, destination)

/-! ## Checked mint trace examples -/

section

-- Kernel reduction of a full fixed-width message takes more than the default depth.
set_option maxRecDepth 4096

private def mintScope : MintScope :=
  ⟨.ethereumMainnet, .lineaMainnet, fastWithHookMessage.header.nonce,
    ⟨fastWithHookMessage.encode, [0x22]⟩⟩

private def observedAttempt (scope : MintScope) (readOn : Chain) (nonce : List UInt8)
    (payload : MintPayload) (outcome : MintAttemptOutcome) : List MintObservation :=
  [.requestAttestation, .iris ⟨.complete, scope.payload⟩, .nonceRead readOn nonce .unused,
   .mintAttempt scope.destination payload outcome]

private def observedMint (scope : MintScope) (readOn : Chain) (nonce : List UInt8)
    (submitted : MintPayload) : List MintObservation :=
  observedAttempt scope readOn nonce submitted .submitted

private theorem matching_mint_is_reachable :
    mintScope.run (observedMint mintScope .lineaMainnet mintScope.nonce mintScope.payload) =
      some .mintSubmitted := by decide +kernel

private theorem another_nonce_cannot_authorize_the_mint :
    mintScope.run (observedMint mintScope .lineaMainnet (repeatByte 0x33 32) mintScope.payload) =
      none := by decide +kernel

-- Linea mainnet and Sepolia have the same domain ID; the read must still be rejected.
private theorem another_environment_cannot_authorize_the_mint :
    mintScope.run (observedMint mintScope .lineaSepolia mintScope.nonce mintScope.payload) =
      none := by decide +kernel

private theorem a_sibling_attestation_cannot_be_substituted :
    mintScope.run (observedMint mintScope .lineaMainnet mintScope.nonce
      { mintScope.payload with attestation := [0x33] }) = none := by decide +kernel

-- This row passes the selector's presence check and matches the expected bytes,
-- but is not a decodable message. Neither fact is sufficient for authorization.
private theorem nonempty_malformed_bytes_cannot_authorize_the_mint :
    let scope := { mintScope with payload := ⟨[1], [0x22]⟩ }
    selectAttestation [(SelectedIrisRow.mk .complete scope.payload).presence] = .ready ∧
      scope.run (observedMint scope .lineaMainnet scope.nonce scope.payload) = none := by decide

private theorem a_decodable_placeholder_cannot_authorize_the_mint :
    let scope : MintScope := ⟨.arbitrumMainnet, .unichainMainnet, zeroWord,
      ⟨minimalMessage.encode, [0x22]⟩⟩
    scope.run (observedMint scope .unichainMainnet scope.nonce scope.payload) = none := by
  decide +kernel

private def candidateAttempt : List MintObservation :=
  observedAttempt mintScope .lineaMainnet mintScope.nonce mintScope.payload .possibleRelayError

private def afterRecheck (chain : Chain) (outcome : NonceReadOutcome) : Option LifecycleState :=
  mintScope.run (candidateAttempt ++ [.nonceRead chain mintScope.nonce outcome])

private theorem candidate_error_is_not_receipt :
    mintScope.run candidateAttempt = some .awaitingRelayRecheck := by decide +kernel

private theorem used_preflight_needs_no_attempt :
    mintScope.run [.requestAttestation, .iris ⟨.complete, mintScope.payload⟩,
      .nonceRead .lineaMainnet mintScope.nonce .used] = some .alreadyRelayed := by decide +kernel

private theorem used_recheck_reports_receipt :
    afterRecheck .lineaMainnet .used = some .alreadyRelayed := by decide +kernel

private theorem unsuccessful_rechecks_leave_the_attempt_failed :
    afterRecheck .lineaMainnet .unused = some .failed ∧
    afterRecheck .lineaMainnet .unavailable = some .failed := by decide +kernel

private theorem positive_recheck_on_another_environment_is_rejected :
    afterRecheck .lineaSepolia .used = none := by decide +kernel

end

/-! ## Bridge lifecycle vectors -/

/-- Exhaustive state/event matrix, including invalid transitions. -/
def lifecycleTransitions : List (LifecycleState × LifecycleEvent) :=
  LifecycleState.all.flatMap fun state =>
    LifecycleEvent.all.map fun event => (state, event)

/-- Exhaustive Iris selection inputs through response arrays of length two.
Length two is the smallest bound that exercises every precedence interaction:
usable vs pending, usable vs failed, pending vs failed, and malformed complete
vs pending. Payload-presence booleans mean non-empty bytes; Rust normalization
tests cover the additional present-but-empty wire state. -/
def attestationSelectionScenarios : List (List AttestationEntry) :=
  [[]] ++
  AttestationEntry.all.map (fun entry => [entry]) ++
  AttestationEntry.all.flatMap fun first =>
    AttestationEntry.all.map fun second => [first, second]

/-! ## JSON encoding -/

private def str (s : String) : Json := Json.str s

private def optFinalityJson : Option FinalityThreshold → Json
  | some t => str t.jsonName
  | none => Json.null

def domainVectorJson (n : Nat) : Json :=
  match DomainId.fromU32 n with
  | some d => Json.mkObj [("u32", toJson n), ("valid", toJson true),
      ("name", str d.jsonName), ("is_evm", toJson d.isEvm),
      ("bridge_supported", toJson (Chain.isBridgeDomain d))]
  | none => Json.mkObj [("u32", toJson n), ("valid", toJson false)]

def finalityVectorJson (n : Nat) : Json :=
  match FinalityThreshold.fromU32 n with
  | some t => Json.mkObj [("u32", toJson n), ("valid", toJson true),
      ("name", str t.jsonName)]
  | none => Json.mkObj [("u32", toJson n), ("valid", toJson false)]

def transferModeJson (m : TransferMode) : Json :=
  Json.mkObj [
    ("mode", str m.jsonName),
    ("min_finality_threshold", toJson m.finalityThreshold.toU32),
    ("is_fast", toJson m.isFast),
    ("is_forwarding", toJson m.isForwarding),
    ("max_fee", str (toString m.maxFee)),
    ("hook_data", match m.hookData? with
      | some h => str (hexOfBytes h)
      | none => Json.null)
  ]

def chainVectorJson (chain : Chain) : Json :=
  Json.mkObj [
    ("chain", str chain.jsonName),
    ("supports_cctp_v2", toJson chain.supportsCctpV2),
    ("is_testnet", toJson chain.isTestnet),
    ("supports_fast_transfer", toJson chain.supportsFastTransfer),
    ("supports_forwarding_service", toJson chain.supportsForwardingService),
    ("supports_usdc", toJson chain.supportsUsdc),
    ("supports_eurc", toJson chain.supportsEurc),
    ("domain_id", match chain.domainId? with
      | some domain => toJson domain.toU32
      | none => Json.null),
    ("domain_name", match chain.domainId? with
      | some domain => str domain.jsonName
      | none => Json.null)
  ]

def routeVectorJson (pair : Chain × Chain) : Json :=
  let (source, destination) := pair
  Json.mkObj [
    ("source", str source.jsonName),
    ("destination", str destination.jsonName),
    ("valid", toJson (isValidRoute source destination))
  ]

def lifecycleTransitionJson (pair : LifecycleState × LifecycleEvent) : Json :=
  let (state, event) := pair
  Json.mkObj [
    ("state", str state.jsonName),
    ("event", str event.jsonName),
    ("next_state", match lifecycleStep state event with
      | some next => str next.jsonName
      | none => Json.null)
  ]

private def attestationStatusName : ModelAttestationStatus → String
  | .complete => "complete"
  | .pending => "pending"
  | .pendingConfirmations => "pending_confirmations"
  | .failed => "failed"

def attestationEntryJson (entry : AttestationEntry) : Json :=
  Json.mkObj [
    ("status", str (attestationStatusName entry.status)),
    ("has_message", toJson entry.hasMessage),
    ("has_attestation", toJson entry.hasAttestation)
  ]

def attestationSelectionJson (entries : List AttestationEntry) : Json :=
  Json.mkObj [
    ("entries", Json.arr (entries.map attestationEntryJson).toArray),
    ("expected", str (selectAttestation entries).jsonName)
  ]

def headerJson (h : MessageHeader) : Json :=
  Json.mkObj [
    ("version", toJson h.version),
    ("source_domain", toJson h.sourceDomain.toU32),
    ("source_domain_name", str h.sourceDomain.jsonName),
    ("destination_domain", toJson h.destinationDomain.toU32),
    ("destination_domain_name", str h.destinationDomain.jsonName),
    ("nonce", str (hexOfBytes h.nonce)),
    ("sender", str (hexOfBytes h.sender)),
    ("recipient", str (hexOfBytes h.recipient)),
    ("destination_caller", str (hexOfBytes h.destinationCaller)),
    ("min_finality_threshold", toJson h.minFinalityThreshold),
    ("finality_threshold_executed", toJson h.finalityThresholdExecuted)
  ]

def bodyJson (b : BurnBody) : Json :=
  Json.mkObj [
    ("version", toJson b.version),
    ("burn_token", str (hexOfBytes b.burnToken)),
    ("mint_recipient", str (hexOfBytes b.mintRecipient)),
    ("amount", str (toString b.amount)),
    ("message_sender", str (hexOfBytes b.messageSender)),
    ("max_fee", str (toString b.maxFee)),
    ("fee_executed", str (toString b.feeExecuted)),
    ("expiration_block", str (toString b.expirationBlock)),
    ("hook_data", str (hexOfBytes b.hookData))
  ]

def derivedJson (m : Message) : Json :=
  Json.mkObj [
    ("message_len_bytes", toJson m.encode.length),
    ("has_placeholder_nonce", toJson m.header.hasPlaceholderNonce),
    ("is_permissionless", toJson m.header.isPermissionless),
    ("requested_finality", optFinalityJson m.header.requestedFinality),
    ("attested_finality", optFinalityJson m.header.attestedFinality),
    ("is_fast_transfer", toJson m.isFastTransfer),
    ("has_hooks", toJson m.body.hasHooks)
  ]

def acceptVectorJson (v : AcceptVector) : Json :=
  Json.mkObj [
    ("name", str v.name),
    ("comment", str v.comment),
    ("raw", str (hexOfBytes v.message.encode)),
    ("header", headerJson v.message.header),
    ("body", bodyJson v.message.body),
    ("derived", derivedJson v.message)
  ]

def rejectVectorJson (v : RejectVector) : Json :=
  Json.mkObj [
    ("name", str v.name),
    ("comment", str v.comment),
    ("raw", str (hexOfBytes v.bytes)),
    ("reject_kind", str v.rejectKind)
  ]

/-- Builds the full fixture document, self-checking every message vector
against the Lean model's verdict first. -/
def fixturesJson : Except String Json := do
  let accepts ← acceptVectors
  for v in accepts do
    unless Message.decode v.message.encode == some v.message do
      throw s!"accept vector '{v.name}' failed the model round-trip check"
  for v in rejectVectors do
    unless Message.decode v.bytes == none do
      throw s!"reject vector '{v.name}' unexpectedly decodes in the model"
  pure <| Json.mkObj [
    ("_meta", Json.mkObj [
      ("description", str "Lean-model-generated CCTP v2 correspondence vectors. DO NOT EDIT BY HAND."),
      ("generator", str "verification/: lake exe gen_vectors > ../tests/fixtures/lean/cctp_v2_vectors.json")
    ]),
    ("domain_vectors", Json.arr (domainSweep.map domainVectorJson).toArray),
    ("finality_vectors", Json.arr (finalitySweep.map finalityVectorJson).toArray),
    ("transfer_mode_vectors", Json.arr (transferModes.map transferModeJson).toArray),
    ("chain_vectors", Json.arr (Chain.all.map chainVectorJson).toArray),
    ("route_vectors", Json.arr (routePairs.map routeVectorJson).toArray),
    ("lifecycle_transition_vectors",
      Json.arr (lifecycleTransitions.map lifecycleTransitionJson).toArray),
    ("attestation_selection_vectors",
      Json.arr (attestationSelectionScenarios.map attestationSelectionJson).toArray),
    ("accept_message_vectors", Json.arr (accepts.map acceptVectorJson).toArray),
    ("reject_message_vectors", Json.arr (rejectVectors.map rejectVectorJson).toArray)
  ]

end CctpSpec.Fixtures
