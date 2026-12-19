-- Copyright 2026 Anthropic PBC
-- SPDX-License-Identifier: Apache-2.0
-- Adapted for CSharpX from Rattle 3237c1496bb7566637d2bacf51c67d8c984d4e56,
-- x86-model/x86/lean/X86/{Arith/Scalar,Base/Bits,State/Control,Syntax/Operand,Syntax/General}.lean.
-- Changes: isolated pure definitions in a local namespace, specialized wrappers
-- to Lean 4.24 BitVec operations and added theorems and a replay oracle below.
-- See RattleScalar.md and third_party/rattle/ for provenance and license.

import Std

namespace CSharpX.RattleScalar

structure Flags where
  (cf pf af zf sf of df : Bool)

inductive Cond
  | overflow | noOverflow | below | aboveOrEqual | equal | notEqual | belowOrEqual | above
  | negative | nonNegative | parityEven | parityOdd | less | greaterOrEqual | lessOrEqual | greater

inductive Sign | unsigned | signed

variable {n : Nat}

def Sign.extend (m : Nat) (x : BitVec n) : Sign → BitVec m
  | .unsigned => x.setWidth m
  | .signed => x.signExtend m

def Sign.overflows (sign : Sign) (m : Nat) (x : BitVec n) : Bool :=
  sign.extend n (x.setWidth m) != x

def resultFlags (x : BitVec n) (f : Flags) : Flags :=
  { f with
    zf := x == 0#n
    sf := x.msb
    pf := ((List.range 8).filter (x.getLsbD ·)).length % 2 == 0 }

def addFlags (a b x : BitVec n) (f : Flags) : Flags :=
  { resultFlags x f with
    cf := ((a &&& b) ||| ((a ||| b) &&& ~~~x)).msb
    af := (a ^^^ b ^^^ x).getLsbD 4
    of := ((a ^^^ x) &&& (b ^^^ x)).msb }

def subFlags (a b x : BitVec n) (f : Flags) : Flags :=
  { resultFlags x f with
    cf := ((~~~a &&& b) ||| ((~~~a ||| b) &&& x)).msb
    af := (a ^^^ b ^^^ x).getLsbD 4
    of := ((a ^^^ b) &&& (a ^^^ x)).msb }

abbrev compareFlags (a b : BitVec n) : Flags → Flags := subFlags a b (a - b)

def Cond.holds (f : Flags) : Cond → Bool
  | .overflow => f.of
  | .noOverflow => !f.of
  | .below => f.cf
  | .aboveOrEqual => !f.cf
  | .equal => f.zf
  | .notEqual => !f.zf
  | .belowOrEqual => f.cf || f.zf
  | .above => !(f.cf || f.zf)
  | .negative => f.sf
  | .nonNegative => !f.sf
  | .parityEven => f.pf
  | .parityOdd => !f.pf
  | .less => f.sf != f.of
  | .greaterOrEqual => f.sf == f.of
  | .lessOrEqual => f.zf || f.sf != f.of
  | .greater => !f.zf && f.sf == f.of

/- CSharpX proofs. The only case splits on bits are fixed-size Boolean
   identities for a single adder stage. Operand widths remain symbolic. -/
variable (a b : BitVec (n+1)) (f : Flags)

theorem add_overflow : (addFlags a b (a+b) f).of = a.saddOverflow b := by
  simp only [addFlags, BitVec.msb_and, BitVec.msb_xor, BitVec.saddOverflow_eq]
  cases a.msb <;> cases b.msb <;> cases (a+b).msb <;> rfl

theorem sub_overflow : (compareFlags a b f).of = a.ssubOverflow b := by
  simp only [compareFlags, subFlags, BitVec.msb_and, BitVec.msb_xor, BitVec.ssubOverflow_eq]
  cases a.msb <;> cases b.msb <;> cases (a-b).msb <;> rfl

theorem add_carry : (addFlags a b (a+b) f).cf = a.uaddOverflow b := by
  have out : a.uaddOverflow b = BitVec.carry (n+1) a b false := by
    simp [BitVec.carry_width, BitVec.uaddOverflow]
  simp only [out, addFlags, BitVec.msb_or, BitVec.msb_and, BitVec.msb_not, BitVec.msb_add,
    BitVec.carry_succ, decide_eq_true (Nat.succ_pos n)]
  simp only [BitVec.msb_eq_getLsbD_last, Nat.add_sub_cancel]
  cases a.getLsbD n <;> cases b.getLsbD n <;> cases BitVec.carry n a b false <;> rfl

