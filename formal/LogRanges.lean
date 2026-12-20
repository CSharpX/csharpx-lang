import Std
import X86.Proofs.Reachable

namespace CSharpX.LogRanges
open X86

/- The input stays fixed. start i means the byte before i was LF, or
   i = 0. The end of the file is always a legal final cut. -/
def seek (start : Nat → Bool) (pos : Nat) : Nat → Nat
  | 0 => pos
  | fuel + 1 => if start pos then pos else seek start (pos+1) fuel

theorem seek_first (start : Nat → Bool) (pos fuel : Nat) :
    let cut := seek start pos fuel
    pos ≤ cut ∧ cut ≤ pos + fuel ∧ (cut = pos + fuel ∨ start cut) ∧
      ∀ i, pos ≤ i → i < cut → ¬start i := by
  induction fuel generalizing pos with
  | zero => simp [seek]; omega
  | succ fuel ih =>
    dsimp only
    rw [seek]
    split
    · simp_all
      omega
    · rename_i miss
      obtain ⟨lo, hi, bound, first⟩ := ih (pos+1)
      refine ⟨by omega, by omega, ?_, ?_⟩
      · rcases bound with hit | hit
        · exact Or.inl (by omega)
        · exact Or.inr hit
      · intro i atLeast before
        by_cases eq : i = pos
        · exact eq ▸ miss
        · exact first i (by omega) before

-- Width is truncated. For a file shorter than 64 bytes all work
-- therefore falls in the final range.
def nominal (size i : Nat) : Nat := if i < 64 then size / 64 * i else size

theorem nominal_bounds (size i j : Nat) (ord : i ≤ j) :
    nominal size i ≤ nominal size j ∧ nominal size j ≤ size := by
  have le := Nat.div_mul_le_self size 64
  have mono := Nat.mul_le_mul_left (size / 64) ord
  unfold nominal
  repeat' split
  all_goals
    first
    | omega
    | have bound := Nat.mul_le_mul_left (size / 64) (show i ≤ 64 by omega)
      omega
    | have bound := Nat.mul_le_mul_left (size / 64) (show j ≤ 64 by omega)
      omega

def cut (start : Nat → Bool) (size i : Nat) : Nat :=
  let pos := nominal size i
  seek start pos (size - pos)

theorem cut_first (start : Nat → Bool) (size i : Nat) :
    nominal size i ≤ cut start size i ∧ cut start size i ≤ size ∧
    (cut start size i = size ∨ start (cut start size i)) ∧
    ∀ k, nominal size i ≤ k → k < cut start size i → ¬start k := by
  have h := (nominal_bounds size i i (Nat.le_refl _)).2
  have first := seek_first start (nominal size i) (size - nominal size i)
  simpa only [cut, Nat.add_sub_of_le h] using first

theorem monotone (start : Nat → Bool) (size i j : Nat) (ord : i ≤ j) :
    cut start size i ≤ cut start size j := by
  obtain ⟨_, upper, _, first⟩ := cut_first start size i
  obtain ⟨lo, _, hit, _⟩ := cut_first start size j
  have := (nominal_bounds size i j ord).1
  rcases hit with final | found
  · omega
  · by_cases ok : cut start size i ≤ cut start size j
    · exact ok
    · exact False.elim (first _ (by omega) (by omega) found)

def contains (start : Nat → Bool) (size i byte : Nat) : Prop :=
  cut start size i ≤ byte ∧ byte < cut start size (i+1)

theorem unique (start : Nat → Bool) (size i j byte : Nat)
    (a : contains start size i byte) (b : contains start size j byte) : i = j := by
  unfold contains at *
  by_cases lt : i < j
  · have := monotone start size (i+1) j lt
    omega
  by_cases gt : j < i
  · have := monotone start size (j+1) i gt
    omega
  omega

theorem coverage (start : Nat → Bool) (zero : start 0) {size byte : Nat} (inside : byte < size) :
    ∃ i, i < 64 ∧ contains start size i byte := by
  have initial : cut start size 0 = 0 := by
    cases size <;> simp [cut, nominal, seek, zero]
  have final : cut start size 64 = size := by simp [cut, nominal, seek]
  suffices ∀ n, byte < cut start size n → ∃ i, i < n ∧ contains start size i byte from
    this 64 (by omega)
  intro n
  induction n with
  | zero => omega
  | succ n ih =>
    intro full
    by_cases early : byte < cut start size n
    · obtain ⟨i, lt, found⟩ := ih early
      exact ⟨i, by omega, found⟩
    · exact ⟨n, by omega, by unfold contains; omega⟩

-- The live prefix of a recycled read buffer consists of pending bytes
-- followed by the newly read input. Values beyond filled may be stale.
def splitBuffer (buffer : List UInt8) (filled parsed : Nat) : List UInt8 × List UInt8 :=
  (buffer.take parsed, (buffer.drop parsed).take (filled - parsed))

