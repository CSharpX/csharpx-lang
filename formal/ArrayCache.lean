import PauseBudget
import X86.Proofs.Reachable

namespace CSharpX.ArrayCache
open PauseBudget

-- Classify the total allocation size, including its array header.
-- Slot zero is a miss. Slots 1 through 112 are exact-size classes.
def slot (size : UInt64) : UInt64 :=
  if 128 < size ∧ size ≤ 1024 ∧ size % 8 = 0 then (size - 128) / 8 else 0

def supported (n : Nat) : Prop := 128 < n ∧ n ≤ 1024 ∧ n % 8 = 0

theorem class_exact (size : UInt64) :
    (slot size = 0 ↔ ¬supported size.toNat) ∧
    (slot size ≠ 0 → (slot size).toNat ≤ 112 ∧ size.toNat = 128 + (slot size).toNat * 8) := by
  unfold slot supported
  split
  · rename_i h
    have lo : 128 ≤ size := by rw [UInt64.le_iff_toNat_le]; rw [UInt64.lt_iff_toNat_lt] at h; omega
    simp only [UInt64.lt_iff_toNat_lt, UInt64.le_iff_toNat_le,
      ← UInt64.toNat_inj (a := size % 8) (b := 0), UInt64.toNat_mod, UInt64.toNat_zero,
      show (128 : UInt64).toNat = 128 by decide, show (1024 : UInt64).toNat = 1024 by decide,
      show (8 : UInt64).toNat = 8 by decide] at h
    simp only [← UInt64.toNat_inj (a := (size - 128) / 8) (b := 0), UInt64.toNat_div,
      UInt64.toNat_sub_of_le _ _ lo, UInt64.toNat_zero,
      show (128 : UInt64).toNat = 128 by decide, show (8 : UInt64).toNat = 8 by decide]
    omega
  · rename_i h
    simp only [UInt64.lt_iff_toNat_lt, UInt64.le_iff_toNat_le,
      ← UInt64.toNat_inj (a := size % 8) (b := 0), UInt64.toNat_mod, UInt64.toNat_zero,
      show (128 : UInt64).toNat = 128 by decide, show (1024 : UInt64).toNat = 1024 by decide,
      show (8 : UInt64).toNat = 8 by decide] at h
    exact ⟨iff_of_true rfl h, fun bad => (bad rfl).elim⟩

theorem same_class {a b : UInt64} (matchSlot : slot a = slot b) (hit : slot a ≠ 0) :
    a = b := by
  have ha := ((class_exact a).2 hit).2
  have hb := ((class_exact b).2 (matchSlot ▸ hit)).2
  rw [matchSlot] at ha
  exact UInt64.toNat_inj.mp (ha.trans hb.symm)

def fits (size retained limit : UInt64) : Bool :=
  retained ≤ limit && size ≤ limit - retained

theorem fits_exact (n r l : UInt64) : fits n r l ↔ r.toNat + n.toNat ≤ l.toNat := by
  simp only [fits, Bool.and_eq_true, decide_eq_true_eq]
  by_cases ok : r ≤ l
  · simp only [ok, true_and, UInt64.le_iff_toNat_le, UInt64.toNat_sub_of_le _ _ ok]
    rw [UInt64.le_iff_toNat_le] at ok
    omega
  · simp only [ok, false_and, false_iff]
    rw [UInt64.le_iff_toNat_le] at ok
    omega

theorem credit_roundtrip {n r l : UInt64} (ok : fits n r l) :
    (r + n).toNat = r.toNat + n.toNat ∧ r + n ≤ l ∧ r + n - n = r := by
  have space := (fits_exact _ _ _).mp ok
  have := UInt64.toNat_lt l
  have add : (r + n).toNat = r.toNat + n.toNat := by
    rw [UInt64.toNat_add, Nat.mod_eq_of_lt (by omega)]
  refine ⟨add, UInt64.le_iff_toNat_le.mpr (by omega), UInt64.toNat_inj.mp ?_⟩
  rw [UInt64.toNat_sub_of_le _ _ (UInt64.le_iff_toNat_le.mpr (by omega))]
  omega

