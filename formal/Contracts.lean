import Std

namespace CSharpX.Contracts

/- A partial evaluation returns none on a fault or missing result. The
   expressions are semantic functions, not a parser or a HIR interpreter. -/
variable {P S R : Type} {w : Nat}

def Total (pc : P → Prop) (f : P → Option R) (post : P → R → Prop) : Prop :=
  ∀ p, pc p → ∃ r, f p = some r ∧ post p r

-- Sequential effects, including the body followed by a for-loop step.
theorem sequence (pc : P → Prop) (f : P → Option S) (g : P → S → Option R)
    (mid : P → S → Prop) (post : P → R → Prop)
    (first : Total pc f mid)
    (second : ∀ p s, pc p → mid p s → ∃ r, g p s = some r ∧ post p r) :
    Total pc (fun p => (f p).bind (g p)) post := by
  intro p path
  obtain ⟨s, hs, m⟩ := first p path
  simp only [hs]
  exact second p s path m

-- Only the selected arm needs a safety and result proof.
theorem branch (pc : P → Prop) (test : P → Option Bool) (yes no : P → Option R)
    (post : P → R → Prop) (safe : ∀ p, pc p → ∃ b, test p = some b)
    (left : Total (fun p => pc p ∧ test p = some true) yes post)
    (right : Total (fun p => pc p ∧ test p = some false) no post) :
    Total pc (fun p => (test p).bind fun b => if b then yes p else no p) post := by
  intro p path
  obtain ⟨b, h⟩ := safe p path
  simp only [h]
  cases b
  · exact right p ⟨path, h⟩
  · exact left p ⟨path, h⟩

-- The compiler compares the encoded words, not a wrapped difference.
def less (signed : Bool) (after before : BitVec w) : Bool :=
  if signed then after.slt before else after.ult before

-- Shift the signed order by its minimum, so a negative rank on a final
-- transition is distinct from zero. A clamping conversion would lose it.
def ordinal (signed : Bool) (x : BitVec w) : Nat :=
  if signed && w != 0 then (x.toInt + 2 ^ (w - 1)).toNat else x.toNat

theorem order_exact (signed : Bool) (a b : BitVec w) :
    less signed a b ↔ ordinal signed a < ordinal signed b := by
  cases signed
  · exact BitVec.ult_iff_toNat_lt
  · by_cases zero : w = 0
    · subst w
      rw [Subsingleton.elim a b]
      simp [less, BitVec.slt_iff_toInt_lt]
    · simp [less, ordinal, zero, BitVec.slt_iff_toInt_lt]
      have lo := BitVec.le_toInt a
      have hi := BitVec.le_toInt b
      omega

theorem ordinal_bound (signed : Bool) (x : BitVec w) :
    ordinal signed x < 2 ^ w := by
  cases signed
  · exact x.isLt
  · cases w with
    | zero => simpa [ordinal] using x.isLt
    | succ w =>
      have h := BitVec.toInt_lt (x := x)
      have lo := BitVec.le_toInt x
      simp [ordinal, Nat.pow_succ] at h lo ⊢
      have cast : (2 ^ w : Int) = ((2 ^ w : Nat) : Int) := by simp
      omega

/- P contains original inputs and values frozen at loop entry. S contains
   the initialized mutable head slots. The body includes the optional for
   update. A normal return belongs to the suffix represented by finish. -/
structure Loop (P S R : Type) (w : Nat) where
  signed : Bool
  pc : P → Prop
  init : P → Option S
  inv : P → S → Option Bool
  test : P → S → Option Bool
  body : P → S → Option S
  rank : P → S → Option (BitVec w)
  finish : P → S → Option R
  post : P → R → Option Bool

variable {l : Loop P S R w} {p : P} {s t u : S}

def Head (l : Loop P S R w) (p : P) (s : S) : Prop :=
  l.pc p ∧ l.inv p s = some true

def Taking (l : Loop P S R w) (p : P) (s : S) : Prop :=
  Head l p s ∧ l.test p s = some true

-- All head slots are quantified independently of initialization. No guard,
-- body or rank safety assumption is made for an unreachable branch.
structure Conditions (l : Loop P S R w) : Prop where
  initial : ∀ p, l.pc p → ∃ s, l.init p = some s ∧ l.inv p s = some true
  invSafe : ∀ p s, l.pc p → ∃ b, l.inv p s = some b
  guard : ∀ p s, Head l p s → ∃ b, l.test p s = some b
  before : ∀ p s, Taking l p s →
    ∃ a, l.rank p s = some a ∧ (l.signed → 0 ≤ a.toInt)
  body : ∀ p s, Taking l p s → ∃ t, l.body p s = some t
  preserve : ∀ p s t, Taking l p s → l.body p s = some t → l.inv p t = some true
  decrease : ∀ p s t a, Taking l p s → l.body p s = some t → l.rank p s = some a →
    ∃ b, l.rank p t = some b ∧ less l.signed b a
  exit : ∀ p s, Head l p s → l.test p s = some false →
    ∃ r, l.finish p s = some r ∧ l.post p r = some true

