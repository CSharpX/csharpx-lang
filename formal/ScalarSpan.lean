import ByteView
import Contracts

/-! The runtime carries element counts and starts in signed 32-bit slots.
The pointer offset and copy length scale them in 64 bits. A byte lane
denotes part of one erased element, independently of its encoding. -/

namespace CSharpX.ScalarSpan
open ByteView

def scaled (n : Int32) (width : UInt64) : Nat :=
  (n.toUInt32.toUInt64 * width).toNat

theorem scaled_exact {n : Int32} {w : UInt64}
    (nonneg : 0 ≤ n.toInt) (width : w.toNat ≤ 8) :
    scaled n w = n.toInt.toNat * w.toNat ∧ scaled n w < 2 ^ 63 := by
  have sign : 0 ≤ n := Int32.le_iff_toInt_le.mpr nonneg
  have top : n.toInt.toNat ≤ 2147483647 := by have := Int32.toInt_lt n; omega
  have cap := Nat.mul_le_mul top width
  have cast : n.toUInt32.toNat = n.toInt.toNat := by
    rw [Int32.toNat_toUInt32_of_le sign, Int32.toInt_eq_toNatClampNeg sign]
    simp
  unfold scaled
  rw [UInt64.toNat_mul, UInt32.toNat_toUInt64, cast, Nat.mod_eq_of_lt (by omega)]
  exact ⟨rfl, by omega⟩

theorem scaled_range {v : View} {backing : Int32} {w : UInt64}
    (hv : Valid v backing) (width : w.toNat ≤ 8) :
    scaled v.start w + scaled v.count w ≤ scaled backing w ∧ scaled backing w < 2 ^ 63 := by
  unfold Valid at hv
  obtain ⟨start, _⟩ := scaled_exact hv.1 width
  obtain ⟨count, _⟩ := scaled_exact hv.2.1 width
  obtain ⟨size, hi⟩ := scaled_exact (n := backing) (by omega) width
  refine ⟨?_, hi⟩
  rw [start, count, size, ← Nat.add_mul]
  exact Nat.mul_le_mul_right _ (by omega)

-- In particular every byte touched by a typed load or store lies in the
-- backing payload. The addition in the view happens before widening.
theorem element_address {v : View} {backing i : Int32} {w : UInt64} {lane : Nat}
    (hv : Valid v backing) (ok : i.toUInt32 < v.count.toUInt32)
    (width : w.toNat ≤ 8) (byte : lane < w.toNat) :
    scaled (v.start + i) w + lane = scaled v.start w + scaled i w + lane ∧
    scaled (v.start + i) w + lane < scaled backing w ∧ scaled backing w < 2 ^ 63 := by
  obtain ⟨sum, lo, hi⟩ := index_safe hv ok
  have pos := (unsigned_index _ _ (Int32.le_iff_toInt_le.mpr hv.2.1)).mp ok
  have nonneg := Int32.le_iff_toInt_le.mp pos.1
  rw [Int32.toInt_zero] at nonneg
  obtain ⟨size, cap⟩ := scaled_exact (n := backing) (by omega) width
  refine ⟨?_, ?_, cap⟩
  · rw [(scaled_exact lo width).1, (scaled_exact hv.1 width).1,
        (scaled_exact nonneg width).1, sum, Int.toNat_add hv.1 nonneg, Nat.add_mul]
  · rw [(scaled_exact lo width).1, size]
    have h : (v.start + i).toInt.toNat + 1 ≤ backing.toInt.toNat := by omega
    have bound := Nat.mul_le_mul_right w.toNat h
    rw [Nat.add_mul, Nat.one_mul] at bound
    omega

def copy (src dst : View) (width : UInt64) (mem : Bytes) : Bool × Bytes :=
  if src.count.toUInt32 ≤ dst.count.toUInt32 then
    (true, move (scaled src.start width) (scaled dst.start width)
      (scaled src.count width) mem)
  else (false, mem)