theorem sub_borrow : (compareFlags a b f).cf = a.ult b := by
  have top : (a-b).msb = (a.getLsbD n ^^ ((~~~b).getLsbD n ^^ BitVec.carry n a (~~~b) true)) := by
    have h := BitVec.getLsbD_add_add_bool (Nat.lt_succ_self n) a (~~~b) true
    rw [BitVec.sub_eq_add_neg, BitVec.neg_eq_not_add, ← BitVec.add_assoc,
      BitVec.msb_eq_getLsbD_last, Nat.add_sub_cancel]
    simpa [BitVec.setWidth_ofNat_one_eq_ofNat_one_of_lt (v := 1) (by decide)] using h
  simp only [compareFlags, subFlags, BitVec.msb_or, BitVec.msb_and, BitVec.msb_not, top,
    BitVec.ult_eq_not_carry, BitVec.carry_succ, decide_eq_true (Nat.succ_pos n)]
  simp only [BitVec.msb_eq_getLsbD_last, Nat.add_sub_cancel, BitVec.getLsbD_not,
    decide_eq_true (Nat.lt_succ_self n)]
  cases a.getLsbD n <;> cases b.getLsbD n <;> cases BitVec.carry n a (~~~b) true <;> rfl

private theorem less_flag : ((compareFlags a b f).sf != (compareFlags a b f).of) = a.slt b := by
  rw [BitVec.slt_eq_ult, ← sub_borrow a b f]
  simp only [compareFlags, subFlags, resultFlags, BitVec.msb_or, BitVec.msb_and,
    BitVec.msb_xor, BitVec.msb_not, decide_eq_true (Nat.succ_pos n)]
  cases a.msb <;> cases b.msb <;> cases (a-b).msb <;> rfl

