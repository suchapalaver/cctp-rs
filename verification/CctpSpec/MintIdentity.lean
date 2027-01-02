-- SPDX-FileCopyrightText: 2027 Joseph Livesey <jlivesey@gmail.com>
--
-- SPDX-License-Identifier: Apache-2.0

import CctpSpec.Lifecycle
import CctpSpec.Route

/-!
# Identity checks for a single mint trace

Interpret observations for an invocation with a known canonical nonce. Like
exact SDK recovery after selecting a row, apply the Iris selector to that one
row, not to an array of unrelated burns. The expected payload is a parameter,
not evidence: a successful trace must obtain it from that complete row and
validate its bytes. This checks neither the source-transaction-to-row
correlation nor the authenticity of Iris or the configured RPC deployment.
-/

namespace CctpSpec

structure MintPayload where
  message : List UInt8
  attestation : List UInt8
  deriving DecidableEq, Repr

structure SelectedIrisRow where
  status : ModelAttestationStatus
  payload : MintPayload
  deriving DecidableEq, Repr

def SelectedIrisRow.presence (row : SelectedIrisRow) : AttestationEntry :=
  ⟨row.status, !row.payload.message.isEmpty, !row.payload.attestation.isEmpty⟩

/-- This only describes selector readiness. Nonempty bytes may still fail the
message decoder or fail to match the invocation. -/
theorem selected_row_ready_iff_complete (row : SelectedIrisRow) :
    selectAttestation [row.presence] = .ready ↔
      row.status = .complete ∧ row.payload.message ≠ [] ∧ row.payload.attestation ≠ [] := by
  rcases row with ⟨status, ⟨message, attestation⟩⟩
  cases status <;> cases message <;> cases attestation <;>
    simp [SelectedIrisRow.presence, selectAttestation, AttestationEntry.isUsable,
      AttestationEntry.isPending, AttestationEntry.isMalformed, AttestationEntry.isFailed,
      malformedSelection]

/-- Use chain identities, not just domain IDs: a mainnet and its testnet can
have the same CCTP domain. The RPC is assumed to serve the indicated chain. -/
structure MintScope where
  source : Chain
  destination : Chain
  nonce : List UInt8
  payload : MintPayload
  deriving DecidableEq, Repr

/-- Decode the canonical message and bind it to the route and known nonce.
Attestation bytes are not authenticated in this model. -/
def MintScope.matchesMessage (scope : MintScope) (bytes : List UInt8) : Bool :=
  match Message.decode bytes with
  | none => false
  | some message =>
      decide (isValidRoute scope.source scope.destination = true ∧
        scope.source.domainId? = some message.header.sourceDomain ∧
        scope.destination.domainId? = some message.header.destinationDomain ∧
        message.header.nonce = scope.nonce ∧ message.header.hasPlaceholderNonce = false)

theorem matched_message_identity {scope : MintScope} {bytes : List UInt8}
    (h : scope.matchesMessage bytes = true) :
    ∃ message, Message.decode bytes = some message ∧
      isValidRoute scope.source scope.destination = true ∧
      scope.source.domainId? = some message.header.sourceDomain ∧
      scope.destination.domainId? = some message.header.destinationDomain ∧
      message.header.nonce = scope.nonce ∧ message.header.hasPlaceholderNonce = false := by
  cases decoded : Message.decode bytes with
  | none => simp [MintScope.matchesMessage, decoded] at h
  | some message =>
      exact ⟨message, rfl, by simpa [MintScope.matchesMessage, decoded] using h⟩

def MintScope.acceptsRow (scope : MintScope) (row : SelectedIrisRow) : Prop :=
  selectAttestation [row.presence] = .ready ∧ row.payload = scope.payload ∧
    scope.matchesMessage row.payload.message = true

inductive NonceReadOutcome where
  | used
  | unused
  | unavailable
  deriving DecidableEq, Repr

def NonceReadOutcome.event : NonceReadOutcome → LifecycleEvent
  | .used => .destinationReceived
  | .unused => .destinationUnused
  | .unavailable => .destinationReadUnavailable

inductive MintAttemptOutcome where
  | submitted
  | possibleRelayError
  | failed
  deriving DecidableEq, Repr

def MintAttemptOutcome.event : MintAttemptOutcome → LifecycleEvent
  | .submitted => .submitMint
  | .possibleRelayError => .possibleRelayError
  | .failed => .mintFailed

/-- Inputs to a checked invocation. Preflight and recheck observations must
bind to the same chain and nonce; an error is not a nonce observation. -/
inductive MintObservation where
  | requestAttestation
  | iris (row : SelectedIrisRow)
  | nonceRead (destination : Chain) (nonce : List UInt8) (outcome : NonceReadOutcome)
  | mintAttempt (destination : Chain) (payload : MintPayload) (outcome : MintAttemptOutcome)
  deriving DecidableEq, Repr

