import Std

namespace CSharpX.Fifo

/- Abstract bounded BlockingCollection, after serialization by the queue
   lock. A failed poll or a waiter parking has no logical effect. A resumed
   waiter rechecks the current state rather than owning a reserved slot. -/
structure State (α : Type) where
  items : List α := []
  closed : Bool := false
  disposed : Bool := false

inductive Op (α : Type) where
  | offer (x : α) (canceled : Bool)
  | take (canceled : Bool)
  | complete
  | dispose
  | park

inductive Event (α : Type) where
  | added (x : α)
  | taken (x : α)
  | notReady
  | canceled
  | closed
  | disposed
  | completed
  | discarded (xs : List α)
  | parked

variable {α : Type}

-- A discarded list is a ghost record of ownership released on Dispose.
def step (cap : Nat) (q : State α) : Op α → Event α × State α
  | .offer x canceled =>
      if q.disposed then (.disposed, q)
      else if canceled then (.canceled, q)
      else if q.closed then (.closed, q)
      else if q.items.length = cap then (.notReady, q)
      else (.added x, { q with items := q.items ++ [x] })
  | .take canceled =>
      if q.disposed then (.disposed, q)
      else if canceled then (.canceled, q)
      else match q.items with
        | [] => (.notReady, q)
        | x :: xs => (.taken x, { q with items := xs })
  | .complete =>
      if q.disposed then (.disposed, { q with closed := true })
      else (.completed, { q with closed := true })
  | .dispose => (.discarded q.items, { q with disposed := true, items := [] })
  | .park => (.parked, q)

def run (cap : Nat) (q : State α) : List (Op α) → List (Event α) × State α
  | [] => ([], q)
  | op :: rest =>
      let out := step cap q op
      let tail := run cap out.2 rest
      (out.1 :: tail.1, tail.2)

def Valid (cap : Nat) (q : State α) : Prop :=
  q.items.length ≤ cap ∧ (q.disposed → q.items = [])

def admitted : Event α → List α
  | .added x => [x]
  | _ => []

def removed : Event α → List α
  | .taken x => [x]
  | .discarded xs => xs
  | _ => []

theorem step_valid (cap : Nat) (q : State α) (op : Op α) (ok : Valid cap q) :
    Valid cap (step cap q op).2 := by
  unfold Valid at *
  cases op <;> simp only [step] <;> repeat' split
  all_goals simp_all <;> omega

theorem trace_valid (cap : Nat) (q : State α) (ops : List (Op α)) (ok : Valid cap q) :
    Valid cap (run cap q ops).2 := by
  induction ops generalizing q with
  | nil => exact ok
  | cons op rest ih => exact ih _ (step_valid cap q op ok)

theorem step_fifo (cap : Nat) (q : State α) (op : Op α) :
    q.items ++ admitted (step cap q op).1 =
      removed (step cap q op).1 ++ (step cap q op).2.items := by
  cases op <;> simp only [step] <;> repeat' split
  all_goals simp_all [admitted, removed]

-- For every prefix, the enqueue history equals the ordered sequence of
-- dequeues and disposals followed by exactly the remaining payloads.
theorem trace_fifo (cap : Nat) (q : State α) (ops : List (Op α)) :
    q.items ++ (run cap q ops).1.flatMap admitted =
      (run cap q ops).1.flatMap removed ++ (run cap q ops).2.items := by
  induction ops generalizing q with
  | nil => simp [run]
  | cons op rest ih =>
    simp only [run, List.flatMap_cons]
    rw [← List.append_assoc, step_fifo, List.append_assoc, ih, List.append_assoc]

theorem step_closed (cap : Nat) (q : State α) (op : Op α) (closed : q.closed) :
    (step cap q op).2.closed ∧ admitted (step cap q op).1 = [] := by
  cases op <;> simp only [step] <;> repeat' split
  all_goals simp_all [admitted]

theorem no_add_after_complete (cap : Nat) (q : State α) (ops : List (Op α))
    (closed : q.closed) : (run cap q ops).2.closed ∧
      (run cap q ops).1.flatMap admitted = [] := by
  induction ops generalizing q with
  | nil => exact ⟨closed, rfl⟩
  | cons op rest ih =>
    obtain ⟨hc, noAdd⟩ := step_closed cap q op closed
    obtain ⟨hc', noAdds⟩ := ih _ hc
    exact ⟨hc', by simp only [run, List.flatMap_cons, noAdd, noAdds, List.nil_append]⟩

