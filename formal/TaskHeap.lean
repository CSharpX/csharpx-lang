import Collector
import X86.Proofs.Reachable

namespace CSharpX.TaskHeap

open X86 Collector

/- Project one child graph out of the two disjoint TLS heaps. During
   suspension it resides in the Job packet. Final collection retains a
   reference result or a pending exception, never a failed result. -/
inductive Return where
  | scalar
  | reference (id : Nat)
  | exception (id : Nat)

def roots : Return → List Nat
  | .scalar => []
  | .reference i | .exception i => [i]

-- A null reference and a scalar both contribute no managed root.
def output (resultRef : Bool) (result pending : Option Nat) : Return :=
  match pending, resultRef, result with
  | some e, _, _ => .exception e
  | none, true, some i => .reference i
  | _, _, _ => .scalar

theorem output_roots (resultRef : Bool) (result pending : Option Nat) :
    roots (output resultRef result pending) =
      if pending.isSome then pending.toList else if resultRef then result.toList else [] := by
  cases pending <;> cases resultRef <;> cases result <;> rfl

inductive Phase where
  | running | parked | detached | ready | joined | disposed
  deriving DecidableEq

structure State where
  phase : Phase
  handle : Bool
  child : List Nat := []
  owner : List Nat := []
  cache : List Nat := []
  -- The waiting caller keeps the reference in its frame or the exception
  -- in csxx_pending until it explicitly releases this independent root.
  held : Bool := false

inductive Event where
  | park | resume | finish | publish
  | collect (keepHandle : Bool)
  | wait | release

def start (g : Heap) : State :=
  { phase := .running, handle := true, child := g.objects }

def disposed : State := { phase := .disposed, handle := false }

-- The transfer corresponds to join_task(keep=1), including its no-op
-- when a later wait sees that the job has already been consumed.
def join (g : Heap) (s : State) : State :=
  if s.phase = .ready then
    { s with phase := .joined, child := [], owner := s.child ++ s.owner, cache := g.roots }
  else s

-- Root duplicates are irrelevant. The cached value and a direct root,
-- when both present, refer to the same graph in the projection.
def scan (g : Heap) (s : State) (keep : Bool) : State :=
  let handle := s.handle && keep
  let cache := if handle then s.cache else []
  let live := if handle then cache else if s.held then g.roots else []
  let kept := survivors { g with objects := s.owner, roots := live }
  if handle || s.held then { s with handle, cache, owner := kept }
  else { disposed with owner := kept }

def advance (g : Heap) (s : State) : Event → Option State
  | .park => if s.phase = .running then some { s with phase := .parked } else none
  | .resume => if s.phase = .parked then some { s with phase := .running } else none
  | .finish =>
      if s.phase = .running then
        some { s with phase := .detached, child := survivors { g with objects := s.child } }
      else none
  | .publish =>
      if s.phase = .detached then
        some (if s.handle then { s with phase := .ready } else disposed)
      else none
  | .collect keep => some <| match s.phase with
    | .running | .parked | .detached => { s with handle := s.handle && keep }
    | .ready => if keep then scan g (join g s) true else disposed
    | .joined => scan g s keep
    | .disposed => disposed
  | .wait =>
      if s.handle && (s.phase == .ready || s.phase == .joined) then
        some { (join g s) with held := true }
      else none
  | .release => some { s with held := false }

abbrev protocol (g : Heap) : Lts Event State := fun s e t => advance g s e = some t

def adopted (g : Heap) (handle held : Bool) : State :=
  { phase := .joined, handle, owner := survivors g,
    cache := if handle then g.roots else [], held }

inductive Shape (g : Heap) : State → Prop where
  | running (h) : Shape g { (start g) with handle := h }
  | parked (h) : Shape g { (start g) with handle := h, phase := .parked }
  | detached (h) : Shape g { phase := .detached, handle := h, child := survivors g }
  | ready : Shape g { phase := .ready, handle := true, child := survivors g }
  | joined (h p) : Shape g (adopted g h p)
  | disposed : Shape g TaskHeap.disposed

variable {g : Heap} {s t : State} {e : Event} {es : List Event}

theorem rescan (valid : Valid g) (h p keep : Bool) :
    scan g (adopted g h p) keep =
      if (h && keep) || p then adopted g (h && keep) p else disposed := by
  have again : survivors {g with objects := survivors g} = survivors g :=
    sweep_idempotent valid
  have empty : survivors {g with objects := survivors g, roots := []} = [] :=
    no_roots ⟨by simp, (retained_valid valid).2⟩ rfl
  cases h <;> cases p <;> cases keep <;>
    simp [scan, adopted, again, empty, disposed]

