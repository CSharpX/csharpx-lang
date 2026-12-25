# Native C imports and ABI layout checks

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

## C FFI 2.0: dynamic libraries, structs by value, pointers, and callbacks

In addition to static `[DllImport("__Internal")]` links, CSharpX supports full C FFI 2.0 interoperability:

- **Pointers and handles**: `IntPtr` (`nint`), `UIntPtr` (`nuint`), `void*`, and typed unmanaged pointers `T*` (with `p->Field`, `p[i]`, and pointer arithmetic inside `unsafe` methods or types).
- **Target-aware struct-by-value & `ref`/`out` ABI**: Sequential unmanaged `struct` values can be passed and returned directly by value or by `ref`/`out`/`T*`, matching platform C calling conventions across AAPCS64 (including Homogeneous Floating-Point Aggregates), System V x86-64, Win64, and 32-bit WebAssembly.
- **Dynamic library resolution & `SetLastError`**: `[DllImport("sqlite3", EntryPoint = "sqlite3_libversion", SetLastError = true, CallingConvention = CallingConvention.Winapi, ExactSpelling = true)]` (and `NativeLibrary.Load`, `TryLoad`, `GetExport`, `Free`) resolves `.dylib`, `.so`, and `.dll` shared libraries lazily via `dlopen`/`dlsym` or `LoadLibraryW`/`GetProcAddress` (or static WebAssembly module imports on `wasm32`), raising catchable `DllNotFoundException` and `EntryPointNotFoundException` on failure. When `SetLastError = true` is set, the LLVM call site captures thread-local `GetLastError()` (Windows) or `errno` (POSIX) immediately after the native `call` instruction before any runtime or GC helper runs, readable via `Marshal.GetLastPInvokeError()` and `Marshal.GetLastWin32Error()`.
- **Platform detection & conditional compilation**: `#if WINDOWS` / `#elif LINUX` / `#elif MACOS` (plus `UNIX`, `POSIX`, `X64`, `ARM64`, `WASM`, `WASI`, `FREESTANDING`, `NO_GC`, and `.csxxproj` `<DefineConstants>`) and `System.OperatingSystem` / `System.Runtime.InteropServices.RuntimeInformation` (`ProcessArchitecture`, `OSArchitecture`, `RuntimeIdentifier`, `IsOSPlatform`) work across `Managed`, `Hybrid`, and `Freestanding (--no-gc)` profiles.
- **Reverse C-to-CSharpX callbacks**: Static methods marked `[UnmanagedCallersOnly]` (with optional `EntryPoint = "symbol"`) can be passed to C as native function pointers via `&ClassName.Method` or `Marshal.GetFunctionPointer<T>(&ClassName.Method)`, automatically bridging GC root frames across re-entrant native calls.
- **`System.Runtime.InteropServices.Marshal`**: Provides `AllocHGlobal`, `FreeHGlobal`, `GetLastPInvokeError`, `GetLastWin32Error`, `SetLastPInvokeError`, `GetLastSystemError`, `SetLastSystemError`, `StringToCoTaskMemUTF8`, `PtrToStringUTF8`, `StringToCoTaskMemUni`, `PtrToStringUni`, `FreeCoTaskMem`, `StringToBSTR`, `PtrToStringBSTR`, `FreeBSTR`, `ReadByte`/`ReadInt16`/`ReadInt32`/`ReadInt64`/`ReadIntPtr`, `Write*`, `Copy`, `SizeOf<T>()`, `StructureToPtr<T>`, and `PtrToStructure<T>`.

## Native AOT Windows COM Interop (`[ComImport]` and `new IComInterface()`)

CSharpX compiles classic Windows COM vtable contracts directly to zero-reflection LLVM indirect vtable calls and lightweight Runtime Callable Wrappers (RCWs) across `Managed`, `Hybrid`, and `Freestanding (--no-gc)` memory profiles:

- **Contracts and `new IComInterface()` CoClass activation**:
  - Decorate COM interfaces with `[ComImport]`, `[Guid("...")]`, optional `[InterfaceType(ComInterfaceType.InterfaceIsIUnknown | InterfaceIsDual | InterfaceIsIInspectable)]` (vtable slot offsets `3`, `7`, and `6` respectively; pure `InterfaceIsIDispatch` late binding is rejected with `CSXX2032`), and optional `[CoClass(typeof(MyCoClass))]`.
  - Decorate the backing CoClass with `[ComImport]` and `[Guid("...")]`. Both **`new IMyComInterface()`** (including target-typed `new()`) and `new MyCoClass()` lower directly to `CoCreateInstance` (initializing STA/MTA via `CoInitializeEx` on Windows, or dispatching through `Marshal.RegisterComFactory(clsid, fnPtr)` for cross-platform and in-process native COM factories).
