import Std
import X86.Proofs.Reachable

namespace CSharpX.WorkerStart
open X86

/- The first worker starts under the pool lock. This model begins there.
   An OS thread start may complete after other producers have reserved
   or other workers have drained the ready queue. Demand is a snapshot. -/
structure State where
  count : Nat := 1
  starting : Nat := 0
  attempts : Nat := 0
  failures : Nat := 0
  stopped : Bool := false

def expand (count starting limit demand : Int32) : Bool :=
  count + starting < limit && count + starting < demand

def room (s : State) (limit demand : Nat) : Prop :=
  s.count + s.starting < limit ∧ s.count + s.starting < demand

theorem expand_exact (c n l d : Int32)
    (hc : 1 ≤ c.toInt) (hn : 0 ≤ n.toInt) (bound : c.toInt + n.toInt ≤ l.toInt) :
    expand c n l d ↔
      c.toInt + n.toInt < l.toInt ∧ c.toInt + n.toInt < d.toInt := by
  have := Int32.toInt_lt l
  simp only [expand, Bool.and_eq_true, decide_eq_true_eq, Int32.lt_iff_toInt_lt, Int32.toInt_add]
  rw [Int.bmod_eq_of_le] <;> omega

inductive Event where
  | reserve (demand : Nat)
  | complete (ok : Bool)
  | shutdown (outstanding : Nat)

inductive Step (limit : Nat) : State → Event → State → Prop where
  | reserve {s : State} {d : Nat} (openPool : !s.stopped) (ok : room s limit d) :
      Step limit s (.reserve d) { s with starting := s.starting + 1, attempts := s.attempts + 1 }
  | success {s : State} (openPool : !s.stopped) (start : 0 < s.starting) :
      Step limit s (.complete true) { s with starting := s.starting - 1, count := s.count + 1 }
  | failure {s : State} (openPool : !s.stopped) (start : 0 < s.starting) :
      Step limit s (.complete false)
        { s with starting := s.starting - 1, failures := s.failures + 1 }
  | shutdown {s : State} {n : Nat} (openPool : !s.stopped)
      (drained : n = 0 ∧ s.starting = 0) :
      Step limit s (.shutdown n) { s with stopped := true }

abbrev pool (limit : Nat) : Lts Event State := Step limit

structure Valid (limit : Nat) (s : State) : Prop where
  worker : 1 ≤ s.count
  bounded : s.count + s.starting ≤ limit
  balance : s.count + s.starting + s.failures = 1 + s.attempts
  drained : s.stopped → s.starting = 0

variable {limit : Nat} {s t : State} {e : Event}

theorem preserve (h : Valid limit s) (edge : pool limit s e t) : Valid limit t := by
  rcases h with ⟨w, b, a, p⟩
  cases edge with
  | reserve _ ok =>
    unfold room at ok
    constructor <;> simp_all <;> omega
  | success => constructor <;> simp_all <;> omega
  | failure => constructor <;> simp_all <;> omega
  | shutdown => constructor <;> simp_all <;> omega

theorem always_valid (first : 1 ≤ limit) : (pool limit).Always {} (Valid limit) := by
  intro t trace
  induction trace with
  | start => exact ⟨by decide, first, rfl, by simp⟩
  | step _ edge ih => exact preserve ih edge

theorem stop_safe {n : Nat} (edge : pool limit s (.shutdown n) t) :
    n = 0 ∧ t.starting = 0 ∧ ∀ e u, ¬pool limit t e u := by
  cases edge with
  | shutdown _ drained =>
    refine ⟨drained.1, drained.2, ?_⟩
    intro _ _ later
    cases later <;> simp_all

-- Without the reservation, two producers can both claim the final slot.
-- Without the starting check, the owner could exit while a start is in flight.
theorem stale_snapshots :
    expand 1 0 2 3 ∧ ¬expand 1 1 2 3 ∧
    ∃ t, pool 2 {} (.reserve 3) t ∧ ∀ u, ¬pool 2 t (.shutdown 0) u := by
  refine ⟨by decide, by decide, _, .reserve (by decide) (by unfold room; decide), ?_⟩
  intro u drain
  cases drain <;> simp_all

end CSharpX.WorkerStart
