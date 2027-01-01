"""Package the host's CSharpX SDK. No downloads or publishing."""

import argparse
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
BINARY = "csxx.exe" if os.name == "nt" else "csxx"
LICENSE_NAMES = ("license", "licence", "copying", "copyright", "notice", "unlicense")
RATTLE_FILES = {
    f"licenses/rattle/{name}": ROOT / "formal/third_party/rattle" / name
    for name in ("LICENSE", "NOTICE")
}
RATTLE_NOTICE = """## Rattle

Copyright 2026 Anthropic PBC

The compiler embeds Lean source from
[Rattle](https://github.com/anthropics/rattle/tree/3237c1496bb7566637d2bacf51c67d8c984d4e56).
It includes `X86/Base/Prelude.lean` and `X86/Base/Bits.lean` for fixed-width
words. CSharpX contributors adapted the ELF layout from
`X86Demo/Compiler.lean` in `formal/Elf.lean` for a restricted exit-only
image with a non-executable stack. Standalone evidence flattens module
headers and imports. See the [Apache-2.0 license](licenses/rattle/LICENSE)
and the [upstream notice](licenses/rattle/NOTICE)."""


def capture(*args):
    return subprocess.check_output(args, cwd=ROOT, encoding="utf-8").strip()


def sdk_flags(env, host):
    # Rust panic messages otherwise include paths to registry and toolchain sources.
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    flags = flags.split("\x1f") if flags else env.get("RUSTFLAGS", "").split()
    for path, label in [
        (Path.home(), "/build"),
        (Path(env.get("CARGO_HOME", Path.home() / ".cargo")), "/cargo"),
        (ROOT, "/csharpx"),
    ]:
        flags.append(f"--remap-path-prefix={path}={label}")
    if host.endswith("-pc-windows-msvc"):
        # Keep the static runtime. Make the PE timestamps and CodeView ID
        # reproducible without rewriting the linked compiler after the build.
        flags.extend(["-C", "target-feature=+crt-static", "-C", "link-arg=/Brepro"])
    return "\x1f".join(flags)


def build(target, host):
    env = os.environ.copy()
    env["CARGO_ENCODED_RUSTFLAGS"] = sdk_flags(env, host)
    cmd = ["cargo", "build", "--release", "--locked", "--offline"]
    if target:
        cmd.extend(["--target", target])
    subprocess.run(cmd, cwd=ROOT, env=env, check=True)


def dependencies(metadata):
    """Read notices from the actual resolved crates, including build dependencies."""
    files = {}
    lines = ["# Third-party notices", "", "Host dependencies from Cargo.lock.", ""]
    for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        if package["id"] == metadata["resolve"]["root"]:
            continue
        root = Path(package["manifest_path"]).parent.resolve()
        key = f'{package["name"]}-{package["version"]}'
        licenses = {p for p in root.iterdir() if p.is_file()
                    and p.name.lower().startswith(LICENSE_NAMES)}
        if package["license_file"]:
            licenses.add(root / package["license_file"])
        if not licenses:
            raise SystemExit(f"Missing license files for {key}")
        lines.append(f'- {key} ({package["license"] or "see license file"})')
        for path in sorted(licenses):
            relative = path.resolve().relative_to(root)
            files[f"licenses/{key}/{relative.as_posix()}"] = path
    rust = Path(capture("rustc", "--print", "sysroot")) / "share/doc/rust"
    notices = rust / "COPYRIGHT-library.html"
    if notices.is_file():
        files["licenses/rust/COPYRIGHT-library.html"] = notices
        for path in sorted((rust / "licenses").glob("*.txt")):
            files[f"licenses/rust/licenses/{path.name}"] = path
        lines += ["", "See licenses/rust/COPYRIGHT-library.html for the Rust standard library."]
    files.update(RATTLE_FILES)
    lines.extend(["", RATTLE_NOTICE])
    return files, "\n".join(lines) + "\n"


def examples():
    for base, dirs, names in os.walk(ROOT / "examples"):
        dirs[:] = sorted(d for d in dirs if d not in {"bin", "obj"} and not d.startswith("."))
        for filename in sorted(names):
            path = Path(base) / filename
            if (path.name == "README.md" or
                    (path.parent == ROOT / "examples/BatchReport" and path.suffix == ".txt") or
                    path.suffix in {".csxx", ".csxxproj", ".csxxpkg", ".c", ".h"}) and not path.is_symlink():
                yield path.relative_to(ROOT).as_posix(), path


