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

/-- Inputs for the normal submission path. The relay-error/recheck path is
outside this layer; it remains abstract in `lifecycleStep`. -/
inductive MintObservation where
  | requestAttestation
  | iris (row : SelectedIrisRow)
  | nonceRead (destination : Chain) (nonce : List UInt8) (used : Bool)
  | submit (destination : Chain) (payload : MintPayload)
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
  | .nonceRead destination nonce used =>
      if destination = scope.destination ∧ nonce = scope.nonce then
        some (if used then .destinationReceived else .destinationUnused)
      else none
  | .submit destination payload =>
      if destination = scope.destination ∧ payload = scope.payload then some .submitMint else none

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
  | nonceRead destination nonce used => cases used <;> simp [MintScope.event] at h
  | submit destination payload => simp [MintScope.event] at h

private theorem unused_from_bound_nonce {scope : MintScope} {event : MintObservation}
    (h : scope.event event = some .destinationUnused) :
    event = .nonceRead scope.destination scope.nonce false := by
  cases event with
  | requestAttestation => simp [MintScope.event] at h
  | iris row => cases selection : selectAttestation [row.presence] <;>
      simp [MintScope.event, selection] at h
  | nonceRead destination nonce used =>
      cases used <;> simp [MintScope.event] at h
      rw [h.1, h.2]
  | submit destination payload => simp [MintScope.event] at h

private theorem submit_from_bound_payload {scope : MintScope} {event : MintObservation}
    (h : scope.event event = some .submitMint) :
    event = .submit scope.destination scope.payload := by
  cases event with
  | requestAttestation => simp [MintScope.event] at h
  | iris row => cases selection : selectAttestation [row.presence] <;>
      simp [MintScope.event, selection] at h
  | nonceRead destination nonce used => cases used <;> simp [MintScope.event] at h
  | submit destination payload =>
      simp [MintScope.event] at h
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

/-- Every successful submission uses the exact bytes from the validated row
and follows an unused read for the matching chain and nonce. -/
theorem checked_mint_uses_selected_payload_and_nonce {scope : MintScope} {trace : List MintObservation}
    (run : scope.run trace = some .mintSubmitted) :
    ∃ history row, scope.run history = some .awaitingAttestation ∧ scope.acceptsRow row ∧
      trace = history ++ [.iris row, .nonceRead scope.destination scope.nonce false,
        .submit scope.destination row.payload] := by
  obtain ⟨beforeSend, prior, send, traceEq, beforeSendRun, sendChecked⟩ :=
    invocation_last_step run (by decide)
  obtain ⟨event, sendObserved, sendStep⟩ := Option.bind_eq_some_iff.mp sendChecked
  obtain ⟨rfl, rfl⟩ := mint_submitted_only_from_required sendStep
  have sendEq := submit_from_bound_payload sendObserved
  obtain ⟨beforeRead, prior, read, beforeSendEq, beforeReadRun, readChecked⟩ :=
    invocation_last_step beforeSendRun (by decide)
  obtain ⟨event, readObserved, readStep⟩ := Option.bind_eq_some_iff.mp readChecked
  obtain ⟨rfl, rfl⟩ := mint_required_only_after_destination_unused readStep
  have readEq := unused_from_bound_nonce readObserved
  obtain ⟨history, row, historyRun, ready, beforeReadEq⟩ :=
    checked_ready_from_selected_row beforeReadRun
  exact ⟨history, row, historyRun, ready,
    by simp [traceEq, beforeSendEq, beforeReadEq, sendEq, readEq, ready.2.1, List.append_assoc]⟩

end CctpSpec
