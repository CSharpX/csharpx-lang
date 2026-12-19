-- Copyright 2026 Anthropic PBC
-- SPDX-License-Identifier: Apache-2.0
--
-- MODIFIED by CSharpX contributors. Port of excerpts from anthropics/rattle
-- revision 3237c1496bb7566637d2bacf51c67d8c984d4e56
--   x86-model/x86/lean/X86/Machine/Memory.lean, lines 19–22
--   x86-model/x86/lean/X86/Proofs/Words.lean, lines 13–20 and 28–76
-- Moved the independent word machine and its proofs into a single namespace.
-- Replaced module declarations and imports for Lean 4.24, omitted the full
-- TSO correspondence and event translation, and added publication proofs.
-- See third_party/rattle/ for the upstream license and attribution.
import Std

namespace CSharpX.RattleWords

inductive Agent (π : Type)
  | processor (i : π)
  | device (d : Nat)
  deriving DecidableEq

variable {π : Type} [DecidableEq π]

/-- A `CellAccess` with its values as numbers. -/
inductive WordAccess
  | read (a v : Nat)
  | write (a v : Nat)
  | update (a old new : Nat)
  | fence

abbrev Write := Nat × Nat
abbrev Accesses (π : Type) := Agent π → List WordAccess

def put (mem : Nat → Nat) (w : Write) : Nat → Nat := fun x => if x == w.1 then w.2 else mem x
def flush (mem : Nat → Nat) (b : List Write) : Nat → Nat := b.foldl put mem
def upd {α : Type} (f : Agent π → α) (i : Agent π) (a : α) : Agent π → α :=
  fun j => if j = i then a else f j

abbrev Queues (π : Type) := Agent π → List Write

/-- The accesses take memory to `F` with empty buffers. -/
inductive Run (F : Nat → Nat) : (Nat → Nat) → Queues π → Accesses π → Prop
  | nil {q g} : (∀ i, q i = []) → (∀ i, g i = []) → Run F F q g
  | read {m q g i a r} : g i = .read a (flush m (q i) a) :: r → Run F m q (upd g i r) → Run F m q g
  | write {m q g i a v r} : g i = .write a v :: r →
      Run F m (upd q i (q i ++ [(a, v)])) (upd g i r) → Run F m q g
  | update {m q g i a v r} : g i = .update a (m a) v :: r → q i = [] →
      Run F (put m (a, v)) q (upd g i r) → Run F m q g
  | fence {m q g i r} : g i = .fence :: r → q i = [] → Run F m q (upd g i r) → Run F m q g
  | dequeue {m q g i x r} : q i = x :: r → Run F (put m x) (upd q i r) g → Run F m q g

theorem upd_self {α : Type} {f : Agent π → α} {i a} (h : f i = a) : upd f i a = f := by
  funext j; by_cases c : j = i <;> simp [upd, c, h]

theorem upd_upd {α : Type} (f : Agent π → α) (i a b) : upd (upd f i a) i b = upd f i b := by
  funext j; by_cases c : j = i <;> simp [upd, c]

theorem upd_cons {α : Type} (f : Agent π → List α) (i x l j) :
    upd f i (x :: l) j = if j = i then x :: upd f i l j else upd f i l j := by
  by_cases c : j = i <;> simp [upd, c]

theorem Run.drain {F m} {q : Queues π} {g} (i) (h : Run F (flush m (q i)) (upd q i []) g) :
    Run F m q g := by
  generalize e : q i = l at h
  induction l generalizing m q with
  | nil => simpa [flush, upd_self e] using h
  | cons x l ih => exact .dequeue e (ih (by simp [upd]) (by simpa [flush, upd_upd] using h))

theorem flush_lookup (m) (b : List Write) (a) : flush m b a = (b.reverse.lookup a).getD (m a) := by
  induction b generalizing m with
  | nil => rfl
  | cons w b ih =>
    have := ih (put m w)
    simp only [flush] at this
    simp only [flush, List.foldl_cons, this, List.reverse_cons, List.lookup_append]
    cases b.reverse.lookup a <;> cases c : a == w.1 <;> simp only [put, List.lookup, c] <;> rfl

theorem lookup_none {b : List Write} {a} : b.reverse.lookup a = none ↔ b.lookup a = none := by
  simp [List.lookup_eq_none_iff]

/- New CSharpX results using the Rattle word machine above. -/

/-- The most recently buffered value overrides memory and all older writes. -/
theorem forward_latest (m : Nat → Nat) (older : List Write) (a v : Nat) :
    flush m (older ++ [(a, v)]) a = v := by
  rw [flush_lookup]
  simp

/-- The writer drains while the peer has no pending write to this address.
    Pending writes to unrelated locations in either queue are harmless. -/
theorem peer_after_drain {writer peer : Agent π} (distinct : peer ≠ writer)
    (m : Nat → Nat) (q : Queues π) (older : List Write) (a v : Nat)
    (last : q writer = older ++ [(a, v)]) (clean : (q peer).lookup a = none) :
    flush (flush m (q writer)) (upd q writer [] peer) a = v := by
  rw [flush_lookup, last, forward_latest]
  simp [upd, distinct, lookup_none.mpr clean]