-- Fresh head values need not satisfy the invariant, but evaluating it
-- under the incoming path condition must itself be safe.
theorem classify_head (ok : Conditions l) (path : l.pc p) (s : S) :
    l.inv p s = some false ∨ (Head l p s ∧ ∃ b, l.test p s = some b) := by
  obtain ⟨b, h⟩ := ok.invSafe p s path
  cases b
  · exact .inl h
  · exact .inr ⟨⟨path, h⟩, ok.guard p s ⟨path, h⟩⟩

-- Operational semantics contain no contracts. The index counts completed
-- iterations. An unsafe guard or body has no successful derivation.
inductive Prefix (l : Loop P S R w) (p : P) : S → S → Nat → Prop where
  | here {s} : Prefix l p s s 0
  | next {s t u n} : Prefix l p s t n → l.test p t = some true →
      l.body p t = some u → Prefix l p s u (n + 1)

inductive Run (l : Loop P S R w) (p : P) : S → S → Nat → Prop where
  | done {s} : l.test p s = some false → Run l p s s 0
  | step {s t u n} : l.test p s = some true → l.body p s = some t →
      Run l p t u n → Run l p s u (n + 1)

theorem deterministic {n m : Nat} (one : Run l p s t n) (two : Run l p s u m) :
    t = u ∧ n = m := by
  induction one generalizing u m with
  | done h => cases two <;> simp_all
  | step g b _ ih =>
    cases two with
    | done h => simp_all
    | step g' b' rest =>
      rw [b] at b'
      cases b'
      obtain ⟨same, len⟩ := ih rest
      exact ⟨same, congrArg Nat.succ len⟩

-- The default is a proof device for a head that exits immediately. Only
-- a taken transition requires actual evaluation of both rank expressions.
def key (l : Loop P S R w) (p : P) (s : S) : Nat :=
  ordinal l.signed ((l.rank p s).getD 0)

theorem step_safe (ok : Conditions l) (taking : Taking l p s) :
    ∃ t, l.body p s = some t ∧ Head l p t ∧ key l p t < key l p s ∧
      ∃ a b, l.rank p s = some a ∧ l.rank p t = some b ∧
        (l.signed → 0 ≤ a.toInt) ∧ less l.signed b a := by
  obtain ⟨a, before, sign⟩ := ok.before p s taking
  obtain ⟨t, step⟩ := ok.body p s taking
  obtain ⟨b, after, lt⟩ := ok.decrease p s t a taking step before
  refine ⟨t, step, ⟨taking.1.1, ok.preserve p s t taking step⟩, ?_,
    a, b, before, after, sign, lt⟩
  simpa only [key, before, after, Option.getD_some] using (order_exact _ _ _).mp lt

theorem prefix_safe (ok : Conditions l) (active : Head l p s) {n : Nat}
    (taken : Prefix l p s t n) :
    Head l p t ∧ n + key l p t ≤ key l p s := by
  induction taken with
  | here => exact ⟨active, by simp⟩
  | next _ guard body ih =>
    obtain ⟨head, budget⟩ := ih
    obtain ⟨u, step, inv, drop, _⟩ := step_safe ok ⟨head, guard⟩
    rw [step] at body
    cases body
    exact ⟨inv, by omega⟩

theorem terminate_from_head (ok : Conditions l) (active : Head l p s) :
    ∃ u n, Run l p s u n ∧ n ≤ key l p s ∧ Head l p u ∧ l.test p u = some false := by
  suffices ∀ fuel, key l p s ≤ fuel →
      ∃ u n, Run l p s u n ∧ n ≤ key l p s ∧ Head l p u ∧ l.test p u = some false from
    this _ (Nat.le_refl _)
  intro fuel
  induction fuel generalizing s with
  | zero =>
    intro bound
    obtain ⟨b, test⟩ := ok.guard p s active
    cases b
    · exact ⟨s, 0, .done test, Nat.zero_le _, active, test⟩
    · obtain ⟨t, _, _, drop, _⟩ := step_safe ok ⟨active, test⟩
      omega
  | succ fuel ih =>
    intro bound
    obtain ⟨b, test⟩ := ok.guard p s active
    cases b
    · exact ⟨s, 0, .done test, Nat.zero_le _, active, test⟩
    · obtain ⟨t, step, next, drop, _⟩ := step_safe ok ⟨active, test⟩
      obtain ⟨u, n, tail, len, last⟩ := ih next (by omega)
      exact ⟨u, n + 1, .step test step tail, by omega, last⟩

theorem complete_prefix (ok : Conditions l) (active : Head l p s) {n : Nat}
    (taken : Prefix l p s t n) :
    ∃ u m r, Run l p t u m ∧ n + m < 2 ^ w ∧
      l.finish p u = some r ∧ l.post p r = some true := by
  obtain ⟨head, budget⟩ := prefix_safe ok active taken
  obtain ⟨u, m, run, len, last, done⟩ := terminate_from_head ok head
  obtain ⟨r, finish, ensures⟩ := ok.exit p u last done
  have bound : key l p s < 2 ^ w := ordinal_bound _ _
  exact ⟨u, m, r, run, by omega, finish, ensures⟩

