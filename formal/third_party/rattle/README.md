# Rattle source inventory

CSharpX uses [Rattle at commit `3237c1496bb7566637d2bacf51c67d8c984d4e56`](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56).
The original source and the modified ports listed here retain the
[Apache-2.0 license](LICENSE) and [upstream notice](NOTICE).
Copyright 2026 Anthropic PBC. The main repository's MIT license covers
the original CSharpX work.

## Unmodified sources

These files match the pinned [upstream x86 model](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86)
byte for byte. The [formal checker](../../../tools/check_formal.py)
checks SHA-256 digests for all four modules, LICENSE and NOTICE before
compiling them in a temporary directory with Lean 4.24.0.

| File | Use in CSharpX |
| --- | --- |
| [Base/Prelude.lean](X86/Base/Prelude.lean) | Boolean comparison definitions used by the fixed-width word model |
| [Base/Bits.lean](X86/Base/Bits.lean) | Bit-vector and byte operations for the [closed program evaluator](../../Program.lean) and ELF checker |
| [Base/Lts.lean](X86/Base/Lts.lean) | Labelled transitions and reachability for [StoreApi](../../CommitBatch.md), the [task scheduler](../../TaskState.lean) and [task heaps](../../TaskHeap.md) |
| [Proofs/Reachable.lean](X86/Proofs/Reachable.lean) | Finite runs, extension of traces and extraction of histories from reachable states |

## Modified sources

* [Elf.lean](../../Elf.lean) adapts the header and segment layout in
  [X86Demo/Compiler.lean](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86-demo/X86Demo/Compiler.lean).
  It uses a non-executable stack and a restricted decoder for an image
  that exits with a status instead of printing the result.
* [RattleWords](../../RattleWords.md) isolates the word machine and FIFO
  lemmas for task publication.
* [RattleScalar](../../RattleScalar.md) isolates integer flags and
  conditions for comparison with widened arithmetic.

## SDK distribution

The [compiler](../../../src/proof/whole.rs) embeds the source text of
`Prelude.lean`, `Bits.lean` and the modified `Elf.lean`. It removes module
headers and imports when constructing standalone Lean evidence. The ELF
portion is included only for an image proof. Exported closed-program
evidence includes `RATTLE-LICENSE` and `RATTLE-NOTICE`.

Each SDK carries the original `licenses/rattle/LICENSE` and
`licenses/rattle/NOTICE` and lists the embedded sources and modifications
in `THIRD-PARTY-NOTICES.md`. Ordinary host compilation and execution do
not require Lean, Z3 or a Rattle checkout. These selected components
do not establish the guarantees of Rattle's AnTT checker, its complete
x86 backend or the Linux execution theorem.