theorem comparisons :
    let test := Cond.holds (compareFlags a b f)
    test .equal = (a == b) ∧ test .notEqual = (a != b) ∧
    test .below = a.ult b ∧ test .aboveOrEqual = b.ule a ∧
    test .belowOrEqual = a.ule b ∧ test .above = b.ult a ∧
    test .less = a.slt b ∧ test .greaterOrEqual = b.sle a ∧
    test .lessOrEqual = a.sle b ∧ test .greater = b.slt a ∧
    test .negative = (a-b).slt 0 ∧ test .nonNegative = (0#(n+1)).sle (a-b) := by
  have eq : (compareFlags a b f).zf = (a == b) := by
    change (a-b == 0#(n+1)) = _
    rw [Bool.eq_iff_iff]
    simp [BitVec.sub_eq_iff_eq_add]
  have le : a.ule b = (a.ult b || a == b) := by
    rw [Bool.eq_iff_iff]
    simp [BitVec.ule_eq_decide, BitVec.ult_eq_decide, ← BitVec.toNat_inj]
    omega
  have lt := less_flag a b f
  have ge : ((compareFlags a b f).sf == (compareFlags a b f).of) = !a.slt b := by
    rw [← lt]
    simp [bne]
  have above : b.ult a = !a.ule b := by simp [BitVec.ule_eq_not_ult]
  have greater : b.slt a = !a.sle b := by simp [BitVec.sle_eq_not_slt]
  have sign : (compareFlags a b f).sf = (a-b).msb := rfl
  simp only [Cond.holds, eq, sub_borrow, lt, ge, above, greater, le,
    BitVec.sle_eq_slt_or_eq (x := a) (y := b), BitVec.sle_eq_not_slt (x := b) (y := a),
    BitVec.ule_eq_not_ult b a]
  simp [bne, sign, BitVec.sle_eq_not_slt, BitVec.slt_zero_eq_msb, Bool.or_comm]

-- Compare the widened result with the re-extension of its low bits.
-- A single spare bit already suffices for exact addition and subtraction.
private theorem unsigned_range {m : Nat} (x : BitVec m) (h : n ≤ m) :
    Sign.unsigned.overflows n x = decide (2^n ≤ x.toNat) := by
  rw [Bool.eq_iff_iff]
  simp only [Sign.overflows, Sign.extend, bne_iff_ne, ne_eq, ← BitVec.toNat_inj,
    ← BitVec.setWidth'_eq h, BitVec.toNat_setWidth', decide_eq_true_eq]
  have lt := (x.setWidth n).isLt
  constructor
  · intro diff
    apply Decidable.byContradiction
    intro bad
    exact diff ((BitVec.toNat_setWidth n x).trans (Nat.mod_eq_of_lt (by omega)))
  · omega

private theorem signed_range {m : Nat} (x : BitVec m) (h : n+1 ≤ m) :
    Sign.signed.overflows (n+1) x = ((x.toInt ≥ 2^n) || (x.toInt < -2^n)) := by
  rw [Bool.eq_iff_iff]
  simp only [Sign.overflows, Sign.extend, bne_iff_ne, ne_eq, ← BitVec.toInt_inj,
    BitVec.toInt_signExtend_of_le h, Bool.or_eq_true, decide_eq_true_eq]
  have lt := BitVec.toInt_lt (x := x.setWidth (n+1))
  have lo := BitVec.le_toInt (x.setWidth (n+1))
  simp only [Nat.add_sub_cancel] at lt lo
  constructor
  · intro diff
    apply Decidable.byContradiction
    intro bad
    apply diff
    rw [← BitVec.signExtend_eq_setWidth_of_le x h,
        BitVec.toInt_signExtend_eq_toInt_bmod_of_le x h]
    apply Int.bmod_eq_of_le_mul_two <;> push_cast <;> rw [Int.pow_succ] <;> omega
  · omega

private theorem capacity {m : Nat} (h : n+1 < m) :
    2^(n+1) * 2 ≤ 2^m := by
  rw [← Nat.pow_succ]
  exact Nat.pow_le_pow_right (by decide) h

private theorem exact_signed {m : Nat} (h : n+1 < m) :
    (a.signExtend m + b.signExtend m).toInt = a.toInt + b.toInt ∧
    (a.signExtend m - b.signExtend m).toInt = a.toInt - b.toInt := by
  have cap := capacity h
  rw [Nat.pow_succ] at cap
  have space : (2:Int)^n * 2 * 2 ≤ ((2^m : Nat) : Int) := by
    exact_mod_cast cap
  have ha := BitVec.le_toInt a
  have hb := BitVec.le_toInt b
  have ha' := BitVec.toInt_lt (x := a)
  have hb' := BitVec.toInt_lt (x := b)
  simp only [Nat.add_sub_cancel] at ha hb ha' hb'
  rw [BitVec.toInt_add, BitVec.toInt_sub]
  simp only [BitVec.toInt_signExtend_of_le (Nat.le_of_lt h)]
  constructor <;> apply Int.bmod_eq_of_le_mul_two <;> omega

private theorem extended_nat {m : Nat} (h : n+1 < m) :
    (a.setWidth m).toNat = a.toNat := by
  rw [← BitVec.setWidth'_eq (Nat.le_of_lt h), BitVec.toNat_setWidth']

theorem add_widened {m : Nat} (h : n+1 < m) :
    (addFlags a b (a+b) f).cf =
      Sign.unsigned.overflows (n+1) (a.setWidth m + b.setWidth m) ∧
    (addFlags a b (a+b) f).of =
      Sign.signed.overflows (n+1) (a.signExtend m + b.signExtend m) ∧
    (addFlags a b (a+b) f).sf = (a+b).slt 0#(n+1) := by
  have cap := capacity h
  have size : (a.setWidth m).toNat + (b.setWidth m).toNat < 2^m := by
    rw [extended_nat a h, extended_nat b h]
    have := a.isLt
    have := b.isLt
    omega
  rw [add_carry, add_overflow, unsigned_range _ (Nat.le_of_lt h),
    signed_range _ (Nat.le_of_lt h), (exact_signed a b h).1, BitVec.toNat_add_of_lt size,
    extended_nat a h, extended_nat b h, BitVec.slt_zero_eq_msb]
  exact ⟨rfl, rfl, rfl⟩

theorem sub_widened {m : Nat} (h : n+1 < m) :
    (compareFlags a b f).cf =
      Sign.unsigned.overflows (n+1) (a.setWidth m - b.setWidth m) ∧
    (compareFlags a b f).of =
      Sign.signed.overflows (n+1) (a.signExtend m - b.signExtend m) := by
  rw [sub_borrow, sub_overflow, unsigned_range _ (Nat.le_of_lt h),
      signed_range _ (Nat.le_of_lt h), (exact_signed a b h).2]
  refine ⟨?_, rfl⟩
  rw [Bool.eq_iff_iff, BitVec.ult_iff_toNat_lt, decide_eq_true_eq]
  have cap := capacity h
  have := a.isLt
  have := b.isLt
  by_cases lt : a.toNat < b.toNat
  · have wide : a.setWidth m < b.setWidth m := by
      rw [BitVec.lt_def, extended_nat a h, extended_nat b h]
      exact lt
    rw [BitVec.toNat_sub_of_lt wide, extended_nat a h, extended_nat b h]
    omega
  · have wide : b.setWidth m ≤ a.setWidth m := by
      rw [BitVec.le_def, extended_nat a h, extended_nat b h]
      omega
    rw [BitVec.toNat_sub_of_le wide, extended_nat a h, extended_nat b h]
    omega

/-- Observations for differential replay, in the order documented in RattleScalar.md. -/
def observe (x y : UInt32) : String :=
  let a := x.toBitVec
  let b := y.toBitVec
  let init : Flags := ⟨false, false, false, false, false, false, false⟩
  let sum := addFlags a b (a + b) init
  let diff := compareFlags a b init
  let test := Cond.holds diff
  let values := [(a + b).toNat, (a - b).toNat, sum.cf.toNat, sum.of.toNat,
    diff.cf.toNat, diff.of.toNat, (test .equal).toNat, (test .belowOrEqual).toNat,
    (test .less).toNat, (test .lessOrEqual).toNat]
  String.intercalate " " (values.map toString)

end CSharpX.RattleScalar
