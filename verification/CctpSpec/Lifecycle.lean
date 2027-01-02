-- SPDX-FileCopyrightText: 2026 Joseph Livesey <jlivesey@gmail.com>
--
-- SPDX-License-Identifier: Apache-2.0

import CctpSpec.Message

/-!
# CCTP v2 attestation and mint lifecycle

An executable safety model for the lifecycle driven by `CctpV2Bridge` after a
burn transaction has been submitted. The model distinguishes the placeholder
message visible in the source-chain event from the canonical message returned
by Iris, and models both ways a permissionless relayer can win the destination
race.

This is a per-invocation safety model, not a liveness proof. Iris, RPC
providers, deployed contracts, relayers, and transaction inclusion remain in
the trusted computing base.
-/

namespace CctpSpec

inductive LifecycleState where
  | burnSubmitted
  | placeholderEventObserved
  | awaitingAttestation
  | canonicalAttestationReady
  | mintRequired
  | mintSubmitted
  | alreadyRelayed
  | attestationExpired
  | unavailable
  | failed
deriving DecidableEq, Repr

namespace LifecycleState

def all : List LifecycleState :=
  [.burnSubmitted, .placeholderEventObserved, .awaitingAttestation,
   .canonicalAttestationReady, .mintRequired, .mintSubmitted,
   .alreadyRelayed, .attestationExpired, .unavailable, .failed]

theorem mem_all (state : LifecycleState) : state ∈ all := by
  cases state <;> decide

def jsonName : LifecycleState → String
  | .burnSubmitted => "burn_submitted"
  | .placeholderEventObserved => "placeholder_event_observed"
  | .awaitingAttestation => "awaiting_attestation"
  | .canonicalAttestationReady => "canonical_attestation_ready"
  | .mintRequired => "mint_required"
  | .mintSubmitted => "mint_submitted"
  | .alreadyRelayed => "already_relayed"
  | .attestationExpired => "attestation_expired"
  | .unavailable => "unavailable"
  | .failed => "failed"

/-- Terminal for one bridge invocation. A caller may start a later invocation
after an unavailable response; that retry is outside this transition system. -/
def isTerminal : LifecycleState → Bool
  | .mintSubmitted | .alreadyRelayed | .attestationExpired | .unavailable
  | .failed => true
  | _ => false

end LifecycleState

inductive LifecycleEvent where
  | observePlaceholderEvent
  | requestCanonicalAttestation
  | irisPending
  | irisComplete
  | irisExpired
  | irisUnavailable
  | irisFailed
  | destinationReceived
  | destinationUnused
  | submitMint
  /-- After a submission error, a second destination read confirmed that
  the same attested nonce was used. This abstracts over the relayer's identity. -/
  | relayerWonRace
  /-- Submission failed without a confirmed receipt, including an unused
  nonce or a failed destination recheck. -/
  | mintFailed
deriving DecidableEq, Repr

namespace LifecycleEvent

def all : List LifecycleEvent :=
  [.observePlaceholderEvent, .requestCanonicalAttestation, .irisPending,
   .irisComplete, .irisExpired, .irisUnavailable, .irisFailed,
   .destinationReceived, .destinationUnused, .submitMint,
   .relayerWonRace, .mintFailed]

theorem mem_all (event : LifecycleEvent) : event ∈ all := by
  cases event <;> decide

def jsonName : LifecycleEvent → String
  | .observePlaceholderEvent => "observe_placeholder_event"
  | .requestCanonicalAttestation => "request_canonical_attestation"
  | .irisPending => "iris_pending"
  | .irisComplete => "iris_complete"
  | .irisExpired => "iris_expired"
  | .irisUnavailable => "iris_unavailable"
  | .irisFailed => "iris_failed"
  | .destinationReceived => "destination_received"
  | .destinationUnused => "destination_unused"
  | .submitMint => "submit_mint"
  | .relayerWonRace => "relayer_won_race"
  | .mintFailed => "mint_failed"

end LifecycleEvent

