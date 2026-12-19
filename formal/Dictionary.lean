import Std

/-! Bucket selection in stdlib/Dictionary.csxx. Capacities are positive
and the and-mask operation is applied to nonnegative integers. -/
namespace CSharpX.Dictionary

theorem power_guard {n : Nat} (positive : 0 < n) :
    (n &&& (n - 1)) = 0 ↔ n.isPowerOfTwo := by
  constructor
  · intro ok
    induction n using Nat.strongRecOn with
    | ind n ih =>
      by_cases one : n = 1
      · subst n
        exact Nat.isPowerOfTwo_one
      have halved := Nat.and_div_two (a := n) (b := n - 1)
      rw [ok] at halved
      have even : n % 2 = 0 := by
        by_cases odd : n % 2 = 0
        · exact odd
        have h : (n - 1) / 2 = n / 2 := by omega
        rw [h] at halved
        simp at halved
        omega
      have h : (n - 1) / 2 = n / 2 - 1 := by omega
      rw [h] at halved
      have smaller := ih (n / 2) (by omega) (by omega) halved.symm
      simpa [show n / 2 * 2 = n by omega] using
        Nat.isPowerOfTwo_mul_two_of_isPowerOfTwo smaller
  · rintro ⟨width, rfl⟩
    rw [Nat.and_two_pow_sub_one_eq_mod, Nat.mod_self]

def bucketMask (capacity : Nat) : Int :=
  if capacity &&& (capacity - 1) = 0 then ↑(capacity - 1) else -1

def bucket (capacity hash : Nat) : Nat :=
  let mask := bucketMask capacity
  if mask ≥ 0 then hash &&& mask.toNat else hash % capacity

theorem bucket_exact {n : Nat} (positive : 0 < n) (hash : Nat) :
    bucket n hash = hash % n ∧ bucket n hash < n := by
  have same : bucket n hash = hash % n := by
    by_cases power : n &&& (n - 1) = 0
    · obtain ⟨k, size⟩ := (power_guard positive).mp power
      simp [bucket, bucketMask, size]
    · simp [bucket, bucketMask, power]
  exact ⟨same, same.symm ▸ Nat.mod_lt hash positive⟩

-- A full 32-bit hash is truncated before testing any bucket. The
-- resulting value is representable as a nonnegative signed integer.
theorem hash31 (word : UInt32) :
    (word &&& 2147483647).toNat = word.toNat % 2^31 ∧
    (word &&& 2147483647).toNat < 2^31 := by
  rw [UInt32.toNat_and, show (2147483647 : UInt32).toNat = 2^31 - 1 by decide,
    Nat.and_two_pow_sub_one_eq_mod]
  exact ⟨rfl, Nat.mod_lt _ (by decide)⟩

-- The text object header uses zero for an empty cache. A hash whose
-- actual value is zero can therefore be recomputed at every probe.
def cached (word actual : UInt32) : UInt32 := if word = 0 then actual else word

theorem cache_hit (word actual : UInt32) (valid : word = 0 ∨ word = actual) :
    cached word actual = actual := by
  rcases valid with empty | same <;> simp [cached, *]

-- Any interleaving of readers seeing the initial zero or a previous
-- store is equivalent to recomputing the same immutable string's hash.
inductive CacheHistory (actual : UInt32) : UInt32 → Nat → Prop
  | initial : CacheHistory actual 0 0
  | probe {n word read} : CacheHistory actual word n →
      (read = 0 ∨ read = word) →
      CacheHistory actual (cached read actual) (n+1)

theorem cache_history {actual word : UInt32} {n : Nat} (run : CacheHistory actual word n) :
    (n = 0 ∧ word = 0) ∨ (n > 0 ∧ word = actual) := by
  induction run with
  | initial => exact .inl ⟨rfl, rfl⟩
  | @probe n word read _ seen ih =>
    refine .inr ⟨by omega, cache_hit read actual ?_⟩
    rcases seen with empty | same
    · exact .inl empty
    · rw [same]
      exact ih.imp And.right And.right

variable {Key Value : Type} [DecidableEq Key]

-- Project an occupied chain onto (key, value) pairs, preserving link
-- order. The predicate checks the bucket first, the stored hash second
-- and the actual key last. Equal hashes need not imply equal keys.
def lookup (key : Key) : List (Key × Value) → Option Value
  | [] => none
  | (k, v) :: rest => if k = key then some v else lookup key rest

def find (hash : Key → Nat) (n : Nat) (key : Key) : List (Key × Value) → Option Value
  | [] => none
  | (k, v) :: rest =>
    if (hash k % n = bucket n (hash key)) ∧ hash k = hash key ∧ k = key then some v
    else find hash n key rest

theorem find_exact (hash : Key → Nat) {n : Nat} (positive : 0 < n)
    (key : Key) (entries : List (Key × Value)) :
    find hash n key entries = lookup key entries := by
  induction entries with
  | nil => rfl
  | cons entry rest ih =>
    obtain ⟨k, v⟩ := entry
    by_cases same : k = key <;> simp [find, lookup, same, (bucket_exact positive _).1, ih]

end CSharpX.Dictionary