def readme(version, host):
    command = f".{os.sep}bin{os.sep}{BINARY}"
    return f"""# CSharpX {version} SDK

This package contains the native compiler for `{host}`. Extract the entire
archive and open a terminal in the extracted directory.

## Requirements

Compiling programs requires Clang 15+ and a system linker with the host C
headers and libraries. Install Xcode Command Line Tools on macOS or Clang
and build-essential on Ubuntu. On Windows x64, use the release installer with `-WithLLVM` for a private
LLVM-MinGW toolchain. Alternatively, install LLVM and the Visual Studio C++
Build Tools with the Windows SDK, then use a developer shell.
Formatting also needs clang-format. Set CSXX_CLANG or CSXX_CLANG_FORMAT to
select a specific executable. Rust, Cargo and .NET are unnecessary to use
this SDK. For applications using `System.Net.Http`, install the libcurl
development files on Linux (`libcurl4-openssl-dev` on Ubuntu). macOS uses
system libcurl and Windows uses WinHTTP from the Windows SDK.
[SQLite](docs/sqlite.md) applications use system SQLite on macOS and
Windows. On Ubuntu install `libsqlite3-dev`.

## Try it

```
{command} doctor
{command} new console -o HelloWorld
{command} run HelloWorld
{command} run examples/Primes --release
{command} run examples/StockLedger --release
{command} run examples/RecordStress --release
{command} run examples/InvoiceJournal --release
{command} run examples/ParcelDesk --release
{command} run examples/BatchTotals --release
```

The first two samples print `Hello, World!` and `78498`. To run `csxx`
from another directory, add the extracted `bin` directory to PATH. On Unix,
if your extractor dropped executable permissions, run `chmod +x bin/csxx`.

See [first run](docs/first-run.md) to find the native executable.
[ParcelDesk](examples/ParcelDesk/README.md) routes a JSON manifest.
[BatchTotals](examples/BatchTotals/README.md) passes JSON lines to a worker
and formats total weight with invariant digit grouping.
Run `{command} build HelloWorld` twice to exercise [incremental builds](docs/incremental-builds.md).
Use `--no-cache` to bypass the build cache for one command.

## Run examples with contracts

Both examples build and run without proof tools. Run
`{command} run examples/VerifiedArithmetic --release` to see the accepted
count. Use `{command} build examples/VerifiedDispatch --release --print-path`
to locate the dispatcher's native executable. It prints nothing and exits
with status 42 when it selects the second queue.

With Z3 available, try `{command} prove examples/VerifiedArithmetic`.
See [contract verification](docs/proofs.md) for Lean replay and LLVM
checking, and [closed programs](docs/closed-programs.md) for the
[VerifiedDispatch](examples/VerifiedDispatch/README.md) proof.

## Process JSON and launch concurrent tasks

```
{command} run examples/Json
{command} run examples/Async --release
{command} run examples/Continuations --release
{command} run examples/Analytics --release
{command} run examples/Probe --release
{command} run examples/ResilientBatch --release
{command} run examples/BatchReport --release
{command} run examples/FileHash --release
{command} run examples/ByteViews --release
{command} run examples/FrameInspector --release
{command} run examples/Utf8Fields --release
{command} run examples/ByteSearch --release
{command} run examples/RewardPoints --release -- 199 -100 2000
{command} run examples/LeasedCopy --release
{command} run examples/PacketEditor --release
{command} test examples/PacketEditor
{command} emit-header examples/AbiProbe
{command} abi examples/AbiProbe --struct Packet
{command} run examples/AbiProbe --release
{command} run examples/AsyncCopy --release
{command} run examples/BoundedQueue --release
{command} run examples/Channels --release
{command} run examples/WorkQueue --release
{command} run examples/PairedRequests --release
```

The first program summarizes a JSON task list. The second starts two tasks
and prints a combined stock change of 18. The third awaits two timers and
prints `done 42`, even with `CSXX_WORKERS` set to `1`.
The fourth combines [enums](docs/enums.md), [generic inference](docs/generic-inference.md)
and [delegates and LINQ](docs/functions.md) to total request timings.
[ArrivalAudit](examples/ArrivalAudit/README.md) checks fixed-rate StoreApi
reports and prints scheduled latency and queue statistics as JSON.
[Probe](examples/Probe/README.md) summarizes offline data by default.
Pass URLs after `--` to run a batch of [asynchronous GETs](docs/http-async.md).
[ResilientBatch](examples/ResilientBatch/README.md) handles
[runtime faults](docs/runtime-faults.md) in worker tasks and totals the valid readings.
[BatchReport](examples/BatchReport/README.md) uses [task groups](docs/task-composition.md)
and [asynchronous file reads](docs/file-async.md) to process two inputs.
[FrameInspector](examples/FrameInspector/README.md) checks PNG headers with
[unsigned integers](docs/numerics.md) and [read-only byte views](docs/byte-views.md).
[ByteSearch](examples/ByteSearch/README.md) finds and hashes a route in a byte span.
[Utf8Fields](examples/Utf8Fields/README.md) parses [decimal byte ranges](docs/utf8-parsing.md)
and uses a stack-allocated span of integers.
[RewardPoints](examples/RewardPoints/README.md) infers the element type of
a decoder result and sums an array query in one pass. The sample values
above earn 42 points. See [integral sums](docs/functions.md#filtering-projection-and-integer-totals)
for the change in overflow behavior.

[LeasedCopy](examples/LeasedCopy/README.md) verifies a binary copy with
[pooled byte memory](docs/byte-memory.md) and [async streams](docs/stream-memory.md).
[PacketEditor](examples/PacketEditor/README.md) frames and unframes a message
with `stackalloc` and overlapping `Span<byte>` copies.
[AbiProbe](examples/AbiProbe/README.md) checks [native C calls and layout](docs/native-abi.md).
[FileHash](examples/FileHash/README.md) reads binary files with a reusable buffer.
[AsyncCopy](examples/AsyncCopy/README.md) uses [asynchronous disposal](docs/async-disposal.md)
and stream transfers to copy a file to a fresh path.
[BoundedQueue](examples/BoundedQueue/README.md) demonstrates
[capacity limits and completion](docs/bounded-queue.md).
[WorkQueue](examples/WorkQueue/README.md) distributes order lines to four workers.
[PairedRequests](examples/PairedRequests/README.md) demonstrates two outstanding
HTTP responses on loopback. These examples use [streams](docs/streams.md),
[bytes](docs/byte.md) and [concurrent queues](docs/concurrent-queue.md).
See the [JSON guide](docs/json.md) and the [tasks guide](docs/tasks.md) for
file inputs and concurrency limits in this SDK.

## Run a persistent REST service

Try [InventoryApi](examples/InventoryApi/README.md) with a fresh database.
In one terminal, run `{command} run examples/InventoryApi --release -- stock.db 8091`.
In a second terminal, run `{command} run examples/InventoryClient --release -- 8091 7 3`
twice. Both replies describe the same three units. Omit `7 3` to see 61 left.
See [backend stability](docs/backend-stability.md) for recovery tests and resource limits.

[OrdersApi](examples/OrdersApi/README.md) uses the optional native OpenSSL 3
and [PostgreSQL](docs/postgres.md) libraries. See [service operations](docs/service-operations.md) for asynchronous transactions,
JWT permissions, HTTPS rotation, metrics and graceful shutdown. See [middleware](docs/middleware.md)
for the access log format and limitations.

Run `{command} run examples/StoreApi --release -- notes.db 8090`.
In another terminal, post a note and load it by ID. Stop with Ctrl+C
and start the same command again to read the committed row.

```sh
curl -H 'Content-Type: application/json' -d '{{"text":"first note"}}' http://127.0.0.1:8090/notes
curl http://127.0.0.1:8090/notes/1
```

[StoreApi](examples/StoreApi/README.md) uses HTTP/1.1 persistent connections,
[route templates](docs/routing.md), SQLite WAL and conditional updates.
Separate tasks reuse reader and writer connections. See [grouped commits](docs/latency.md)
and [writer latency](docs/performance.md#sqlite-writer-reuse-in-026)
and [process-wide cache limits](docs/gc-profile.md).
It listens on IPv4 loopback without authentication. Use disposable test data.
Run `{command} run examples/NotesClient --release -- 8090` against the running
service to create a new note and race eight edits against its initial revision.
Run `{command} run examples/Sqlite -- sample.db` twice to test persistent storage alone.

## Host a concurrent local JSON API

Run `{command} run examples/ConcurrentApi --release -- 8090`. Use a second
terminal to submit a report, then read it by ID.

```sh
{command} run examples/Http -- http://127.0.0.1:8090/reports "[40,2]"
{command} run examples/Http -- http://127.0.0.1:8090/reports/1
```

The [concurrent API](examples/ConcurrentApi/README.md) accepts multiple
requests and distributes notifications through a bounded [channel](docs/channels.md).
It stores data in memory. Stop it with Ctrl+C.

## Try bounded HTTP work

Run `{command} run examples/CapacityApi --release -- 8090 4 1`. From a
second terminal, run `{command} run examples/Http -- http://127.0.0.1:8090/sum "[40,2]"`.
The [capacity example](examples/CapacityApi/README.md) serves four handlers
and can return HTTP 503 when they are busy. Use `POST /stop` to drain it.
Read about [listener budgets](docs/http-server.md#buffer-budgets),
[request timing](docs/listener-profile.md) and
[scheduled load](docs/listener-capacity.md).

## Host a sequential local JSON API

Run `{command} run examples/Api --release -- 8090 2`. Follow the
[listener guide](docs/http-server.md) to send two requests from another
terminal and inspect the responses.

## Use Taskbook and the HTTP client

```
{command} run examples/Taskbook
{command} test examples/Taskbook
{command} build examples/Http --release
```

In Taskbook, enter `add Review release`, `list` and `quit`. Restart in the
same directory to continue. See the [Taskbook guide](examples/Taskbook/README.md)
for commands and the file format. Sending task counts requires an explicit
`post URL` command. The [Http program](examples/Http/Program.csxx) takes a
URL for GET or a URL and a JSON string for POST.

## Test a library and run its application

```
{command} test examples/Measure/Geometry
{command} run examples/Measure -- distance.txt
```

The first command runs the two tests in the Geometry library. The Measure
application references this library. Enter `3` and `4` on separate lines.
It prints `Distance from origin: 5` and saves the same text in `distance.txt`
in your working directory. Use a fresh filename each time, or leave out
`-- distance.txt` to print the result without writing a file.

## Handle successful and declined payments

```
{command} run examples/Payments
{command} run examples/Payments --release
{command} test examples/Payments
{command} symbols examples/Payments
```

Both builds start with 50 credits. The wallet accepts payments of 12 and 5,
charging a fee of 1 each time. It declines the payment of 40 without changing
the balance. The final balance is 31 and the collected total is 17.

The two tests cover success and failure. Open `examples/Payments/Methods.csxx`
to see how `Wallet` overrides `PaymentMethod.Fee` and `Describe`. The symbols
command prints these declarations and the `ref` and `out` parameters of
`Charge` as JSON. In `Program.csxx`, the `catch` block handles a declined
payment and the `finally` block prints the balance after each attempt.

## Count orders with the standard library

```
{command} run examples/Collections -- tea "iced coffee" tea milk
{command} test examples/Collections
```

The first command prints a count for each distinct order and a total of 4.
The second runs two native tests. The compiler embeds the collection library.
The files in `stdlib` are reference copies of the sources used to build it.

## Explore objects and interfaces

```
{command} run examples/Objects --release
{command} test examples/Objects/Store
{command} symbols examples/Objects
```

The counter starts at 3. Two updates through different references bring it
to 8. The report uses the same interface method to print a heading and the
current count. Open `examples/Objects/Store/Counter.csxx` to try changing
the implementation, then run the two library tests again.

## Try source packages

```
{command} run examples/Catalog
{command} test examples/Catalog/Collections
{command} pack examples/Catalog/Collections --version 1.0.0
{command} add examples/Packages/Demo.Collections.1.0.0.csxxpkg --project HelloWorld
{command} restore HelloWorld
{command} symbols HelloWorld
```

Catalog prints two inventory entries and a total of 8. The package is a
portable copy of its generic library. The SDK can install local packages
offline, resolve transitive SemVer dependencies into `csxx.lock` (`csxx restore --locked`),
and cross-compile to native or WebAssembly targets (`{command} build HelloWorld --release --target wasm32-unknown-unknown`).
HTTPS package downloads require curl and an explicit SHA-256 pin or verified registry index.
See the [language guide](docs/language.md), [package guide](docs/packages.md),
[native ABI & C FFI 2.0 guide](docs/native-abi.md), and [HTTP/SSE/WebSocket server guide](docs/http-server.md).

Run the [CSharpX TorchSharp example](docs/gpu.md) with
`{command} run examples/TorchMatmul --release`. The GPU guide covers
NVIDIA and Ascend backends and their toolkit requirements.

Review the [compatibility contract](docs/stability.md) for the supported
subset, preview features and migration steps before switching SDKs.
See LICENSE and THIRD-PARTY-NOTICES.md for licensing information.
"""