/-- One valid lifecycle transition. `none` means that the event is invalid in
the current state. Direct Iris lookup from `burnSubmitted` models the normal
SDK path; observing the placeholder event first is an optional diagnostic path. -/
def lifecycleStep : LifecycleState → LifecycleEvent → Option LifecycleState
  | .burnSubmitted, .observePlaceholderEvent => some .placeholderEventObserved
  | .burnSubmitted, .requestCanonicalAttestation => some .awaitingAttestation
  | .placeholderEventObserved, .requestCanonicalAttestation => some .awaitingAttestation
  | .awaitingAttestation, .irisPending => some .awaitingAttestation
  | .awaitingAttestation, .irisComplete => some .canonicalAttestationReady
  | .awaitingAttestation, .irisExpired => some .attestationExpired
  | .awaitingAttestation, .irisUnavailable => some .unavailable
  | .awaitingAttestation, .irisFailed => some .failed
  | .canonicalAttestationReady, .destinationReceived => some .alreadyRelayed
  | .canonicalAttestationReady, .destinationUnused => some .mintRequired
  | .mintRequired, .submitMint => some .mintSubmitted
  | .mintRequired, .relayerWonRace => some .alreadyRelayed
  | .mintRequired, .mintFailed => some .failed
  | _, _ => none

/-- Accepts a source-event message into the diagnostic placeholder state only
when its modeled header carries the all-zero v2 placeholder nonce. -/
def observeSourceEvent (header : MessageHeader) : Option LifecycleState :=
  if header.hasPlaceholderNonce then some .placeholderEventObserved else none

theorem observe_source_event_iff_placeholder (header : MessageHeader) :
    observeSourceEvent header = some .placeholderEventObserved ↔
      header.hasPlaceholderNonce = true := by
  simp [observeSourceEvent]

/-- A source-event placeholder can never authorize a destination mint. -/
theorem placeholder_event_cannot_submit_mint :
    lifecycleStep .placeholderEventObserved .submitMint = none := rfl

/-- A pending Iris reply or a shortcut from burn submission cannot make an
attestation ready. Only completion while awaiting attestation can. -/
theorem ready_only_after_iris_completion {state event}
    (h : lifecycleStep state event = some .canonicalAttestationReady) :
    state = .awaitingAttestation ∧ event = .irisComplete := by
  cases state <;> cases event <;> simp_all [lifecycleStep]

/-- The final transition of a modeled successful submission. -/
theorem mint_submitted_only_from_required {state event}
    (h : lifecycleStep state event = some .mintSubmitted) :
    state = .mintRequired ∧ event = .submitMint := by
  cases state <;> cases event <;> simp_all [lifecycleStep]

theorem mint_required_only_after_destination_unused {state event}
    (h : lifecycleStep state event = some .mintRequired) :
    state = .canonicalAttestationReady ∧ event = .destinationUnused := by
  cases state <;> cases event <;> simp_all [lifecycleStep]

/-- Both permissionless-relayer races converge to the same successful result. -/
theorem already_relayed_paths :
    lifecycleStep .canonicalAttestationReady .destinationReceived =
      some .alreadyRelayed ∧
    lifecycleStep .mintRequired .relayerWonRace = some .alreadyRelayed := by
  decide

/-- Expired, unavailable, failed, already-relayed, and submitted outcomes do
not authorize further transitions within the invocation. -/
theorem terminal_states_do_not_transition {state}
    (h : state.isTerminal = true) (event : LifecycleEvent) :
    lifecycleStep state event = none := by
  cases state <;> cases event <;> simp_all [LifecycleState.isTerminal, lifecycleStep]

/-! ## Authorization over complete traces -/

/-- Execute a single invocation from the submitted burn. An invalid transition
rejects the whole trace. The events concern one selected burn and destination;
this abstract executor does not check that identity or validate Iris bytes. -/
def runLifecycle (events : List LifecycleEvent) : Option LifecycleState :=
  events.foldlM lifecycleStep .burnSubmitted

private theorem runLifecycle_append (events rest : List LifecycleEvent) :
    runLifecycle (events ++ rest) =
      (runLifecycle events).bind (fun state => rest.foldlM lifecycleStep state) := by
  simp [runLifecycle, List.foldlM_append]

private theorem runLifecycle_snoc (events : List LifecycleEvent) (event : LifecycleEvent) :
    runLifecycle (events ++ [event]) =
      (runLifecycle events).bind (fun state => lifecycleStep state event) := by
  simp [runLifecycle_append]

/-- In a non-initial state, the last event must have reached that state from a
successful prefix of the same trace. -/
theorem invocation_last_step {α : Type} {step : LifecycleState → α → Option LifecycleState}
    {events state} (h : events.foldlM step .burnSubmitted = some state)
    (notInitial : state ≠ .burnSubmitted) :
    ∃ history prior event, events = history ++ [event] ∧
      history.foldlM step .burnSubmitted = some prior ∧ step prior event = some state := by
  rcases List.eq_nil_or_concat events with rfl | ⟨history, event, eventsEq⟩
  · exact (notInitial (Option.some.inj h).symm).elim
  · rw [List.concat_eq_append] at eventsEq
    rw [eventsEq] at h
    have takeLast : (history.foldlM step .burnSubmitted).bind (fun prior => step prior event) =
        some state := by simpa [List.foldlM_append] using h
    obtain ⟨prior, priorRun, last⟩ := Option.bind_eq_some_iff.mp takeLast
    exact ⟨history, prior, event, eventsEq, priorRun, last⟩

