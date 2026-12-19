import Std
import X86.Proofs.Reachable

namespace CSharpX.CommitBatch

open X86

-- Receipt.Publish, using the same signed 64-bit result representation.
def publish (committed : Bool) (result : Int64) : Int64 :=
  if committed then result else -2

theorem publish_spec (committed : Bool) (result : Int64) :
    (0 < publish committed result ↔ committed ∧ 0 < result) ∧
    (committed → publish committed result = result) ∧
    (¬committed → publish committed result = -2) := by
  cases committed <;> simp [publish, show ¬(0 : Int64) < -2 by decide]

-- An ordinal identifies a dequeued request, independently of row ID or
-- the 1 returned by many successful updates. It spans multiple batches.
structure Item where
  ordinal : Nat
  result : Int64
  deriving DecidableEq

inductive Outcome where
  | commit
  | rollback
  | ambiguous (persisted : Bool)
  deriving DecidableEq

def confirmed : Outcome → Bool
  | .commit => true
  | _ => false

-- Persisted records carry a ghost bit distinguishing a known commit from
-- one whose outcome the writer cannot observe. Per-item failures (including
-- savepoint rollback) have a nonpositive result and add no write.
def writes (outcome : Outcome) (batch : List Item) : List (Item × Bool) :=
  let changed := batch.filter fun x => 0 < x.result
  match outcome with
  | .commit => changed.map fun x => (x, true)
  | .ambiguous true => changed.map fun x => (x, false)
  | _ => []

def prepare (outcome : Outcome) (batch : List Item) : List Item :=
  batch.map fun x => { x with result := publish (confirmed outcome) x.result }

theorem failure_mask (d : Outcome) (failed : confirmed d = false) (xs : List Item) :
    (prepare d xs).map Item.result = List.replicate xs.length (-2) := by
  induction xs with
  | nil => rfl
  | cons x xs ih => simp [prepare, publish, failed, List.replicate_succ] at ih ⊢; exact ih

theorem prepared_sound (d : Outcome) (xs : List Item) (x : Item)
    (ready : x ∈ prepare d xs) (success : 0 < x.result) :
    (x, true) ∈ writes d xs := by
  obtain ⟨item, member, rfl⟩ := List.mem_map.mp ready
  obtain ⟨commit, pos⟩ := (publish_spec _ _).1.mp success
  cases d <;> simp [confirmed] at commit
  exact List.mem_map.mpr ⟨item, List.mem_filter.mpr ⟨member, decide_eq_true pos⟩, rfl⟩

structure State where
  next : Nat := 0
  staged : List Item := []
  ready : List Item := []
  sent : List Item := []
  store : List (Item × Bool) := []
  stopped : Bool := false

inductive Event where
  | stage (x : Item)
  | resolve (d : Outcome) (batch : List Item)
  | reply (x : Item)
  | interrupt

def stage (s : State) (r : Int64) : State :=
  { s with next := s.next + 1, staged := s.staged ++ [⟨s.next, r⟩] }

def resolve (s : State) (d : Outcome) : State :=
  { s with staged := [], ready := prepare d s.staged, store := s.store ++ writes d s.staged }

-- One writer. No next batch during publication. A successful TryWrite
-- removes just the front item, with no guard about the store or result.
-- An interruption freezes the unacknowledged suffix for observation.
inductive Step : Event → State → State → Prop where
  | add (s : State) (r : Int64) (live : !s.stopped) (idle : s.ready = [])
      (room : s.staged.length < 16) : Step (.stage ⟨s.next, r⟩) s (stage s r)
  | close (s : State) (d : Outcome) (live : !s.stopped) (idle : s.ready = [])
      (nonempty : s.staged ≠ []) : Step (.resolve d s.staged) s (resolve s d)
  | send (s : State) (x : Item) (xs : List Item) (live : !s.stopped)
      (front : s.ready = x :: xs) :
      Step (.reply x) s { s with ready := xs, sent := s.sent ++ [x] }
  | stop (s : State) (live : !s.stopped) :
      Step .interrupt s { s with stopped := true }

abbrev writer : Lts Event State := fun s e t => Step e s t

