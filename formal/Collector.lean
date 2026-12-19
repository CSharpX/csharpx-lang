import Std

namespace CSharpX.Collector

/- One stable, finite, heap-local graph at a safepoint. Identities are
   opaque. Null and immortal literals have been removed from the lists. -/
structure Heap where
  objects : List Nat
  roots : List Nat
  children : Nat → List Nat

def Valid (g : Heap) : Prop :=
  g.roots ⊆ g.objects ∧ ∀ i ∈ g.objects, g.children i ⊆ g.objects

inductive Reachable (g : Heap) : Nat → Prop where
  | root {i} : i ∈ g.roots → Reachable g i
  | edge {i j} : Reachable g i → j ∈ g.children i → Reachable g j

theorem reachable_in_heap {g : Heap} (valid : Valid g) {i} (live : Reachable g i) :
    i ∈ g.objects := by
  induction live with
  | root h => exact valid.1 h
  | edge _ h ih => exact valid.2 _ ih h

structure State where
  marked : Nat → Bool := fun _ => false
  pending : List Nat := []

-- An entry is marked before it is pushed. A leaf needs no later scan.
def mark (g : Heap) (s : State) (i : Nat) : State :=
  if s.marked i then s else
    { marked := fun j => j == i || s.marked j
      pending := if (g.children i).isEmpty then s.pending else i :: s.pending }

def visit (g : Heap) (s : State) : List Nat → State
  | [] => s
  | i :: rest => visit g (mark g s i) rest

-- Ghost potential. First discovery removes a white object and adds at
-- most one pending entry. Popping a pending entry strictly decreases it.
def potential (g : Heap) (s : State) : Nat :=
  (g.objects.filter fun i => !s.marked i).length + s.pending.length

theorem mark_budget (g : Heap) (s : State) {i} (mem : i ∈ g.objects) :
    potential g (mark g s i) ≤ potential g s := by
  unfold mark
  split
  · exact Nat.le_refl _
  · rename_i white
    have drop : ((g.objects.filter (fun j => !s.marked j)).filter
        (fun j => !(j == i))).length < (g.objects.filter (fun j => !s.marked j)).length := by
      apply List.length_filter_lt_length_iff_exists.mpr
      exact ⟨i, List.mem_filter.mpr ⟨mem, by simp [white]⟩, by simp⟩
    rw [List.filter_filter] at drop
    simp only [potential, Bool.not_or]
    split
    · omega
    · rw [List.length_cons]
      omega

structure Update (g : Heap) (before after : State) (xs : List Nat) : Prop where
  budget : potential g after ≤ potential g before
  seen : ∀ i, after.marked i ↔ before.marked i ∨ i ∈ xs
  queued : ∀ i ∈ after.pending, i ∈ before.pending ∨ i ∈ xs
  scanned : ∀ i, after.marked i → i ∉ after.pending →
    g.children i = [] ∨ (before.marked i ∧ i ∉ before.pending)

theorem mark_update (g : Heap) (s : State) {x} (mem : x ∈ g.objects) :
    Update g s (mark g s x) [x] := by
  refine ⟨mark_budget g s mem, ?_, ?_, ?_⟩
  · intro i
    unfold mark
    split <;> simp_all [or_comm]
  · intro i h
    unfold mark at h
    split at h
    · exact Or.inl h
    · simp only at h
      split at h <;> simp_all [or_comm]
  · intro i h done
    by_cases eq : i = x
    · subst i
      by_cases seen : s.marked x
      · exact Or.inr ⟨seen, by simpa [mark, seen] using done⟩
      · simp [mark, seen] at done
        split at done <;> simp_all
    · right
      unfold mark at h done
      split at h <;> simp_all
      split at done <;> simp_all

theorem visit_update (g : Heap) (s : State) {xs} (mem : xs ⊆ g.objects) :
    Update g s (visit g s xs) xs := by
  induction xs generalizing s with
  | nil => exact ⟨Nat.le_refl _, by simp [visit], by simp [visit], fun _ h d => .inr ⟨h, d⟩⟩
  | cons x xs ih =>
    have a := mark_update g s (mem (List.mem_cons_self (a := x) (l := xs)))
    have b := ih (mark g s x) (List.Subset.trans (List.subset_cons_of_subset _ (List.Subset.refl _)) mem)
    refine ⟨Nat.le_trans b.budget a.budget, ?_, ?_, ?_⟩
    · intro i
      simp only [visit, b.seen, a.seen, List.mem_cons, List.not_mem_nil, or_false, or_assoc]
    · intro i h
      rcases b.queued i h with hp | hp
      · rcases a.queued i hp with ho | ho
        · exact .inl ho
        · exact .inr (List.mem_cons.mpr (.inl (by simpa using ho)))
      · exact .inr (List.mem_cons_of_mem _ hp)
    · intro i h d
      exact (b.scanned i h d).elim Or.inl fun ⟨seen, done⟩ => a.scanned i seen done

structure Invariant (g : Heap) (s : State) : Prop where
  roots : ∀ i ∈ g.roots, s.marked i
  live : ∀ i, s.marked i → Reachable g i
  pending : ∀ i ∈ s.pending, s.marked i
  scanned : ∀ i, s.marked i → i ∉ s.pending → ∀ j ∈ g.children i, s.marked j