- **`QueryInterface` casts and `as`**:
  - `(IOtherCom)comObj` calls `IUnknown::QueryInterface` with `IOtherCom`'s static 16-byte IID, throwing `InvalidCastException` on `E_NOINTERFACE` (`0x80004002`) or `COMException` on other failure `HRESULT`s.
  - `comObj as IOtherCom` returns `null` when `comObj == null` or `QueryInterface` fails, and wraps the new interface pointer in a dedicated RCW otherwise.
- **ABI signatures, `[PreserveSig]`, and marshaling**:
  - By default, CSharpX appends a trailing `[out, retval]` pointer when the C# return type is non-`void`, checks the returned `int32_t` `HRESULT`, and raises `COMException(message, hr)` (`ex.HResult` / `ex.ErrorCode`) when `hr < 0`. Add `[PreserveSig]` to pass the raw return value through without `HRESULT` translation.
  - `[MarshalAs(UnmanagedType.LPWStr | BStr | LPStr | LPUTF8Str | Bool | VariantBool | Interface | IUnknown)]` (on parameters and `[return: MarshalAs(...)]`) marshals UTF-16 `CoTaskMem` strings, length-prefixed `BSTR`s, UTF-8 strings, 32-bit `BOOL`s, 16-bit `VARIANT_BOOL` (`-1` / `0`), and `out IChildCom` interface pointers automatically.
- **Deterministic lifetime and `Marshal` COM helpers**:
  - Every `[ComImport]` RCW implicitly implements `IDisposable`, so `using var link = new IShellLinkW();` deterministically releases its owned COM reference at scope exit. Accessing a released RCW deterministically throws `COMException` (`0x80131527`, `COR_E_INVALIDCOMOBJECT`).
- **`Marshal` COM helpers**: `Marshal` also provides `IsComObject`, `ReleaseComObject`, `FinalReleaseComObject`, `GetIUnknownForObject`, `GetObjectForIUnknown<T>`, `AddRef`, `Release`, and `QueryInterface`.

## Explicit hardware layout, `[InlineArray(N)]`, `Volatile`, bare-metal targets, and SIMD intrinsics

In `0.37`, CSharpX adds direct hardware layout control, bare-metal linking, and LLVM vector intrinsics using standard C# 12–14 attributes and namespaces:

- **Explicit layout & unions (`[StructLayout(LayoutKind.Explicit)]`)**: Combine `LayoutKind.Sequential` or `LayoutKind.Explicit` (`Pack = 1|2|4|8|16`, `Size = N`) with `[FieldOffset(bytes)]` to model exact C protocol headers, hardware registers, and zero-overhead overlapped tagged unions directly in LLVM struct types.
- **Inline fixed-size buffers (`[InlineArray(N)]` & `unsafe fixed`)**: Mark a single-field struct with `[System.Runtime.CompilerServices.InlineArray(N)]` for safe bounds-checked indexing and `Span<T>` slicing without heap allocation, or declare `unsafe fixed byte Header[16];` inside an `unsafe struct`.
- **MMIO & lock-free memory ordering (`System.Threading.Volatile`)**: `Volatile.Read(ref field)` and `Volatile.Write(ref field, value)` lower to LLVM `load atomic ... acquire` and `store atomic ... release` (or volatile MMIO operations on pointers).
- **Bare-metal & UEFI targets**: Cross-compile `--bare-metal` (`<RuntimeProfile>Kernel</RuntimeProfile>`) images for `aarch64-unknown-none`, `x86_64-unknown-none`, `riscv64gc-unknown-none-elf`, `thumbv7em-none-eabihf`, `x86_64-unknown-uefi`, and `aarch64-unknown-uefi` with `--linker-script path.ld` (`<LinkerScript>`), `[LinkerSection(".text.boot")]`, and `[PanicHandler]`.
- **Hardware SIMD (`System.Runtime.Intrinsics`)**: `Vector128<T>` and `Vector256<T>` (`Create`, `LoadUnsafe`, `StoreUnsafe`, `ExtractMostSignificantBits`, lane access, `+`, `-`, `*`, `&`, `|`, `^`, `~`, `Equals`) plus `System.Runtime.Intrinsics.X86` (`Sse2`, `Avx2`) and `System.Runtime.Intrinsics.Arm` (`AdvSimd`) lower directly to `<16 x i8>`, `<4 x i32>`, `<4 x float>`, `<8 x i32>`, etc. LLVM vector instructions and target intrinsics (tunable via `--cpu native` / `--cpu x86-64-v3` or `<TargetCpu>`), with deterministic software fallbacks on other targets.

## Scope and verification

Run `cargo test --locked --test native_abi --test ffi2 --test com_interop --test phase2_baremetal_simd` in a source checkout to verify C header generation, host struct layout probes, dynamic `dlopen` loading, struct-by-value coercion, re-entrant C callbacks, explicit/inline layouts, hardware SIMD lowering, zero-`libc` bare-metal objects, and Native AOT COM Interop.