/-- Any continuation after draining the writer and consuming its fence
    yields a run from the original queues with the fence still pending. -/
theorem Run.fenced {F m} {q : Queues π} {g : Accesses π} {i rest}
    (head : g i = .fence :: rest)
    (tail : Run F (flush m (q i)) (upd q i []) (upd g i rest)) :
    Run F m q g := by
  exact .drain i (.fence head (by simp [upd]) tail)

/- Publication of a one-shot task result. A write instruction moves from
   the program to the tail of the queue. Only dequeue shortens this combined
   list, so the proof covers both immediate and arbitrarily delayed stores. -/

private def pending (q : Queues π) (g : Accesses π) (w : Agent π) : List WordAccess :=
  (q w).map (fun x => WordAccess.write x.1 x.2) ++ g w

private def Producer (data flag value : Nat) (m : Nat → Nat) (xs : List WordAccess) : Prop :=
  (xs = [.write data value, .write flag 1] ∧ m flag = 0) ∨
  (xs = [.write flag 1] ∧ m flag = 0 ∧ m data = value) ∨
  (xs = [] ∧ m flag = 1 ∧ m data = value)

private def Observers (w r : Agent π) (data flag value seen : Nat)
    (m : Nat → Nat) (q : Queues π) (g : Accesses π) : Prop :=
  ∀ i, i ≠ w → q i = [] ∧
    (g i = [.read flag 1, .read data seen] ∨
     (g i = [.read data seen] ∧ m flag = 1) ∨
     (g i = [] ∧ (i = r → seen = value)))

private theorem published {data flag value m xs}
    (p : Producer data flag value m xs) (ready : m flag = 1) : m data = value := by
  rcases p with ⟨_, h⟩ | ⟨_, h, _⟩ | ⟨_, _, h⟩ <;> simp_all

omit [DecidableEq π] in
private theorem producer_head {data flag value m} {q : Queues π} {g w x rest}
    (p : Producer data flag value m (pending q g w)) (h : g w = x :: rest) :
    x = .write data value ∨ x = .write flag 1 := by
  have mem : x ∈ pending q g w := by simp [pending, h]
  rcases p with ⟨e, _⟩ | ⟨e, _⟩ | ⟨e, _⟩ <;> simp [e] at mem <;> simp [mem]

omit [DecidableEq π] in
private theorem observer_head {data flag value seen m} {q : Queues π} {g w r i x rest}
    (o : Observers w r data flag value seen m q g) (other : i ≠ w) (h : g i = x :: rest) :
    x = .read flag 1 ∨ x = .read data seen := by
  rcases (o i other).2 with e | ⟨e, _⟩ | ⟨e, _⟩ <;> simp [e] at h
  · exact .inl h.1.symm
  · exact .inr h.1.symm

private theorem advance {data flag value m w rest} (apart : data ≠ flag)
    (p : Producer data flag value m (.write w.1 w.2 :: rest)) :
    Producer data flag value (put m w) rest ∧ (m flag = 1 → put m w flag = 1) := by
  obtain ⟨a, v⟩ := w
  rcases p with ⟨e, init⟩ | ⟨e, init, stored⟩ | ⟨e, _⟩
  · simp at e
    rcases e with ⟨⟨rfl, rfl⟩, rfl⟩
    simp [Producer, put, Ne.symm apart, init]
  · simp at e
    rcases e with ⟨⟨rfl, rfl⟩, rfl⟩
    simp [Producer, put, apart, stored]
  · contradiction

private theorem publication_all {w r : Agent π} {data flag value seen F m q g}
    (distinct : r ≠ w) (apart : data ≠ flag) (run : Run F m q g)
    (p : Producer data flag value m (pending q g w))
    (o : Observers w r data flag value seen m q g) :
    seen = value ∧ F data = value ∧ F flag = 1 := by
  induction run with
  | nil empty done =>
    have finished := (o r distinct).2
    simp [done] at finished
    simp [pending, empty, done, Producer] at p
    exact ⟨finished, p.2, p.1⟩
  | @read m q g i a rest head _ ih =>
    have other : i ≠ w := by
      rintro rfl
      rcases producer_head p head with e | e <;> contradiction
    refine ih ?_ ?_
    · simpa [pending, upd, Ne.symm other] using p
    · intro j hj
      by_cases self : j = i
      · subst j
        obtain ⟨empty, phase⟩ := o i other
        simp [empty, flush] at head
        refine ⟨empty, ?_⟩
        simp only [upd]
        rcases phase with e | ⟨e, ready⟩ | ⟨e, _⟩ <;> simp [head] at e
        · rcases e with ⟨⟨rfl, h⟩, rfl⟩
          exact .inr (.inl ⟨rfl, h⟩)
        · rcases e with ⟨⟨rfl, h⟩, rfl⟩
          exact .inr (.inr ⟨rfl, fun _ => h.symm.trans (published p ready)⟩)
      · simpa [upd, self] using o j hj
  | @write m q g i a v rest head _ ih =>
    have same : i = w := by
      by_cases h : i = w
      · exact h
      rcases observer_head o h head with e | e <;> contradiction
    subst i
    refine ih ?_ ?_
    · simpa [pending, upd, head] using p
    · intro j hj
      simpa [upd, hj] using o j hj
  | @update m q g i a v rest head _ _ _ =>
    by_cases h : i = w
    · subst i
      rcases producer_head p head with e | e <;> contradiction
    · rcases observer_head o h head with e | e <;> contradiction
  | @fence m q g i rest head _ _ _ =>
    by_cases h : i = w
    · subst i
      rcases producer_head p head with e | e <;> contradiction
    · rcases observer_head o h head with e | e <;> contradiction
  | @dequeue m q g i x rest head _ ih =>
    have same : i = w := by
      by_cases h : i = w
      · exact h
      simp [(o i h).1] at head
    subst i
    simp only [pending, head, List.map_cons, List.cons_append] at p
    obtain ⟨next, ready⟩ := advance apart p
    refine ih ?_ ?_
    · simpa [pending, upd] using next
    · intro j hj
      have old := o j hj
      simp only [upd, if_neg hj]
      exact ⟨old.1, old.2.imp_right fun h => h.imp_left fun e => ⟨e.1, ready e.2⟩⟩