def cap (budget limit target : UInt64) : UInt64 :=
  if limit = 0 ∨ target = 0 then budget
  else
    let floor := if limit < 65536 then 65536 else limit
    if budget < floor then budget else floor

theorem cap_exact (b l t : UInt64) :
    (cap b l t).toNat = if l = 0 ∨ t = 0 then b.toNat
      else min b.toNat (max l.toNat 65536) := by
  unfold cap
  simp only [UInt64.lt_iff_toNat_lt, show (65536 : UInt64).toNat = 65536 by decide]
  split
  · rfl
  · split
    · simp only [show (65536 : UInt64).toNat = 65536 by decide]
      split <;> (try simp only [show (65536 : UInt64).toNat = 65536 by decide]) <;> omega
    · split <;> omega

theorem tuned_valid {b : UInt64} (h : Valid b) (l p t : UInt64) :
    Valid (cap (tune b p t) l t) ∧ cap (tune b p t) l t ≤ tune b p t := by
  have v := tune_valid h p t
  unfold Valid at *
  rw [UInt64.le_iff_toNat_le, cap_exact]
  split <;> omega

-- Observe the local worker cache and the process credit counter at
-- successful atomic updates. Other caches consume the remaining credits.
structure Ledger where
  retained : UInt64 := 0
  charged : UInt64 := 0

def Balanced (worker process : UInt64) (s : Ledger) : Prop :=
  s.retained ≤ worker ∧ s.retained ≤ s.charged ∧ s.charged ≤ process

inductive Event where
  | hold (bytes : UInt64)
  | refund (bytes : UInt64)
  | peer (charged : UInt64)

def release (s : Ledger) (n : UInt64) : Ledger := ⟨s.retained - n, s.charged - n⟩

abbrev ledger (worker process : UInt64) : X86.Lts Event Ledger :=
  fun s e t => match e with
    | .hold n => fits n s.retained worker ∧ fits n s.charged process ∧
      t = ⟨s.retained + n, s.charged + n⟩
    | .refund n => n ≤ s.retained ∧ t = release s n
    | .peer charged => s.retained ≤ charged ∧ charged ≤ process ∧
      t = { s with charged := charged }

theorem refund_exact {w p : UInt64} {s : Ledger} (h : Balanced w p s)
    {n : UInt64} (ok : n ≤ s.retained) :
    (release s n).retained.toNat + n.toNat = s.retained.toNat ∧
    (release s n).charged.toNat + n.toNat = s.charged.toNat := by
  have room := UInt64.le_trans ok h.2.1
  simp only [release, UInt64.toNat_sub_of_le _ _ ok, UInt64.toNat_sub_of_le _ _ room]
  simp only [UInt64.le_iff_toNat_le] at *
  omega

theorem credits_balanced (w p : UInt64) : (ledger w p).Always {} (Balanced w p) := by
  intro t run
  induction run with
  | start => simp [Balanced]
  | @step s t e _ step ih =>
    cases e with
    | hold n =>
      rcases step with ⟨here, all, rfl⟩
      have ha := (credit_roundtrip here).1
      have hb := (credit_roundtrip all).1
      refine ⟨(credit_roundtrip here).2.1, ?_, (credit_roundtrip all).2.1⟩
      simp only [Balanced, UInt64.le_iff_toNat_le] at ih ⊢
      omega
    | refund n =>
      rcases step with ⟨ok, rfl⟩
      have := refund_exact ih ok
      simp only [Balanced, UInt64.le_iff_toNat_le] at ih ⊢
      omega
    | peer newCharge =>
      rcases step with ⟨lo, hi, rfl⟩
      exact ⟨ih.1, lo, hi⟩

theorem trim {w p : UInt64} {s : Ledger} (run : (ledger w p).Reachable {} s) :
    (release s s.retained).retained = 0 ∧
    (release s s.retained).charged.toNat + s.retained.toNat = s.charged.toNat := by
  have h := credits_balanced w p _ run
  exact ⟨by simp [release], (refund_exact h (UInt64.le_refl _)).2⟩

end CSharpX.ArrayCache