private theorem runLifecycle_last_step {events state}
    (h : runLifecycle events = some state) (notInitial : state ≠ .burnSubmitted) :
    ∃ history prior event, events = history ++ [event] ∧
      runLifecycle history = some prior ∧ lifecycleStep prior event = some state :=
  invocation_last_step h notInitial

/-- No reachable ready state lacks an actual completion event in the trace. -/
theorem ready_trace_ends_in_completion {events}
    (h : runLifecycle events = some .canonicalAttestationReady) :
    ∃ history, runLifecycle history = some .awaitingAttestation ∧
      events = history ++ [.irisComplete] := by
  obtain ⟨history, prior, event, eventsEq, priorRun, step⟩ :=
    runLifecycle_last_step h (by decide)
  obtain ⟨rfl, rfl⟩ := ready_only_after_iris_completion step
  exact ⟨history, priorRun, eventsEq⟩

/-- Every accepted submission trace reaches the waiting state, then sees an
Iris completion, an unused nonce observation, and a submission, in that
order. Pending replies can appear in the earlier history but cannot replace
completion. -/
theorem mint_trace_requires_ordered_authorization {events}
    (h : runLifecycle events = some .mintSubmitted) :
    ∃ history, runLifecycle history = some .awaitingAttestation ∧
      events = history ++ [.irisComplete, .destinationUnused, .submitMint] := by
  obtain ⟨beforeSend, prior, send, eventsEq, beforeSendRun, sendStep⟩ :=
    runLifecycle_last_step h (by decide)
  obtain ⟨rfl, rfl⟩ := mint_submitted_only_from_required sendStep
  obtain ⟨beforeRead, prior, read, beforeSendEq, beforeReadRun, readStep⟩ :=
    runLifecycle_last_step beforeSendRun (by decide)
  obtain ⟨rfl, rfl⟩ := mint_required_only_after_destination_unused readStep
  obtain ⟨history, historyRun, beforeReadEq⟩ := ready_trace_ends_in_completion beforeReadRun
  exact ⟨history, historyRun, by simp [eventsEq, beforeSendEq, beforeReadEq, List.append_assoc]⟩

/-- Even if a later state were added, accepting `submitMint` itself may not
bypass the submission outcome. -/
private theorem submit_event_yields_mint_submitted {state next}
    (h : lifecycleStep state .submitMint = some next) : next = .mintSubmitted := by
  cases state <;> simp_all [lifecycleStep]

/-- No accepted trace can contain a submission without also containing the
completion in its authorization history. -/
theorem accepted_submit_has_prior_completion {events state}
    (h : runLifecycle events = some state) (submitted : .submitMint ∈ events) :
    .irisComplete ∈ events := by
  obtain ⟨history, rest, rfl⟩ := List.mem_iff_append.mp submitted
  rw [List.append_cons, runLifecycle_append] at h
  obtain ⟨afterSend, sendRun, _⟩ := Option.bind_eq_some_iff.mp h
  rw [runLifecycle_snoc] at sendRun
  obtain ⟨_, _, sendStep⟩ := Option.bind_eq_some_iff.mp sendRun
  have sendState := submit_event_yields_mint_submitted sendStep
  subst afterSend
  rw [← runLifecycle_snoc] at sendRun
  obtain ⟨earlier, _, authorized⟩ := mint_trace_requires_ordered_authorization sendRun
  rw [List.append_cons, authorized]
  simp

/-- The authorization proof is not vacuous: a pending reply can be followed
by a completion and a successful submission. -/
theorem delayed_attestation_can_authorize_mint :
    runLifecycle [.requestCanonicalAttestation, .irisPending, .irisComplete,
      .destinationUnused, .submitMint] = some .mintSubmitted := by
  decide

/-! ## Iris multi-message selection -/

inductive ModelAttestationStatus where
  | complete
  | pending
  | pendingConfirmations
  | failed
deriving DecidableEq, Repr

structure AttestationEntry where
  status : ModelAttestationStatus
  hasMessage : Bool
  hasAttestation : Bool
