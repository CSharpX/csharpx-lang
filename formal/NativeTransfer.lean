import Std

namespace CSharpX.NativeTransfer

/- One successful generation change, starting at admission. Events are
   serialized observations of a single transfer. The sender's old handle
   cannot release the new generation. A claimed value is the receiver's
   responsibility until Dispose. This is a protocol model, independent of
   scheduling, the C representation and allocator correctness. -/
inductive Owner where
  | pending | queued | result | receiver | released
  deriving DecidableEq, Repr

inductive Event where
  | enqueue | deliver | reject | discardQueue | collectResult | unpack | dispose
  deriving DecidableEq, Repr

-- The second projection counts actual releases. A late cancellation or a
-- second collection may observe a different owner and has no effect.
def step : Owner → Event → Owner × Nat
  | .pending, .enqueue => (.queued, 0)
  | .pending, .deliver | .queued, .deliver => (.result, 0)
  | .pending, .reject | .queued, .discardQueue | .result, .collectResult
    | .receiver, .dispose => (.released, 1)
  | .result, .unpack => (.receiver, 0)
  | o, _ => (o, 0)

def live : Owner → Nat
  | .released => 0
  | _ => 1

def run : Owner → List Event → Owner × Nat
  | o, [] => (o, 0)
  | o, e :: rest =>
    let first := step o e
    let tail := run first.1 rest
    (tail.1, first.2 + tail.2)

theorem conserve_step (o : Owner) (e : Event) :
    (step o e).2 + live (step o e).1 = live o := by
  cases o <;> cases e <;> decide

theorem conserve (o : Owner) (events : List Event) :
    (run o events).2 + live (run o events).1 = live o := by
  induction events generalizing o with
  | nil => simp [run]
  | cons e es ih =>
    simp only [run, Nat.add_assoc, ih, conserve_step]

theorem at_most_once (events : List Event) : (run .pending events).2 ≤ 1 := by
  have h := conserve .pending events
  simp only [live] at h
  omega

theorem claim_disarms_collector :
    run .result [.unpack, .collectResult, .reject] = (.receiver, 0) := by decide

-- Repeated waits can observe completion, but only one can acquire the
-- result. Count successful claims separately from the number of releases.
def available : Owner → Nat
  | .receiver | .released => 0
  | _ => 1

def claims : Owner → List Event → Nat
  | _, [] => 0
  | o, e :: rest =>
    (if o = .result ∧ e = .unpack then 1 else 0) + claims (step o e).1 rest

theorem single_receiver (o : Owner) (events : List Event) :
    claims o events ≤ available o := by
  induction events generalizing o with
  | nil => simp [claims]
  | cons e es ih =>
    have next := ih (step o e).1
    have bound : (if o = .result ∧ e = .unpack then 1 else 0) +
        available (step o e).1 ≤ available o := by
      cases o <;> cases e <;> decide
    exact Nat.le_trans (Nat.add_le_add_left next _) bound

theorem delivered_keeps_ownership :
    run .pending [.deliver, .reject] = (.result, 0) ∧
    run .pending [.enqueue, .deliver, .discardQueue] = (.result, 0) := by decide

-- Completion hypothesis: each possible owner eventually performs its
-- own cleanup. No fairness or eventual client disposal is assumed above.
def cleanup : List Event := [.reject, .discardQueue, .collectResult, .dispose]

theorem cleanup_exact (events : List Event) :
    run .pending (events ++ cleanup) = (.released, 1) := by
  have done (o : Owner) : run o cleanup = (.released, live o) := by
    cases o <;> decide
  have finish (o : Owner) (es : List Event) :
      run o (es ++ cleanup) = (.released, live o) := by
    induction es generalizing o with
    | nil => exact done o
    | cons e rest ih =>
      simp only [List.cons_append, run, ih, conserve_step]
  exact finish .pending events

end CSharpX.NativeTransfer
