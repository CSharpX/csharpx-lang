# Native C imports and layout checks in CSharpX 0.21

[AbiProbe](../examples/AbiProbe/README.md) demonstrates two separate checks.
The application calls linked C functions and checks their results. The
`abi` command compares the memory layout of one numeric value type in C
and LLVM on the host.

## Declare and check scalar imports

Use `System.Runtime.InteropServices` and `[DllImport("__Internal")]` for
functions linked into the executable. Use an ASCII C identifier as the
method name. C11 keywords, `main` and the `csxx_` prefix are reserved.
For example, a CSharpX source file can contain the following program.

```csharp
using System;
using System.Runtime.InteropServices;

Console.WriteLine(Native.Scale(1.5, 4));

static class Native
{
    [DllImport("__Internal")]
    public static extern double Scale(double value, int factor);
}
```

Add the implementation to the application project.

```xml
<Project Sdk="CSharpX.Sdk">
  <ItemGroup>
    <NativeCompile Include="scale.c" />
  </ItemGroup>
</Project>
```

In `scale.c`, include the generated header before defining the function.

```c
#include <csxx.h>

double Scale(double value, int32_t factor) {
    return value * factor;
}
```

Run `csxx emit-header` to print the header without starting Clang. Its
prototypes come from the resolved import declarations. Parameter names
are omitted, parameter order is preserved, and a zero-argument function
uses `(void)`. In this example the prototype is `double Scale(double, int32_t);`.

When building a project with `NativeCompile`, the driver writes `csxx.h`
into a private temporary include directory for that invocation. Use angle
brackets to avoid a same-named file next to the C source. After a successful
link, inspect `obj/Debug/<project>.h` or `obj/Release/<project>.h` alongside
the saved LLVM IR. The test executable uses `<project>.tests.h`.

| CSharpX type | C type | Use |
| --- | --- | --- |
| `int`, `uint` | `int32_t`, `uint32_t` | Arguments, results and layout checks |
| `long`, `ulong` | `int64_t`, `uint64_t` | Arguments, results and layout checks |
| `float`, `double` | `float`, `double` | Arguments, results and layout checks |
| `void` | `void` | Results only |
| `byte` | `uint8_t` | Layout checks only |

C `long` is not a portable spelling of CSharpX `long`. Include the
generated header in every C file that defines an imported function.
Clang can then reject conflicting return or parameter types during the
native build. `csxx check` validates CSharpX sources without running
Clang. It cannot validate a C definition in another translation unit,
a third-party binary or a file that omitted the header. Use only trusted
native sources for a real build.

## Compare host layouts

Run from the SDK or repository root.

```sh
csxx abi examples/AbiProbe --struct Packet
csxx run examples/AbiProbe --release -- --layout
csxx run examples/AbiProbe --release
```

For a type in a namespace, use a qualified name such as `--struct Wire.Packet`.
The input can be a project directory, a manifest or a single `.csxx` file.
The type must be a nonempty, non-generic `struct` with numeric scalar
fields. Classes, nested records, enums, references, `bool` and spans
are outside this check. Invalid types and layout disagreements report
`CSXX2011`.

The command builds an isolated executable with the selected Clang and
runs it locally. It uses a synthetic record name and numbered fields.
Only validated primitive type tags and the field order participate.
The application entry point and the project's C files do not enter the
probe. It needs a working host compiler, linker and C headers. On Windows
x64, installing with `-WithLLVM` provides a private LLVM-MinGW toolchain
for both the layout command and the native build. A `CSXX_CLANG` override
takes precedence. CI also tests the private setup with system developer
tools removed from `PATH`.

- C measures `sizeof`, `_Alignof` and `offsetof` for each field.
- LLVM computes the stride and field offsets using `getelementptr` on
  the same record representation the backend emits for the application.
  The offset of `T` in `{ i8, T }` gives its ABI alignment. None of
  the generated pointer expressions reads or writes memory.
- The driver compares each measurement before it prints JSON.
  `size`, `alignment` and each field's `offset` are in bytes.
  Field entries include the CSharpX `name` and `type`.

For the sample `Packet` on the targeted 64-bit hosts, the expected size is
32 bytes and the alignment is 8. The offsets are 0, 4, 8, 16, 20 and 24.
The second command reports those values independently from the hand-written
`struct Packet` in [probe.c](../examples/AbiProbe/probe.c). The last command
exercises native calls across signed and unsigned limits, floating-point
results and mixed argument lists.

## Scope and verification

A matching layout checks a default, sequential record with target padding.
It cannot establish how a platform passes or returns that record in
registers, or verify a separately declared C struct with custom packing.
This preview keeps struct arguments and results, `ref`, `out`, raw pointer
parameters, `nint`, `nuint`, string marshaling, callbacks, dynamic libraries
and native access to [byte views](byte-views.md) outside the import ABI.
Rebuild the C sources and the application together for each host.

Run `cargo test --locked --test native_abi` in a source checkout. CI runs
the same suite on Linux x64, Windows x64, macOS x64 and macOS arm64. Each
job must compile, link and run the probe and the application, compare
the independent measurements, and reject mismatched prototypes. A
cross-compiled executable alone supplies no execution evidence.
