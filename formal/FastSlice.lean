import ByteView

namespace CSharpX.ByteView

-- LLVM may form the wrapping remaining count even for a rejected start.
-- A valid start includes Count itself, unlike a valid index.
def guard (v : View) (s : Int32) (len : Option Int32) : Bool :=
  s.toUInt32 ≤ v.count.toUInt32 &&
    match len with
    | none => true
    | some n => decide (n.toUInt32 ≤ (v.count - s).toUInt32)

theorem unsigned_start (s n : Int32) (hn : 0 ≤ n) :
    s.toUInt32 ≤ n.toUInt32 ↔ 0 ≤ s ∧ s ≤ n := by
  simp only [Int32.le_iff_toInt_le, Int32.toInt_zero] at *
  change 0 ≤ n.toBitVec.toInt at hn
  change s.toBitVec.toNat ≤ n.toBitVec.toNat ↔
    0 ≤ s.toBitVec.toInt ∧ s.toBitVec.toInt ≤ n.toBitVec.toInt
  simp only [BitVec.toInt_eq_toNat_cond] at *
  have hi := s.toBitVec.isLt
  have h := n.toBitVec.isLt
  split at hn <;> split <;> omega

theorem remaining {v : View} {s : Int32} (h : 0 ≤ s ∧ s ≤ v.count) :
    0 ≤ v.count - s ∧ (v.count - s).toInt = v.count.toInt - s.toInt := by
  have := Int32.toInt_lt v.count
  simp only [Int32.le_iff_toInt_le, Int32.toInt_zero] at *
  rw [Int32.toInt_sub, Int.bmod_eq_of_le] <;> omega

theorem guard_exact (v : View) (s : Int32) (len : Option Int32) (hn : 0 ≤ v.count) :
    guard v s len ↔ fits v s (len.getD (v.count - s)) := by
  simp only [guard, fits, Bool.and_eq_true, decide_eq_true_eq, unsigned_start s v.count hn]
  by_cases h : 0 ≤ s ∧ s ≤ v.count
  · have room := (remaining h).1
    cases len with
    | none => simp [h, room]
    | some n => simpa [h] using unsigned_start n _ room
  · simp [h]

theorem fast_slice {v : View} {backing : Int32} (s : Int32) (len : Option Int32)
    (hv : Valid v backing) (ok : guard v s len) :
    let part := slice v s (len.getD (v.count - s))
    Valid part backing ∧ part.start.toInt = v.start.toInt + s.toInt ∧
    part.owner = v.owner ∧ part.data = v.data ∧
    (len = none → part.start.toInt + part.count.toInt = v.start.toInt + v.count.toInt) := by
  have hn : 0 ≤ v.count := Int32.le_iff_toInt_le.mpr hv.2.1
  have exactRange := (guard_exact _ _ _ hn).mp ok
  obtain ⟨valid, start, owner, data⟩ := slice_safe hv exactRange
  refine ⟨valid, start, owner, data, ?_⟩
  intro noLen
  have h := (unsigned_start s _ hn).mp (decide_eq_true_eq.mp (Bool.and_eq_true _ _ |>.mp ok).1)
  rw [start]
  simp only [noLen, Option.getD, slice, (remaining h).2]
  omega

end CSharpX.ByteView
