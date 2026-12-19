import Std

/- Byte-array or stack views. Owner and data are opaque identities, not addresses
   on which this model can perform pointer arithmetic. -/
namespace CSharpX.ByteView

structure View where
  owner : Nat
  data : Nat
  start : Int32
  count : Int32

def Valid (v : View) (backing : Int32) : Prop :=
  0 ≤ v.start.toInt ∧ 0 ≤ v.count.toInt ∧ v.start.toInt + v.count.toInt ≤ backing.toInt

-- ByteViewOps.Range checks the start before subtracting it from Count.
def fits (v : View) (s n : Int32) : Bool :=
  0 ≤ s && s ≤ v.count && 0 ≤ n && n ≤ v.count - s

def slice (v : View) (s n : Int32) : View :=
  { v with start := v.start + s, count := n }

-- Both directions matter: slicing at Count with length zero must be legal.
theorem fits_iff (v : View) (s n : Int32) :
    fits v s n ↔ 0 ≤ s.toInt ∧ 0 ≤ n.toInt ∧ s.toInt + n.toInt ≤ v.count.toInt := by
  simp only [fits, Bool.and_eq_true, decide_eq_true_eq, Int32.le_iff_toInt_le, Int32.toInt_zero]
  by_cases h : 0 ≤ s.toInt ∧ s.toInt ≤ v.count.toInt
  · have top := Int32.toInt_lt v.count
    rw [Int32.toInt_sub, Int.bmod_eq_of_le] <;> omega
  · omega

theorem slice_safe {v : View} {backing s n : Int32}
    (hv : Valid v backing) (ok : fits v s n) :
    Valid (slice v s n) backing ∧
    (slice v s n).start.toInt = v.start.toInt + s.toInt ∧
    (slice v s n).owner = v.owner ∧ (slice v s n).data = v.data := by
  have bound := Int32.toInt_lt backing
  have := (fits_iff v s n).mp ok
  unfold Valid at hv
  simp only [Valid, slice, Int32.toInt_add, and_self, and_true]
  rw [Int.bmod_eq_of_le] <;> omega

-- icmp ult is the complement of the emitted icmp uge fault test.
theorem unsigned_index (i n : Int32) (hn : 0 ≤ n) :
    i.toUInt32 < n.toUInt32 ↔ 0 ≤ i ∧ i < n := by
  simp only [Int32.le_iff_toInt_le, Int32.toInt_zero, Int32.lt_iff_toInt_lt] at *
  change 0 ≤ n.toBitVec.toInt at hn
  change i.toBitVec.toNat < n.toBitVec.toNat ↔
    0 ≤ i.toBitVec.toInt ∧ i.toBitVec.toInt < n.toBitVec.toInt
  simp only [BitVec.toInt_eq_toNat_cond] at *
  have hi := i.toBitVec.isLt
  have h := n.toBitVec.isLt
  split at hn <;> split <;> omega

theorem index_safe {v : View} {backing i : Int32} (hv : Valid v backing)
    (ok : i.toUInt32 < v.count.toUInt32) :
    (v.start + i).toInt = v.start.toInt + i.toInt ∧
    0 ≤ (v.start + i).toInt ∧ (v.start + i).toInt < backing.toInt := by
  have bound := Int32.toInt_lt backing
  have hn : 0 ≤ v.count := Int32.le_iff_toInt_le.mpr hv.2.1
  obtain ⟨lo, hi⟩ := (unsigned_index i v.count hn).mp ok
  rw [Int32.le_iff_toInt_le, Int32.toInt_zero] at lo
  rw [Int32.lt_iff_toInt_lt] at hi
  unfold Valid at hv
  rw [Int32.toInt_add, Int.bmod_eq_of_le] <;> omega

-- The copy fast path compares Counts as unsigned and uses n - 1 - i
-- on the backwards path. Both indices must fit the signed address offset.
theorem copy_fits (src dst : Int32) (hs : 0 ≤ src) (hd : 0 ≤ dst) :
    src.toUInt32 ≤ dst.toUInt32 ↔ src ≤ dst := by
  rw [UInt32.le_iff_toNat_le, Int32.toNat_toUInt32_of_le hs, Int32.toNat_toUInt32_of_le hd,
    Int32.le_iff_toInt_le, Int32.toInt_eq_toNatClampNeg hs, Int32.toInt_eq_toNatClampNeg hd]
  omega

theorem copy_addresses {src dst : View} {a b i : Int32}
    (hs : Valid src a) (hd : Valid dst b)
    (fitsDst : src.count.toUInt32 ≤ dst.count.toUInt32)
    (lo : 0 ≤ i.toInt) (hi : i.toInt < src.count.toInt) :
    (src.count - i - 1).toInt = src.count.toInt - i.toInt - 1 ∧
    ∀ k ∈ [i, src.count - i - 1],
      0 ≤ (src.start + k).toInt ∧ (src.start + k).toInt < a.toInt ∧
      0 ≤ (dst.start + k).toInt ∧ (dst.start + k).toInt < b.toInt := by
  have ns : 0 ≤ src.count := Int32.le_iff_toInt_le.mpr hs.2.1
  have nd : 0 ≤ dst.count := Int32.le_iff_toInt_le.mpr hd.2.1
  have fits := Int32.le_iff_toInt_le.mp ((copy_fits _ _ ns nd).mp fitsDst)
  have top := Int32.toInt_lt src.count
  have exactSub : (src.count - i).toInt = src.count.toInt - i.toInt := by
    rw [Int32.toInt_sub, Int.bmod_eq_of_le] <;> omega
  have exactBack : (src.count - i - 1).toInt = src.count.toInt - i.toInt - 1 := by
    rw [Int32.toInt_sub, exactSub, Int32.toInt_one, Int.bmod_eq_of_le] <;> omega
  refine ⟨exactBack, ?_⟩
  intro k hk
  simp only [List.mem_cons, List.not_mem_nil, or_false] at hk
  have bound : 0 ≤ k.toInt ∧ k.toInt < src.count.toInt := by
    rcases hk with h | h <;> subst k <;> omega
  have nonneg : 0 ≤ k := Int32.le_iff_toInt_le.mpr bound.1
  have fromSrc := (index_safe hs ((unsigned_index k _ ns).mpr
    ⟨nonneg, Int32.lt_iff_toInt_lt.mpr bound.2⟩)).2
  have toDst := (index_safe hd ((unsigned_index k _ nd).mpr
    ⟨nonneg, Int32.lt_iff_toInt_lt.mpr (by omega)⟩)).2
  exact ⟨fromSrc.1, fromSrc.2, toDst⟩

