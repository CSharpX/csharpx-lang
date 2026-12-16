# Check a C binding and a numeric record

Use a writable copy of this project with CSharpX 0.21 and the host's
Clang, linker and C headers. From this directory run the following commands.

```sh
csxx emit-header
csxx run --release
csxx abi --struct Packet
csxx run --release -- --layout
```

The header lists C prototypes for the imports in [Program.csxx](Program.csxx).
[probe.c](probe.c) includes `<csxx.h>` and defines those functions. The first
run prints `ABI calls passed` after testing numeric boundaries, floating-point
returns, a zero-argument function and a ten-argument call.

The `abi` command prints a JSON layout after checking C and LLVM measurements
on this machine. The last command prints the size, alignment and field offsets
from an independently declared C record. On the targeted 64-bit hosts, expect

```text
32 8 0 4 8 16 20 24
```

To try a negative case, change the C parameter of `Half` from `float`
to `double` in a scratch copy. Run `csxx build` and inspect Clang's
conflicting declaration error. See the [native ABI guide](../../docs/native-abi.md)
for supported types and the limits of this check.
