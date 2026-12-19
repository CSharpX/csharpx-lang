import ByteView

/-! The decimal core of whole-field and prefix parsing. The sign and target
width select a magnitude limit. A prefix stops at the first non-digit.
The reference uses arbitrary-precision arithmetic without early exits. -/
namespace CSharpX.Decimal
open ByteView

def ascii (b : UInt8) : Bool := decide (b.toUInt32 - 48 < 10)

theorem ascii_iff (b : UInt8) :
    ascii b ↔ 48 ≤ b.toNat ∧ b.toNat ≤ 57 := by
  simp only [ascii, decide_eq_true_eq, UInt32.lt_iff_toNat_lt, UInt32.toNat_sub,
    UInt32.toNat_ofNat, UInt8.toNat_toUInt32]
  have := UInt8.toNat_lt b
  omega

def fitsDigit (limit a d : UInt64) : Bool :=
  !(a > limit / 10 || (a == limit / 10 && d > limit % 10))

theorem digit_iff (limit a d : UInt64) (digit : d.toNat < 10) :
    fitsDigit limit a d ↔ a.toNat * 10 + d.toNat ≤ limit.toNat := by
  have eq : ∀ x y : UInt64, x = y ↔ x.toNat = y.toNat := fun _ _ => ⟨congrArg UInt64.toNat, UInt64.toNat.inj⟩
  simp only [fitsDigit, Bool.not_eq_true', Bool.or_eq_false_iff, decide_eq_false_iff_not,
    Bool.and_eq_false_imp, beq_iff_eq, GT.gt, UInt64.lt_iff_toNat_lt,
    eq, UInt64.toNat_div, UInt64.toNat_mod, show (10 : UInt64).toNat = 10 by decide]
  omega

theorem digit_exact {limit a d : UInt64} (digit : d.toNat < 10)
    (ok : fitsDigit limit a d) :
    (a * 10 + d).toNat = a.toNat * 10 + d.toNat := by
  have bounded := (digit_iff _ _ _ digit).mp ok
  have top := UInt64.toNat_lt limit
  rw [UInt64.toNat_add, UInt64.toNat_mul, UInt64.toNat_ofNat,
    Nat.mod_eq_of_lt (show 10 < 2^64 by decide), Nat.mod_eq_of_lt (by omega),
    Nat.mod_eq_of_lt (by omega)]

def math (a : Nat) (bs : List UInt8) : Nat :=
  bs.foldl (fun n b => n * 10 + (b.toNat - 48)) a

theorem monotone (a : Nat) (bs : List UInt8) : a ≤ math a bs := by
  induction bs generalizing a with
  | nil => exact Nat.le_refl _
  | cons b bs ih =>
    exact Nat.le_trans (by omega) (ih (a * 10 + (b.toNat - 48)))

