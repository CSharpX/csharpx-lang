import CommitBatch

namespace CSharpX.DrainGate

-- A single reader consumes complete (ID, text, version) triples after
-- the first request. Later producers may extend the observed prefix.
def take (count fields : Int32) : Int32 :=
  if count < 1 ∨ count ≥ 16 ∨ fields < 3 then 0
  else if fields / 3 < 16 - count then fields / 3 else 16 - count

def mayWait (append recovering : Bool) (fields : Int32) : Bool :=
  append && !recovering && fields ≥ 3 && fields < 9

theorem wait_exact (a r : Bool) (f : Int32) :
    mayWait a r f ↔ a ∧ ¬r ∧ (f.toInt / 3 = 1 ∨ f.toInt / 3 = 2) := by
  simp only [mayWait, Bool.and_eq_true, Bool.not_eq_true', Bool.not_eq_true, and_assoc,
    decide_eq_true_eq, Int32.lt_iff_toInt_lt, ge_iff_le, Int32.le_iff_toInt_le,
    show (3 : Int32).toInt = 3 by decide, show (9 : Int32).toInt = 9 by decide]
  cases a <;> cases r <;> simp <;> omega

theorem take_exact (c f : Int32) :
    (take c f).toInt = if c.toInt < 1 ∨ 16 ≤ c.toInt ∨ f.toInt < 3 then 0
      else min (f.toInt / 3) (16 - c.toInt) := by
  unfold take
  simp only [Int32.lt_iff_toInt_lt, ge_iff_le, Int32.le_iff_toInt_le,
    Int32.toInt_one, show (3 : Int32).toInt = 3 by decide,
    show (16 : Int32).toInt = 16 by decide]
  split
  · rfl
  · have := Int32.toInt_lt f
    have div : (f / 3).toInt = f.toInt / 3 := by
      rw [Int32.toInt_div, show (3 : Int32).toInt = 3 by decide,
        Int.tdiv_eq_ediv_of_nonneg (by omega), Int.bmod_eq_of_le] <;> omega
    have room : (16 - c).toInt = 16 - c.toInt := by
      rw [Int32.toInt_sub, show (16 : Int32).toInt = 16 by decide, Int.bmod_eq_of_le] <;> omega
    rw [div, room]
    split <;> omega

theorem capacity {c f : Int32} (count : 1 ≤ c.toInt ∧ c.toInt ≤ 16) (fields : 0 ≤ f.toInt) :
    let n := (take c f).toInt
    0 ≤ n ∧ c.toInt + n ≤ 16 ∧ 3 * n ≤ f.toInt ∧
      (c.toInt + n = 16 ∨ f.toInt - 3 * n < 3) := by
  dsimp
  rw [take_exact]
  split <;> omega

theorem triple_available {c f : Int32} {i : Nat}
    (count : 1 ≤ c.toInt ∧ c.toInt ≤ 16) (fields : 0 ≤ f.toInt)
    (more : i < (take c f).toInt) :
    c.toInt + i < 16 ∧ 3 * i + 3 ≤ f.toInt := by
  have := capacity count fields
  omega

theorem same_commands {α : Type} {c f : Int32} (old added : List α)
    (count : 1 ≤ c.toInt ∧ c.toInt ≤ 16) (fields : f.toInt = old.length) :
    let n := 3 * (take c f).toInt.toNat
    (old ++ added).take n = old.take n ∧
    (old ++ added).drop n = old.drop n ++ added ∧
    ((old ++ added).take n).length = n := by
  have := capacity count (show 0 ≤ f.toInt by omega)
  have room : 3 * (take c f).toInt.toNat ≤ old.length := by omega
  dsimp
  rw [List.take_append_of_le_length room, List.drop_append_of_le_length room, List.length_take,
    Nat.min_eq_left room]
  exact ⟨rfl, rfl, rfl⟩

-- Changing how many commands a reader drains cannot publish any
-- positive response for an unconfirmed commit, even after a partial drain.
theorem failed_batch {c f : Int32} {xs : List CommitBatch.Item}
    (shape : xs.length = c.toInt + (take c f).toInt) {d : CommitBatch.Outcome}
    (failure : CommitBatch.confirmed d = false) :
    (CommitBatch.prepare d xs).map CommitBatch.Item.result =
      List.replicate (c.toInt + (take c f).toInt).toNat (-2) := by
  rw [CommitBatch.failure_mask d failure, ← shape, Int.toNat_natCast]

end CSharpX.DrainGate