-- All issued ordinals occur exactly once, with published replies first.
-- The certified store membership is inductive across all three phases.
structure Valid (s : State) : Prop where
  order : (s.sent ++ s.ready ++ s.staged).map Item.ordinal = List.range s.next
  bounded : s.ready.length + s.staged.length ≤ 16
  certified : ∀ x ∈ s.sent ++ s.ready, 0 < x.result → (x, true) ∈ s.store

variable {s t : State} {e : Event} {events : List Event}

theorem preserve (inv : Valid s) (action : writer s e t) : Valid t := by
  cases action with
  | add s r _ _ room =>
    constructor
    · simp only [stage, ← List.append_assoc, List.map_append, List.range_succ] at *
      have h := inv.order
      simp only [List.map_append] at h
      rw [h]
      rfl
    · simp [stage, *]
      omega
    · exact inv.certified
  | close s d _ idle _ =>
    constructor
    · simpa [resolve, prepare, List.map_append, List.map_map, Function.comp_def, idle]
        using inv.order
    · simpa [resolve, prepare, idle] using inv.bounded
    · intro x mem pos
      rcases List.mem_append.mp mem with sent | queued
      · exact List.mem_append_left _ (inv.certified x (List.mem_append_left _ sent) pos)
      · exact List.mem_append_right _ (prepared_sound d _ x queued pos)
  | send s x xs _ front =>
    constructor
    · simpa [front, List.append_assoc] using inv.order
    · have h := inv.bounded
      simp only [front, List.length_cons] at h
      change xs.length + s.staged.length ≤ 16
      omega
    · simpa [front, List.append_assoc] using inv.certified
  | stop s _ => exact ⟨inv.order, inv.bounded, inv.certified⟩

theorem always_valid : writer.Always {} Valid := by
  intro t reachable
  induction reachable with
  | start => exact ⟨rfl, by decide, by simp⟩
  | step _ action ih => exact preserve ih action

theorem batch_bound (run : writer.Steps {} events s) :
    s.ready.length + s.staged.length ≤ 16 := (always_valid _ run.reaches).bounded

theorem decided_size {d : Outcome} {xs : List Item} (run : writer.Steps {} events s)
    (finish : writer s (.resolve d xs) t) :
    1 ≤ xs.length ∧ xs.length ≤ 16 ∧ t.ready.length = xs.length := by
  have bound := batch_bound run
  cases finish with
  | close s d _ idle nonempty =>
    refine ⟨List.length_pos_iff.mpr nonempty, by omega, ?_⟩
    simp [resolve, prepare]

theorem interrupted (halt : s.stopped) : ¬writer s e t := by
  intro action
  cases action <;> simp_all

def replies : Event → List Item
  | .reply x => [x]
  | _ => []

def records : Event → List (Item × Bool)
  | .resolve d xs => writes d xs
  | _ => []

theorem history (run : writer.Steps s events t) :
    t.sent = s.sent ++ events.flatMap replies ∧
    t.store = s.store ++ events.flatMap records := by
  induction run with
  | nil => simp
  | @cons s t u e es action _ ih =>
    have one : t.sent = s.sent ++ replies e ∧ t.store = s.store ++ records e := by
      cases action <;> simp [stage, resolve, replies, records]
    simp [ih.1, ih.2, one.1, one.2, List.append_assoc]

theorem reachable_history (reached : writer.Reachable {} s) :
    ∃ es, writer.Steps {} es s ∧ s.sent = es.flatMap replies ∧ s.store = es.flatMap records := by
  obtain ⟨es, run⟩ := reached.steps
  exact ⟨es, run, by simpa using history run⟩

theorem reply_ordinal {x : Item} (run : writer.Steps {} events s)
    (send : writer s (.reply x) t) : x.ordinal = s.sent.length ∧ x.ordinal < s.next := by
  have inv := always_valid _ run.reaches
  cases send with
  | send s x xs _ front =>
    have order := inv.order
    simp only [front, List.map_append, List.map_cons, List.append_assoc] at order
    have len := congrArg List.length order
    simp at len
    have bound : s.sent.length < s.next := by omega
    have atIndex := congrArg (fun ids => ids[s.sent.length]?) order
    simp only [List.getElem?_append_right (by simp : (s.sent.map Item.ordinal).length ≤ s.sent.length),
      List.getElem?_range bound] at atIndex
    simp at atIndex
    exact ⟨atIndex, by omega⟩