theorem reuse_prefix (live stale : List UInt8) {parsed : Nat} (limit : parsed ≤ live.length) :
    splitBuffer (live ++ stale) live.length parsed = (live.take parsed, live.drop parsed) := by
  unfold splitBuffer
  rw [List.take_append_of_le_length limit, List.take_drop, Nat.add_sub_of_le limit,
    List.take_append_of_le_length (Nat.le_refl _), List.take_length]

theorem carry_exact (pending input stale : List UInt8) {parsed : Nat}
    (limit : parsed ≤ pending.length + input.length) :
    let block := pending ++ input ++ stale
    let (complete, carry) := splitBuffer block (pending.length + input.length) parsed
    complete ++ carry = pending ++ input := by
  rw [← List.length_append] at limit ⊢
  dsimp only
  rw [reuse_prefix _ _ limit]
  exact List.take_append_drop _ _

-- Ignore increments returning 64 or larger, which terminate that
-- reader without issuing work. The first increment returns zero.
structure Claims where
  issued : Nat := 0
  owner : Nat → Option Nat := fun _ => none

def grant (s : Claims) (worker : Nat) : Claims :=
  { issued := s.issued + 1
    owner := fun i => if i = s.issued then some worker else s.owner i }

abbrev claims : Lts (Nat × Nat) Claims := fun s pair t =>
  pair.1 = s.issued ∧ pair.2 < 8 ∧ s.issued < 64 ∧ t = grant s pair.2

def Valid (s : Claims) : Prop :=
  s.issued ≤ 64 ∧
    (∀ i, i < s.issued → ∃ w, w < 8 ∧ s.owner i = some w) ∧
    (∀ i, s.issued ≤ i → s.owner i = none)

theorem claimed_prefix : claims.Always {} Valid := by
  intro t h
  induction h with
  | start => simp [Valid]
  | @step s t pair _ edge ih =>
    rcases edge with ⟨_, worker, room, rfl⟩
    refine ⟨room, ?_, ?_⟩
    · intro i earlier
      by_cases next : i = s.issued
      · exact ⟨pair.2, worker, by simp [grant, next]⟩
      obtain ⟨w, lt, hit⟩ := ih.2.1 i (by simp [grant] at earlier; omega)
      exact ⟨w, lt, by simp [grant, next, hit]⟩
    · intro i later
      simp only [grant] at later ⊢
      rw [if_neg (by omega)]
      exact ih.2.2 _ (by omega)

theorem exclusive {s t : Claims} {i w : Nat} (run : claims.Reachable s t)
    (owned : s.owner i = some w) (earlier : i < s.issued) :
    i < t.issued ∧ t.owner i = some w := by
  induction run with
  | start => exact ⟨earlier, owned⟩
  | step _ step ih =>
    rcases step with ⟨_, _, _, rfl⟩
    simp only [grant]
    rw [if_neg (by omega)]
    exact ⟨by omega, ih.2⟩

-- The joined count table is one-hot by column. Keep the order used by
-- the application: workers in the outer loop, then chunk IDs up to f.
def total (f : Nat → Nat) : Nat → Nat
  | 0 => 0
  | n+1 => total f n + f n

theorem total_add (f g : Nat → Nat) (n : Nat) :
    total (fun i => f i + g i) n = total f n + total g n := by
  induction n with
  | zero => rfl
  | succ n ih => simp only [total, ih]; omega

theorem one_hot (w n value : Nat) :
    total (fun i => if w = i then value else 0) n = if w < n then value else 0 := by
  induction n with
  | zero => simp [total]
  | succ n ih =>
    rw [total, ih]
    repeat' split
    all_goals omega

def cell (s : Claims) (counts : Nat → Nat) (w i : Nat) : Nat :=
  if s.owner i = some w then counts i else 0

theorem joined {s : Claims} (valid : Valid s) (counts : Nat → Nat)
    {n : Nat} (claimed : n ≤ s.issued) :
    total (fun w => total (cell s counts w) n) 8 = total counts n := by
  induction n with
  | zero => rfl
  | succ n ih =>
    obtain ⟨w, lt, hit⟩ := valid.2.1 n claimed
    change total (fun i => total (cell s counts i) n + cell s counts i n) 8 =
      total counts n + counts n
    rw [total_add, ih (by omega)]
    have hot : total (fun i => cell s counts i n) 8 = counts n := by
      simpa [cell, hit, lt] using one_hot w 8 (counts n)
    rw [hot]

-- A true bit marks a malformed line. The local counter stops just
-- before its first malformed record. Later chunks may be unclaimed.
abbrev Chunks := Nat → List Bool

def prior (rows : Chunks) (i : Nat) : Nat := (rows i).findIdx id

def concat (rows : Chunks) : Nat → List Bool
  | 0 => []
  | n+1 => concat rows n ++ rows n

def firstFailure (rows : Chunks) (f : Nat) : Prop :=
  prior rows f < (rows f).length ∧ ∀ i, i < f → prior rows i = (rows i).length

