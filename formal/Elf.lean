-- Copyright 2026 Anthropic PBC
-- SPDX-License-Identifier: Apache-2.0
-- Modified by CSharpX contributors from X86Demo/Compiler.lean in
-- anthropics/rattle at 3237c1496bb7566637d2bacf51c67d8c984d4e56.
-- Keep fields, segment, base and ELF layout. Use a non-executable GNU
-- stack and CSharpX's restricted exit-only decoder instead of a private
-- stack and print routine. This does not import the full Linux theorem.
import Program

namespace CSharpX.Closed.Elf
open X86

abbrev base : Nat := 0x400000
abbrev headerSize : Nat := 64 + 2 * 56

def fields (width : Nat) (values : List Nat) : List Byte :=
  values.flatMap fun v => (Bits.ofNat (8 * width) v).toBytes

def segment (flags address fileSize memSize : Nat) : List Byte :=
  fields 4 [1, flags] ++ fields 8 [0, address, address, fileSize, memSize, 4096]

def header (size : Nat) : List Byte :=
  [0x7f, 69, 76, 70, 2, 1, 1] ++ .replicate 9 0 ++
  fields 2 [2, 62] ++ fields 4 [1] ++
  fields 8 [base + headerSize, 64, 0] ++ fields 4 [0] ++
  fields 2 [64, 56, 2, 0, 0, 0] ++
  segment 0b101 base size size ++
  fields 4 [0x6474e551, 6] ++ fields 8 [0, 0, 0, 0, 0, 16]

def elf (code : List Byte) := header (headerSize + code.length) ++ code

theorem header_length (size) : (header size).length = headerSize := by
  simp [header, headerSize, fields, segment, Bits.toBytes]

inductive Instr where
  | eax (x : Bits 32)
  | edi (x : Bits 32)
  | clear
  | syscall
  deriving DecidableEq

-- The code has no jumps, memory accesses, stack use or implicit fallthrough.
-- Only eax, edi and exit_group are observable in this fragment.
def decode : List Byte → Option (List Instr)
  | [] => some []
  | 0xb8 :: a :: b :: c :: d :: rest => do
    return .eax (Bits.ofBytes 32 [a,b,c,d]) :: (← decode rest)
  | 0xbf :: a :: b :: c :: d :: rest => do
    return .edi (Bits.ofBytes 32 [a,b,c,d]) :: (← decode rest)
  | 0x31 :: 0xff :: rest => do return .clear :: (← decode rest)
  | 0x0f :: 0x05 :: [] => some [.syscall]
  | _ => none

def load (file : List Byte) : Option (List Instr) := do
  guard (file.take headerSize == header file.length)
  decode (file.drop headerSize)

theorem load_elf (code : List Byte) : load (elf code) = decode code := by
  unfold load elf
  rw [List.length_append, header_length, List.take_left' (header_length _),
      List.drop_left' (header_length _)]
  simp [guard]

-- none means the register may not be read. Even a coincidentally correct
-- value in an incoming register cannot certify a missing instruction.
def machine : List Instr → Option (Bits 32) → Option (Bits 32) → Option (Bits 32)
  | .eax x :: tail, _, d => machine tail (some x) d
  | .edi x :: tail, a, _ => machine tail a (some x)
  | .clear :: tail, a, _ => machine tail a (some 0)
  | [.syscall], some a, d => if a == 231 then d else none
  | _, _, _ => none

def Extends (x y : Option (Bits 32)) : Prop := x = none ∨ x = y

theorem independent {ops a d r} (h : machine ops a d = some r)
    {b e} (ha : Extends a b) (hd : Extends d e) : machine ops b e = some r := by
  induction ops generalizing a d b e with
  | nil => simp [machine] at h
  | cons op tail ih =>
    cases op with
    | eax v => exact ih h (.inr rfl) hd
    | edi v => exact ih h ha (.inr rfl)
    | clear => exact ih h ha (.inr rfl)
    | syscall =>
      cases tail with
      | cons => simp [machine] at h
      | nil =>
        cases a with
        | none => simp [machine] at h
        | some a =>
          have hb := ha.resolve_left (by simp)
          subst b
          cases hd with
          | inl hd => simp [machine, hd] at h
          | inr hd => rwa [← hd]

def evaluate (file : List Byte) : Option (Bits 32) := do
  machine (← load file) none none

def Matches (code : List Fn) (entry : Nat) (file : List Byte) : Prop :=
  ∃ r ops, run code entry = some r ∧ load file = some ops ∧
    ∀ a d, machine ops (some a) (some d) = some r

theorem sound {code entry file} (ok : (run code entry).isSome = true)
    (same : evaluate file = run code entry) : Matches code entry file := by
  cases hr : run code entry with
  | none => simp [hr] at ok
  | some r =>
    rw [hr] at same
    unfold evaluate at same
    simp only [Option.bind_eq_bind, Option.bind_eq_some_iff] at same
    obtain ⟨ops, hl, h⟩ := same
    exact ⟨r, ops, hr, hl, fun _ _ => independent h (.inl rfl) (.inl rfl)⟩

-- Linux makes the low eight status bits visible to a waiting parent.
theorem exit_status {code entry file} (ok : Matches code entry file) :
    ∃ f v ops, code[entry]? = some f ∧
      f.post.all (contract (call code 31) [v]) = true ∧
      load file = some ops ∧ ∀ a d,
      (machine ops (some a) (some d)).map (Bits.zext 8) = some (Bits.ofNat 8 v.raw) := by
  obtain ⟨r, ops, h, hl, hm⟩ := ok
  obtain ⟨f, v, hf, _, _, _, hp, rfl⟩ := run_entry h
  refine ⟨f, v, ops, hf, hp, hl, fun a d => ?_⟩
  rw [hm]
  simp [Bits.zext, Bits.ofNat]

end CSharpX.Closed.Elf
