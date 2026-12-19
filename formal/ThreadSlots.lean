import Std
import Collector
import X86.Proofs.Reachable

namespace CSharpX.ThreadSlots

open X86

/- The edge relation contains ordinary calls that can be inlined. A
   spawn starts a separate chain. Expressions evaluating its arguments
   remain in the parent's chain. The analysis marks every method that
   can suspend and propagates this exclusion into all ordinary callees. -/
structure Graph where
  calls : Nat → Nat → Prop
  suspends : Nat → Prop
  worker : Nat → Prop

abbrev path (g : Graph) : Lts Unit Nat := fun f _ h => g.calls f h

def Closed (g : Graph) (excluded : Nat → Bool) : Prop :=
  (∀ f, g.suspends f → excluded f) ∧
  (∀ f h, excluded f → g.calls f h → excluded h)

def eligible (g : Graph) (excluded : Nat → Bool) (f : Nat) : Prop :=
  (∃ root, g.worker root ∧ (path g).Reachable root f) ∧ excluded f = false

theorem exclude_chain {g : Graph} {excluded : Nat → Bool} {f h : Nat}
    (closed : Closed g excluded) (root : g.suspends f)
    (chain : (path g).Reachable f h) : excluded h := by
  induction chain with
  | start => exact closed.1 _ root
  | step _ edge ih => exact closed.2 _ _ ih edge

-- A callee shared with a coroutine must retain ordinary TLS lookups
-- even if another incoming chain begins in an eligible worker.
theorem no_async_caller {g : Graph} {excluded : Nat → Bool} {f h : Nat}
    (closed : Closed g excluded) (ok : eligible g excluded h)
    (chain : (path g).Reachable f h) : ¬g.suspends f := by
  intro pause
  have yes := exclude_chain closed pause chain
  simp [ok.2] at yes

-- Reuse the finite graph traversal proved for mark and sweep. Here
-- vertices are method indices and outgoing edges are direct callees.
def graph (table : Collector.Heap) (workers : List Nat) : Graph :=
  ⟨fun f h => h ∈ table.children f, fun f => f ∈ table.roots, fun f => f ∈ workers⟩

theorem exclusion_closed {table : Collector.Heap} (valid : Collector.Valid table)
    (workers : List Nat) : Closed (graph table workers) (Collector.traceHeap table).marked := by
  have exactSet := (Collector.trace_exact valid).2
  exact ⟨fun f root => (exactSet f).mpr (.root root),
    fun f h seen edge => (exactSet h).mpr (.edge ((exactSet f).mp seen) edge)⟩

theorem region_exact {table : Collector.Heap} (valid : Collector.Valid table)
    {workers : List Nat} (roots : workers ⊆ table.objects) (f : Nat) :
    let w := { table with roots := workers }
    ((Collector.traceHeap w).marked f && !(Collector.traceHeap table).marked f) ↔
      eligible (graph table workers) (Collector.traceHeap table).marked f := by
  let w := { table with roots := workers }
  have v : Collector.Valid w := ⟨roots, valid.2⟩
  simp only [Bool.and_eq_true, Bool.not_eq_true', eligible]
  refine and_congr ?_ Iff.rfl
  rw [(Collector.trace_exact v).2 f]
  constructor
  · intro reach
    induction reach with
    | root root => exact ⟨_, root, .start⟩
    | edge _ child ih =>
      obtain ⟨i, worker, chain⟩ := ih
      exact ⟨i, worker, .step (l := ()) chain child⟩
  · rintro ⟨root, worker, chain⟩
    induction chain with
    | start => exact .root worker
    | step _ edge ih => exact .edge ih edge

structure Cells where
  due : Bool := false
  pending : Nat := 0
  deriving DecidableEq

structure State where
  worker : Nat
  cells : Nat → Cells

-- The worker ID models the pair of TLS addresses. Writes include the
-- effect of a nested call or a synchronous wait servicing another job.
inductive Event where
  | write (value : Cells)
  | resume (onWorker : Nat)

def next (s : State) : Event → State
  | .write v => { s with cells := fun k => if s.worker = k then v else s.cells k }
  | .resume w =>
    { worker := w
      cells := fun k =>
        if k = w then s.cells s.worker else if k = s.worker then {} else s.cells k }

abbrev sync : Lts Event State := fun s e t =>
  (∃ v, e = .write v) ∧ t = next s e

theorem address_stable {s t : State} (h : sync.Reachable s t) :
    t.worker = s.worker := by
  induction h with
  | start => rfl
  | step _ edge ih =>
    rcases edge with ⟨⟨v, rfl⟩, rfl⟩
    exact ih

theorem reload_current {s t : State} {events : List Event} (run : sync.Steps s events t) :
    t.cells s.worker = t.cells t.worker := by
  rw [address_stable run.reaches]

theorem resumed_cells (s : State) (worker : Nat) :
    let t := next s (.resume worker)
    t.cells t.worker = s.cells s.worker := by
  simp [next]

-- Retaining a value fails even on a single worker. Retaining an
-- address across a migration can miss both a collection and a throw.
theorem stale_reads :
    ∃ s t u, sync s (.write ⟨true, 1⟩) t ∧ u = next t (.resume 1) ∧
      s.cells s.worker ≠ t.cells s.worker ∧ u.cells t.worker ≠ u.cells u.worker := by
  let s : State := ⟨0, fun _ => {}⟩
  let t := next s (.write ⟨true, 1⟩)
  refine ⟨s, t, next t (.resume 1), ⟨⟨_, rfl⟩, rfl⟩, rfl, ?_, ?_⟩ <;> decide

end CSharpX.ThreadSlots