/-- One producer writes a task result, then publishes readiness. One reader
    sees the ready flag and reads the result. All other agents are idle. -/
def publication (w r : Agent π) (data flag value seen : Nat) : Accesses π :=
  fun i => if i = w then [.write data value, .write flag 1]
           else if i = r then [.read flag 1, .read data seen]
           else []

/-- Every legal interleaving of this one-shot handoff returns the published
    value to the reader and leaves both shared cells in their final state. -/
theorem task_publication {w r : Agent π} {data flag value seen} {F m : Nat → Nat}
    (distinct : r ≠ w) (apart : data ≠ flag) (init : m flag = 0)
    (run : Run F m (fun _ => []) (publication w r data flag value seen)) :
    seen = value ∧ F data = value ∧ F flag = 1 := by
  refine publication_all distinct apart run ?_ ?_
  · exact .inl ⟨by simp [pending, publication], init⟩
  · intro i other
    by_cases reader : i = r <;> simp [publication, other, reader, distinct]

/-- A constructive witness for every payload and initial memory. Issue
    both writes, drain them in FIFO order and let the reader proceed. -/
theorem task_publication_possible {w r : Agent π} {data flag : Nat}
    (distinct : r ≠ w) (apart : data ≠ flag) (m : Nat → Nat) (value : Nat) :
    Run (put (put m (data, value)) (flag, 1)) m (fun _ => [])
      (publication w r data flag value value) := by
  refine Run.write (i := w) (a := data) (v := value) (r := [.write flag 1])
    (by simp [publication]) ?_
  refine Run.write (i := w) (a := flag) (v := 1) (r := []) (by simp [upd]) ?_
  refine Run.drain w ?_
  simp only [upd_upd]
  refine Run.read (i := r) (a := flag) (r := [.read data value])
    (by simp [upd, publication, distinct, flush, put]) ?_
  refine Run.read (i := r) (a := data) (r := [])
    (by simp [upd, distinct, flush, put, apart]) ?_
  simp [upd_upd, upd, flush]
  refine Run.nil ?_ ?_
  · intro i
    simp [upd]
  · intro i
    by_cases hw : i = w <;> by_cases hr : i = r <;> simp [upd, publication, hw, hr]

/-- Negative control. Reverse the producer's writes and propagate only
    the flag. The result can still be buffered when the reader sees one. -/
theorem early_flag_exposes_stale {w r : Agent π} {data flag : Nat}
    (distinct : r ≠ w) (apart : data ≠ flag) (m : Nat → Nat) (value : Nat)
    (changed : m data ≠ value) :
    ∃ seen, seen ≠ value ∧
      Run (put (put m (flag, 1)) (data, value)) m (fun _ => [])
        (fun i => if i = w then [.write flag 1, .write data value]
                  else if i = r then [.read flag 1, .read data seen]
                  else []) := by
  refine ⟨m data, changed, ?_⟩
  refine Run.write (i := w) (a := flag) (v := 1) (r := [.write data value]) (by simp) ?_
  refine Run.write (i := w) (a := data) (v := value) (r := []) (by simp [upd]) ?_
  refine Run.dequeue (i := w) (x := (flag, 1)) (r := [(data, value)]) (by simp [upd]) ?_
  refine Run.read (i := r) (a := flag) (r := [.read data (m data)])
    (by simp [upd, distinct, flush, put]) ?_
  refine Run.read (i := r) (a := data) (r := [])
    (by simp [upd, distinct, flush, put, apart]) ?_
  refine Run.drain w ?_
  simp [upd_upd, upd, flush]
  refine Run.nil ?_ ?_
  · intro i
    simp [upd]
  · intro i
    by_cases hw : i = w <;> by_cases hr : i = r <;> simp [upd, hw, hr]

end CSharpX.RattleWords
