# Integer flags and checked arithmetic

[`RattleScalar.lean`](RattleScalar.lean) proves that the carry and overflow
flags computed by Rattle’s x86 formulas agree with the arithmetic tests used
in CSharpX. The operands have any positive width. The proofs allow any wider
intermediate, including 32 to 64 bits and 64 to 128 bits.

* `add_carry` and `sub_borrow` establish the unsigned range tests.
  Subtraction sets carry exactly when the first operand is smaller.
* `add_overflow` and `sub_overflow` establish the signed range tests.
* `add_widened` and `sub_widened` relate both flags to computing at a wider
  width, truncating, then extending the result again. The corresponding flag
  is set exactly when this round trip changes the widened value. This is the
  check in [symbolic arithmetic](../src/proof/numeric.rs) and the
  [LLVM validator](../src/proof/translation.rs).
* `comparisons` proves the equality, ordering and sign tests after subtraction.
  Signed less-than compares the sign and overflow flags. Testing the wrapped
  result’s sign alone would give a wrong answer when subtraction overflows.

These are proofs of the formulas. The Rust implementation, the LLVM optimizer,
machine instruction selection and physical processors remain outside the proof.
The statements exclude incoming carry or borrow. They do not cover multiplication,
parity or auxiliary carry. Run the standalone check from the repository root
with Lean 4.24.0 and its standard library.

```sh
lean -DwarningAsError=true formal/RattleScalar.lean
```

## Native replay

`CSharpX.RattleScalar.observe x y` takes two `UInt32` bit patterns. Its
space-separated decimal fields are the wrapped sum and difference as unsigned
words, then eight 0/1 observations in order.

| Fields | Meaning |
| --- | --- |
| 3, 4 | Addition carry, signed addition overflow |
| 5, 6 | Subtraction borrow, signed subtraction overflow |
| 7, 8 | Equality, unsigned less-than-or-equal |
| 9, 10 | Signed less-than, signed less-than-or-equal |

For `2147483647` and `1`, the sum overflows signed 32-bit arithmetic while
remaining a valid unsigned word. The expected line is
`2147483648 2147483646 0 1 0 0 0 0 0 0`. Native replay checks individual
observations against compiled code.

## Provenance

The Apache-2.0 adaptation uses Anthropic’s Rattle revision
`3237c1496bb7566637d2bacf51c67d8c984d4e56`. The extension, overflow, flag and
condition formulas come from [Arith/Scalar.lean](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/Arith/Scalar.lean#L88-L167).
The port keeps [Flags](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/State/Control.lean#L15-L16),
[Cond](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/Syntax/Operand.lean#L113-L115)
and [Sign](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/Syntax/General.lean#L13)
in a local namespace. Lean’s `BitVec` operations replace the upstream
[Bits wrappers](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86/Base/Bits.lean#L10-L51).
The theorems and replay oracle are CSharpX additions.
See the [license](third_party/rattle/LICENSE) and [notice](third_party/rattle/NOTICE).
