# VerifiedDispatch

A dispatcher assigns one job to the less loaded of two queues with equal
capacity. Queue 1 wins ties. If neither can take the entire job, the dispatcher
returns 0.

The example has loads 13 and 9, a job of size 4, and capacity 16 per queue.
Only queue 2 has enough space. `Main` adds 40 to the selected queue number,
so the program exits with **status 42** and prints nothing. Rejection would
produce status 0.

## Build and run

Start in this directory with a CSharpX SDK that supports `csxx prove`.
The 0.29.1 preview predates these commands. Use `csxx doctor` to check the
native toolchain. For the proof, put Z3 and Lean 4.24.0 with its bundled
CaDiCaL on `PATH`. An installed SDK needs no Cargo.

```sh
csxx build --release --prove --entry --llvm --lean --deny-overflow --timeout-ms 60000
```

In a POSIX shell, capture the nonzero result explicitly so a successful
demonstration also succeeds in CI.

```sh
code=0
./bin/Release/VerifiedDispatch || code=$?
printf 'Exit status %s\n' "$code"
test "$code" -eq 42
```

In PowerShell, run `.\bin\Release\VerifiedDispatch.exe` and inspect
`$LASTEXITCODE`.

## What the contracts cover

`Main` takes no arguments and has no precondition. Its postcondition requires
the exact result 42. The contract on `Dispatcher.Select` covers **every**
signed 32-bit input where both loads lie between zero and capacity and the
job size is positive. Jobs larger than the capacity are valid requests and
must be rejected.

`Fits` subtracts the existing load from the capacity using checked arithmetic.
The postcondition independently adds the job size to the smaller load using
a 64-bit integer. This lets it check the policy even when the mathematical
sum exceeds the signed 32-bit range.

To try a regression, change `first <= second` to `first < second` only in
the body of `Select` in a copy of the example. The fixed input still picks
queue 2. Running `csxx prove` finds a counterexample where the queues tie and
both can take the job. For example, two empty queues of capacity 1 should
route one unit to queue 1. The changed code selects queue 2.

## Closed program and Linux image

```sh
csxx prove --whole --deny-overflow --timeout-ms 60000
csxx build --release --prove --elf --deny-overflow --timeout-ms 60000 --print-path
```

`--whole` requires coverage of every declared method, checks the scalar entry,
and replays its typed program in Lean. It includes the check of unoptimized
LLVM functions and calls. These checks start from the compiler's typed
representation and assume the frontend translated the source correctly.
Lean's symbolic replay can rely on `Lean.ofReduceBool` and
`Lean.trustCompiler`. The ordinary host build still relies on native
optimization, linking and startup code.

`--elf` includes those program checks and requires a Clang build with the
Linux x86-64 target. It writes a separate image under
`bin/Release/linux-x64`. Lean checks the complete file against a restricted
model of the ELF layout and the instruction sequence that exits with the
computed status. Run that image only on Linux x86-64. The model assumes the
loader, processor and Linux exit behavior. It does not verify those systems
or provide a general proof of Clang.