/- One stable backing store. Each recursive step reads the current bytes
   before updating one slot, as in csxx_span_move with no interfering writes. -/
abbrev Bytes := Nat → UInt8

def write (mem : Bytes) (k : Nat) (b : UInt8) : Bytes :=
  fun i => if i = k then b else mem i

def forward (src dst : Nat) (mem : Bytes) : Nat → Bytes
  | 0 => mem
  | n + 1 =>
    let prev := forward src dst mem n
    write prev (dst + n) (prev (src + n))

def backward (src dst : Nat) : Nat → Bytes → Bytes
  | 0, mem => mem
  | n + 1, mem => backward src dst n (write mem (dst + n) (mem (src + n)))

-- Reference semantics read only the original source and preserve the frame.
def snapshot (src dst n : Nat) (mem : Bytes) : Bytes :=
  fun i => if dst ≤ i ∧ i < dst + n then mem (src + (i - dst)) else mem i

theorem forward_exact (src dst n : Nat) (mem : Bytes) (dir : dst ≤ src) :
    forward src dst mem n = snapshot src dst n mem := by
  induction n with
  | zero =>
    funext i
    simp [forward, snapshot]
    omega
  | succ n ih =>
    funext i
    rw [forward, ih]
    by_cases h : i = dst + n
    · subst i
      simp [write, snapshot, show ¬src + n < dst + n by omega]
    · simp only [write, if_neg h, snapshot]
      split <;> split <;> first | rfl | omega

theorem backward_exact (src dst n : Nat) (mem : Bytes) (dir : src < dst) :
    backward src dst n mem = snapshot src dst n mem := by
  induction n generalizing mem with
  | zero =>
    funext i
    simp [backward, snapshot]
    omega
  | succ n ih =>
    funext i
    rw [backward, ih]
    by_cases h : i = dst + n
    · subst i
      simp [write, snapshot]
    · simp only [snapshot, write, if_neg h]
      split
      · rename_i inside
        rw [if_neg (show src + (i - dst) ≠ dst + n by omega), if_pos (by omega)]
      · rw [if_neg (by omega)]

def move (src dst n : Nat) (mem : Bytes) : Bytes :=
  if src = dst then mem
  else if dst > src then backward src dst n mem else forward src dst mem n

theorem move_exact (src dst n : Nat) (mem : Bytes) :
    move src dst n mem = snapshot src dst n mem := by
  unfold move
  split
  · rename_i h
    subst dst
    funext i
    unfold snapshot
    split
    · rw [show src + (i - src) = i by omega]
    · rfl
  · split
    · exact backward_exact _ _ _ _ (by omega)
    · exact forward_exact _ _ _ _ (by omega)

-- Two valid views over the same payload. The compiler compares the
-- encoded counts before calculating either address or moving any bytes.
def copyViews (src dst : View) (mem : Bytes) : Bool × Bytes :=
  if src.count.toUInt32 ≤ dst.count.toUInt32 then
    (true, move src.start.toInt.toNat dst.start.toInt.toNat src.count.toInt.toNat mem)
  else (false, mem)

theorem view_copy_spec {src dst : View} {backing : Int32} (mem : Bytes)
    (hs : Valid src backing) (hd : Valid dst backing) :
    let out := copyViews src dst mem
    (out.1 ↔ src.count.toInt ≤ dst.count.toInt) ∧
    (∀ k : Nat, out.1 → k < src.count.toInt.toNat →
      src.start.toInt.toNat + k < backing.toInt.toNat ∧
      dst.start.toInt.toNat + k < backing.toInt.toNat ∧
      out.2 (dst.start.toInt.toNat + k) = mem (src.start.toInt.toNat + k)) ∧
    (∀ i, (¬out.1 ∨ i < dst.start.toInt.toNat ∨
      dst.start.toInt.toNat + src.count.toInt.toNat ≤ i) → out.2 i = mem i) := by
  have ns : 0 ≤ src.count := Int32.le_iff_toInt_le.mpr hs.2.1
  have nd : 0 ≤ dst.count := Int32.le_iff_toInt_le.mpr hd.2.1
  unfold Valid at hs hd
  simp only [copyViews, copy_fits _ _ ns nd, Int32.le_iff_toInt_le]
  split
  · rename_i fits
    refine ⟨by simp [fits], ?_, ?_⟩
    · intro k _ h
      refine ⟨by omega, by omega, ?_⟩
      simp only [move_exact, snapshot]
      rw [if_pos (by omega), Nat.add_sub_cancel_left]
    · intro i h
      simp only [move_exact, snapshot]
      rw [if_neg (by rcases h with wrong | h; exact (wrong rfl).elim; omega)]
  · rename_i noSpace
    simp [noSpace]

end CSharpX.ByteView