theorem preserve (valid : Valid g) (inv : Shape g s) (step : protocol g s e t) :
    Shape g t := by
  cases inv with
  | running h =>
    cases e <;> simp [protocol, advance, start] at step <;> subst t
    · exact .parked h
    · exact .detached h
    · exact .running _
    · exact .running _
  | parked h =>
    cases e <;> simp [protocol, advance, start] at step <;> subst t
    · exact .running h
    · exact .parked _
    · exact .parked _
  | detached h =>
    cases e <;> simp [protocol, advance] at step <;> subst t
    · split
      · subst h
        exact .ready
      · exact .disposed
    · exact .detached _
    · exact .detached _
  | ready =>
    cases e <;> simp [protocol, advance, join] at step <;> subst t
    · split
      · change Shape g (scan g (adopted g true false) true)
        rw [rescan valid]
        exact .joined _ _
      · exact .disposed
    · exact .joined true true
    · exact .ready
  | joined h p =>
    cases e with
    | collect keep =>
      change some (scan g (adopted g h p) keep) = some t at step
      rw [rescan valid] at step
      cases step
      split
      · exact .joined _ _
      · exact .disposed
    | wait =>
      cases h <;> simp [protocol, advance, join, adopted] at step
      subst t
      exact .joined _ _
    | release =>
      cases step
      exact .joined _ _
    | _ => simp [protocol, advance, adopted] at step
  | disposed =>
    cases e <;> simp [protocol, advance, disposed] at step <;> subst t <;> exact .disposed

theorem always_shape (valid : Valid g) : (protocol g).Always (start g) (Shape g) := by
  intro t reachable
  induction reachable with
  | start => exact .running true
  | step _ action ih => exact preserve valid ih action

theorem exclusive (valid : Valid g) (run : (protocol g).Steps (start g) es s) :
    s.child = [] ∨ s.owner = [] := by
  cases always_shape valid _ run.reaches <;> simp [start, adopted, disposed]

theorem adopted_exact (valid : Valid g) (run : (protocol g).Steps (start g) es s)
    (joined : s.phase = .joined) (i : Nat) :
    i ∈ s.owner ↔ Reachable g i := by
  cases always_shape valid _ run.reaches <;> simp_all [start, adopted, disposed, sweep_exact valid]

theorem wait_safe (valid : Valid g) (run : (protocol g).Steps (start g) es s)
    (wait : protocol g s .wait t) :
    t.child = [] ∧ t.owner = survivors g ∧ t.cache = g.roots ∧ t.handle ∧ t.held := by
  cases always_shape valid _ run.reaches <;>
    simp [protocol, advance, start, adopted, disposed, join] at wait
  · subst t
    simp
  · obtain ⟨h, rfl⟩ := wait
    simp [h]

theorem suspend_restore (running : s.phase = .running) :
    (advance g s .park).bind (fun u => advance g u .resume) = some s := by
  cases s
  simp_all [advance]

theorem private_collection (busy : s.phase = .running ∨ s.phase = .parked ∨
    s.phase = .detached) (keep : Bool) :
    advance g s (.collect keep) = some { s with handle := s.handle && keep } := by
  rcases busy with h | h | h <;> simp [advance, h]

theorem ready_exact (valid : Valid g) (reached : (protocol g).Reachable (start g) s)
    (ready : s.phase = .ready) (i : Nat) :
    s.handle ∧ s.owner = [] ∧ (i ∈ s.child ↔ Reachable g i) := by
  cases always_shape valid _ reached <;> simp_all [start, adopted, disposed, sweep_exact valid]

theorem passive_adoption (valid : Valid g) (reached : (protocol g).Reachable (start g) s)
    (ready : s.phase = .ready) : advance g s (.collect true) = some (adopted g true false) := by
  cases always_shape valid _ reached <;> simp [start, adopted, disposed] at ready
  simp only [advance, join, if_true, List.append_nil]
  change some (scan g (adopted g true false) true) = _
  rw [rescan valid]
  rfl

theorem hold_after_wait (valid : Valid g) (reached : (protocol g).Reachable (start g) s)
    (wait : protocol g s .wait t) (keep : Bool) :
    advance g t .wait = some t ∧
    advance g t (.collect keep) = some (adopted g keep true) := by
  obtain ⟨_, run⟩ := reached.steps
  obtain ⟨child, owner, cache, handle, held⟩ := wait_safe valid run wait
  have joined : t.phase = .joined := by
    cases always_shape valid _ (run.snoc wait).reaches <;> simp_all [start, adopted, disposed]
  have eq : t = adopted g true true := by cases t; simp_all [adopted]
  rw [eq]
  constructor
  · rfl
  · change some (scan g (adopted g true true) keep) = _
    rw [rescan valid]
    simp

theorem release_last (valid : Valid g) (reached : (protocol g).Reachable (start g) s)
    (joined : s.phase = .joined) :
    (advance g s .release).bind (fun u => advance g u (.collect false)) = some disposed := by
  cases always_shape valid _ reached <;> simp [start, adopted, disposed] at joined
  rename_i h p
  change some (scan g (adopted g h false) false) = _
  rw [rescan valid]
  simp

theorem abandoned (s : State) (detached : s.phase = .detached) (lost : s.handle = false) :
    advance g s .publish = some disposed := by simp [advance, detached, lost]

-- Root 0 reaches 1 through a cycle, while 2 is garbage. A root-only
-- transfer would omit the child even though a legal wait preserves it.
def cycle : Heap where
  objects := [2, 1, 0]
  roots := [0]
  children := fun i => if i = 0 then [1] else if i = 1 then [0] else []

theorem root_only_loses_child :
    ∃ s, (protocol cycle).Steps (start cycle) [.park, .resume, .finish, .publish, .wait] s ∧
      1 ∈ s.owner ∧ 1 ∉ s.cache ∧ 2 ∉ s.owner := by
  exact ⟨adopted cycle true true,
    .cons rfl (.cons rfl (.cons rfl (.cons rfl (.cons rfl .nil)))),
    by decide, by decide, by decide⟩

end CSharpX.TaskHeap
