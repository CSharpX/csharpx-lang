-- The packed guard and decoder are adaptations of Rust 1.97.1, MIT.
-- Copyright (c) The Rust Project Contributors. See Packed.lean and
-- runtime/third_party/rust. The prefix construction and proofs are local.
import Packed
import ByteRange

/-! The high-bit test can flag bytes after a bad byte because of carries.
No assumption about those flags is necessary. A leading sequence of valid
digits never propagates a carry or borrow to the next byte. -/
namespace CSharpX.Packed

def flags (x : Word) : Word :=
  ((x + 0x4646464646464646) ||| (x - 0x3030303030303030)) &&& 0x8080808080808080

def count (x : Word) : Nat := ByteRange.trailing 64 (flags x).toNat / 8

theorem trailing_dvd (x w j : Nat) (size : j ≤ w) :
    j ≤ ByteRange.trailing w x ↔ 2^j ∣ x := by
  induction j generalizing w x with
  | zero => simp
  | succ j ih =>
    cases w with
    | zero => omega
    | succ w =>
      rw [ByteRange.trailing, Nat.pow_succ']
      split
      · rename_i even
        have e : x = 2 * (x / 2) := by omega
        rw [Nat.add_comm 1, Nat.succ_le_succ_iff, ih _ _ (by omega)]
        have both := Nat.mul_dvd_mul_iff_left (by decide : 0 < 2) (b := 2^j) (c := x/2)
        rw [← e] at both
        exact both.symm
      · rename_i odd
        have bad : ¬(2 * 2^j ∣ x) := fun h =>
          odd (Nat.mod_eq_zero_of_dvd (Nat.dvd_trans (Nat.dvd_mul_right _ _) h))
        simp [bad]

private theorem short_mask (k : Nat) (bounded : k ≤ 8) :
    0x4646464646464646 % 2^(8*k) = lanes 70 k ∧
    (2^64 - 0x3030303030303030) % 2^(8*k) = (256^k - lanes 48 k) % 2^(8*k) ∧
    0x8080808080808080 % 2^(8*k) = lanes 128 k ∧ lanes 128 k < 2^(8*k) := by
  have h : ∀ i : Fin 9,
      0x4646464646464646 % 2^(8*i.val) = lanes 70 i.val ∧
      (2^64 - 0x3030303030303030) % 2^(8*i.val) = (256^i.val - lanes 48 i.val) % 2^(8*i.val) ∧
      0x8080808080808080 % 2^(8*i.val) = lanes 128 i.val ∧ lanes 128 i.val < 2^(8*i.val) := by
    decide
  exact h ⟨k, by omega⟩

private theorem split_or (x y z : Nat) :
    (x ||| y) &&& z = 0 ↔ x &&& z = 0 ∧ y &&& z = 0 := by
  rw [Nat.and_comm, Nat.and_or_distrib_left, Nat.and_comm _ x, Nat.and_comm _ y]
  constructor
  · intro h
    exact ⟨Nat.eq_zero_of_le_zero (h ▸ Nat.left_le_or), Nat.eq_zero_of_le_zero (h ▸ Nat.right_le_or)⟩
  · rintro ⟨a,b⟩
    rw [a,b,Nat.zero_or]

private theorem mask_modulo (x m j : Nat) (fits : m < 2^j) :
    x % 2^j &&& m = x &&& m := by
  have small : x &&& m < 2^j := Nat.lt_of_le_of_lt Nat.and_le_right fits
  rw [← Nat.mod_eq_of_lt small, Nat.and_mod_two_pow, Nat.mod_eq_of_lt fits]

theorem leading_digits (x : Word) (k : Nat) (bounded : k ≤ 8) :
    k ≤ count x ↔ digits x.toNat k := by
  have dvd := Nat.pow_dvd_pow 2 (show 8*k ≤ 64 by omega)
  have t := trailing_dvd (flags x).toNat 64 (8*k) (by omega)
  have e : k ≤ count x ↔ 8*k ≤ ByteRange.trailing 64 (flags x).toNat := by
    unfold count
    omega
  rw [e, t, Nat.dvd_iff_mod_eq_zero]
  unfold flags
  rw [BitVec.toNat_and, BitVec.toNat_or, BitVec.toNat_add, BitVec.toNat_sub]
  change (((x.toNat + 0x4646464646464646) % 2^64 |||
      (2^64 - 0x3030303030303030 + x.toNat) % 2^64) &&& 0x8080808080808080) % 2^(8*k)
      = 0 ↔ _
  obtain ⟨a, b, c, d⟩ := short_mask k bounded
  rw [Nat.and_mod_two_pow, Nat.or_mod_two_pow, Nat.mod_mod_of_dvd _ dvd,
      Nat.mod_mod_of_dvd _ dvd, c, split_or]
  have up : (x.toNat + 0x4646464646464646) % 2^(8*k) =
      (x.toNat + lanes 70 k) % 2^(8*k) := by rw [← a, Nat.add_mod_mod]
  have low : (2^64 - 0x3030303030303030 + x.toNat) % 2^(8*k) =
      (256^k - lanes 48 k + x.toNat) % 2^(8*k) := by
    rw [← Nat.mod_add_mod, b, Nat.mod_add_mod]
  rw [up, low, mask_modulo _ _ _ d, mask_modulo _ _ _ d, test_lanes]

private theorem count_bound (x : Word) : count x ≤ 8 := by
  have finish (w a : Nat) : ByteRange.trailing w a ≤ w := by
    induction w generalizing a with
    | zero => simp [ByteRange.trailing]
    | succ w ih =>
      rw [ByteRange.trailing]
      have := ih (a / 2)
      split <;> omega
  have := finish 64 (flags x).toNat
  unfold count
  omega

theorem count_full (x : Word) : count x = 8 ↔ flags x = 0 := by
  have small := count_bound x
  rw [show (count x = 8) = (8 ≤ count x) by apply propext; omega,
      leading_digits _ _ (by decide), ← accepts_iff]
  rfl

-- Interpret the run of low zero bytes as the longest decimal prefix.
private theorem prefix_relation (x n k : Nat) :
    k ≤ ((octets x n).takeWhile Decimal.ascii).length ↔ k ≤ n ∧ digits x k := by
  induction n generalizing k x with
  | zero =>
    cases k <;> simp [octets, digits]
  | succ n ih =>
    cases k with
    | zero => simp [digits]
    | succ k =>
      rw [octets, List.takeWhile_cons]
      split
      · rename_i acceptedByte
        rw [List.length_cons, Nat.succ_le_succ_iff, ih, Nat.succ_le_succ_iff, digits]
        rw [Decimal.ascii_iff, UInt8.toNat_ofNat'] at acceptedByte
        exact ⟨fun h => ⟨h.1, acceptedByte.1, acceptedByte.2, h.2⟩, fun h => ⟨h.1, h.2.2.2⟩⟩
      · rename_i bad
        rw [Decimal.ascii_iff, UInt8.toNat_ofNat'] at bad
        rw [List.length_nil, digits]
        omega

theorem count_exact (x : Word) :
    count x = ((octets x.toNat 8).takeWhile Decimal.ascii).length := by
  have small := count_bound x
  apply Nat.le_antisymm
  · rw [prefix_relation]
    exact ⟨small, (leading_digits x _ small).mp (Nat.le_refl _)⟩
  · let k := ((octets x.toNat 8).takeWhile Decimal.ascii).length
    have ok := (prefix_relation _ _ k).mp (Nat.le_refl _)
    exact (leading_digits x k ok.1).mpr ok.2

private theorem prefix_contents (x n : Nat) :
    let p := (octets x n).takeWhile Decimal.ascii
    octets x p.length = p := by
  induction n generalizing x with
  | zero => rfl
  | succ n ih =>
    simp only [octets, List.takeWhile_cons]
    split
    · rw [List.length_cons, octets, ih]
    · rfl

private theorem assemble_prefix (x k : Nat) :
    assemble (octets x k) = x % 256^k := by
  induction k generalizing x with
  | zero => simp [octets, assemble, Nat.mod_one]
  | succ k ih =>
    rw [octets, assemble, UInt8.toNat_ofNat', ih, show 256^(k+1) = 256 * 256^k from Nat.pow_succ']
    rw [← Nat.mod_add_div (x % (256 * 256^k)) 256, Nat.mod_mul_right_mod,
        Nat.mod_mul_right_div_self]

private theorem padded_assemble (digits : List UInt8) (k : Nat) :
    assemble (List.replicate k 48 ++ digits) = lanes 48 k + assemble digits * 256^k := by
  induction k with
  | zero => simp [lanes]
  | succ k ih =>
    rw [List.replicate_succ, List.cons_append, assemble, ih, lanes, Nat.pow_succ, ← Nat.mul_assoc, show (48 : UInt8).toNat = 48 by decide]
    omega

private theorem octets_inverse (bytes : List UInt8) :
    octets (assemble bytes) bytes.length = bytes := by
  induction bytes with
  | nil => rfl
  | cons b rest ih =>
    have := UInt8.toNat_lt b
    rw [List.length_cons, assemble, octets,
      show (b.toNat + 256 * assemble rest) / 256 = assemble rest by omega, ih]
    have head : UInt8.ofNat (b.toNat + 256 * assemble rest) = b := by
      rw [← UInt8.toNat_inj, UInt8.toNat_ofNat']
      omega
    rw [head]

-- Reconstructing a word with leading ASCII zeroes permits reusing
-- packed_correct. The implementation shifts the subtracted digits only.
def zeros : Word := 0x3030303030303030

def pad (x : Word) (k : Nat) : Word :=
  ((x - zeros) <<< ((8 - k) * 8)) + zeros

theorem pad_input (x : Word) (k : Nat) :
    pad x k - zeros = ((x - zeros) <<< ((8 - k) * 8)) := BitVec.add_sub_cancel _ _

private theorem shift_sub (x : Word) (n : Nat) :
    ((x - zeros) <<< n) + zeros = (x <<< n) + (zeros - (zeros <<< n)) := by
  rw [← BitVec.twoPow_mul_eq_shiftLeft, BitVec.mul_sub, BitVec.twoPow_mul_eq_shiftLeft,
      BitVec.twoPow_mul_eq_shiftLeft, BitVec.sub_eq_add_neg, BitVec.sub_eq_add_neg,
      BitVec.add_assoc, BitVec.add_comm _ zeros]

theorem pad_bytes (x : Word) (k : Nat) (bounded : k ≤ 8) :
    (pad x k).toNat = assemble (List.replicate (8-k) 48 ++ octets x.toNat k) := by
  have constants : ∀ i : Fin 9, (zeros - (zeros <<< (i.val*8))).toNat = lanes 48 i.val := by
    decide
  have adjust : (zeros - (zeros <<< ((8-k)*8))).toNat = lanes 48 (8-k) := constants ⟨8-k, by omega⟩
  have scale : 2^((8-k)*8) = 256^(8-k) := by rw [Nat.mul_comm, Nat.pow_mul]
  have factor : 2^64 = 256^k * 256^(8-k) := by
    rw [← Nat.pow_add, show k + (8-k) = 8 by omega]
  have size : lanes 48 (8-k) < 256^(8-k) := by
    have fits : ∀ i : Fin 9, lanes 48 i.val < 256^i.val := by decide
    exact fits ⟨_, by omega⟩
  rw [pad, shift_sub, BitVec.toNat_add, BitVec.toNat_shiftLeft,
      Nat.shiftLeft_eq, adjust, scale, factor, Nat.mul_mod_mul_right,
      padded_assemble, assemble_prefix]
  have room : x.toNat % 256^k + 1 ≤ 256^k := Nat.mod_lt _ (by exact Nat.pow_pos (by decide))
  have h := Nat.mul_le_mul_right (256^(8-k)) room
  rw [Nat.add_mul, Nat.one_mul] at h
  rw [Nat.mod_eq_of_lt (by omega), Nat.add_comm]

private theorem leading_zeros (bs : List UInt8) (n : Nat) :
    Decimal.math 0 (List.replicate n 48 ++ bs) = Decimal.math 0 bs := by
  induction n with
  | zero => rfl
  | succ n ih =>
    rw [List.replicate_succ, List.cons_append]
    exact ih

-- Only a nonzero count admits a shift. A zero mask follows the
-- unshifted eight-digit path, without invoking ctz(0).
theorem shift_safe (x : Word) (someDigits : 0 < count x) (partialWord : flags x ≠ 0) :
    0 < (8 - count x) * 8 ∧ (8 - count x) * 8 < 64 := by
  have := count_bound x
  have shorter := mt (count_full x).mp partialWord
  omega

theorem packed_prefix (x : Word) :
    let ds := (octets x.toNat 8).takeWhile Decimal.ascii
    let value := if count x = 0 then 0 else (decode (pad x (count x))).toNat
    count x = ds.length ∧ value = Decimal.math 0 ds ∧ value < 100000000 := by
  let ds := (octets x.toNat 8).takeWhile Decimal.ascii
  have len : count x = ds.length := count_exact x
  have words : octets x.toNat (count x) = ds := by
    rw [len]
    exact prefix_contents _ _
  refine ⟨len, ?_⟩
  split
  · rename_i none
    have empty : ds = [] := List.eq_nil_of_length_eq_zero (by omega)
    change 0 = Decimal.math 0 ds ∧ _
    rw [empty]
    exact ⟨rfl, by decide⟩
  · have small := count_bound x
    let bytes := List.replicate (8-count x) (48 : UInt8) ++ ds
    have full : bytes.length = 8 := by
      simp only [bytes, List.length_append, List.length_replicate]
      omega
    have content : octets (pad x (count x)).toNat 8 = bytes := by
      rw [pad_bytes _ _ small, words]
      have inverse := octets_inverse bytes
      rw [full] at inverse
      exact inverse
    have ok : bytes.all Decimal.ascii := by
      have zero : Decimal.ascii 48 := by decide
      simp [bytes, ds, zero]
    obtain ⟨same, bound⟩ := packed_correct (pad x (count x))
    rw [content] at same bound
    obtain ⟨value, hi⟩ := bound (same.mpr ok)
    exact ⟨value.trans (leading_zeros _ _), hi⟩

end CSharpX.Packed
