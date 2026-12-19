# VerifiedArithmetic

An allocator receives 11 requests for 8 slots. It caps the request at the
available capacity and counts the accepted slots. Run the native example
from the repository root.

```sh
csxx run examples/VerifiedArithmetic
```

```text
Requested 11, accepted 8, counted 8.
```

## Check the contracts

With Z3 on `PATH`, check both annotated methods or require the proof to
pass before building the executable.

```sh
csxx prove examples/VerifiedArithmetic
csxx build examples/VerifiedArithmetic --prove
```

For a second check of the generated formulas, put Lean 4.24.0 and its
bundled CaDiCaL on `PATH` alongside Z3. Choose a fresh directory for the
proof files.

```sh
csxx prove examples/VerifiedArithmetic --lean --emit proof-output
lean -DwarningAsError=true proof-output/Proof.lean
```

The output includes `report.json` and a numbered SMT-LIB query per
obligation. Run `z3 -smt2 proof-output/0000.smt2` to replay the first
query. A precondition feasibility query needs `sat`, which means there
is at least one allowed input. A search for a contract violation needs
`unsat`, which rules out every counterexample in the modeled domain.

`Clamp` accepts any signed 32-bit request and any nonnegative capacity.
Its helper maps negative requests to zero. The postcondition requires the
exact answer for requests below, within and above the allowed range.

`Count` accepts any nonnegative `int` bound. The loop predicates receive
the parameter `bound` followed by the initialized local `completed`.
The invariant holds at zero and after every iteration. The guard implies
that `completed` is below the bound, so adding one cannot overflow even
when the bound is `int.MaxValue`. Each iteration reduces the nonnegative
distance `bound - completed` by one. At exit the invariant and the false
guard force equality.

To see a failed proof, change the increment to `checked(completed + 2)`
in a copy of the project and run `csxx prove` again. For a bound of one,
the first step already breaks the invariant. Restore the increment before
the next build.

The checks cover the annotated methods under their stated preconditions.
Adding `--deny-overflow` also checks that the subtraction in `Remaining`
cannot wrap on the paths where it is evaluated.
The top-level calls, console output and native code generation are outside
these contracts. Lean prints the axioms used by each theorem. Its
`bv_decide` tactic can rely on `Lean.ofReduceBool` and `Lean.trustCompiler`
when checking a SAT solver's certificate.
