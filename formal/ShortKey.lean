import Std

namespace CSharpX.ShortKey
abbrev Bytes := Nat → UInt8

def pack (a : Bytes) (pos : Nat) : Nat → Nat
  | 0 => 0
  | n+1 => (a pos).toNat + 256 * pack a (pos+1) n

theorem pack_bound (a : Bytes) (pos n : Nat) : pack a pos n < 256 ^ n := by
  induction n generalizing pos with
  | zero => simp [pack]
  | succ n ih =>
    have upper := ih (pos+1)
    have digit := UInt8.toNat_lt (a pos)
    rw [pack, Nat.pow_succ]
    omega

theorem pack_exact (a b : Bytes) (pos n : Nat) :
    pack a pos n = pack b pos n ↔ ∀ i, i < n → a (pos+i) = b (pos+i) := by
  induction n generalizing pos with
  | zero => simp [pack]
  | succ n ih =>
    have left := UInt8.toNat_lt (a pos)
    have right := UInt8.toNat_lt (b pos)
    rw [pack, pack]
    constructor
    · intro eq i lt
      cases i with
      | zero => exact UInt8.toNat_inj.mp (by simp only [Nat.add_zero]; omega)
      | succ i =>
        rw [show pos + (i+1) = pos+1+i by omega]
        exact (ih (pos+1)).mp (by omega) i (by omega)
    · intro agree
      have head : a pos = b pos := agree 0 (by omega)
      have tail := (ih (pos+1)).mpr (fun i lt => by
        rw [show pos+1+i = pos+(i+1) by omega]
        exact agree (i+1) (by omega))
      rw [head, tail]

def word (a : Bytes) (pos : Nat) : UInt64 := UInt64.ofNat (pack a pos 8)

theorem word_exact (a b : Bytes) (pos : Nat) :
    word a pos = word b pos ↔ ∀ i, i < 8 → a (pos+i) = b (pos+i) := by
  have exactWord (x : Bytes) : (word x pos).toNat = pack x pos 8 := by
    change pack x pos 8 % (2^64) = _
    exact Nat.mod_eq_of_lt (pack_bound _ _ 8)
  rw [← UInt64.toNat_inj, exactWord, exactWord, pack_exact]

theorem coverage {n : Nat} (width : 8 ≤ n ∧ n ≤ 16) (i : Nat) :
    i < n ↔ i < 8 ∨ (n-8 ≤ i ∧ i-(n-8) < 8) := by
  omega

def matchesKey (a b : Bytes) (n : Nat) : Bool :=
  word a 0 == word b 0 && word a (n-8) == word b (n-8)

theorem match_exact (a b : Bytes) {n : Nat} (width : 8 ≤ n ∧ n ≤ 16) :
    matchesKey a b n ↔ ∀ i, i < n → a i = b i := by
  simp only [matchesKey, Bool.and_eq_true, beq_iff_eq, word_exact, Nat.zero_add]
  constructor
  · rintro ⟨head, tail⟩ i lt
    rcases (coverage width i).mp lt with first | ⟨lower, last⟩
    · exact head i first
    · simpa only [Nat.add_sub_of_le lower] using tail _ last
  · intro eq
    exact ⟨fun i lt => eq i (by omega), fun i lt => eq _ (by omega)⟩

theorem loads_in_range {n i : Nat} (width : 8 ≤ n ∧ n ≤ 16) (lane : i < 8) :
    i < n ∧ n-8+i < n := by omega

theorem xor_exact (a b : Bytes) {n : Nat} (width : 8 ≤ n ∧ n ≤ 16) :
    ((word a 0 ^^^ word b 0) ||| (word a (n-8) ^^^ word b (n-8))) = 0 ↔
      ∀ i, i < n → a i = b i := by
  rw [← match_exact a b width, UInt64.or_eq_zero_iff, UInt64.xor_eq_zero_iff,
    UInt64.xor_eq_zero_iff]
  simp [matchesKey]

def pair (a : Bytes) (n : Nat) := (word a 0, word a (n-8))

theorem cache_exact (a b : Bytes) {n m : Nat} (width : 8 ≤ n ∧ n ≤ 16) :
    (n = m ∧ pair a n = pair b m) ↔ n = m ∧ ∀ i, i < n → a i = b i := by
  by_cases same : n = m
  · subst m
    simp [pair, ← match_exact a b width, matchesKey]
  simp [same]

-- Checking the byte count is essential when a cache retains two words.
-- Constant runs of different lengths have identical word pairs.
theorem length_required :
    ∃ a : Bytes, pair a 8 = pair a 16 ∧ List.replicate 8 (a 0) ≠ List.replicate 16 (a 0) := by
  exact ⟨fun _ => 65, by decide, by decide⟩

-- A 17-byte key can differ in a byte that neither load observes.
theorem gap : ∃ a b : Bytes, matchesKey a b 17 ∧ a 8 ≠ b 8 := by
  refine ⟨fun _ => 0, fun i => if i = 8 then 1 else 0, ?_⟩
  decide

end CSharpX.ShortKey