-- The commit event belongs to the strict prefix before this particular
-- reply. An ambiguous outcome with persisted=true cannot be the witness.
theorem reply_after_commit {x : Item} (run : writer.Steps {} events s)
    (send : writer s (.reply x) t) (positive : 0 < x.result) :
    ∃ xs, Event.resolve .commit xs ∈ events ∧ x ∈ xs := by
  have inv := always_valid _ run.reaches
  have ready : x ∈ s.ready := by cases send <;> simp_all
  have mem := inv.certified x (List.mem_append_right _ ready) positive
  rw [(history run).2] at mem
  have logged : (x, true) ∈ events.flatMap records := by simpa using mem
  obtain ⟨event, eventIn, record⟩ := List.mem_flatMap.mp logged
  cases event with
  | resolve d xs =>
    cases d with
    | commit =>
      refine ⟨xs, eventIn, ?_⟩
      simp [records, writes] at record
      exact record.1
    | rollback => simp [records, writes] at record
    | ambiguous persisted => cases persisted <;> simp [records, writes] at record
  | _ => simp [records] at record

-- Split at any occurrence, even if a later batch has also been published
-- or the writer has stopped. Only the prefix may justify this success.
theorem trace_reply {before after : List Event} {x : Item}
    (run : writer.Steps {} (before ++ .reply x :: after) s) :
    x.ordinal = (before.flatMap replies).length ∧
    (0 < x.result → ∃ xs, Event.resolve .commit xs ∈ before ∧ x ∈ xs) := by
  have splitAt : ∀ (u : State) (es : List Event),
      writer.Steps u (es ++ .reply x :: after) s →
      ∃ a b, writer.Steps u es a ∧ writer a (.reply x) b := by
    intro u es
    induction es generalizing u with
    | nil =>
      intro h
      cases h with
      | cons step _ => exact ⟨u, _, .nil, step⟩
    | cons event es ih =>
      intro h
      cases h with
      | cons step tail =>
        obtain ⟨a, b, pre, send⟩ := ih _ tail
        exact ⟨a, b, .cons step pre, send⟩
  obtain ⟨a, b, pre, send⟩ := splitAt _ _ run
  refine ⟨?_, reply_after_commit pre send⟩
  rw [(reply_ordinal pre send).1, (history pre).1]
  rfl

-- A failed commit may have persisted. The next batch can still succeed
-- after publishing the negative response to the first command.
theorem recovery_trace :
    ∃ s, writer.Steps {} [
      .stage ⟨0, 7⟩, .resolve (.ambiguous true) [⟨0, 7⟩], .reply ⟨0, -2⟩,
      .stage ⟨1, 8⟩, .resolve .commit [⟨1, 8⟩], .reply ⟨1, 8⟩, .interrupt] s ∧
      s.sent = [⟨0, -2⟩, ⟨1, 8⟩] ∧
      s.store = [(⟨0, 7⟩, false), (⟨1, 8⟩, true)] ∧ s.stopped := by
  have empty : writer.Steps {} [] {} := .nil
  have first := empty.snoc (Step.add {} 7 rfl rfl (by decide))
  have failed := first.snoc (Step.close _ (.ambiguous true) rfl rfl (by decide))
  have sent := failed.snoc (Step.send _ ⟨0, -2⟩ [] rfl rfl)
  have second := sent.snoc (Step.add _ 8 rfl rfl (by decide))
  have confirmed := second.snoc (Step.close _ .commit rfl rfl (by decide))
  have replied := confirmed.snoc (Step.send _ ⟨1, 8⟩ [] rfl rfl)
  exact ⟨_, replied.snoc (Step.stop _ rfl), rfl, rfl, rfl⟩

-- Counterexample for a different implementation that publishes staged
-- results directly, bypassing the transaction decision.
theorem early_publish_invalid :
    ∃ s, writer.Steps {} [.stage ⟨0, 1⟩] s ∧
      ¬Valid { s with sent := s.staged, staged := [] } := by
  refine ⟨stage {} 1, .cons (.add {} 1 rfl rfl (by decide)) .nil, ?_⟩
  intro bad
  have mem := bad.certified ⟨0, 1⟩ (by simp [stage]) (by decide)
  simp [stage] at mem

end CSharpX.CommitBatch