# Keep accelerator examples and conformance tools runnable from a clean SDK.
GPU_GUIDES = (
    "gpu", "gpu-api", "gpu-compiler", "gpu-compiler-next", "gpu-compiler-tasks",
    "gpu-cuda-routes", "gpu-ascend-unsupported", "gpu-broadcast-validation",
    "gpu-tile-rs", "gpu-tile-dispatch", "gpu-references",
)
GPU_FILES = (
    "tests/gpu/TorchDistance.csxx",
    "tests/gpu/TorchConv.csxx",
    "tests/gpu/TorchPool.csxx",
    "tests/gpu/TorchResize.csxx",
    "tests/gpu/TorchShuffle.csxx",
    "tests/gpu/TorchRanges.csxx", "tests/gpu/TorchTransformerLayers.csxx", "tests/gpu/TorchRecurrent.csxx",
    "tests/gpu/TorchArithmetic.csxx",
    "tests/gpu/TorchPower.csxx",
    "tests/gpu/TorchContractions.csxx",
    "tests/gpu/TorchListInputs.csxx",
    "tests/gpu/TorchInputs.csxx",
    "tests/gpu/TorchStatistics.csxx", "tests/gpu/TorchBatchHistory.csxx",
    "tests/gpu/TorchHistogram.csxx",
    "tests/gpu/TorchSearch.csxx",
    "tests/gpu/TorchPrefix.csxx",
    "tests/gpu/TorchCalculus.csxx",
    "tests/gpu/TorchLogPairs.csxx",
    "tests/gpu/TorchExponents.csxx",
    "tests/gpu/TorchIeee.csxx",
    "tests/gpu/TorchIntegerBits.csxx",
    "tests/gpu/TorchBessel.csxx",
    "tests/gpu/TorchGamma.csxx",
    "tests/gpu/TorchPolynomials.csxx",
    "tests/gpu/TorchEig.csxx",
    "tests/gpu/TorchFFT.csxx",
    "tests/gpu/TorchComplexMath.csxx",
    "tests/gpu/TorchComplex.csxx",
    "tests/gpu/TorchLDL.csxx",
    "tests/gpu/TorchLeastSquares.csxx",
    "tests/gpu/TorchPinv.csxx",
    "tests/gpu/TorchEigh.csxx",
    "tests/gpu/TorchMatrixNorm.csxx",
    "tests/gpu/TorchSVD.csxx",
    "tests/gpu/TorchMatrixExp.csxx",
    "tests/gpu/TorchBuffers.csxx",
    "tests/gpu/TorchQR.csxx",
    "tests/gpu/TorchDeterminants.csxx",
    "tests/gpu/TorchLU.csxx",
    "tests/gpu/TorchTriangular.csxx",
    "tests/gpu/TorchFactories.csxx",
    "tests/gpu/TorchMetadata.csxx",
    "tests/gpu/TorchStrided.csxx",
    "tests/gpu/TorchMovement.csxx",
    "tests/gpu/TorchReal.csxx",
    "tests/gpu/TorchCompound.csxx", "tests/gpu/TorchMatrixLayouts.csxx",
    "tests/gpu/TorchViewUpdates.csxx",
    "tests/gpu/TorchDivision.csxx",
    "tests/gpu/TorchData.csxx",
    "tests/gpu/TorchContainers.csxx", "tests/gpu/TorchGrid.csxx",
    "tests/gpu/TorchActivation.csxx",
    "tests/gpu/TorchChannelNorm.csxx",
    "tests/gpu/AttributeState.csxx",
    "tests/gpu/GridCapture.csxx",
    "tests/gpu/TorchSampling.csxx",
    "tests/gpu/TorchSize.csxx",
    "tests/gpu/TorchPacked.csxx",
    "tests/gpu/TorchQuantized.csxx",
    "tests/compatibility/match/nested_access.csxx",
    "tests/compatibility/match/nested_interface.csxx",
    "tests/compatibility/match/reference_tuple.csxx",
    "tests/compatibility/match/qualified_patterns.csxx",
    "tests/compatibility/match/inherited_enumeration.csxx",
    "tests/compatibility/match/open_reference_patterns.csxx",
    "src/gpu/tile/quantized.rs", "src/gpu/tile/quantized/round.hpp",
    "src/gpu/tile/quantized/pack.mlir", "src/gpu/tile/quantized/linear.mlir",
    "src/gpu/tile/quantized/pack_cpu.hpp", "src/gpu/tile/quantized/linear_cpu.hpp",
    "src/gpu/tile/quantized/pack_simt.hpp", "src/gpu/tile/quantized/linear_simt.hpp",
    "src/gpu/tile/quantized/pack_aiv.hpp", "src/gpu/tile/quantized/linear_aiv.hpp",
    "src/gpu/tile/distance.rs", "src/gpu/tile/distance/shape.mlir",
    "src/gpu/tile/distance/direct.mlir", "src/gpu/tile/distance/finish.mlir",
    "src/gpu/tile/distance/direct.hpp", "src/gpu/tile/distance/finish.hpp",
    "src/gpu/tiling.rs", "tools/probe_ascend_math.cpp",
    "src/gpu/records.rs", "src/gpu/tile/projection.rs", "src/gpu/tile/projection.mlir",
    "src/gpu/tile/attention/layout.rs", "src/gpu/tile/attention/split.rs",
    "tests/gpu/TorchProjection.csxx", "tests/gpu/TorchMinMax.csxx", "tests/gpu/TorchScans.csxx",
    "tests/gpu/TorchAliases.csxx", "tests/gpu/TorchScatter.csxx", "tests/gpu/TorchMoments.csxx",
    "tests/compatibility/match/ref_extension.csxx", "src/gpu/tile/norm.rs",
    "src/gpu/tile/channel.rs", "src/gpu/tile/channel/mlir.rs", "src/gpu/tile/channel/vector.rs",
    "src/gpu/tile/norm/mlir.rs", "src/gpu/tile/norm/vector.rs",
    "tests/gpu/TorchRanking.csxx", "tests/gpu/ranking_model.cpp",
    "tests/gpu/TorchExtensions.csxx", "tests/gpu/TorchJoins.csxx", "tests/gpu/TorchGenerator.csxx",
    "tests/gpu/TorchDistributions.csxx", "tests/gpu/TorchInit.csxx",
    "tests/gpu/TorchDropout.csxx",
    "tests/gpu/TorchTriangle.csxx",
    "tests/gpu/TorchClassification.csxx",
    "tests/gpu/TorchLosses.csxx",
    "tests/gpu/TorchOptimizers.csxx",
    "tools/benchmark_gpu_frontend.py", "tools/benchmark_gc_frames.py",
    "tests/gpu/TorchModulePlacement.csxx", "tests/gpu/TorchReverse.csxx",
    "tools/verify_torchsharp_checkpoint.py", "tools/verify_compat.py", "tests/gpu/TorchCheckpoint.csxx",
    "tools/verify_cuda_layout.py", "tools/verify_cuda_bindings.py", "tools/verify_cuda_routes.py",
    "tests/gpu/cuda_launch.c", "tests/gpu/CudaLaunch.csxx",
    "tests/gpu/cuda_driver.c", "tests/gpu/CudaDriver.csxx",
    "tests/gpu/cuda_ipc.c", "tests/gpu/CudaIpc.csxx",
    "tests/gpu/ascend_symbols.c", "tests/gpu/AscendSymbols.csxx",
    "tests/gpu/cuda_symbols.c", "tests/gpu/CudaSymbols.csxx",
    "tests/gpu/cuda_external.c", "tests/gpu/CudaExternal.csxx",
    "tests/gpu/cuda_conditional.c", "tests/gpu/CudaConditional.csxx",
    "tests/gpu/ConditionalState.csxx", "tests/gpu/AscendConditional.csxx",
    "tests/gpu/cuda_devices.c", "tests/gpu/CudaDevices.csxx",
    "runtime/gpu/Pools.csxx", "runtime/gpu/PortablePools.csxx", "runtime/gpu/PoolSharing.csxx",
    "runtime/gpu/Arrays.csxx", "runtime/gpu/PortableArrays.csxx",
    "runtime/gpu/Launch.csxx",
    "runtime/gpu/GraphNodes.csxx",
    "runtime/gpu/GraphDag.csxx",
    "runtime/gpu/GraphData.csxx",
    "runtime/gpu/GraphUpdate.csxx",
    "runtime/gpu/GraphGeneric.csxx",
    "runtime/gpu/GraphDot.csxx",
    "runtime/gpu/Attributes.csxx",
    "runtime/gpu/GraphFrontier.csxx",
    "runtime/gpu/GraphEvents.csxx",
    "runtime/gpu/GraphUsers.csxx",
    "runtime/gpu/GraphMemory.csxx",
    "runtime/gpu/Textures.csxx",
    "runtime/gpu/PortableTextures.csxx",
    "runtime/gpu/DriverInterop.csxx",
    "runtime/gpu/Ipc.csxx",
    "runtime/gpu/CpuIpc.csxx",
    "runtime/gpu/Symbols.csxx",
    "runtime/gpu/ExternalResources.csxx",
    "runtime/gpu/ExternalMemory.csxx",
    "runtime/gpu/DrmSync.csxx",
    "runtime/gpu/ExternalSemaphores.csxx",
    "runtime/gpu/GraphConditional.csxx",
    "runtime/gpu/DeviceControl.csxx", "runtime/gpu/DeviceProperties.csxx", "runtime/gpu/Peers.csxx",
    "runtime/gpu/PrimaryContext.csxx",
    "runtime/gpu/Graphs.csxx", "runtime/gpu/GraphCapture.csxx",
    "tests/gpu/GraphMemory.csxx", "tests/gpu/cuda_dag.c", "tests/gpu/CudaDag.csxx", "tests/gpu/GraphDagState.csxx",
    "tests/gpu/cuda_graphs.c", "tests/gpu/CudaGraphs.csxx", "tests/gpu/GraphState.csxx",
    "tests/gpu/CaptureDependencies.csxx", "tests/gpu/GraphUsers.csxx",
    "tests/gpu/cuda_pools.c", "tests/gpu/CudaPools.csxx", "tests/gpu/PoolState.csxx",
    "tests/gpu/cuda_arrays.c", "tests/gpu/CudaArrays.csxx", "tests/gpu/ArrayState.csxx",
    "tests/gpu/cuda_textures.c", "tests/gpu/CudaTextures.csxx", "tests/gpu/TextureState.csxx",
    "runtime/gpu/image.hpp", "src/gpu/image.rs",
    "tests/gpu/TextureOps.csxx", "tests/gpu/TextureSampling.csxx", "tests/gpu/image_model.hpp",
    "tools/verify_gpu_images.py",
    "runtime/gpu/Cuda.csxx", "runtime/gpu/Streams.csxx", "runtime/gpu/Memory.csxx", "runtime/gpu/Managed.csxx", "runtime/gpu/Volume.csxx", "runtime/gpu/AscendMm.csxx", "runtime/gpu/cpu.hpp",
    "runtime/gpu/integer.hpp", "runtime/gpu/reduced.hpp", "runtime/gpu/ascend_vote.hpp", "runtime/gpu/ascend_warp.hpp", "runtime/gpu/aiv_math.hpp",
    "runtime/gpu/warp_device.hpp", "runtime/gpu/aiv_warp.hpp", "runtime/gpu/grid.hpp",
    "src/gpu/warp.rs", "src/gpu/warp/masks.rs",
    "runtime/gpu/aiv_scalar.hpp",
    "runtime/gpu/aiv_atomic.hpp", "runtime/gpu/aiv_atomic_dma.hpp", "src/gpu/atomic.rs",
    "tests/gpu/atomic_dma.cpp", "tests/gpu/histogram_dma.cpp",
    "tests/gpu/aiv_atomic.cpp",
    "tests/gpu/warp_model.cpp", "tests/gpu/aiv_collectives.cpp",
    "tests/gpu/IntegerOps.csxx", "tests/gpu/DoubleBits.csxx", "tests/gpu/integer_ops.cpp",
    "tests/gpu/TileHelpers.csxx",
    "tests/gpu/TileUniform.csxx",
    "tests/gpu/TileReal.csxx",
    "tests/gpu/DoubleCasts.csxx", "tests/gpu/AivMath.csxx", "tests/gpu/aiv_math.cpp",
    "tests/gpu/Fused.csxx", "tests/gpu/fused_aiv.cpp",
    "tests/gpu/Binary64.csxx", "tests/gpu/binary64_block.cpp",
    "tests/gpu/SoftDouble.csxx", "tests/gpu/soft_double.cpp", "tests/gpu/broadcast_double.cpp",
    "src/gpu/builtins/soft64.csxx", "src/gpu/soft64.rs",
    "src/gpu/builtins/fma.csxx", "tests/gpu/block_model.hpp", "tests/gpu/prefix_block.cpp",
    "src/gpu/builtins/gamma.csxx", "tests/gpu/GammaScalar.csxx", "tests/gpu/gamma_scalar.cpp",
    "tests/gpu/ascend_abi.c", "tests/gpu/AscendAbi.csxx", "tests/gpu/ascend_vector.hpp", "tests/gpu/mma_model.hpp",
    "src/gpu/check.rs", "src/gpu/tile/matrix.rs", "src/gpu/tile/matrix/mma.rs", "examples/gpu_api.rs",
    "src/gpu/tile/attention.rs", "src/gpu/tile/attention/vector.rs", "src/gpu/tile/attention/mlir.rs",
    "tools/probe_gpu_compiler.py", "tools/verify_torchsharp.py", "tools/verify_torchsharp_calls.py",
    "tools/benchmark_gpu_build.py",
    "tools/generate_bessel.py", "tools/verify_gpu_precision.py", "tools/verify_gpu_collectives.py", "tools/verify_gpu_rows.py",
    "tools/verify_gpu_ptx.py", "tools/verify_gpu_mlir.py", "tools/verify_gpu_decode.py",
    "tools/verify_gpu_tiles.py", "tools/verify_gpu_dispatch.py", "tools/verify_gpu_broadcast.py",
    "tests/gpu/acl_host_queue.h", "tests/gpu/ExternalMemoryProbe.csxx", "tests/gpu/external_memory.c",
    "tools/verify_gpu_external_memory.py", "tools/verify_gpu_semaphores.py", "tests/gpu/ExternalSemaphores.csxx", "tests/gpu/drm_sync.c",
    "tests/gpu/TorchGelu.csxx", "src/gpu/tile.rs", "src/gpu/tile/codegen.rs", "src/gpu/tile/mlir.rs",
    "tests/gpu/TorchModule.csxx", "tests/gpu/TorchGates.csxx", "tests/gpu/TorchExtrema.csxx",
    "tests/gpu/TorchKV.csxx", "src/gpu/tile/rows/indices.rs", "src/gpu/tile/rotary.rs",
    "src/gpu/tile/rotary.mlir",
    "src/gpu/tile/rotary/mla.rs", "src/gpu/tile/rotary/packed.mlir", "src/gpu/spaces.rs",
    # Link the GPU guides to the matching compiler and regression sources offline.
    "runtime/csxx.c",
    "runtime/ffi.c",
    "runtime/os_sys.c",
    "src/ast.rs",
    "src/functional.rs",
    "src/functional/arguments.rs",
    "src/functional/closures.rs",
    "src/functional/expressions.rs",
    "src/functional/iterators.rs",
    "src/functional/linq.rs",
    "src/functional/types.rs",
    "src/functional/uses.rs",
    "src/functional/workers.rs",
    "src/generics.rs",
    "src/generics/rewrite.rs",
    "src/gpu.rs",
    "src/gpu/blocks.rs",
    "src/gpu/blocks/guard.hpp",
    "src/gpu/blocks/staging.hpp",
    "src/gpu/effects.rs",
    "src/gpu/emit.rs",
    "src/gpu/emit/abi.rs",
    "src/gpu/emit/body.rs",
    "src/gpu/emit/body/wave.rs",
    "src/gpu/emit/body/wave/liveness.rs",
    "src/gpu/emit/capture.rs",
    "src/gpu/emit/dynamic.rs",
    "src/gpu/globals.rs",
    "src/gpu/handles.rs",
    "src/gpu/integer.rs",
    "src/gpu/sources.rs",
    "src/gpu/tile/cast.rs",
    "src/gpu/tile/helpers.rs",
    "src/gpu/tile/movement.rs",
    "src/gpu/tile/real.rs",
    "src/gpu/uniform.rs",
    "src/llvm.rs",
    "src/llvm/bounds.rs",
    "src/llvm/ffi.rs",
    "src/llvm/ffi/delegates.rs",
    "src/llvm/gc.rs",
    "src/llvm/library.rs",
    "src/llvm/objects.rs",
    "src/namespaces.rs",
    "src/namespaces/nested.rs",
    "src/parser.rs",
    "src/parser/aggregates.rs",
    "src/parser/declarations.rs",
    "src/parser/pointers.rs",
    "src/parser/units.rs",
    "src/sema.rs",
    "src/sema/aggregates.rs",
    "src/sema/boxing.rs",
    "src/sema/callbacks.rs",
    "src/sema/collections.rs",
    "src/sema/com.rs",
    "src/sema/flow.rs",
    "src/sema/hierarchy.rs",
    "src/sema/incremental.rs",
    "src/sema/indexers.rs",
    "src/sema/interfaces.rs",
    "src/sema/library.rs",
    "src/sema/objects.rs",
    "src/sema/references.rs",
    "src/stdlib.rs",
    "tests/choices.rs",
    "tests/compatibility/match/arraybounds.csxx",
    "tests/compatibility/match/boxed_exact.csxx",
    "tests/compatibility/match/boxed_gc.csxx",
    "tests/compatibility/match/boxed_keys.csxx",
    "tests/compatibility/match/captured_out.csxx",
    "tests/compatibility/match/generic_enclosing_types.csxx",
    "tests/compatibility/match/interface_index.csxx",
    "tests/compatibility/match/inverse_hyperbolic.csxx",
    "tests/compatibility/match/list_interfaces.csxx",
    "tests/compatibility/match/outer_method_group.csxx",
    "tests/compatibility/match/pointer_call_target.csxx",
    "tests/compatibility/match/rectangular_ranks.csxx",
    "tests/compatibility/match/tuple_initializers.csxx",
    "tests/compatibility/match/wide_array.csxx",
    "tests/compatibility/reject/outer_instance_group.csxx",
    "tests/ffi/Weak.csxx",
    "tests/ffi/delegate.c",
    "tests/gpu.rs",
    "tests/gpu/AscendPrimary.csxx",
    "tests/gpu/TorchNumeric.csxx",
    "tests/gpu/ascend_primary.c",
    "tests/gpu/tile_uniform.cpp",
    "tests/gpu/update_model.cpp",
    "tests/linq_collections.rs",
    "tests/memory.rs",
    "tests/objects.rs",
    "tests/os_systems.rs",
    "tests/pointers.rs",
    "tests/using_static.rs",
    "tools/generate_typed_inputs.py",
)


