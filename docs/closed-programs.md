# Checking a closed program and its Linux image

The 0.30 development compiler has two stricter [proof modes](proofs.md).
A closed program here means a parameterless scalar entry, direct calls and
no external inputs or effects other than the process result. The strongest
mode checks the **exact bytes of one Linux x86-64 executable**. These
commands reject unsupported programs. They never fall back to a partial
proof.

## Try the dispatcher

Use a development SDK or build the compiler from source. Put Z3 and the
[official Lean 4.24.0](https://github.com/leanprover/lean4/releases/tag/v4.24.0)
at commit `797c613eb9b6d4ec95db23e3e00af9ac6657f24b` on PATH. Keep Lean's
bundled tools with the installation and use the system Clang with the
x86-64 Linux target. Normal SDK programs need neither solver nor Lean.

From the SDK or repository root, use a fresh evidence directory for each
command.

```sh
csxx prove examples/VerifiedDispatch --whole --deny-overflow --timeout-ms 60000 --json
csxx build examples/VerifiedDispatch --release --prove --whole --deny-overflow --timeout-ms 60000 --print-path
csxx build examples/VerifiedDispatch --release --prove --elf --deny-overflow --timeout-ms 60000 --emit dispatch-proof --print-path
lean -DwarningAsError=true dispatch-proof/Proof.lean
lean -DwarningAsError=true dispatch-proof/Whole.lean
```

The first build produces the ordinary host executable. The second installs
a separate ELF in `bin/Release/linux-x64`. It can be cross-compiled on a host
with a suitable Clang. On **Linux x86-64** check the installed file and run it.

```sh
exe=examples/VerifiedDispatch/bin/Release/linux-x64/VerifiedDispatch
cmp "$exe" dispatch-proof/program.elf
status=0
"$exe" || status=$?
test "$status" -eq 42
```

[VerifiedDispatch](../examples/VerifiedDispatch/README.md) assigns a job
of size 4 to two queues with loads 13 and 9 and capacity 16 each. Only
queue 2 fits. The program returns 40 + 2 without printing. Its contract on
`Select` also covers other inputs, including a tie. Changing the tie rule
can break the proof without changing the result of this particular run.

## How the checks fit together

1. `--whole` enables `--entry`, `--llvm` and `--lean`. Each declaration
   must map uniquely to a typed method by qualified name and source
   position. Every method, including each predicate, must have at least
   one **feasible path** from some contract root under its preconditions.
   Z3 supplies witnesses and Lean checks them. A helper reachable only on
   an impossible branch fails. An independently annotated method can be
   a root even if this particular `Main` never calls it.
2. Each annotated root is checked universally over its admitted inputs.
   Unannotated helpers are expanded with their actual arguments under
   caller path conditions. This does not quantify over arbitrary direct
   calls to such a helper. The LLVM comparison follows the executable
   calls of each root. A predicate used solely for specification has no
   independent LLVM equivalence claim. A solver proposal for the 32-bit
   entry result becomes an additional exact equality obligation.
3. The compiler separately serializes typed bodies, method indices and
   preconditions and postconditions into [a Lean interpreter](../formal/Program.lean).
   It executes the concrete entry, checks each invoked method's contracts,
   tests arithmetic safety, and requires the same 32 bits, even for a weak
   postcondition. The interpreter reads no symbolic graph, SMT query or
   LLVM text. It rejects missing results and exhausted fuel.
4. `--elf` includes all these checks. The
   [image builder](../src/proof/elf.rs) uses Clang at `-O2` to compile
   the checked LLVM module with a standalone entry. It accepts one
   self-contained executable section with no relocations. A fixed header
   maps the image read-only and executable and requests a non-executable
   stack. No C library, dynamic loader or managed runtime is linked.
5. [The image theorem](../formal/Elf.lean) compares the entire file to
   the expected header and decodes every remaining byte. The model accepts
   immediate writes to EAX and EDI, clearing EDI and a final syscall.
   Execution must set both registers and issue Linux `exit_group` (231).
   For **all incoming register values**, its full 32-bit result must equal
   the interpreter's result. The parent observes the low eight bits. For
   example, replacing 42 with 298 fails even though both yield status 42.
   Different Clang versions can choose unsupported instructions. In that
   case image checking fails and the old executable, if any, remains.

## Supported inputs and evidence

Use ordinary static methods in non-generic classes, an explicit
`static int Main()` with at least one `Ensures` and no `Requires`, and the
acyclic part of the [scalar subset](proofs.md). Local assignments,
branches, short-circuit expressions, direct calls and checked arithmetic
are supported. Loops, recursion, top-level statements, fields, arrays,
records, heap objects, threads, async methods, native sources, FFI and IO
are outside this mode. The independent evaluator has 32 call frames and
512 levels of expression depth. Resource limits can reject a valid input.

Inspect `report.json` for indexed source hashes, contract roots, the
`coverage` table, the `entry_result_bits` value and evidence hashes.
`Proof.lean` replays the symbolic goals, including feasible-path witnesses.
`Whole.lean` includes the concrete program and, with `--elf`, the literal
bytes of `program.elf`. Its theorems use kernel reduction with only
`propext`, `Classical.choice` and `Quot.sound` permitted. The separate
symbolic bit-vector proofs may also rely on Lean's native reduction.
Preserve `RATTLE-LICENSE` and `RATTLE-NOTICE` with the evidence. Inspect
the sources and regenerate evidence with a trusted build before relying
on it. A digest alone cannot authenticate a program or a theorem.

## Trust boundary

The CSharpX parser, binder, choice of declarations and contracts, conversion
to typed code, serialization and theorem construction remain trusted.
Review the contracts themselves. A passing result cannot detect a missing
requirement. The independent execution covers the closed entry only. It
does not prove every symbolic translation rule for all programs. The host
build relies on the optimizer, linker and startup code. The image theorem
checks one optimized output under a restricted decoder and assumes the
loader, processor and syscall semantics. It makes no guarantee about
arbitrary LLVM compilation, the Linux kernel or other executable formats.

We reuse [Rattle's word operations](../formal/third_party/rattle/README.md)
and adapt the ELF construction from its
[x86 compiler example](https://github.com/anthropics/rattle/blob/3237c1496bb7566637d2bacf51c67d8c984d4e56/x86-model/x86-demo/X86Demo/Compiler.lean).
CSharpX has its own typed interpreter and restricted image theorem. The
upstream compiler correctness theorem and the full Linux execution model
do not automatically apply to this LLVM pipeline.

[Task cancellation](../formal/TaskState.md),
[heap adoption](../formal/TaskHeap.md) and
[commit ordering](../formal/CommitBatch.md) have separate models and
native comparisons. Keep the real service, concurrent GC, recovery,
endurance and latency tests. The closed-program checker excludes those
workloads.