-- Capacity is compared in elements. The snapshot, frame and both payload
-- bounds below are in bytes, including partial-word offsets and aliases.
theorem copy_spec {src dst : View} {backing : Int32} {w : UInt64} (mem : Bytes)
    (hs : Valid src backing) (hd : Valid dst backing) (width : w.toNat ≤ 8) :
    let out := copy src dst w mem
    (out.1 ↔ src.count.toInt ≤ dst.count.toInt) ∧
    (∀ k, out.1 → k < scaled src.count w →
      scaled src.start w + k < scaled backing w ∧
      scaled dst.start w + k < scaled backing w ∧
      out.2 (scaled dst.start w + k) = mem (scaled src.start w + k)) ∧
    (∀ j, (¬out.1 ∨ j < scaled dst.start w ∨
      scaled dst.start w + scaled src.count w ≤ j) → out.2 j = mem j) := by
  have ns : 0 ≤ src.count := Int32.le_iff_toInt_le.mpr hs.2.1
  have nd : 0 ≤ dst.count := Int32.le_iff_toInt_le.mpr hd.2.1
  have fromBound := (scaled_range hs width).1
  have toBound := (scaled_range hd width).1
  simp only [copy, copy_fits _ _ ns nd, Int32.le_iff_toInt_le]
  split
  · rename_i fits
    have cap : scaled src.count w ≤ scaled dst.count w := by
      rw [(scaled_exact hs.2.1 width).1, (scaled_exact hd.2.1 width).1]
      exact Nat.mul_le_mul_right _ (by omega)
    refine ⟨by simp [fits], ?_, ?_⟩
    · intro k _ h
      refine ⟨by omega, by omega, ?_⟩
      simp only [move_exact, snapshot]
      rw [if_pos (by omega), Nat.add_sub_cancel_left]
    · intro j h
      simp only [move_exact, snapshot]
      rw [if_neg (by rcases h with wrong | h; exact (wrong rfl).elim; omega)]
  · rename_i short
    simp [short]

open Contracts

-- Project a for-loop onto its index. The producer must establish the
-- length and index are stable between the test and each access, and
-- that every back edge advances by exactly one.
theorem loop_guard {n i : Int32} {steps : Nat} (valid : 0 ≤ n)
    (reached : Prefix count n 0 i steps) (test : i < n) :
    i.toUInt32 < n.toUInt32 ∧ (i + 1).toInt = i.toInt + 1 ∧ (i + 1) ≤ n := by
  have initial : Head count n 0 := ⟨valid, by simpa [count] using valid⟩
  have active : Taking count n i :=
    ⟨(prefix_safe count_conditions initial reached).1, by simp [count, test]⟩
  obtain ⟨lo, hi, _, inc, _⟩ := count_step active
  refine ⟨(unsigned_index i n valid).mpr ⟨Int32.le_iff_toInt_le.mpr lo, test⟩, inc, ?_⟩
  rw [Int32.le_iff_toInt_le, inc]
  omega

-- Under those conditions, eliminating the fault edge is observationally
-- equal to keeping the array check, for any normal or exceptional body.
theorem loop_elision {α : Type} {n i : Int32} {steps : Nat} (valid : 0 ≤ n)
    (reached : Prefix count n 0 i steps) (test : i < n) (access fault : α) :
    (if i.toUInt32 < n.toUInt32 then access else fault) = access :=
  if_pos (loop_guard valid reached test).1

-- Length - 1 is exactly -1 for an empty input. This also justifies
-- normalizing the inclusive forward guard before applying loop_guard.
theorem predecessor {n : Int32} (valid : 0 ≤ n) :
    (n - 1).toInt = n.toInt - 1 := by
  have lo := Int32.le_iff_toInt_le.mp valid
  have hi := Int32.toInt_lt n
  rw [Int32.toInt_zero] at lo
  rw [Int32.toInt_sub, Int32.toInt_one, Int.bmod_eq_of_le] <;> omega

theorem inclusive_iff {n i : Int32} (valid : 0 ≤ n) :
    i ≤ n - 1 ↔ i < n := by
  rw [Int32.le_iff_toInt_le, predecessor valid, Int32.lt_iff_toInt_lt]
  omega

-- Project a descending loop onto its counter using the same operational
-- Prefix relation. Only the guard and body determine reachable heads.
def descending : Loop Int32 Int32 Int32 32 where
  signed := true
  pc := fun n => 0 ≤ n
  init := fun n => some (n - 1)
  inv := fun n i => some (-1 ≤ i && i < n)
  test := fun _ i => some (decide (0 ≤ i))
  body := fun _ i => some (i - 1)
  rank := fun _ i => some i.toBitVec
  finish := fun _ i => some i
  post := fun _ i => some (i == -1)