def sdk_document(name):
    # Keep examples, stdlib and local guides usable offline. Only source
    # trees omitted from the archive need a link to the repository.
    def repository_link(match):
        target = match.group(1).decode("utf-8")
        if target in GPU_FILES:
            return match.group(0)
        path = ROOT / target
        if not path.exists():
            raise SystemExit(f"{name} links to missing source {target}")
        view = "tree" if path.is_dir() else "blob"
        return f"](https://github.com/CSharpX/csharpx-lang/{view}/main/{target}".encode()

    content = re.sub(rb"\]\(\.\./((?:\.github|benchmarks|editors|formal|runtime|site|src|tests|tools)/[^)#\s]+)",
                     repository_link, (ROOT / name).read_bytes())
    return re.sub(rb"\]\((CONTRIBUTING\.md|install\.md)(?=[)#])",
                  rb"](https://github.com/CSharpX/csharpx-lang/blob/main/docs/\1", content)


def verify_proof_assets(read):
    """Validate the same proof materials before staging and after extraction."""
    for name, path in RATTLE_FILES.items():
        if read(name) != path.read_bytes():
            raise ValueError(f"Unexpected Rattle file {name}")
    if read("THIRD-PARTY-NOTICES.md").count(RATTLE_NOTICE.encode()) != 1:
        raise ValueError("Expected one complete Rattle attribution in THIRD-PARTY-NOTICES.md")
    xxhash_license = (ROOT / "runtime/third_party/xxhash/LICENSE").read_bytes()
    if (read("licenses/xxhash/LICENSE") != xxhash_license
            or xxhash_license not in read("THIRD-PARTY-NOTICES.md")):
        raise ValueError("Expected the xxHash BSD 2-Clause license")
    rust_license = (ROOT / "runtime/third_party/rust/LICENSE-MIT").read_bytes()
    if (read("licenses/rust/decimal/LICENSE-MIT") != rust_license
            or rust_license not in read("THIRD-PARTY-NOTICES.md")):
        raise ValueError("Expected the Rust decimal conversion license")
    for guide in ("docs/proofs.md", "docs/closed-programs.md",
                  "docs/utf8-parsing.md", "docs/bounds-checks.md"):
        if read(guide) != sdk_document(guide):
            raise ValueError(f"Unexpected SDK guide {guide}")
    for project in ("VerifiedArithmetic", "VerifiedDispatch", "Utf8Fields", "ByteSearch"):
        for file in ("Program.csxx", "README.md", f"{project}.csxxproj"):
            name = f"examples/{project}/{file}"
            if read(name) != (ROOT / name).read_bytes():
                raise ValueError(f"Unexpected SDK example {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output_dir", nargs="?", type=Path, default=ROOT / "target/sdk")
    parser.add_argument("--build", action="store_true",
                        help="rebuild offline with local source paths remapped")
    parser.add_argument("--target", help="optional Rust target triple to package (e.g. aarch64-apple-darwin)")
    args = parser.parse_args()
    native_host = next(line[6:] for line in capture("rustc", "-vV").splitlines()
                       if line.startswith("host: "))
    host = args.target or native_host
    if args.build:
        build(args.target, host)
    metadata = json.loads(capture("cargo", "metadata", "--offline", "--locked",
                                  "--format-version", "1", "--filter-platform", host))
    root = next(p for p in metadata["packages"] if p["id"] == metadata["resolve"]["root"])
    version = root["version"]
    binary = (ROOT / "target" / args.target / "release" / BINARY if args.target
              else ROOT / "target/release" / BINARY)
    if not binary.is_file() or (host == native_host and capture(binary, "--version") != f"csxx {version}"):
        parser.error("Missing or outdated release compiler. Build with --build first.")
    files, notices = dependencies(metadata)
    rust_license = ROOT / "runtime/third_party/rust/LICENSE-MIT"
    files["licenses/rust/decimal/LICENSE-MIT"] = rust_license
    notices += ("\n## Rust decimal conversion\n\n"
                "The C runtime adapts is_8digits and parse_8digits from "
                "[Rust 1.97.1](https://github.com/rust-lang/rust/tree/1.97.1/library/core/src/num/imp/dec2flt). "
                "See [LICENSE-MIT](licenses/rust/decimal/LICENSE-MIT).\n\n"
                + rust_license.read_text(encoding="utf-8"))
    xxhash = ROOT / "runtime/third_party/xxhash/LICENSE"
    files["licenses/xxhash/LICENSE"] = xxhash
    notices += ("\n## xxHash\n\n"
                "The runtime adapts XXH32 from "
                "[xxHash v0.8.3](https://github.com/Cyan4973/xxHash/tree/v0.8.3). "
                "See the [BSD 2-Clause license](licenses/xxhash/LICENSE).\n\n"
                + xxhash.read_text(encoding="utf-8"))
    files.update(examples())
    files.update({name: ROOT / name for name in GPU_FILES})
    # TorchMatmul references the source library via a relative project path.
    for path in sorted((ROOT / "libraries/TorchSharp").glob("*.csxx*")):
        if path.suffix in {".csxx", ".csxxproj"} and not path.is_symlink():
            files[path.relative_to(ROOT).as_posix()] = path
    for guide in (
        "README", "async-disposal", "backend-stability", "bounded-queue", "bounds-checks", "byte", "byte-memory", "byte-views", "channels", "closed-programs", "codegen32", "codegen33", "compatibility", "concurrent-queue", "design", "enums", "file-async", "first-run", "first-use-trials",
        "functions", "gc-pause", "gc-profile", "generic-inference", *GPU_GUIDES, "http-async", "http-server", "incremental-builds", "json", "language", "latency", "middleware", "postgres", "service-operations", "listener-capacity", "listener-profile", "log-performance", "memory", "native-abi", "numerics", "roadmap", "systems-roadmap",
        "packages", "performance", "proofs", "quality-results", "release-rehearsal", "routing", "runtime-faults", "soak", "sqlite", "stability", "stream-memory", "streams", "task-composition", "tasks",
        "utf8-parsing", "windows-store-0291", "windows-store-030",
    ):
        name = f"docs/{guide}.md"
        files[name] = sdk_document(name)
    for path in (ROOT / "stdlib").glob("*.csxx"):
        files[f"stdlib/{path.name}"] = path
    files.update({
        "LICENSE": ROOT / "LICENSE",
        "Cargo.lock": ROOT / "Cargo.lock",
        "README.md": readme(version, host).encode(),
        "THIRD-PARTY-NOTICES.md": notices.encode(),
        f"bin/{BINARY}": binary,
    })
    stem = f"csharpx-sdk-{version}-{host}"
    args.output_dir.mkdir(parents=True, exist_ok=True)
    output = args.output_dir / f"{stem}.zip"
    with tempfile.TemporaryDirectory(dir=args.output_dir) as staging:
        staged = Path(staging) / output.name
        with zipfile.ZipFile(staged, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            for name, source in sorted(files.items()):
                content = source.read_bytes() if isinstance(source, Path) else source
                entry = zipfile.ZipInfo(f"{stem}/{name}")
                entry.create_system = 3  # Store Unix file modes on every host.
                mode = 0o755 if source == binary else 0o644
                entry.external_attr = (stat.S_IFREG | mode) << 16
                archive.writestr(entry, content, compress_type=zipfile.ZIP_DEFLATED)
        staged.replace(output)
    print(output)


if __name__ == "__main__":
    main()