theorem digits_bound (a : Nat) (bs : List UInt8) (valid : bs.all ascii) :
    math a bs < (a + 1) * 10 ^ bs.length := by
  induction bs generalizing a with
  | nil => simp [math]
  | cons b bs ih =>
    obtain ⟨first, rest⟩ := Bool.and_eq_true _ _ |>.mp valid
    have ok := (ascii_iff b).mp first
    have step : a * 10 + (b.toNat - 48) + 1 ≤ (a + 1) * 10 := by omega
    rw [List.length_cons, Nat.pow_succ', ← Nat.mul_assoc]
    exact Nat.lt_of_lt_of_le (ih _ rest) (Nat.mul_le_mul_right _ step)

-- The short unsigned accumulation path may use UInt32 for every prefix.
theorem nine_digits (bs : List UInt8) (valid : bs.all ascii) (short : bs.length ≤ 9) :
    math 0 bs < 2 ^ 31 := by
  have h := digits_bound 0 bs valid
  have : 10 ^ bs.length ≤ 10 ^ 9 := Nat.pow_le_pow_right (by decide) short
  omega

-- A bounded accumulator runs on the digit portion only.
def accumulate (cap : UInt64) : UInt64 → List UInt8 → Option UInt64
  | a, [] => some a
  | a, b :: rest =>
    let d := UInt64.ofNat (b.toNat - 48)
    if fitsDigit cap a d then accumulate cap (a * 10 + d) rest else none

theorem accumulate_exact (cap a : UInt64) (bound : a ≤ cap)
    (bs : List UInt8) (valid : bs.all ascii) :
    (accumulate cap a bs).map UInt64.toNat =
      if math a.toNat bs ≤ cap.toNat then some (math a.toNat bs) else none := by
  induction bs generalizing a with
  | nil => simp [accumulate, math, UInt64.le_iff_toNat_le.mp bound]
  | cons b bs ih =>
    obtain ⟨first, rest⟩ := Bool.and_eq_true _ _ |>.mp valid
    have ok := (ascii_iff b).mp first
    let d := UInt64.ofNat (b.toNat - 48)
    have hd : d.toNat = b.toNat - 48 := by
      rw [show d = _ from rfl, UInt64.toNat_ofNat', Nat.mod_eq_of_lt (by omega)]
    have lt : d.toNat < 10 := by omega
    let v := a.toNat * 10 + (b.toNat - 48)
    have eq : math a.toNat (b :: bs) = math v bs := rfl
    rw [accumulate, eq]
    split
    · rename_i safe
      have value : (a * 10 + d).toNat = v := by
        rw [digit_exact lt safe, hd]
      have fits := (digit_iff cap a d lt).mp safe
      have next : a * 10 + d ≤ cap := UInt64.le_iff_toNat_le.mpr (by rw [value]; unfold v; omega)
      rw [ih _ next rest, value]
    · rename_i overflow
      have big : cap.toNat < v := by
        rw [digit_iff cap a d lt, hd] at overflow
        exact Nat.lt_of_not_ge overflow
      rw [if_neg (Nat.not_le_of_lt (Nat.lt_of_lt_of_le big (monotone v bs)))]
      rfl

def copied (mem : Bytes) (start : Nat) : Nat → List UInt8
  | 0 => []
  | n + 1 => mem start :: copied mem (start + 1) n

-- This interpreter reads the original allocation without materializing
-- the list above. It consults the count even if the next byte is a digit.
def scan (cap a : UInt64) (mem : Bytes) (start : Nat) : Nat → Option UInt64
  | 0 => some a
  | n + 1 =>
    let b := mem start
    if ascii b then
      let d := UInt64.ofNat (b.toNat - 48)
      if fitsDigit cap a d then scan cap (a * 10 + d) mem (start + 1) n else none
    else some a

theorem scan_eq_copy (cap a : UInt64) (mem : Bytes) (start n : Nat) :
    scan cap a mem start n = accumulate cap a ((copied mem start n).takeWhile ascii) := by
  induction n generalizing a start with
  | zero => rfl
  | succ n ih =>
    rw [scan, copied, List.takeWhile_cons]
    split
    · rw [accumulate]
      dsimp only
      split
      · exact ih _ _
      · rfl
    · rfl

theorem prefix_valid (bs : List UInt8) : (bs.takeWhile ascii).all ascii := by
  induction bs with
  | nil => rfl
  | cons b bs ih =>
    rw [List.takeWhile_cons]
    split
    · rename_i h
      simp [h, ih]
    · rfl

theorem scan_exact (cap : UInt64) (mem : Bytes) (start n : Nat) :
    let value := math 0 ((copied mem start n).takeWhile ascii)
    (scan cap 0 mem start n).map UInt64.toNat =
      if value ≤ cap.toNat then some value else none := by
  rw [scan_eq_copy]
  exact accumulate_exact _ _ (UInt64.le_iff_toNat_le.mpr (Nat.zero_le _)) _ (prefix_valid _)

-- Even if the byte after the range would extend the number, or another
-- allocation shares the same prefix, it cannot affect this parse.
theorem outside_irrelevant (cap a : UInt64) (x y : Bytes) (start n : Nat)
    (agree : ∀ i, start ≤ i → i < start + n → x i = y i) :
    scan cap a x start n = scan cap a y start n := by
  induction n generalizing a start with
  | zero => rfl
  | succ n ih =>
    rw [scan, scan, agree start (by omega) (by omega)]
    split
    · dsimp only
      split
      · exact ih _ _ (fun i lo hi => agree i (by omega) (by omega))
      · rfl
    · rfl

-- Accumulate up to UINT64_MAX, then check the target width. This
-- includes the limit zero used for negative inputs to unsigned targets.
theorem final_limit (limit : UInt64) (bs : List UInt8) (valid : bs.all ascii) :
    ((accumulate 18446744073709551615 0 bs).map UInt64.toNat).bind
      (fun v => if v ≤ limit.toNat then some v else none) =
      if math 0 bs ≤ limit.toNat then some (math 0 bs) else none := by
  have top := limit.toNat_lt
  rw [accumulate_exact _ _ (by decide) bs valid]
  simp only [show (18446744073709551615 : UInt64).toNat = 2^64 - 1 by decide,
    show (0 : UInt64).toNat = 0 by decide]
  split
  · rfl
  · rw [if_neg (by omega)]
    rfl

-- The return ABI transfers bits, even for the asymmetric negative
-- endpoint and the negation of zero. It never negates an Int64 minimum.
theorem signed_result (v : UInt64) (negative : Bool)
    (fits : v.toNat ≤ 2 ^ 63 - 1 + negative.toNat) :
    (if negative then -v else v).toInt64.toInt =
    if negative then -(v.toNat : Int) else (v.toNat : Int) := by
  rw [← Int64.toInt_toBitVec, UInt64.toBitVec_toInt64, BitVec.toInt_eq_toNat_cond,
    UInt64.toNat_toBitVec]
  cases negative
  · simp at fits ⊢
    omega
  · simp only [Bool.toNat_true, if_true, UInt64.toNat_neg, UInt64.size] at fits ⊢
    by_cases zero : v.toNat = 0
    · simp [zero]
    · rw [Nat.mod_eq_of_lt (by omega)]
      split <;> omega

end CSharpX.Decimal