theorem roots_ok {g : Heap} (valid : Valid g) :
    Invariant g (visit g {} g.roots) := by
  have post := visit_update g {} valid.1
  have seen : ∀ i, (visit g {} g.roots).marked i ↔ i ∈ g.roots := by
    intro i
    simp [post.seen]
  refine ⟨fun i h => (seen i).mpr h, fun i h => .root ((seen i).mp h), ?_, ?_⟩
  · intro i h
    exact (seen i).mpr (by simpa using post.queued i h)
  · intro i h d
    have leaf : g.children i = [] := by simpa using post.scanned i h d
    simp [leaf]

theorem scan_ok {g : Heap} {bits : Nat → Bool} {i : Nat} {rest : List Nat}
    (valid : Valid g) (inv : Invariant g ⟨bits, i :: rest⟩) :
    let next := visit g ⟨bits, rest⟩ (g.children i)
    Invariant g next ∧ potential g next < potential g ⟨bits, i :: rest⟩ := by
  have live := inv.live i (inv.pending i (by simp))
  have post := visit_update g ⟨bits, rest⟩ (valid.2 i (reachable_in_heap valid live))
  refine ⟨⟨?_, ?_, ?_, ?_⟩, Nat.lt_of_le_of_lt post.budget (by simp [potential])⟩
  · intro j h
    exact (post.seen j).mpr (.inl (inv.roots j h))
  · intro j h
    exact ((post.seen j).mp h).elim (inv.live j) (Reachable.edge live)
  · intro j h
    apply (post.seen j).mpr
    exact (post.queued j h).imp_left fun hp => inv.pending j (List.mem_cons_of_mem i hp)
  · intro j h d k child
    apply (post.seen k).mpr
    by_cases eq : j = i
    · exact .inr (eq ▸ child)
    rcases post.scanned j h d with leaf | ⟨prev, scanned⟩
    · simp [leaf] at child
    · exact .inl (inv.scanned j prev (by simp [eq, scanned]) k child)

-- Fuel is a proof device. At most the number of heap entries can be
-- popped, irrespective of cycles, duplicate roots or shared children.
def drain (g : Heap) (s : State) : Nat → State
  | 0 => s
  | n + 1 => match s.pending with
    | [] => s
    | i :: rest => drain g (visit g ⟨s.marked, rest⟩ (g.children i)) n

theorem drain_ok {g : Heap} (valid : Valid g) (s : State) (inv : Invariant g s)
    (n : Nat) (budget : potential g s ≤ n) :
    Invariant g (drain g s n) ∧ (drain g s n).pending = [] := by
  induction n generalizing s with
  | zero =>
    refine ⟨inv, ?_⟩
    simp [potential] at budget
    exact budget.2
  | succ n ih =>
    obtain ⟨bits, _ | ⟨i, rest⟩⟩ := s
    · exact ⟨inv, rfl⟩
    · obtain ⟨next, drop⟩ := scan_ok valid inv
      exact ih (visit g ⟨bits, rest⟩ (g.children i)) next (by omega)

def traceHeap (g : Heap) : State := drain g (visit g {} g.roots) g.objects.length

theorem trace_exact {g : Heap} (valid : Valid g) :
    (traceHeap g).pending = [] ∧ ∀ i, (traceHeap g).marked i ↔ Reachable g i := by
  have budget := (visit_update g {} valid.1).budget
  have h : Invariant g (traceHeap g) ∧ (traceHeap g).pending = [] :=
    drain_ok valid _ (roots_ok valid) _ (Nat.le_trans budget (List.length_filter_le _ _))
  refine ⟨h.2, fun i => ⟨h.1.live i, ?_⟩⟩
  intro live
  induction live with
  | root mem => exact h.1.roots _ mem
  | edge _ mem ih => exact h.1.scanned _ ih (by simp [h.2]) _ mem

def survivors (g : Heap) := g.objects.filter (traceHeap g).marked

theorem sweep_exact {g : Heap} (valid : Valid g) (i : Nat) :
    i ∈ survivors g ↔ Reachable g i := by
  rw [survivors, List.mem_filter, (trace_exact valid).2 i]
  exact ⟨And.right, fun h => ⟨reachable_in_heap valid h, h⟩⟩

-- Start the next collection with fresh mark bits. The retained graph
-- still owns its roots and has no outgoing edge to a reclaimed object.
def retained (g : Heap) : Heap := { g with objects := survivors g }

theorem retained_valid {g : Heap} (valid : Valid g) : Valid (retained g) := by
  constructor
  · intro i root
    exact (sweep_exact valid i).mpr (.root root)
  · intro i live j child
    exact (sweep_exact valid j).mpr (.edge ((sweep_exact valid i).mp live) child)

theorem sweep_idempotent {g : Heap} (valid : Valid g) :
    survivors (retained g) = survivors g := by
  apply List.filter_eq_self.mpr
  intro i h
  apply ((trace_exact (retained_valid valid)).2 i).mpr
  have live := (sweep_exact valid i).mp h
  clear h
  induction live with
  | root mem => exact .root mem
  | edge _ mem ih => exact .edge ih mem

theorem no_roots {g : Heap} (valid : Valid g) (empty : g.roots = []) :
    survivors g = [] := by
  apply List.eq_nil_iff_forall_not_mem.mpr
  intro i h
  have live := (sweep_exact valid i).mp h
  clear h
  induction live with
  | root mem => simp [empty] at mem
  | edge _ _ ih => exact ih

end CSharpX.Collector