theorem earlier_valid (rows : Chunks) {n : Nat}
    (h : ∀ i, i < n → prior rows i = (rows i).length) :
    (concat rows n).findIdx id = (concat rows n).length ∧
    total (prior rows) n = (concat rows n).length := by
  induction n with
  | zero => exact ⟨rfl, rfl⟩
  | succ n ih =>
    obtain ⟨idx, size⟩ := ih (fun i lt => h i (by omega))
    have last := h n (by omega)
    unfold prior at last
    rw [concat, List.findIdx_append, idx, if_neg (Nat.lt_irrefl _), List.length_append,
      total, size, last]
    simp [prior, last, Nat.add_comm]

theorem serial_failure (rows : Chunks) {f n : Nat}
    (first : firstFailure rows f) (covered : f < n) :
    (concat rows n).findIdx id = total (prior rows) (f+1) ∧
    (concat rows n).findIdx id < (concat rows n).length := by
  induction n with
  | zero => omega
  | succ n ih =>
    rw [concat, List.findIdx_append, List.length_append]
    by_cases isFirst : f = n
    · subst n
      obtain ⟨idx, size⟩ := earlier_valid rows first.2
      have hit := first.1
      unfold prior at hit
      rw [idx, if_neg (Nat.lt_irrefl _), total, size]
      simp only [prior]
      omega
    · obtain ⟨eq, lt⟩ := ih (by omega)
      rw [if_pos lt]
      exact ⟨eq, by omega⟩

def line (s : Claims) (rows : Chunks) (f : Nat) : Nat :=
  1 + total (fun w => total (cell s (prior rows) w) (f+1)) 8

theorem earliest_error {s : Claims} {rows : Chunks} {f : Nat}
    (run : claims.Reachable {} s) (issued : f < s.issued)
    (first : firstFailure rows f) :
    line s rows f = 1 + (concat rows 64).findIdx id ∧
    line s rows f ≤ (concat rows 64).length := by
  have valid := claimed_prefix s run
  obtain ⟨index, bound⟩ := serial_failure rows first (Nat.lt_of_lt_of_le issued valid.1)
  rw [line, joined valid _ issued, ← index]
  omega

-- Each failing worker stops at its first local failure. After joining,
-- every claimed malformed chunk has a report and every report is real.
structure Reports (s : Claims) (rows : Chunks) (failure : Nat → Nat) : Prop where
  sound : ∀ w, w < 8 → failure w < 64 →
    failure w < s.issued ∧ prior rows (failure w) < (rows (failure w)).length
  complete : ∀ i, i < s.issued → prior rows i < (rows i).length →
    ∃ w, w < 8 ∧ failure w = i

def winner (failure : Nat → Nat) : Nat → Nat
  | 0 => 64
  | n+1 => min (winner failure n) (failure n)

theorem minimum (failure : Nat → Nat) (n : Nat) :
    (∀ w, w < n → winner failure n ≤ failure w) ∧
    (winner failure n < 64 → ∃ w, w < n ∧ failure w = winner failure n) := by
  induction n with
  | zero => simp [winner]
  | succ n ih =>
    rw [winner]
    constructor
    · intro w lt
      by_cases hi : w = n
      · subst w; omega
      have := ih.1 w (by omega)
      omega
    · intro hit
      by_cases smaller : failure n ≤ winner failure n
      · exact ⟨n, by omega, by omega⟩
      obtain ⟨w, lt, eq⟩ := ih.2 (by omega)
      exact ⟨w, by omega, by omega⟩

theorem reported_line {s : Claims} {rows : Chunks} {failure : Nat → Nat}
    (run : claims.Reachable {} s) (joinedReports : Reports s rows failure)
    (bad : winner failure 8 < 64) :
    line s rows (winner failure 8) = 1 + (concat rows 64).findIdx id ∧
      line s rows (winner failure 8) ≤ (concat rows 64).length := by
  have min := minimum failure 8
  obtain ⟨w, lt, hit⟩ := min.2 bad
  have found := joinedReports.sound w lt (by omega)
  rw [hit] at found
  refine earliest_error run found.1 ⟨found.2, ?_⟩
  intro i earlier
  have upper : prior rows i ≤ (rows i).length := List.findIdx_le_length
  by_cases invalid : prior rows i < (rows i).length
  · obtain ⟨v, small, eq⟩ := joinedReports.complete i (by omega) invalid
    have := min.1 v small
    omega
  omega

-- Counting just the failing worker omits an earlier successful chunk
-- owned by a different reader, even when the failure is reported first.
theorem local_count_is_insufficient :
    let s := grant (grant {} 0) 1
    let rows : Chunks := fun i => if i = 0 then [false] else [true]
    firstFailure rows 1 ∧ line s rows 1 = 2 ∧
      1 + total (cell s (prior rows) 1) 2 = 1 := by
  dsimp only
  refine ⟨⟨by decide, ?_⟩, by decide, by decide⟩
  intro i lt
  have : i = 0 := by omega
  subst i
  rfl

end CSharpX.LogRanges
