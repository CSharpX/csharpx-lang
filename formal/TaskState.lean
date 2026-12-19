import Std
import X86.Proofs.Reachable

namespace CSharpX.TaskState

open X86

/- A worker has just yielded after csxx_park returned 1. Its continuation
   is still private until park_job runs. The producer or cancellation can
   win the pool lock in this gap. We follow one wait, with one owner. -/

inductive Kind where
  | dependency
  | delay
  deriving DecidableEq

inductive Event where
  | park
  | signal
  | expire
  | dispatch
  deriving DecidableEq

inductive Phase where
  | gap
  | waiting
  | queued
  | done
  deriving DecidableEq

structure State where
  phase : Phase := .gap
  signaled : Bool := false
  expired : Bool := false
  wakes : Nat := 0
  resumes : Nat := 0
  observed : Bool := false
  deriving DecidableEq

def initial : State := {}

/-- A dependency publishes once. Cancel may be called repeatedly.
    Polling an empty ready queue or an absent timer has no effect. -/
def enabled (k : Kind) (s : State) : Event → Bool
  | .park => s.phase == .gap
  | .signal => k == .delay || !s.signaled
  | .expire => k == .delay
  | .dispatch => true

def enqueue (s : State) : State :=
  { s with phase := .queued, wakes := s.wakes + 1 }

/-- The registration recheck is in park_job for a task and add_timer for
    a delay. Turning it off changes only the race in the suspension gap. -/
def advance (k : Kind) (recheck : Bool) (s : State) : Event → State
  | .park => if recheck && s.signaled then enqueue s else { s with phase := .waiting }
  | .signal =>
    let notified := { s with signaled := true }
    if s.phase == .waiting then enqueue notified else notified
  | .expire =>
    if s.phase == .waiting then enqueue { s with expired := true } else s
  | .dispatch =>
    if s.phase == .queued then
      { s with
        phase := .done
        resumes := s.resumes + 1
        observed := k == .delay && s.signaled }
    else s

def protocol (k : Kind) (recheck : Bool) : Lts Event State :=
  fun s e t => enabled k s e ∧ t = advance k recheck s e

abbrev scheduler (k : Kind) := protocol k true

/-- Exactly one wake credit exists after a handoff. Dispatch consumes
    it once. A cancellation observed at dispatch cannot be retracted. -/
def Valid (k : Kind) (s : State) : Prop :=
  s.wakes = s.resumes + (if s.phase = .queued then 1 else 0) ∧
  s.resumes = (if s.phase = .done then 1 else 0) ∧
  (s.expired → k = .delay ∧ s.phase ≠ .gap) ∧
  (s.observed → k = .delay ∧ s.signaled ∧ s.phase = .done) ∧
  match s.phase with
  | .gap => True
  | .waiting => !s.signaled ∧ !s.expired
  | .queued | .done => s.signaled ∨ s.expired

theorem step_valid {k : Kind} {s t : State} {e : Event}
    (valid : Valid k s) (step : scheduler k s e t) : Valid k t := by
  rcases step with ⟨guard, rfl⟩
  cases e <;> cases p : s.phase <;>
    simp [enabled, advance, enqueue, Valid, p] at guard valid ⊢
  all_goals (try split) <;> simp_all

theorem always_valid (k : Kind) : (scheduler k).Always initial (Valid k) := by
  intro t h
  induction h with
  | start => simp [Valid, initial]
  | step _ x ih => exact step_valid ih x

/-- Executable schedules include every permitted event order. -/
def replay (k : Kind) (s : State) : List Event → Option State
  | [] => some s
  | e :: es => if enabled k s e then replay k (advance k true s e) es else none

theorem replay_iff {k : Kind} {s t : State} {es : List Event} :
    replay k s es = some t ↔ (scheduler k).Steps s es t := by
  induction es generalizing s with
  | nil =>
    constructor
    · intro eq
      cases Option.some.inj eq
      exact .nil
    · intro h
      cases h
      rfl
  | cons e es ih =>
    constructor
    · intro eq
      unfold replay at eq
      split at eq
      · exact .cons ⟨by assumption, rfl⟩ (ih.mp eq)
      · contradiction
    · intro h
      cases h with
      | cons first rest =>
        rcases first with ⟨guard, rfl⟩
        simpa [replay, guard] using ih.mpr rest

theorem reachable_iff {k : Kind} {s t : State} :
    (scheduler k).Reachable s t ↔ ∃ es, replay k s es = some t := by
  constructor
  · intro h
    obtain ⟨es, steps⟩ := h.steps
    exact ⟨es, replay_iff.mpr steps⟩
  · rintro ⟨_, run⟩
    exact (replay_iff.mp run).reaches

theorem at_most_once {k : Kind} {s : State} (h : (scheduler k).Reachable initial s) :
    s.wakes ≤ 1 ∧ s.resumes ≤ s.wakes ∧ s.resumes ≤ 1 := by
  have v := always_valid k s h
  cases p : s.phase <;> simp [Valid, p] at v <;> omega

/-- Once registration and notification have both occurred the worker is
    either runnable with one credit, or has already used that credit. -/