def MintScope.event (scope : MintScope) : MintObservation → Option LifecycleEvent
  | .requestAttestation => some .requestCanonicalAttestation
  | .iris row =>
      match selectAttestation [row.presence] with
      | .ready =>
          if row.payload = scope.payload ∧ scope.matchesMessage row.payload.message = true
            then some .irisComplete else none
      | .pending | .empty => some .irisPending
      | .failed => some .irisFailed
      | _ => none
  | .nonceRead destination nonce outcome =>
      if destination = scope.destination ∧ nonce = scope.nonce then some outcome.event else none
  | .mintAttempt destination payload outcome =>
      if destination = scope.destination ∧ payload = scope.payload then some outcome.event else none

/-- Apply the existing lifecycle transition only after checking the inputs. -/
def MintScope.step (scope : MintScope) (state : LifecycleState) (event : MintObservation) :
    Option LifecycleState :=
  (scope.event event).bind (lifecycleStep state)

def MintScope.run (scope : MintScope) (trace : List MintObservation) : Option LifecycleState :=
  trace.foldlM scope.step .burnSubmitted

theorem checked_terminal_states_do_not_transition {scope : MintScope} {state : LifecycleState}
    (terminal : state.isTerminal = true) (observation : MintObservation) :
    scope.step state observation = none := by
  cases projected : scope.event observation with
  | none => simp [MintScope.step, projected]
  | some event => simp [MintScope.step, projected, terminal_states_do_not_transition terminal event]

private theorem completion_from_checked_row {scope : MintScope} {event : MintObservation}
    (h : scope.event event = some .irisComplete) :
    ∃ row, event = .iris row ∧ scope.acceptsRow row := by
  cases event with
  | requestAttestation => simp [MintScope.event] at h
  | iris row =>
      cases selection : selectAttestation [row.presence] <;>
        simp [MintScope.event, selection] at h
      exact ⟨row, rfl, selection, h⟩
  | nonceRead _ _ outcome => cases outcome <;> simp [MintScope.event, NonceReadOutcome.event] at h
  | mintAttempt _ _ outcome =>
      cases outcome <;> simp [MintScope.event, MintAttemptOutcome.event] at h

private theorem read_from_bound_nonce {scope : MintScope} {event : MintObservation}
    (outcome : NonceReadOutcome) (h : scope.event event = some outcome.event) :
    event = .nonceRead scope.destination scope.nonce outcome := by
  cases event with
  | requestAttestation => cases outcome <;> simp [MintScope.event, NonceReadOutcome.event] at h
  | iris row => cases outcome <;> cases selection : selectAttestation [row.presence] <;>
      simp [MintScope.event, NonceReadOutcome.event, selection] at h
  | nonceRead _ _ observed =>
      cases outcome <;> cases observed <;> simp [MintScope.event, NonceReadOutcome.event] at h <;>
        rw [h.1, h.2]
  | mintAttempt _ _ observed => cases outcome <;> cases observed <;>
      simp [MintScope.event, NonceReadOutcome.event, MintAttemptOutcome.event] at h

private theorem attempt_from_bound_payload {scope : MintScope} {event : MintObservation}
    (outcome : MintAttemptOutcome) (h : scope.event event = some outcome.event) :
    event = .mintAttempt scope.destination scope.payload outcome := by
  cases event with
  | requestAttestation => cases outcome <;> simp [MintScope.event, MintAttemptOutcome.event] at h
  | iris row => cases outcome <;> cases selection : selectAttestation [row.presence] <;>
      simp [MintScope.event, MintAttemptOutcome.event, selection] at h
  | nonceRead _ _ observed => cases outcome <;> cases observed <;>
      simp [MintScope.event, MintAttemptOutcome.event, NonceReadOutcome.event] at h
  | mintAttempt _ _ observed =>
      cases outcome <;> cases observed <;> simp [MintScope.event, MintAttemptOutcome.event] at h <;>
        rw [h.1, h.2]

/-- Every reachable ready state came from a complete selected row whose bytes
passed the decoder and matched the invocation. -/
theorem checked_ready_from_selected_row {scope : MintScope} {trace : List MintObservation}
    (run : scope.run trace = some .canonicalAttestationReady) :
    ∃ history row, scope.run history = some .awaitingAttestation ∧
      scope.acceptsRow row ∧ trace = history ++ [.iris row] := by
  obtain ⟨history, prior, observation, traceEq, priorRun, checked⟩ :=
    invocation_last_step run (by decide)
  obtain ⟨event, observed, transition⟩ := Option.bind_eq_some_iff.mp checked
  obtain ⟨rfl, rfl⟩ := ready_only_after_iris_completion transition
  obtain ⟨row, rfl, ready⟩ := completion_from_checked_row observed
  exact ⟨history, row, priorRun, ready, traceEq⟩