theorem total_correct (ok : Conditions l) (path : l.pc p) :
    ∃ s u n r, l.init p = some s ∧ Run l p s u n ∧ n < 2 ^ w ∧
      l.finish p u = some r ∧ l.post p r = some true := by
  obtain ⟨s, start, base⟩ := ok.initial p path
  obtain ⟨u, n, r, run, len, finish, ensures⟩ :=
    complete_prefix ok (s := s) ⟨path, base⟩ .here
  exact ⟨s, u, n, r, start, run, by simpa using len, finish, ensures⟩

-- An independent instantiation for Slots.Count in VerifiedArithmetic.
-- The initialized slot is completed. Checked addition returns none on
-- overflow. The rank uses ordinary signed 32-bit subtraction.
def count : Loop Int32 Int32 Int32 32 where
  signed := true
  pc := fun bound => 0 ≤ bound
  init := fun _ => some 0
  inv := fun b i => some (0 ≤ i && i ≤ b)
  test := fun b i => some (decide (i < b))
  body := fun _ i => if i.toInt + 1 < 2 ^ 31 then some (i + 1) else none
  rank := fun b i => some (b - i).toBitVec
  finish := fun _ i => some i
  post := fun b r => some (r == b)

theorem count_step {b i : Int32} (active : Taking count b i) :
    0 ≤ i.toInt ∧ i.toInt < b.toInt ∧
    count.body b i = some (i + 1) ∧ (i + 1).toInt = i.toInt + 1 ∧
    (b - i).toInt = b.toInt - i.toInt ∧
    (b - (i + 1)).toInt = b.toInt - (i.toInt + 1) := by
  simp [Taking, Head, count, Int32.le_iff_toInt_le, Int32.lt_iff_toInt_lt] at active
  have top := Int32.toInt_lt b
  have inc : (i + 1).toInt = i.toInt + 1 := by
    rw [Int32.toInt_add, Int32.toInt_one, Int.bmod_eq_of_le] <;> omega
  refine ⟨by omega, by omega, if_pos (by omega), inc, ?_, ?_⟩
  · rw [Int32.toInt_sub, Int.bmod_eq_of_le] <;> omega
  · rw [Int32.toInt_sub, inc, Int.bmod_eq_of_le] <;> omega

theorem count_conditions : Conditions count := by
  constructor
  · intro b hb
    exact ⟨0, rfl, by simpa [count] using hb⟩
  · exact fun _ _ _ => ⟨_, rfl⟩
  · exact fun _ _ _ => ⟨_, rfl⟩
  · intro b i active
    obtain ⟨_, lt, _, _, diff, _⟩ := count_step active
    refine ⟨(b - i).toBitVec, rfl, fun _ => ?_⟩
    rw [Int32.toInt_toBitVec, diff]
    omega
  · exact fun _ _ active => ⟨_, (count_step active).2.2.1⟩
  · intro b i t active body
    obtain ⟨lo, lt, step, inc, _⟩ := count_step active
    rw [step] at body
    cases body
    simp [count, Int32.le_iff_toInt_le, inc]
    omega
  · intro b i t a active body rank
    obtain ⟨_, _, step, _, before, after⟩ := count_step active
    rw [step] at body
    cases body
    change some (b - i).toBitVec = some a at rank
    cases rank
    refine ⟨(b - (i + 1)).toBitVec, rfl, ?_⟩
    simp only [count, less, if_true, BitVec.slt_iff_toInt_lt, Int32.toInt_toBitVec, before, after]
    omega
  · intro b i head done
    refine ⟨i, rfl, ?_⟩
    simp [Head, count, Int32.le_iff_toInt_le, Int32.lt_iff_toInt_lt] at head done
    have eq : i = b := Int32.toInt.inj (by omega)
    simp [count, eq]

theorem count_progress {b i j : Int32} {n : Nat} (run : Run count b i j n) :
    j.toInt = i.toInt + n := by
  induction run with
  | done _ => simp
  | @step i t _ _ _ body _ ih =>
    have lo := Int32.le_toInt i
    simp only [count] at body
    split at body
    · cases body
      rw [ih, Int32.toInt_add, Int32.toInt_one, Int.bmod_eq_of_le] <;> omega
    · contradiction

theorem count_returns_bound (b : Int32) (valid : 0 ≤ b) :
    Run count b 0 b b.toInt.toNat := by
  obtain ⟨s, u, n, r, start, run, bound, finish, post⟩ := total_correct count_conditions valid
  simp only [count, Option.some.injEq, beq_iff_eq] at start finish post
  subst s r u
  have progress := count_progress run
  rw [Int32.toInt_zero] at progress
  rwa [show b.toInt.toNat = n by omega]

end CSharpX.Contracts
