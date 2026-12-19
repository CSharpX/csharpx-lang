-- Copyright (c) The Rust Project Contributors
-- SPDX-License-Identifier: MIT
-- Adapted by CSharpX contributors from Rust 1.97.1 dec2flt common.rs
-- and parse.rs. See runtime/third_party/rust for the MIT license and
-- pinned source inventory. This is a Lean model with original proofs.
import Decimal

namespace CSharpX.Packed
abbrev Word := BitVec 64

def accepts (x : Word) : Prop :=
  ((x + 0x4646464646464646) ||| (x - 0x3030303030303030)) &&& 0x8080808080808080 = 0

def lanes (b : Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => b + 256 * lanes b n

def digits (x : Nat) : Nat → Prop
  | 0 => True
  | n + 1 => 48 ≤ x % 256 ∧ x % 256 ≤ 57 ∧ digits (x / 256) n

set_option maxRecDepth 4096 in
private theorem split_mask (x n : Nat) :
    x &&& lanes 128 (n + 1) = 0 ↔
    x % 256 < 128 ∧ x / 256 &&& lanes 128 n = 0 := by
  have zero (v : Nat) : v = 0 ↔ v % 2^8 = 0 ∧ v >>> 8 = 0 := by
    rw [Nat.shiftRight_eq_div_pow]
    omega
  have low : ∀ v : Fin 256, v.val &&& 128 = 0 ↔ v.val < 128 := by decide
  rw [zero, Nat.and_mod_two_pow, Nat.shiftRight_and_distrib,
      Nat.shiftRight_eq_div_pow, Nat.shiftRight_eq_div_pow, lanes]
  have lo : (128 + 256 * lanes 128 n) % 2^8 = 128 := by omega
  have hi : (128 + 256 * lanes 128 n) / 2^8 = lanes 128 n := by omega
  rw [lo, hi]
  exact and_congr (low ⟨x % 256, Nat.mod_lt _ (by decide)⟩) Iff.rfl

private theorem lane_bound (n : Nat) : lanes 48 n < 256^n := by
  induction n with
  | zero => decide
  | succ n ih => rw [lanes, Nat.pow_succ]; omega

-- A valid low byte neither carries through +70 nor borrows through -48.
-- With an invalid low byte the mask already fails regardless of higher lanes.
theorem test_lanes (x n : Nat) :
    ((x + lanes 70 n) &&& lanes 128 n = 0 ∧
      (256^n - lanes 48 n + x) &&& lanes 128 n = 0) ↔ digits x n := by
  induction n generalizing x with
  | zero => simp [lanes, digits]
  | succ n ih =>
    have lt := lane_bound n
    rw [split_mask, split_mask, digits, Nat.pow_succ, lanes, lanes]
    by_cases ok : 48 ≤ x % 256 ∧ x % 256 ≤ 57
    · have up : (x + (70 + 256 * lanes 70 n)) / 256 = x / 256 + lanes 70 n := by omega
      have down : (256^n * 256 - (48 + 256 * lanes 48 n) + x) / 256 =
          256^n - lanes 48 n + x / 256 := by omega
      rw [up, down, ← ih]
      omega
    · omega

private theorem unmask (x y : Nat) :
    (x ||| y) &&& 0x8080808080808080 = 0 ↔
     x &&& 0x8080808080808080 = 0 ∧ y &&& 0x8080808080808080 = 0 := by
  rw [Nat.and_comm, Nat.and_or_distrib_left, Nat.and_comm _ x, Nat.and_comm _ y]
  constructor
  · intro h
    exact ⟨Nat.eq_zero_of_le_zero (h ▸ Nat.left_le_or), Nat.eq_zero_of_le_zero (h ▸ Nat.right_le_or)⟩
  · rintro ⟨a,b⟩
    rw [a,b,Nat.zero_or]

private theorem mask_mod (x : Nat) :
    x % 2^64 &&& 0x8080808080808080 = x &&& 0x8080808080808080 := by
  have small : x &&& 0x8080808080808080 < 2^64 :=
    Nat.lt_of_le_of_lt Nat.and_le_right (by decide)
  exact Eq.symm ((Nat.mod_eq_of_lt small).symm.trans Nat.and_mod_two_pow)

theorem accepts_iff (x : Word) : accepts x ↔ digits x.toNat 8 := by
  unfold accepts
  rw [← BitVec.toNat_inj, BitVec.toNat_and, BitVec.toNat_or, BitVec.toNat_add, BitVec.toNat_sub]
  change ((_ % 2^64 ||| _ % 2^64) &&& 0x8080808080808080 = 0) ↔ _
  rw [unmask, mask_mod, mask_mod]
  exact test_lanes x.toNat 8


def paired (x : Word) : Word :=
  let low := x - 0x3030303030303030
  low * (10 : Word) + (low >>> 8)

def choose (pairs : Word) : Word := pairs &&& 0x000000ff000000ff

def decode (x : Word) : Word :=
  let y := paired x
  let a := choose y * 0x000f424000000064
  let b := choose (y >>> 16) * 0x0000271000000001
  (a + b) >>> 32

theorem choose_exact (p : Word) :
    (choose p).toNat = p.toNat % 256 + 2^32 * (p.toNat / 2^32 % 256) := by
  unfold choose
  rw [BitVec.toNat_and]
  change p.toNat &&& 0x000000ff000000ff = _
  rw [← Nat.mod_add_div (p.toNat &&& 0x000000ff000000ff) (2^32),
      Nat.and_mod_two_pow, ← Nat.shiftRight_eq_div_pow, Nat.shiftRight_and_distrib]
  have low : 0x000000ff000000ff % 2^32 = 2^8 - 1 := by decide
  have high : 0x000000ff000000ff >>> 32 = (2^8 - 1 : Nat) := by decide
  rw [low, high, Nat.and_two_pow_sub_one_eq_mod, Nat.and_two_pow_sub_one_eq_mod,
      Nat.shiftRight_eq_div_pow, Nat.mod_mod_of_dvd _ (show 2^8 ∣ 2^32 by decide)]

-- Four pairs of adjacent digits are packed into two multiply-add inputs.
-- The high 32 bits are meaningful modulo 2^64. No low carry reaches them.
private theorem combine (a b c d : Nat)
    (ha : a < 100) (hb : b < 100) (hc : c < 100) (hd : d < 100) :
    (((a + 2^32 * c) * 0x000f424000000064 % 2^64 +
      (b + 2^32 * d) * 0x0000271000000001 % 2^64) % 2^64) / 2^32 =
      a * 1000000 + b * 10000 + c * 100 + d := by
  have left : (a + 2^32 * c) * 0x000f424000000064 % 2^64 =
      a * 100 + 2^32 * (a * 1000000 + c * 100) := by
    have eq : (a + 2^32 * c) * 0x000f424000000064 =
        (a * 100 + 2^32 * (a * 1000000 + c * 100)) + 2^64 * (1000000 * c) := by omega
    rw [eq, Nat.add_mul_mod_self_left, Nat.mod_eq_of_lt (by omega)]
  have right : (b + 2^32 * d) * 0x0000271000000001 % 2^64 =
      b + 2^32 * (b * 10000 + d) := by
    have eq : (b + 2^32 * d) * 0x0000271000000001 =
        (b + 2^32 * (b * 10000 + d)) + 2^64 * (10000 * d) := by omega
    rw [eq, Nat.add_mul_mod_self_left, Nat.mod_eq_of_lt (by omega)]
  rw [left, right, Nat.mod_eq_of_lt (by omega)]
  omega

theorem decode_pairs (x : Word) (a b c d : Nat)
    (ha : a < 100) (hb : b < 100) (hc : c < 100) (hd : d < 100)
    (p : (choose (paired x)).toNat = a + 2^32 * c)
    (q : (choose (paired x >>> 16)).toNat = b + 2^32 * d) :
    (decode x).toNat = a * 1000000 + b * 10000 + c * 100 + d := by
  unfold decode
  dsimp only
  rw [BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow, BitVec.toNat_add,
      BitVec.toNat_mul, BitVec.toNat_mul, p, q,
      show (0x000f424000000064 : Word).toNat = 0x000f424000000064 by decide,
      show (0x0000271000000001 : Word).toNat = 0x0000271000000001 by decide]
  exact combine a b c d ha hb hc hd

def pack (a b c d e f g h : Nat) :=
  a + 256*b + 256^2*c + 256^3*d + 256^4*e + 256^5*f + 256^6*g + 256^7*h

theorem make_pairs (x : Word) (a b c d e f g h : Nat)
    (ha : a < 10) (hb : b < 10) (hc : c < 10) (hd : d < 10)
    (he : e < 10) (hf : f < 10) (hg : g < 10) (hh : h < 10)
    (packed : x.toNat = 0x3030303030303030 + pack a b c d e f g h) :
    (paired x).toNat = pack (10*a+b) (10*b+c) (10*c+d) (10*d+e)
      (10*e+f) (10*f+g) (10*g+h) (10*h) := by
  have small : pack a b c d e f g h < 2^64 := by unfold pack; omega
  have low : (x - 0x3030303030303030).toNat = pack a b c d e f g h := by
    rw [BitVec.toNat_sub, show (0x3030303030303030 : Word).toNat = 0x3030303030303030 by decide,
      packed, show 2^64 - 0x3030303030303030 + (0x3030303030303030 + pack a b c d e f g h) =
        2^64 + pack a b c d e f g h by omega, Nat.add_mod_left, Nat.mod_eq_of_lt small]
  unfold paired
  dsimp only
  rw [BitVec.toNat_add, BitVec.toNat_mul, BitVec.toNat_ushiftRight,
      Nat.shiftRight_eq_div_pow, low, show (10 : Word).toNat = 10 by decide]
  rw [Nat.mod_eq_of_lt (show pack a b c d e f g h * 10 < 2^64 by unfold pack; omega)]
  unfold pack
  rw [Nat.mod_eq_of_lt (by omega)]
  omega

theorem pick_pairs (y : Word) (a b c d e f g h : Nat)
    (ha : a < 100) (hb : b < 100) (hc : c < 100) (hd : d < 100)
    (he : e < 100) (hf : f < 100) (hg : g < 100)
    (packed : y.toNat = pack a b c d e f g h) :
    (choose y).toNat = a + 2^32 * e ∧ (choose (y >>> 16)).toNat = c + 2^32 * g := by
  rw [choose_exact, choose_exact, BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow,
      Nat.div_div_eq_div_mul, packed]
  unfold pack
  omega

theorem decode_exact (x : Word) (a b c d e f g h : Nat)
    (ha : a < 10) (hb : b < 10) (hc : c < 10) (hd : d < 10)
    (he : e < 10) (hf : f < 10) (hg : g < 10) (hh : h < 10)
    (packed : x.toNat = 0x3030303030303030 + pack a b c d e f g h) :
    (decode x).toNat =
      10000000*a + 1000000*b + 100000*c + 10000*d + 1000*e + 100*f + 10*g + h := by
  have formed := make_pairs x a b c d e f g h ha hb hc hd he hf hg hh packed
  obtain ⟨p,q⟩ := pick_pairs (paired x) _ _ _ _ _ _ _ _
    (by omega) (by omega) (by omega) (by omega)
    (by omega) (by omega) (by omega) formed
  rw [decode_pairs _ _ _ _ _ (by omega) (by omega) (by omega) (by omega) p q]
  omega

def octets (x : Nat) : Nat → List UInt8
  | 0 => []
  | n + 1 => UInt8.ofNat x :: octets (x / 256) n

theorem octets_valid (x n : Nat) : digits x n ↔ (octets x n).all Decimal.ascii := by
  induction n generalizing x with
  | zero => simp [digits, octets]
  | succ n ih =>
    rw [digits, octets, List.all_cons, Bool.and_eq_true, Decimal.ascii_iff, UInt8.toNat_ofNat', ih]
    exact Iff.symm and_assoc

def assemble : List UInt8 → Nat
  | [] => 0
  | b :: bs => b.toNat + 256 * assemble bs

theorem reassemble (x n : Nat) (bound : x < 256^n) : assemble (octets x n) = x := by
  induction n generalizing x with
  | zero => simp [octets, assemble]; omega
  | succ n ih =>
    rw [Nat.pow_succ] at bound
    rw [octets, assemble, UInt8.toNat_ofNat', ih _ (by omega)]
    exact Nat.mod_add_div _ _

private theorem accepted (x : Word) (a b c d e f g h : UInt8)
    (input : assemble [a,b,c,d,e,f,g,h] = x.toNat)
    (ok : [a,b,c,d,e,f,g,h].all Decimal.ascii) :
    (decode x).toNat = Decimal.math 0 [a,b,c,d,e,f,g,h] ∧
    (decode x).toNat < 100000000 := by
  simp only [List.all_cons, Bool.and_eq_true, Decimal.ascii_iff] at ok
  simp only [assemble] at input
  have eq := decode_exact x (a.toNat - 48) (b.toNat - 48) (c.toNat - 48)
    (d.toNat - 48) (e.toNat - 48) (f.toNat - 48) (g.toNat - 48) (h.toNat - 48)
    (by omega) (by omega) (by omega) (by omega) (by omega) (by omega) (by omega) (by omega)
    (by unfold pack; omega)
  refine ⟨?_, by omega⟩
  simp only [Decimal.math, List.foldl_cons, List.foldl_nil]
  omega

theorem packed_correct (x : Word) :
    (accepts x ↔ (octets x.toNat 8).all Decimal.ascii) ∧
    (accepts x → (decode x).toNat = Decimal.math 0 (octets x.toNat 8) ∧
      (decode x).toNat < 100000000) := by
  rw [accepts_iff, octets_valid]
  refine ⟨Iff.rfl, fun ok => ?_⟩
  have input := reassemble x.toNat 8 x.isLt
  simp only [octets] at input ok ⊢
  exact accepted x _ _ _ _ _ _ _ _ input ok

-- Starting the scalar fallback after eight accepted digits agrees with
-- processing the entire field mathematically, even on a later overflow.
theorem packed_continuation (x : Word) (ok : accepts x)
    (bs : List UInt8) (valid : bs.all Decimal.ascii) :
    let value := Decimal.math 0 (octets x.toNat 8 ++ bs)
    (Decimal.accumulate 18446744073709551615 (UInt64.ofNat (decode x).toNat) bs).map
      UInt64.toNat = if value < 2^64 then some value else none := by
  obtain ⟨eq, small⟩ := (packed_correct x).2 ok
  have fit : UInt64.ofNat (decode x).toNat ≤ 18446744073709551615 := by
    rw [UInt64.le_iff_toNat_le, UInt64.toNat_ofNat', Nat.mod_eq_of_lt (by omega),
        show (18446744073709551615 : UInt64).toNat = 2^64 - 1 by decide]
    omega
  rw [Decimal.accumulate_exact _ _ fit bs valid, UInt64.toNat_ofNat',
      Nat.mod_eq_of_lt (by omega), eq,
      show (18446744073709551615 : UInt64).toNat = 2^64 - 1 by decide]
  simp only [Decimal.math, List.foldl_append]
  split <;> split <;> first | rfl | omega

end CSharpX.Packed