private theorem checked_mint_required_follows_unused_read {scope : MintScope}
    {trace : List MintObservation} (run : scope.run trace = some .mintRequired) :
    ∃ history row, scope.run history = some .awaitingAttestation ∧ scope.acceptsRow row ∧
      trace = history ++ [.iris row, .nonceRead scope.destination scope.nonce .unused] := by
  obtain ⟨beforeRead, prior, read, traceEq, beforeReadRun, readChecked⟩ :=
    invocation_last_step run (by decide)
  obtain ⟨event, readObserved, readStep⟩ := Option.bind_eq_some_iff.mp readChecked
  obtain ⟨rfl, rfl⟩ := mint_required_only_after_destination_unused readStep
  have readEq := read_from_bound_nonce .unused readObserved
  obtain ⟨history, row, historyRun, ready, beforeReadEq⟩ :=
    checked_ready_from_selected_row beforeReadRun
  exact ⟨history, row, historyRun, ready,
    by simp [traceEq, beforeReadEq, readEq, List.append_assoc]⟩

/-- A returned submission hash uses the validated bytes after an unused read.
This is not evidence of transaction execution or destination receipt. -/
theorem checked_mint_uses_selected_payload_and_nonce {scope : MintScope} {trace : List MintObservation}
    (run : scope.run trace = some .mintSubmitted) :
    ∃ history row, scope.run history = some .awaitingAttestation ∧ scope.acceptsRow row ∧
      trace = history ++ [.iris row, .nonceRead scope.destination scope.nonce .unused,
        .mintAttempt scope.destination row.payload .submitted] := by
  obtain ⟨beforeSend, prior, send, traceEq, beforeSendRun, sendChecked⟩ :=
    invocation_last_step run (by decide)
  obtain ⟨event, sendObserved, sendStep⟩ := Option.bind_eq_some_iff.mp sendChecked
  obtain ⟨rfl, rfl⟩ := mint_submitted_only_from_required sendStep
  have sendEq := attempt_from_bound_payload .submitted sendObserved
  obtain ⟨history, row, historyRun, ready, beforeSendEq⟩ :=
    checked_mint_required_follows_unused_read beforeSendRun
  exact ⟨history, row, historyRun, ready,
    by simp [traceEq, beforeSendEq, sendEq, ready.2.1, List.append_assoc]⟩

private theorem checked_recheck_follows_bound_attempt {scope : MintScope}
    {trace : List MintObservation} (run : scope.run trace = some .awaitingRelayRecheck) :
    ∃ history row, scope.run history = some .awaitingAttestation ∧ scope.acceptsRow row ∧
      trace = history ++ [.iris row, .nonceRead scope.destination scope.nonce .unused,
        .mintAttempt scope.destination row.payload .possibleRelayError] := by
  obtain ⟨beforeSend, prior, send, traceEq, beforeSendRun, sendChecked⟩ :=
    invocation_last_step run (by decide)
  obtain ⟨event, sendObserved, sendStep⟩ := Option.bind_eq_some_iff.mp sendChecked
  obtain ⟨rfl, rfl⟩ := recheck_only_after_possible_relay_error sendStep
  have sendEq := attempt_from_bound_payload .possibleRelayError sendObserved
  obtain ⟨history, row, historyRun, ready, beforeSendEq⟩ :=
    checked_mint_required_follows_unused_read beforeSendRun
  exact ⟨history, row, historyRun, ready,
    by simp [traceEq, beforeSendEq, sendEq, ready.2.1, List.append_assoc]⟩

/-- Receipt at preflight needs a positive bound read. Receipt after a candidate
error needs the original unused read and attempt, then a positive bound recheck. -/
theorem checked_relay_requires_positive_bound_read {scope : MintScope} {trace : List MintObservation}
    (run : scope.run trace = some .alreadyRelayed) :
    ∃ history row, scope.run history = some .awaitingAttestation ∧ scope.acceptsRow row ∧
      (trace = history ++ [.iris row, .nonceRead scope.destination scope.nonce .used] ∨
       trace = history ++ [.iris row, .nonceRead scope.destination scope.nonce .unused,
         .mintAttempt scope.destination row.payload .possibleRelayError,
         .nonceRead scope.destination scope.nonce .used]) := by
  obtain ⟨beforeRead, prior, read, traceEq, beforeReadRun, readChecked⟩ :=
    invocation_last_step run (by decide)
  obtain ⟨event, readObserved, readStep⟩ := Option.bind_eq_some_iff.mp readChecked
  obtain ⟨rfl, readyOrRecheck⟩ := already_relayed_requires_used_read readStep
  have readEq := read_from_bound_nonce .used readObserved
  rcases readyOrRecheck with rfl | rfl
  · obtain ⟨history, row, historyRun, ready, beforeReadEq⟩ :=
      checked_ready_from_selected_row beforeReadRun
    exact ⟨history, row, historyRun, ready,
      Or.inl (by simp [traceEq, beforeReadEq, readEq, List.append_assoc])⟩
  · obtain ⟨history, row, historyRun, ready, beforeReadEq⟩ :=
      checked_recheck_follows_bound_attempt beforeReadRun
    exact ⟨history, row, historyRun, ready,
      Or.inr (by simp [traceEq, beforeReadEq, readEq, List.append_assoc])⟩

end CctpSpec