theorem cancellation_keeps_items (cap : Nat) (q : State α) (x : α) :
    (step cap q (.offer x true)).2 = q ∧ (step cap q (.take true)).2 = q := by
  cases h : q.disposed <;> simp [step, h]

-- CompleteAdding permits taking the remaining payloads, then the next
-- TryTake fails immediately. The queue remains closed throughout.
theorem drain_after_complete (cap : Nat) (xs : List α) :
    run cap { items := xs, closed := true } (List.replicate (xs.length + 1) (.take false)) =
      (xs.map Event.taken ++ [.notReady], { closed := true }) := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    rw [List.length_cons, List.replicate_succ, List.map_cons, List.cons_append]
    exact congrArg (fun p => (.taken x :: p.1, p.2)) ih

theorem dispose_terminal (cap : Nat) (q : State α) (ops : List (Op α)) (dead : q.disposed) :
    (run cap q ops).2.disposed ∧ (run cap q ops).1.flatMap admitted = [] := by
  induction ops generalizing q with
  | nil => exact ⟨dead, rfl⟩
  | cons op rest ih =>
    have one : (step cap q op).2.disposed ∧ admitted (step cap q op).1 = [] := by
      cases op <;> simp [step, dead, admitted]
    obtain ⟨hd, noAdds⟩ := ih _ one.1
    exact ⟨hd, by simp only [run, List.flatMap_cons, one.2, noAdds, List.nil_append]⟩

/- Refinement for a single 64-slot QueueBlock. The concrete machine
   computes the expression in int, with arguments at most 63 per slot. -/
def slot (first offset : Nat) := (first + offset) % 64

theorem slot_safe (first offset : Nat) (head : first < 64) (valid : offset < 64) :
    first + offset ≤ 126 ∧ slot first offset < 64 := by
  unfold slot
  omega

theorem slot_distinct (first i j : Nat) (hi : i < 64) (hj : j < 64) (hne : i ≠ j) :
    slot first i ≠ slot first j := by
  unfold slot
  omega

def Represents (first : Nat) (cells : Nat → α) (xs : List α) : Prop :=
  first < 64 ∧ xs.length ≤ 64 ∧ ∀ (i : Nat) (h : i < xs.length), cells (slot first i) = xs[i]

def put (cells : Nat → α) (k : Nat) (x : α) : Nat → α :=
  fun i => if i = k then x else cells i

theorem block_append {first : Nat} {cells : Nat → α} {xs : List α}
    (repr : Represents first cells xs) (space : xs.length < 64) (x : α) :
    Represents first (put cells (slot first xs.length) x) (xs ++ [x]) := by
  refine ⟨repr.1, by simp; omega, ?_⟩
  intro i hi
  by_cases h : i < xs.length
  · rw [List.getElem_append_left h, ← repr.2.2 i h]
    exact if_neg (slot_distinct first i _ (by omega) space (by omega))
  · have eq : i = xs.length := by simp at hi; omega
    subst i
    rw [List.getElem_append_right (by omega)]
    simp [put]

-- The only empty block retained by the runtime has its head reset to zero.
theorem block_take {first : Nat} {cells : Nat → α} {x : α} {xs : List α}
    (repr : Represents first cells (x :: xs)) :
    cells first = x ∧ Represents (if xs.isEmpty then 0 else slot first 1) cells xs := by
  have h := repr.2.2 0 (by simp)
  simp [slot, Nat.mod_eq_of_lt repr.1] at h
  have len := repr.2.1
  simp at len
  refine ⟨h, by split <;> simp [slot] <;> omega, by omega, ?_⟩
  intro i hi
  have base : xs.isEmpty = false := by cases xs <;> simp_all
  have headShift : slot (slot first 1) i = slot first (i + 1) := by unfold slot; omega
  rw [base, if_neg (by decide : false ≠ true), headShift]
  exact repr.2.2 (i + 1) (by simp; omega)

end CSharpX.Fifo
