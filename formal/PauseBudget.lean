import Std

namespace CSharpX.PauseBudget

/- The controller and collection threshold use 64-bit unsigned words on
   all native targets. The reference arithmetic below uses naturals. -/
def Valid (budget : UInt64) : Prop :=
  65536 ≤ budget.toNat ∧ budget.toNat ≤ 1048576

def tune (budget pause target : UInt64) : UInt64 :=
  if target = 0 then budget
  else if pause > target then
    let half := budget / 2
    if half < 65536 then 65536 else half
  else if pause < target / 2 then
    if budget > 524288 then 1048576 else budget * 2
  else budget

def policy (budget pause target : Nat) : Nat :=
  if target = 0 then budget
  else if pause > target then max 65536 (budget / 2)
  else if pause < target / 2 then min 1048576 (budget * 2)
  else budget

theorem tune_exact {b : UInt64} (h : Valid b) (p t : UInt64) :
    (tune b p t).toNat = policy b.toNat p.toNat t.toNat := by
  have dbl : (b * 2).toNat = b.toNat * 2 := by
    rw [UInt64.toNat_mul, show (2 : UInt64).toNat = 2 by decide, Nat.mod_eq_of_lt]
    unfold Valid at h
    omega
  unfold tune policy
  simp only [gt_iff_lt, UInt64.lt_iff_toNat_lt, ← UInt64.toNat_inj (a := t) (b := 0),
    UInt64.toNat_zero, UInt64.toNat_div,
    show (2 : UInt64).toNat = 2 by decide,
    show (65536 : UInt64).toNat = 65536 by decide,
    show (524288 : UInt64).toNat = 524288 by decide]
  repeat' split
  all_goals simp only [UInt64.toNat_div, dbl,
    show (2 : UInt64).toNat = 2 by decide,
    show (65536 : UInt64).toNat = 65536 by decide,
    show (1048576 : UInt64).toNat = 1048576 by decide] <;> omega

theorem tune_valid {b : UInt64} (h : Valid b) (p t : UInt64) : Valid (tune b p t) := by
  unfold Valid
  rw [tune_exact h]
  unfold Valid at h
  unfold policy
  repeat' split
  all_goals omega

theorem direction {b : UInt64} (h : Valid b) (p t : UInt64) :
    (t = 0 → tune b p t = b) ∧
    (t < p → tune b p t ≤ b) ∧
    (p < t / 2 → b ≤ tune b p t) ∧
    (t / 2 ≤ p → p ≤ t → tune b p t = b) := by
  refine ⟨by intro e; simp [tune, e], ?_⟩
  simp only [UInt64.lt_iff_toNat_lt, UInt64.le_iff_toNat_le, UInt64.toNat_div,
    show (2 : UInt64).toNat = 2 by decide, ← UInt64.toNat_inj (a := tune b p t) (b := b),
    tune_exact h]
  unfold Valid at h
  unfold policy
  repeat' split
  all_goals omega

theorem history (samples : List (UInt64 × UInt64)) {b : UInt64} (h : Valid b) :
    Valid (samples.foldl (fun budget s => tune budget s.1 s.2) b) := by
  induction samples generalizing b with
  | nil => exact h
  | cons _ _ ih => exact ih (tune_valid h _ _)

def maximum : UInt64 := 18446744073709551615

def threshold (live budget : UInt64) : UInt64 :=
  let room := if live < budget then budget else live
  if room > maximum - live then maximum else live + room

theorem threshold_exact (live budget : UInt64) :
    (threshold live budget).toNat =
      min (2^64 - 1) (live.toNat + max live.toNat budget.toNat) := by
  have le : live ≤ maximum := by
    rw [UInt64.le_iff_toNat_le]
    have := UInt64.toNat_lt live
    change live.toNat ≤ 2^64 - 1
    omega
  unfold threshold
  simp only [gt_iff_lt, UInt64.lt_iff_toNat_lt, UInt64.toNat_sub_of_le _ _ le,
    show maximum.toNat = 2^64 - 1 by decide]
  have := UInt64.toNat_lt live
  repeat' split
  all_goals simp only [UInt64.toNat_add, show maximum.toNat = 2^64 - 1 by decide] <;>
    try rw [Nat.mod_eq_of_lt (by omega)]
  all_goals omega

theorem threshold_progress (live budget : UInt64) (h : Valid budget) :
    live ≤ threshold live budget ∧
    (live < maximum → live < threshold live budget) := by
  have := UInt64.toNat_lt live
  unfold Valid at h
  simp only [UInt64.le_iff_toNat_le, UInt64.lt_iff_toNat_lt, threshold_exact,
    show maximum.toNat = 2^64 - 1 by decide]
  omega

end CSharpX.PauseBudget
