# Proving CSharpX contracts

This experimental feature is available in development builds (`0.30+`). Write
contracts as method attributes and implement their predicates as ordinary
static methods. The compiler checks the **annotated methods** on every
allowed input in the supported scalar subset. By default, an unannotated
caller can still pass bad arguments. For an input-free application, see
[checking a closed program and its Linux image](closed-programs.md).

## Try it

Use a development build of `csxx`. Install Z3 with its command-line tool
on `PATH`. For independent replay use [Lean 4.24.0](https://github.com/leanprover/lean4/releases/tag/v4.24.0)
with its bundled tools. The native program needs neither. For a local
Lean installation, expose the Lean executable without replacing the host
Clang with Lean's bundled Clang.

```sh
csxx run examples/VerifiedArithmetic --release
csxx prove examples/VerifiedArithmetic
csxx prove examples/VerifiedArithmetic --lean --deny-overflow --emit arithmetic-proof --timeout-ms 60000
csxx build examples/StoreApi --release --prove --lean --llvm --emit store-proof --timeout-ms 60000
```

Choose a **new directory** on each export. The last command proves
`Receipt.Publish` in [the real writer](../examples/StoreApi/Notes.csxx).
It accepts any signed 64-bit result, including stale data in a reused slot.
A failed or ambiguous commit must yield `-2` and a successful commit must
preserve the exact per-item result. The model of the surrounding protocol
is [checked separately](../formal/CommitBatch.md).

## Write a contract

Save this as `Increment.csxx`. A library check needs no entry point.

```csharp
static class Counter
{
    [Requires(nameof(HasRoom))]
    [Ensures(nameof(Increased))]
    public static int Next(int x) => checked(x + 1);

    static bool HasRoom(int x) => x < 2147483647;
    static bool Increased(int x, int result) => result > x && result - x == 1;
}
```

```sh
csxx prove Increment.csxx --llvm --lean --json
```

Removing `Requires` gives a counterexample at `x=2147483647`. The
command exits unsuccessfully even if an ordinary build passed previously.

* Use a non-generic class and a synchronous, non-generic static method
  with a body, a return value and no by-reference parameters. Use a unique
  unannotated static predicate in the same class. `nameof(P)` and `"P"`
  name the same predicate. The attribute syntax is a CSharpX extension.
* Each `Requires` takes the original parameters. They form an ordered
  conjunction. Later predicates can depend on earlier guards. The verifier
  checks evaluation safety and requires a witness to the conjunction.
* Each `Ensures` takes the original parameters followed by the returned
  value. It must hold at every reachable return. Omitting all postconditions
  leaves safety and termination checks, with no functional promise.
* The checker expands actual helper bodies and requires each annotated
  callee's preconditions at the call site. Recursive calls and external
  functions are rejected. Unsupported code can be rejected even on an
  infeasible branch. There is no assume statement or unchecked proof escape.
* A project may contain other code. Add `--entry` to require coverage of
  an explicit parameterless `static int Main()` with a postcondition and
  no preconditions. This includes the supported helper calls reached from
  that method. Top-level statements, argument arrays and IO are outside this
  mode. An unannotated entry is reported as `"entry": false`.

## Numbers, control flow and loops

The typed intermediate representation supports `bool`, `byte`, `int`,
`uint`, `long` and `ulong`. Operators use the signedness and bit width after
CSharpX promotion. Unchecked arithmetic wraps. The verifier proves both
nonzero divisors and safety of signed minimum divided by minus one,
including the corresponding remainder case. Shift counts use the low five
or six bits. Checked arithmetic and narrowing conversions must be in range.
`--deny-overflow` adds range obligations for unchecked addition, subtraction,
multiplication, negation and integer casts, including in predicates. It
does not change the semantics of shifts or bitwise operations.

Local assignments in statements, branches, short-circuit operators, ternary
expressions and early returns are supported. Expressions cannot mutate
the caller. A root may contain **one** `while` or conditional `for` loop.
Supply both `[Invariant(nameof(InRange))]` returning `bool` and
`[Decreases(nameof(Remaining))]` returning a 32- or 64-bit integer.
They take parameters followed by all initialized local slots at the loop
head, in binding order, including any initialized by the `for` initializer.
Use simple local declarations. The slots can include earlier block locals.
See [Count](../examples/VerifiedArithmetic/Program.csxx).

The verifier checks entry, then replaces initialized non-parameter locals
with arbitrary values. It assumes only the invariant and entry context,
checks guard and body safety, invariant preservation, a nonnegative
measure for active signed steps and a strict decrease in the finite order.
The post-loop path uses the invariant and negated guard. This is induction
with no fixed unroll count. A counterexample at `head[i]` can identify a
weak invariant even when that state is unreachable. Changing parameters
in the loop, nested loops, loops in callees, breaks, continues and returns
inside the loop are unsupported. Expansion stops after 32 frames or 8,192
visits per root. Heap operations, floating point, exceptions, tasks, native
calls, pointers and IO are outside this proof language.

## Value structs, struct `[Invariant]`, `Span<T>` bounds, and `--bare-metal` proofs (`0.37+`)

Starting in `0.37`, `csxx prove` and `csxx build --prove` extend Z3 bit-vector verification beyond scalar parameters to stack value types, borrowed spans, and bare-metal kernel code:

- **Flattened value `struct`s & struct-level `[Invariant]`**: Verified methods and predicates can accept, construct, mutate, and return non-recursive value `struct`s (including `Option<T>` and `Result<T, TError>`) composed of supported scalar and nested `struct` fields. Annotating a `struct` declaration with `[Invariant(nameof(IsValid))]` (pointing to a static `bool IsValid(MyStruct s)` predicate) automatically adds entry assumptions on `MyStruct` parameters and proves invariant preservation on every `MyStruct` return path.
- **Ackermannized `Span<T>` and `ReadOnlySpan<T>` verification**: Verified methods can accept `Span<T>` and `ReadOnlySpan<T>` parameters over scalar and value `struct` elements, query `.Length` / `.IsEmpty`, slice via `.Slice(start)` / `.Slice(start, length)`, and read or write `span[index]`. Z3 proves `0 <= index < Length` and `Slice` bounds safety across all valid inputs while tracking element updates accurately across overlapping slices of the same root buffer.
- **Freestanding & bare-metal `Kernel` proofs**: Pass `--no-gc` or `--bare-metal` (`<RuntimeProfile>Kernel</RuntimeProfile>`) to `csxx prove` or `csxx build --prove` to verify zero-`libc` hardware routines before emitting bare-metal object code.

## What a passing check means

| Invocation | Checked claim |
| --- | --- |
| `check`, ordinary `build`, `run` | Attribute binding and normal language checks. No solver and no runtime contract instrumentation. |
| `prove`, `build --prove` | Z3 checks the generated finite bit-vector obligations for every annotated method. No contracts means an error. |
| Add `--lean` | Lean checks each universal theorem and each concrete feasibility witness, with a transitive axiom report. |
| Add `--llvm` | Check defined execution, return coverage and output agreement between typed code and unoptimized, non-debug LLVM for acyclic scalar roots. |
| Add `--entry` | Require a covered parameterless entry point under no assumptions. |
| Add `--whole` | Require a feasible path to every declared method, check LLVM and Lean, and compare the exact entry result with independent Lean execution of typed code. |
| Add `--elf` | Include `--whole` and check the exact Linux x86-64 exit-only executable under a restricted machine model. |

For a gated build, supply `--prove` alongside the optional proof flags.
With `--llvm`, use `--release`. The compiler disables caches, lowers a
single source snapshot and passes that same LLVM module to the build if
the checks succeed. A failure blocks linking. Any older executable remains
on disk, so always check the command's exit status. A proof report alone
does not certify a subsequent successful link.

The [LLVM checker](../src/proof/translation.rs) reads the compiler's own
output and handles integer/Boolean instructions, checked overflow
intrinsics, local slots, two-way branches, joins, casts and guarded failure
paths. It expands direct internal scalar calls with fresh local slots
and the actual argument terms. Safety of a callee is required on the
paths where the caller invokes it. Each root is limited to 32 frames,
512 invocations, 256 arguments per call and 16,384 expanded lines.
The checker rejects loops, recursion, indirect or external calls, escaping
addresses, unsupported instructions and flags, or excessive control flow.
The LLVM comparison does not prove
optimization passes, object generation, linking, runtime startup or machine
code. `--llvm` is intentionally unavailable on the loop example.

## Inspect the evidence

`--json` on `prove` produces a schema-1 report or a failure with
`verified: false` and an error. `build --json` keeps its usual executable
report. Pass `--emit DIR` and open the generated `DIR/report.json`. It
lists indexed source basenames and SHA-256 digests, method
locations, input symbol mappings, expected solver answers and digests for
the generated files. In a fresh export, replay with these commands.

```sh
z3 -smt2 arithmetic-proof/0000.smt2
lean -DwarningAsError=true arithmetic-proof/Proof.lean
```

Every feasibility query needs `sat`. Every search for a violation needs
`unsat`. A Lean file can be exported without invoking Lean, so check the
`lean` flag. With `--llvm`, `functions.ll` contains function text for
`prove` or the complete input module for a gated build. Exported files are
evidence for inspection. The compiler never accepts them as proof inputs.
Keep private project evidence private. Digests bind bytes, without
authenticating who produced them.

| Error | Meaning |
| --- | --- |
| CSXX1005 / CSXX2031 | Invalid attribute, placement or predicate |
| CSXX4001 | Empty, unsupported or excessive proof input |
| CSXX4002 | No inputs satisfy the preconditions |
| CSXX4003 | A counterexample violates a required condition |
| CSXX4004 | Missing tool, timeout, unknown result, malformed response or failed replay |
| CSXX4005 | Closed image construction, independent evaluation or final image check failed |

`--timeout-ms` defaults to 15,000. The deadline applies separately to each
Z3 query including model extraction, and to each Lean replay.
A timeout never discharges a goal.

## Trust boundary and Rattle reuse

The design follows [Rattle's separation of contracts and program logic](https://github.com/anthropics/rattle/blob/main/rattle/README.md).
The [proof suite](../formal/README.md) imports four pinned Rattle Lean modules
and adapts the [word machine](../formal/RattleWords.md) and
[scalar flags](../formal/RattleScalar.md) as well as the
[ELF layout](../formal/Elf.lean). See the [source inventory](../formal/third_party/rattle/README.md).
Rattle's AnTT proofs over its MIR and backend do not establish correctness
of CSharpX's C# parser, lowering, LLVM pipeline or runtime.

Review the specification, including missing or weak postconditions. The
compiler, symbolic interpreter and extraction of verification conditions
remain trusted. Z3 and Lean share one expression graph. Lean replay checks
a second rendering of those conditions and does not prove extraction
correct. The generated proofs use `decide` or `bv_decide`. Their axiom
allowlist includes `propext`, `Classical.choice`, `Quot.sound` and, for
native reduction, `Lean.ofReduceBool` and `Lean.trustCompiler`. The
separate reusable model theorems and `Whole.lean` accept only the first three.

Prove universal arithmetic properties instead of repeatedly sampling the
same inputs. Keep native differential tests to catch translation mistakes.
Use real concurrent, recovery and endurance tests for scheduling, WAL
durability, physical memory consumption and tail latency. None of those
operational properties follows from a formula about the model.
