import ByteView

/-! Compare a sixteen-byte vector with an inclusive unsigned range. The
model treats its two eight-lane results as little-endian 64-bit masks.
A miss is represented internally by the number of available bytes. -/
namespace CSharpX.ByteRange
open ByteView

def hit (lo hi b : UInt8) : Prop :=
  (lo ≤ b ∧ b ≤ hi) ∨ (hi < lo ∧ (lo ≤ b ∨ b ≤ hi))

instance (lo hi b : UInt8) : Decidable (hit lo hi b) :=
  by unfold hit; infer_instance

-- Wrapping is intentional. Reversed byte bounds denote two intervals
-- joined across 255 and 0, as in the .NET 10 specialized overload.
theorem lane_iff (lo hi b : UInt8) :
    b - lo ≤ hi - lo ↔ hit lo hi b := by
  have := UInt8.toNat_lt b
  have := UInt8.toNat_lt hi
  have := UInt8.toNat_lt lo
  simp only [hit, UInt8.lt_iff_toNat_lt, UInt8.le_iff_toNat_le, UInt8.toNat_sub] at *
  omega

def first (lo hi : UInt8) (m : Bytes) (s : Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => if hit lo hi (m s) then 0 else 1 + first lo hi m (s + 1) n

theorem first_spec (lo hi : UInt8) (m : Bytes) (s n : Nat) :
    let i := first lo hi m s n
    i ≤ n ∧ (i < n → hit lo hi (m (s + i))) ∧
    ∀ j, j < i → ¬hit lo hi (m (s + j)) := by
  induction n generalizing s with
  | zero => simp [first]
  | succ n ih =>
    simp only [first]
    split
    · rename_i h
      simp [h]
    · rename_i h
      obtain ⟨small, found, earlier⟩ := ih (s + 1)
      refine ⟨by omega, fun lt => ?_, ?_⟩
      · rw [← Nat.add_assoc]
        exact found (by omega)
      · intro j prior
        cases j with
        | zero => simpa
        | succ j =>
          rw [show s + j.succ = s + 1 + j by omega]
          exact earlier _ (by omega)

-- One scalar search over a concatenation decomposes at any boundary.
theorem split_first (lo hi : UInt8) (m : Bytes) (s a b : Nat) :
    first lo hi m s (a + b) =
      if first lo hi m s a < a then first lo hi m s a
      else a + first lo hi m (s + a) b := by
  induction a generalizing s with
  | zero => simp [first]
  | succ a ih =>
    rw [Nat.succ_add, first, first]
    by_cases lane : hit lo hi (m s)
    · simp [lane]
    · rw [if_neg lane, if_neg lane, ih]
      rw [show s + a.succ = s + 1 + a by omega]
      split <;> split <;> omega

-- Byte zero has the least significant eight bits. A successful vector
-- lane yields 0xff and a failed lane yields zero.
def mask (lo hi : UInt8) (m : Bytes) (s : Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => (if m s - lo ≤ hi - lo then 255 else 0) +
      256 * mask lo hi m (s + 1) n

theorem mask_bound (lo hi : UInt8) (m : Bytes) (s n : Nat) :
    mask lo hi m s n < 256 ^ n := by
  induction n generalizing s with
  | zero => simp [mask]
  | succ n ih =>
    have := ih (s + 1)
    rw [mask, Nat.pow_succ']
    split <;> omega

theorem mask_zero (lo hi : UInt8) (m : Bytes) (s n : Nat) :
    mask lo hi m s n = 0 ↔ first lo hi m s n = n := by
  induction n generalizing s with
  | zero => simp [mask, first]
  | succ n ih =>
    have := ih (s + 1)
    simp only [mask, first, lane_iff lo hi _]
    split <;> omega

-- Count low zero bits up to the width. Native ctz is only called for a
-- nonzero input, even though this total function is defined on zero.
def trailing : Nat → Nat → Nat
  | 0, _ => 0
  | w + 1, x => if x % 2 = 0 then 1 + trailing w (x / 2) else 0

private theorem shift_byte (w x : Nat) :
    trailing (w + 8) (256 * x) = 8 + trailing w x := by
  have step (n y : Nat) : trailing (n + 1) (2 * y) = 1 + trailing n y := by
    rw [trailing, if_pos (by omega), show 2 * y / 2 = y by omega]
  rw [show 256 * x = 2 * (128 * x) by omega, step]
  rw [show 128 * x = 2 * (64 * x) by omega, step,
      show 64 * x = 2 * (32 * x) by omega, step,
      show 32 * x = 2 * (16 * x) by omega, step,
      show 16 * x = 2 * (8 * x) by omega, step,
      show 8 * x = 2 * (4 * x) by omega, step,
      show 4 * x = 2 * (2 * x) by omega, step, step]
  omega

theorem trailing_exact (lo hi : UInt8) (m : Bytes) (s n : Nat) :
    trailing (8*n) (mask lo hi m s n) = 8 * first lo hi m s n := by
  induction n generalizing s with
  | zero => simp [first, trailing]
  | succ n ih =>
    simp only [mask, first, lane_iff lo hi _, Nat.mul_succ]
    split
    · rw [trailing, if_neg (by omega)]
    · rw [Nat.zero_add, shift_byte, ih]
      omega

def half (lo hi : UInt8) (m : Bytes) (s : Nat) : Nat :=
  let x := (UInt64.ofNat (mask lo hi m s 8)).toNat
  if x = 0 then 8 else trailing 64 x / 8

theorem half_exact (lo hi : UInt8) (m : Bytes) (s : Nat) :
    half lo hi m s = first lo hi m s 8 := by
  have fits : mask lo hi m s 8 < 2^64 := mask_bound lo hi m s 8
  simp only [half, UInt64.toNat_ofNat', Nat.mod_eq_of_lt fits]
  split
  · rename_i h
    exact ((mask_zero _ _ _ _ _).mp h).symm
  · have z := trailing_exact lo hi m s 8
    rw [show 64 = 8 * 8 by decide, z]
    omega

def block (lo hi : UInt8) (m : Bytes) (s : Nat) : Nat :=
  let low := half lo hi m s
  if low < 8 then low else 8 + half lo hi m (s + 8)

theorem block_exact (lo hi : UInt8) (m : Bytes) (s : Nat) :
    block lo hi m s = first lo hi m s 16 := by
  rw [show 16 = 8 + 8 by decide, split_first]
  simp only [block, half_exact lo hi]

-- The scalar tail uses the same wrapping subtraction as one vector lane.
def tail (lo hi : UInt8) (m : Bytes) (s : Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => if m s - lo ≤ hi - lo then 0 else 1 + tail lo hi m (s + 1) n

theorem tail_exact (lo hi : UInt8) (m : Bytes) (s n : Nat) :
    tail lo hi m s n = first lo hi m s n := by
  induction n generalizing s with
  | zero => rfl
  | succ n ih => simp only [tail, first, lane_iff lo hi _, ih]

-- Split a scan after any number of full vectors. Zero vectors models
-- both shared inputs and builds that disable the native vector path.
def scan (lo hi : UInt8) (m : Bytes) (s n : Nat) : Nat → Nat
  | 0 => tail lo hi m s n
  | chunks + 1 =>
    let offset := block lo hi m s
    if offset < 16 then offset else 16 + scan lo hi m (s + 16) (n - 16) chunks

theorem scan_exact (lo hi : UInt8) (m : Bytes) (s n k : Nat)
    (fits : k * 16 ≤ n) : scan lo hi m s n k = first lo hi m s n := by
  induction k generalizing s n with
  | zero => exact tail_exact _ _ _ _ _
  | succ k ih =>
    have split := split_first lo hi m s 16 (n - 16)
    rw [show 16 + (n - 16) = n by omega] at split
    simp only [scan, block_exact lo hi, ih _ _ (by omega : k * 16 ≤ n - 16)]
    exact split.symm

-- The successful
-- offset is at most Int32.MaxValue - 1 by first_spec for a valid view.
def index (lo hi : UInt8) (m : Bytes) (s n : Nat) (useVector : Bool) : Int :=
  let offset := scan lo hi m s n (if useVector then n / 16 else 0)
  if offset < n then offset else -1

theorem index_spec (lo hi : UInt8) (m : Bytes) (s n : Nat) (useVector : Bool) :
    let i := index lo hi m s n useVector
    (i = -1 ∧ ∀ j, j < n → ¬hit lo hi (m (s + j))) ∨
    (0 ≤ i ∧ i < n ∧ hit lo hi (m (s + i.toNat)) ∧
      ∀ j, j < i.toNat → ¬hit lo hi (m (s + j))) := by
  simp only [index]
  have blocks : (if useVector then n / 16 else 0) * 16 ≤ n := by split <;> omega
  rw [scan_exact _ _ _ _ _ _ blocks]
  obtain ⟨small, found, earlier⟩ := first_spec lo hi m s n
  split
  · rename_i ok
    exact .inr ⟨by omega, by omega, by simpa using found ok, by simpa using earlier⟩
  · exact .inl ⟨rfl, fun j h => earlier j (by omega)⟩

-- Even lanes read after the first match are covered by the view.
-- The cursor update and final return offset also fit signed 32 bits.
theorem vector_safe {v : View} {backing : Int32} (valid : Valid v backing)
    (i lane : Nat) (cursor : i < v.count.toInt.toNat / 16) (within : lane < 16) :
    let j := i * 16 + lane
    v.start.toInt.toNat + j < backing.toInt.toNat ∧
    j < v.count.toInt.toNat ∧ (i+1)*16 < 2^31 := by
  have := Int32.toInt_lt v.count
  unfold Valid at valid
  simp only
  omega

theorem tail_safe {v : View} {backing : Int32} (valid : Valid v backing)
    (i : Nat) (cursor : i < v.count.toInt.toNat) :
    v.start.toInt.toNat + i < backing.toInt.toNat ∧ i+1 < 2^31 := by
  have := Int32.toInt_lt v.count
  unfold Valid at valid
  omega

-- A prefix probe uses memcmp only after a separate range check for
-- each array. Failed probes leave the source loop unchanged.
theorem common_guard {length count offset : Int32}
    (valid : 0 ≤ length) (positive : 0 < count)
    (room : 0 ≤ length - count)
    (ok : offset.toUInt32 ≤ (length - count).toUInt32) :
    0 ≤ offset.toInt ∧ offset.toInt + count.toInt ≤ length.toInt ∧
    ∀ i : Int32, 0 ≤ i → i < count →
      (offset + i).toInt = offset.toInt + i.toInt ∧
      0 ≤ (offset + i).toInt ∧ (offset + i).toInt < length.toInt := by
  have size := Int32.toInt_lt length
  have limit := Int32.toInt_lt count
  rw [Int32.le_iff_toInt_le, Int32.toInt_zero] at valid room
  rw [Int32.lt_iff_toInt_lt, Int32.toInt_zero] at positive
  have avail : (length - count).toInt = length.toInt - count.toInt := by
    rw [Int32.toInt_sub, Int.bmod_eq_of_le] <;> omega
  have lo : 0 ≤ offset := by
    rw [Int32.le_iff_toInt_le, Int32.toInt_zero]
    change 0 ≤ offset.toBitVec.toInt
    change offset.toBitVec.toNat ≤ (length - count).toBitVec.toNat at ok
    change 0 ≤ (length - count).toBitVec.toInt at room
    simp only [BitVec.toInt_eq_toNat_cond] at room ⊢
    have := (length - count).toBitVec.isLt
    split at room <;> split <;> omega
  have hi := (copy_fits _ _ lo (Int32.le_iff_toInt_le.mpr room)).mp ok
  rw [Int32.le_iff_toInt_le, Int32.toInt_zero] at lo
  rw [Int32.le_iff_toInt_le, avail] at hi
  refine ⟨lo, by omega, ?_⟩
  intro i left right
  rw [Int32.le_iff_toInt_le, Int32.toInt_zero] at left
  rw [Int32.lt_iff_toInt_lt] at right
  rw [Int32.toInt_add, Int.bmod_eq_of_le] <;> omega

def common (x y : Bytes) (a b : Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => if x a = y b then 1 + common x y (a+1) (b+1) n else 0

theorem common_full (x y : Bytes) (a b n : Nat) :
    common x y a b n = n ↔ ∀ j, j < n → x (a + j) = y (b + j) := by
  induction n generalizing a b with
  | zero => simp [common]
  | succ n ih =>
    constructor
    · intro full j small
      rw [common] at full
      split at full
      · rename_i same
        cases j with
        | zero => exact same
        | succ j =>
          have rest := (ih (a+1) (b+1)).mp (by omega) j (by omega)
          simpa [Nat.add_assoc, Nat.add_comm 1] using rest
      · omega
    · intro same
      have step := same 0 (by omega)
      simp only [Nat.add_zero] at step
      rw [common, if_pos step]
      have rest : common x y (a+1) (b+1) n = n := by
        apply (ih _ _).mpr
        intro j small
        simpa [Nat.add_assoc, Nat.add_comm 1] using same (j+1) (by omega)
      omega

theorem common_skip (x y : Bytes) (a b n : Nat) (matchesAll : Bool)
    (memcmp : matchesAll → ∀ j, j < n → x (a + j) = y (b + j)) :
    (if matchesAll then n else common x y a b n) = common x y a b n := by
  split
  · rename_i same
    exact ((common_full x y a b n).mpr (memcmp same)).symm
  · rfl

end CSharpX.ByteRange