theorem descending_prefix {n i : Int32} {steps : Nat} (valid : 0 ≤ n)
    (reached : Prefix descending n (n - 1) i steps) :
    -1 ≤ i.toInt ∧ i.toInt = n.toInt - 1 - steps := by
  induction reached with
  | here =>
    have lo := Int32.le_iff_toInt_le.mp valid
    rw [Int32.toInt_zero] at lo
    rw [predecessor valid]
    omega
  | @next t u _ _ guard body ih =>
    have pos : 0 ≤ t := by simpa [descending] using guard
    have lo := Int32.le_iff_toInt_le.mp pos
    rw [Int32.toInt_zero] at lo
    have step : t - 1 = u := by simpa [descending] using body
    rw [← step, predecessor pos]
    omega

theorem descending_guard {n i : Int32} {steps : Nat} (valid : 0 ≤ n)
    (reached : Prefix descending n (n - 1) i steps) (test : 0 ≤ i) :
    i.toUInt32 < n.toUInt32 ∧ (i - 1).toInt = i.toInt - 1 ∧
    steps < n.toInt.toNat := by
  have head := descending_prefix valid reached
  have lo := Int32.le_iff_toInt_le.mp test
  rw [Int32.toInt_zero] at lo
  refine ⟨(unsigned_index _ _ valid).mpr ⟨test, ?_⟩, predecessor test, by omega⟩
  rw [Int32.lt_iff_toInt_lt]
  omega

-- Guarded fallback for unproved indices. A disabled descriptor reports
-- length zero, leaving the original checked path responsible for faults.
theorem descriptor_guard (enabled : Bool) (i n : Int32) (valid : 0 ≤ n) :
    i.toUInt32 < (if enabled then n else 0).toUInt32 ↔
      enabled = true ∧ 0 ≤ i ∧ i < n := by
  cases enabled
  · simp [UInt32.lt_iff_toNat_lt, show (0 : Int32).toUInt32.toNat = 0 by decide]
  · simpa using unsigned_index i n valid

theorem fast_path {α : Type} {n i : Int32} {steps : Nat} (valid : 0 ≤ n)
    (reached : Prefix count n 0 i steps) (test : i < n)
    (enabled : Bool) (direct checked : α) :
    (if i.toUInt32 < (if enabled then n else 0).toUInt32 then direct else checked)
      = (if enabled then direct else checked) := by
  have safe := (unsigned_index _ _ valid).mp (loop_guard valid reached test).1
  simp [descriptor_guard enabled i n valid, safe.1, test]

theorem span_loop {v : View} {backing i : Int32} {w : UInt64} {steps lane : Nat}
    (valid : Valid v backing) (width : w.toNat ≤ 8) (byte : lane < w.toNat)
    (reached : Prefix count v.count 0 i steps) (test : i < v.count) :
    scaled (v.start + i) w + lane < scaled backing w := by
  have ok := (loop_guard (Int32.le_iff_toInt_le.mpr valid.2.1) reached test).1
  exact (element_address valid ok width byte).2.1

-- The word-at-a-time shared copier computes (count - 1) - index.
-- ByteView.copy_addresses uses (count - index) - 1. Both orders are exact.
theorem reverse_slot (count i : Int32) (lo : 0 ≤ i.toInt) (hi : i.toInt < count.toInt) :
    (count - 1 - i).toInt = count.toInt - i.toInt - 1 ∧
    0 ≤ (count - 1 - i).toInt ∧ (count - 1 - i).toInt < count.toInt := by
  have top := Int32.toInt_lt count
  have dec : (count - 1).toInt = count.toInt - 1 := by
    rw [Int32.toInt_sub, Int32.toInt_one, Int.bmod_eq_of_le] <;> omega
  rw [Int32.toInt_sub, dec, Int.bmod_eq_of_le] <;> omega

-- A signed upper bound alone would accept a negative index after a
-- write to the induction variable. Replacing a backing array also breaks
-- the implication if the replacement is shorter.
theorem unstable_counterexamples :
    ((-1 : Int32) < 3 ∧ ¬(-1 : Int32).toUInt32 < (3 : Int32).toUInt32) ∧
    ((2 : Int32) < 3 ∧ ¬(2 : Int32).toUInt32 < (2 : Int32).toUInt32) := by decide

end CSharpX.ScalarSpan
