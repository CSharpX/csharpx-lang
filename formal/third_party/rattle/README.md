# Rattle material in the proof suite

The upstream [Rattle tree](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56)
is pinned at commit `3237c1496bb7566637d2bacf51c67d8c984d4e56`.
Anthropic PBC publishes it under [Apache-2.0](LICENSE). See its original
[NOTICE](NOTICE). This directory is for proof checking only. The SDK
does not ship these files or link Rattle into the compiler or runtime.

Two Lean modules are byte-for-byte copies from
[the x86 model](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86/lean/X86).

| File | How CSharpX uses it |
| --- | --- |
| [Base/Lts.lean](X86/Base/Lts.lean) | Labelled steps, reachability and invariants of the [StoreApi writer](../../CommitBatch.lean) |
| [Proofs/Reachable.lean](X86/Proofs/Reachable.lean) | Extending traces, deriving reachability and extracting a history from a reached state |

[The checker](../../../tools/check_formal.py) verifies SHA-256 digests for
both files, LICENSE and NOTICE before compiling in a fresh directory.
It enables Lean 4.24's experimental module syntax for these two files.
No other upstream module, third-party source tree, build script or generated
object is required.

Two modified ports retain the upstream license and identify their changes.

* [RattleWords](../../RattleWords.md) isolates the word machine and FIFO
  lemmas, then uses them in the task publication proof.
* [RattleScalar](../../RattleScalar.md) isolates integer flags and conditions,
  then relates them to widened arithmetic and comparisons.

The parent repository's MIT license applies to the original CSharpX work.
The Rattle source and modified ports retain their Apache-2.0 terms. Do not
infer the guarantees of Rattle's AnTT checker or its verified backend from
the use of these particular modules.
