import CommitBatch

namespace CSharpX.BurstGate
open X86 CommitBatch

structure Input where
  enabled : Bool
  append : Bool
  recent : Bool
  cooling : Bool
  samples : Int32
  warm : Int32
  ready : Int32

def admit (x : Input) : Bool :=
  x.enabled && x.append && x.recent && !x.cooling && x.samples == 16 &&
    x.warm ≥ 12 && x.warm ≤ x.samples && x.ready ≥ 3 && x.ready ≤ 5

theorem admit_exact (x : Input) :
    admit x ↔ x.enabled ∧ x.append ∧ x.recent ∧ ¬x.cooling ∧
      x.samples.toInt = 16 ∧ 12 ≤ x.warm.toInt ∧ x.warm.toInt ≤ 16 ∧
      3 ≤ x.ready.toInt ∧ x.ready.toInt ≤ 5 := by
  simp only [admit, Bool.and_eq_true, Bool.not_eq_true', beq_iff_eq,
    decide_eq_true_eq, Int32.le_iff_toInt_le, ge_iff_le, ← Int32.toInt_inj,
    show (16 : Int32).toInt = 16 by decide, show (12 : Int32).toInt = 12 by decide,
    show (3 : Int32).toInt = 3 by decide, show (5 : Int32).toInt = 5 by decide]
  simp only [Bool.not_eq_true, and_assoc]
  exact and_congr_right fun _ => and_congr_right fun _ => and_congr_right fun _ =>
    and_congr_right fun _ => and_congr_right fun h => by rw [h]

-- The 2 ms slow path has priority. The optional 1 ms delay also
-- requires an observed following append at the head of the channel.
def delay (slow next : Bool) (x : Input) : Nat :=
  if slow then 2 else if admit x && next then 1 else 0

theorem delay_exact (slow next : Bool) (x : Input) :
    delay slow next x ≤ 2 ∧
    (delay slow next x = 1 ↔ ¬slow ∧ next ∧ admit x) ∧
    (delay slow next x = 2 ↔ slow) := by
  cases slow <;> cases next <;> cases h : admit x <;> simp [delay, h]

-- A pre-BEGIN wait must not stage, commit or publish anything. Project
-- such silent steps away before using the existing receipt proof.
abbrev timed : Lts (Option Event) State :=
  fun s e t => match e with
    | none => s.ready = [] ∧ s.staged = [] ∧ !s.stopped ∧ t = s
    | some event => writer s event t

theorem erase_waits {s t : State} {es : List (Option Event)}
    (run : timed.Steps s es t) : writer.Steps s (es.filterMap id) t := by
  induction run with
  | nil => exact .nil
  | @cons s t u e _ step _ ih =>
    cases e with
    | none =>
      have same : t = s := step.2.2.2
      subst t
      exact ih
    | some e => exact .cons step ih

theorem reply_after_commit {s t : State} {es : List (Option Event)} {x : Item}
    (run : timed.Steps {} es s) (reply : timed s (some (.reply x)) t)
    (pos : 0 < x.result) :
    ∃ xs, some (Event.resolve .commit xs) ∈ es ∧ x ∈ xs := by
  obtain ⟨xs, mem, hit⟩ := CommitBatch.reply_after_commit (erase_waits run) reply pos
  obtain ⟨e, located, eq⟩ := List.mem_filterMap.mp mem
  exact ⟨xs, eq ▸ located, hit⟩

end CSharpX.BurstGate