theorem no_lost_wakeup {k : Kind} {s : State} (h : (scheduler k).Reachable initial s)
    (registered : s.phase ≠ .gap) (event : s.signaled ∨ s.expired) :
    s.wakes = 1 ∧ ((s.phase = .queued ∧ s.resumes = 0) ∨
                   (s.phase = .done ∧ s.resumes = 1)) := by
  have v := always_valid k s h
  cases p : s.phase <;> simp [Valid, p] at v registered ⊢ <;> simp_all

theorem dispatch_once {k : Kind} {s t : State} (h : (scheduler k).Reachable initial s)
    (queued : s.phase = .queued) (step : scheduler k s .dispatch t) :
    t.phase = .done ∧ t.resumes = 1 ∧ t.observed = (k == .delay && s.signaled) := by
  have v := always_valid k s h
  rcases step with ⟨_, rfl⟩
  simp [Valid, queued] at v
  simp [advance, queued, v.2.1]

/-- Subsequent cancellation can change the token, but can never change
    the recorded result or schedule a second callback for the same wait. -/
theorem stable_after_resume {k : Kind} {s t : State} (done : s.phase = .done)
    (tail : (scheduler k).Reachable s t) :
    t.phase = .done ∧ t.wakes = s.wakes ∧ t.resumes = s.resumes ∧ t.observed = s.observed := by
  induction tail with
  | start => exact ⟨done, rfl, rfl, rfl⟩
  | @step a b e _ edge ih =>
    rcases edge with ⟨guard, rfl⟩
    cases e <;> simp [advance, enabled, ih.1] at guard ⊢ <;> simp_all

/-- Repeated cancellation has the same effect as the first request. -/
theorem cancel_idempotent (s : State) :
    advance .delay true (advance .delay true s .signal) .signal =
      advance .delay true s .signal := by
  cases p : s.phase <;> simp [advance, p, enqueue]

/-- Publication before registration takes the recheck branch. Publication
    afterwards uses the existing subscription. Both wake the worker once. -/
theorem registration_race (k : Kind) :
    ∃ t, (scheduler k).Steps initial [.signal, .park] t ∧
      (scheduler k).Steps initial [.park, .signal] t ∧ t.phase = .queued ∧ t.wakes = 1 := by
  refine ⟨{ phase := .queued, signaled := true, wakes := 1 }, ?_, ?_, rfl, rfl⟩
  all_goals apply replay_iff.mp; cases k <;> rfl

/-- Expiry unlinks the timer. A cancellation between expiry and dispatch
    is still seen by the callback. After dispatch it is too late. -/
theorem cancellation_race :
    ∃ a b, (scheduler .delay).Steps initial [.park, .expire, .signal, .dispatch] a ∧
      (scheduler .delay).Steps initial [.park, .expire, .dispatch, .signal] b ∧
      a.observed ∧ !b.observed ∧ a.resumes = 1 ∧ b.resumes = 1 := by
  let done : State := { phase := .done, signaled := true, expired := true, wakes := 1, resumes := 1 }
  exact ⟨{ done with observed := true }, done, replay_iff.mp rfl, replay_iff.mp rfl,
    rfl, rfl, rfl, rfl⟩

/-- Negative control. Omit the under-lock recheck and publish in the
    suspension gap. No legal continuation can wake the stranded owner. -/
theorem lost_without_recheck :
    ∃ stuck, (protocol .dependency false).Steps initial [.signal, .park] stuck ∧
      stuck.signaled ∧ stuck.phase = .waiting ∧ stuck.wakes = 0 ∧
      ∀ t, (protocol .dependency false).Reachable stuck t → t = stuck := by
  let stuck : State := { phase := .waiting, signaled := true }
  refine ⟨stuck, .cons ⟨rfl, rfl⟩ (.cons ⟨rfl, rfl⟩ .nil), rfl, rfl, rfl, ?_⟩
  intro t tail
  induction tail with
  | start => rfl
  | @step a b e _ edge ih =>
    subst a
    rcases edge with ⟨guard, rfl⟩
    cases e <;> simp [stuck, enabled, advance] at guard ⊢

private def words : Nat → List (List Event)
  | 0 => [[]]
  | n + 1 =>
    let tails := words n
    [Event.park, .signal, .expire, .dispatch].flatMap fun e => tails.map (e :: ·)

private def code : Event → Char
  | .park => 'p'
  | .signal => 's'
  | .expire => 't'
  | .dispatch => 'd'

/-- Tab-separated input and expected observation for TaskStateOracle.c. -/
def emitCases : IO Unit := do
  for k in [Kind.dependency, .delay] do
    for n in [:7] do
      for es in words n do
        if let some s := replay k initial es then
          let trace := if es.isEmpty then "-" else String.mk (es.map code)
          let input := s!"taskstate {(k == .delay).toNat} {trace}"
          let source := s!"{s.signaled.toNat} {s.expired.toNat} {(s.phase == .waiting).toNat}"
          let queue := s!"{(s.phase == .queued).toNat} {s.wakes} {s.resumes}"
          IO.println s!"{input}\t{source} {queue} {s.observed.toNat} {(s.phase == .done).toNat}"

end CSharpX.TaskState