deriving DecidableEq, Repr

namespace AttestationEntry

def isUsable (entry : AttestationEntry) : Bool :=
  entry.status == .complete && entry.hasMessage && entry.hasAttestation

def isPending (entry : AttestationEntry) : Bool :=
  (entry.status == .pending || entry.status == .pendingConfirmations) &&
    !entry.hasAttestation

def isMalformed (entry : AttestationEntry) : Bool :=
  (entry.status == .complete && !entry.isUsable) ||
  ((entry.status == .pending || entry.status == .pendingConfirmations) &&
    entry.hasAttestation) ||
  (entry.status == .failed && (entry.hasMessage || entry.hasAttestation))

def isFailed (entry : AttestationEntry) : Bool :=
  entry.status == .failed && !entry.hasMessage && !entry.hasAttestation

/-- Every status/data-presence combination used for exhaustive selection
vectors. -/
def all : List AttestationEntry :=
  [⟨.complete, false, false⟩, ⟨.complete, false, true⟩,
   ⟨.complete, true, false⟩, ⟨.complete, true, true⟩,
   ⟨.pending, false, false⟩, ⟨.pending, false, true⟩,
   ⟨.pending, true, false⟩, ⟨.pending, true, true⟩,
   ⟨.pendingConfirmations, false, false⟩,
   ⟨.pendingConfirmations, false, true⟩,
   ⟨.pendingConfirmations, true, false⟩,
   ⟨.pendingConfirmations, true, true⟩,
   ⟨.failed, false, false⟩, ⟨.failed, false, true⟩,
   ⟨.failed, true, false⟩, ⟨.failed, true, true⟩]

theorem mem_all (entry : AttestationEntry) : entry ∈ all := by
  cases entry with
  | mk status hasMessage hasAttestation =>
      cases status <;> cases hasMessage <;> cases hasAttestation <;> decide

/-- Normalization assigns every modeled non-empty-payload wire entry to exactly
one operational class. -/
theorem classification_unique (entry : AttestationEntry) :
    [entry.isUsable, entry.isPending, entry.isMalformed, entry.isFailed].count true = 1 := by
  cases entry with
  | mk status hasMessage hasAttestation =>
      cases status <;> cases hasMessage <;> cases hasAttestation <;> decide

end AttestationEntry

inductive AttestationSelection where
  | ready
  | pending
  | attestationMissing
  | messageMissing
  | unexpectedAttestation
  | unexpectedMessage
  | failed
  | empty
deriving DecidableEq, Repr

namespace AttestationSelection

def jsonName : AttestationSelection → String
  | .ready => "ready"
  | .pending => "pending"
  | .attestationMissing => "attestation_missing"
  | .messageMissing => "message_missing"
  | .unexpectedAttestation => "unexpected_attestation"
  | .unexpectedMessage => "unexpected_message"
  | .failed => "failed"
  | .empty => "empty"

end AttestationSelection

/-- Classifies a malformed non-empty payload combination. The fixture model
abstracts byte payloads as missing or non-empty; Rust unit tests separately
cover present-but-empty bytes. -/
def malformedSelection (entry : AttestationEntry) : AttestationSelection :=
  match entry.status with
  | .complete =>
      if !entry.hasAttestation then .attestationMissing else .messageMissing
  | .pending | .pendingConfirmations => .unexpectedAttestation
  | .failed =>
      if entry.hasAttestation then .unexpectedAttestation else .unexpectedMessage

/-- Mirrors the precedence in Rust `select_v2_attestation`: usable complete,
then any valid pending sibling, then malformed, then valid failed, then empty. -/
def selectAttestation (entries : List AttestationEntry) : AttestationSelection :=
  if entries.any AttestationEntry.isUsable then .ready
  else if entries.any AttestationEntry.isPending then .pending
  else match entries.find? AttestationEntry.isMalformed with
    | some entry => malformedSelection entry
    | none =>
        if entries.any AttestationEntry.isFailed then .failed else .empty

theorem usable_complete_selects_ready {entries : List AttestationEntry}
    (h : entries.any AttestationEntry.isUsable = true) :
    selectAttestation entries = .ready := by
  simp [selectAttestation, h]

theorem pending_selected_when_no_usable {entries : List AttestationEntry}
    (hUsable : entries.any AttestationEntry.isUsable = false)
    (hPending : entries.any AttestationEntry.isPending = true) :
    selectAttestation entries = .pending := by
  simp [selectAttestation, hUsable, hPending]

end CctpSpec
