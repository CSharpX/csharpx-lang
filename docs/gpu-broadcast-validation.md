# Validating two batch axes in one CSharpX matrix product

This report follows one path from [TorchBatchBroadcast](../examples/TorchBatchBroadcast/Program.csxx) through the [TorchSharp source library](../libraries/TorchSharp/Ops.csxx),
[GPU type checking](../src/gpu/check.rs) and [MatrixPlan](../src/gpu/tile/matrix.rs) to the selected backend. Revision `548ba95` introduced the
matrix implementation. Revision `42964df` tested host bindings generated from a TorchSharp project
against a driver double. See `ee836c9` for saved training values and regressions, `2e61cd3` for FP64
and `282238b` for `renorm` version checks after forward.

The host ran Darwin arm64. **Hardware validation is still 0/2** for NVIDIA and Ascend. Vendor
precision, peak device memory, timing and throughput remain unmeasured.

## Why this case

- The [public tile-rs examples](https://yijunyu.github.io/ascend-rs-docs/en/print.html) preserve matrix shapes and layouts. A single CSharpX frontend
  can determine types and parameter order before choosing SIMT, MMA or a vendor operator.
  See the [reading notes](gpu-references.md) for design references. The private tile-rs generator was unavailable.
- [TorchTiles](../examples/TorchTiles/Program.csxx) runs 33 inference cases under `no_grad()`. The CPU generates deterministic inputs
  and transfers them to the selected device. `Check` validates case numbers, nonempty outputs and
  finite values. It can export shapes and values for an independent elementwise comparison in
  [verify_gpu_tiles.py](../tools/verify_gpu_tiles.py). Case 5 multiplies ordinary matrices, 7 uses transposed weights and 33
  shares one vector across four heads. None exercises backward when each side repeats on a
  different batch axis.
- Two flattened batch counts could describe equal batches or reuse of an entire operand.
  Combining `[2,1]` with `[1,3]` produces six batches. Previously each product required six
  offset launches. Preserving both batch coordinates tests the public call, layout, errors and
  gradients without adding a TorchSharp method.

## Acceptance criteria and local observations

| Check | Expected and observed behavior |
|---|---|
| Calls | Compare `torch.matmul(Tensor input, Tensor target)` and `Tensor.matmul(Tensor target)`, including named arguments, with the [static](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.BlasAndLapackOperations.cs#L295) and [instance](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.LinearAlgebra.cs#L171) methods at TorchSharp `8f4def0`. Both return a new tensor. This version has no `matmul_`. `bmm` still requires two rank-three inputs with equal batch counts. |
| Shape and data | Drop the first slice on axis 0 of the [3,1,3,5] left input. `[2,1,3,5] @ [1,3,5,7] → [2,3,3,7]`. Check 126 FP32 outputs, 45 left gradients and 105 right gradients. The 15 excluded elements receive zero gradients. Inputs stay unchanged. |
| Layout and dtype | Nonempty partial broadcasting on two batch axes requires matching real types. FP32, FP16 and BF16 use matrix tiles. FP64 uses a separate CSharpX kernel. Dense inputs can be borrowed, including transposes of the last two axes on either or both sides. Align lower ranks with leading ones. Other strided views may need packing, including the second derivative case with padded rows. |
| Boundaries and errors | Batch lengths 0 and 1 broadcast to 0. Empty batches or empty M/N yield no elements. A nonempty output with K=0 contains zeros. Conflicting inner or outer batches, unequal K, mixed dtypes, Bool and rank-four `bmm` raise argument errors. A nonempty integer device call on this path throws `NotSupportedException` before any matrix submission. Int64 works after an explicit `cpu()`. The launcher also rejects negative extents, product overflow, address wraparound, misalignment and partial input/output overlap. |
| First and second derivatives | Sum `dA = G @ Bᵀ` over the axes repeated by A and `dB = Aᵀ @ G` over those repeated by B. Compare nonuniform seeds, slice scatter, original inputs and mixed second derivatives with PyTorch 2.14 CPU. The product never mutates either input. |
| In-place writes after forward | The [version tests](../tests/gpu/TorchBatchHistory.csxx) modify the left input, right input or output. All three writes succeed when both inputs need copies. If only one side needs a copy, changing the other side fails when backward needs its value. Seven cases compute gradients from the original forward values. Two reject the write history without committing partial gradients. This covers the tested layouts and writes only. |
| Matrix calls | Compare the CPU device executor with `a320cf2`. Previously `Matmul`, `MatmulT` and `MatmulLeftT` each ran six times. Now `BroadcastMatmul`, `BroadcastMatmulT` and `BroadcastMatmulLeftT` each run once. **18 → 3 counts matrix entries only**. Count gradient sums, gathers, copies and vendor scheduling separately. |
| Data movement | For resident inputs, training forward adds zero `Uploads`, `Downloads` and `DevicePacks`. Three `Dispatches` cover the product and two device copies. `LiveDeviceBytes` grows by 1,044 bytes for the 504-byte output and two unexpanded inputs of 120 and 420 bytes. Repeating the inputs to six batches would take 1,200 bytes for inputs alone. `no_grad()` allocates only the 504-byte output and submits once. These scope counters exclude vendor workspace. |

See [PyTorch 2.14 matmul](https://docs.pytorch.org/docs/2.14/generated/torch.matmul.html) for shape rules. [Autograd.csxx](../libraries/TorchSharp/Autograd.csxx) saves an unexpanded matrix when
the other side needs a gradient and the broadcast batch offsets cannot form an arithmetic
progression. An identity gradient edge preserves second derivatives. On this path [Reverse.csxx](../libraries/TorchSharp/Reverse.csxx)
checks only versions of inputs needed by backward. Other operations keep their existing checks.
Partial broadcasting over more than two batch axes may still launch individual products.
Look for `CSXX_MATMUL_OFFSETS` in the trace. Other operations, complex decompositions and wide
types can access host data. This example cannot establish device residency for the whole framework.

## Evidence by backend

| Target | Implementation | Local evidence |
|---|---|---|
| Native CPU | CSharpX numerical loops | Execution and value and gradient comparisons. |
| `--backend cpu` | Generated host loops and explicit device memory model | Execution, shapes, values, gradients, errors, copy counts and submission order. The logical `CUDA` device name still selects CPU execution here. |
| `nvidia` | SIMT for FP32 and FP64. FP16/BF16 plans select MMA for explicit SM80 or later. | Type checking and generation. Host models ran 108 SIMT and 72 MMA broadcasts. With CUDA 12.6 headers, Clang generated 489 PTX entries each for SM75 and SM80 across projects. Separate checks inspected FP64 multiply-add instructions and parameter widths. No nvcc, ptxas or NVIDIA device ran. |
| `ascend` | SIMT plan for 950PR/950DT | Generated device code and launcher. A host model ran 108 broadcast cases. No Bisheng or Ascend device ran. |
| `ascend-a2` and `ascend-a3` | Both use the A2 code generator. The three tile storage types call [aclnnMatmul](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnMatmul.md) with rank-four ND descriptors. | Static plans and host bindings. A [test double](../tests/gpu/ascend_abi.c) checked three storage types × four transpose combinations, nonzero offsets, canaries, streams, errors and cleanup. Low-precision tests used one-hot rows to select raw bits without modeling CANN rounding. No real CANN library was loaded. |
| Standalone MLIR | Standard dialects lowered to native LLVM | Compiled and ran 108 broadcast cases locally as a numerical reference with 64-bit `index`, capacity assertions and batch range checks. |

**Double precision.** [BroadcastMatmulDouble](../libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx) multiplies and accumulates in FP64. CUDA emits
SIMT. Ascend 950 emits SIMT with software double precision. A2/A3 use the same software arithmetic
in a block DMA implementation with 9,216 bytes of planned scratch space. This kernel bypasses
matrix tiles, the MLIR matrix reference and ACLNN.

A [C++ host model](../tests/gpu/broadcast_double.cpp) ran the generated bodies for five targets. Each pass compared bits for
six batch prefixes × four transpose combinations and one empty-K case. Each case has 126 outputs
and only 24 logical threads. A2/A3 executed in reverse order on 1, 3, 7 and 32 simulated cores.
Checks covered bounds, duplicate writes, tail guards and zero reads for empty K. The CPU test
also exercised the full launcher. It rejected null input pointers, partial overlap, negative
sizes and overflow while accepting empty outputs. The vendor models strip SDK headers and
launchers, so they cover only logic and arithmetic.

[AscendMm](../runtime/gpu/AscendMm.csxx) supplies logical shapes, strides and physical storage shapes with `KEEP_DTYPE`.
Injected failures 872 at workspace query and 873 at execution check status propagation,
borrowed stream lifetime and temporary cleanup. Test availability and precision of the two-stage
API against the deployed version. The matrix-only `GpuMatmul` example needs only host bindings
on A2/A3. A full TorchSharp project contains other custom kernels and still requires Bisheng.

### Remaining gaps

- The [CUDA path check](gpu-cuda-routes.md) covers 303 Runtime 12.6 names and 374 calls. All three Ascend targets
  have [19 direct 801 returns and two unconditional wrappers](gpu-ascend-unsupported.md). The audit gives locations,
  reasons, consequences and concrete implementation work. Resource registration and mapping
  lifetimes can be implemented. External import protocols need separate checks. Cache control,
  occupancy, clusters, multi-device cooperation and RDMA need verified platform guarantees.
  Never invent NVIDIA versions, UUID tables or occupancy. Conditional failures preclude a
  support percentage based on names.
- The [TorchSharp inventory](gpu-api.md) covers 23 types. Of 2,364 distinct declarations, 2,103 match
  as text (89.0%) and 261 remain unmatched. Behavior needs separate validation. The library
  runs in CSharpX without LibTorch or Python. PyTorch provides an independent reference.
- The [TorchTiles report](gpu-tile-dispatch.md) compares source parameters and memory effects for 379 entries and
  230 tile plans. On CPU the 33 cases submitted 52 calls to 32 distinct entries. No A2/A3 plan
  for these cases used `ascend-serial`. Neither full parallelism nor absence of host readback
  follows from this observation.

## Reproduce the local checks

Run from the source root. The isolated build used `CARGO_TARGET_DIR="$PWD/target/active"` and
`target/active/release/csxx`. The commands below also work with the default target directory.
Point `PY` at an existing interpreter with PyTorch 2.14 and NumPy. This host used
`target/reference/bin/python`. These commands install no dependencies.

```sh
set -e
cargo build --locked --offline --release
bin="${CARGO_TARGET_DIR:-target}/release/csxx"
PY="${PY:-python3}"
"$bin" run examples/TorchMatmul --release
"$bin" gpu run examples/TorchMatmul --backend cpu --release --trace-launches
"$bin" run examples/TorchBatchBroadcast --release
"$bin" gpu run examples/GpuMatmul --backend cpu --release
python3 tools/verify_gpu_broadcast.py "$bin" --backend cpu
for b in nvidia ascend ascend-a2 ascend-a3
do
  python3 tools/verify_gpu_broadcast.py "$bin" --backend "$b" --check-only
done
cargo test --locked --offline --release --test gpu --test torchsharp -- \
  matrix_tile_chooses_the_target_and_bounds_every_extent \
  torch_broadcast_matmul_submits_one_product_per_contraction \
  ascend_ffi_checks_layout_status_codes_and_cleanup_on_failure \
  broadcast_double_runs_generated_products_without_narrowing \
  matmul_broadcasts_leading_axes_and_bmm_requires_matching_batches \
  matrix_layouts_preserve_transposed_batch_offsets \
  broadcast_matrix_operands_keep_both_axes_and_reduce_their_gradients \
  statistics_weighted_covariance_renorm_and_checked_observations --test-threads=2
```

- Both [TorchMatmul](../examples/TorchMatmul/Program.csxx) runs printed `matmul: 1024 x 1024`. The example checks the shape and
  one dot product in the upper left corner. It does not check every element.
- All eight regression cases passed. Lower-level checks cover tail guards, overlap, argument
  order, empty output, K=0 and cleanup on failure. The host double ran with `CSXX_ASCEND`
  and `CSXX_ASCEND + CSXX_ASCEND_A2` using A2 bindings generated from a real TorchSharp project
  in both configurations. The actual 950 plan selects SIMT.
- `--check-only` prints `"execution": "not-run"`. Without that option, NVIDIA failed because
  `nvcc` was missing and all three Ascend targets failed because `bisheng` was missing.
  All four exited with nonzero status.
- `python3 tools/probe_gpu_compiler.py "$bin" --backend "$b" --json` passed 65/65 probes on
  each of the four targets. This covers only the host semantics and device checks in that suite.

### Numerical comparisons

```sh
"$PY" tools/verify_torchsharp.py "$bin" --backend native \
  --group statistics_and_renorm --group renorm_precision --group renorm_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped \
  --group statistics_and_renorm --group renorm_precision --group renorm_history
"$PY" tools/verify_torchsharp.py "$bin" --backend native \
  --group matmul_two_batch_axes --group matmul_broadcast_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped \
  --group matmul_two_batch_axes --group matmul_broadcast_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA \
  --group matmul_two_batch_axes --group matmul_broadcast_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped --group cholesky_solves
"$PY" tools/verify_gpu_tiles.py "$bin" --backend native --backend cpu
python3 tools/verify_gpu_dispatch.py "$bin" --check docs/gpu-tile-dispatch.md
```

| Group | Size per path | Results |
|---|---|---|
| `statistics_and_renorm`, `renorm_precision` and `renorm_history` | 236 tensors, 2,964 values | Peak absolute error was `2.86e-6` on native CPU and `1.67e-6` on the CPU executor. Both came from weighted covariance gradients. |
| `matmul_two_batch_axes` | 133 tensors, 15,322 values | Zero error on both CPU paths. Covers swapped operands, four transposes, slices on both sides, four precisions, leading-axis padding, four classes of empty dimensions and six bitwise FP64 checks. |
| `matmul_broadcast_history` | 28 tensors, 2,643 values | Zero error on both CPU paths. Covers accepted and rejected in-place writes and mixed second derivatives on padded slices. |
| `cholesky_solves` | 62 tensors, 1,170 values | Peak absolute error was `1.91e-6` in FP32 gradients on both CPU paths. FP64 broadcast no longer raises an unsupported operation error. |
| `TorchTiles` | 33 cases, 49 tensors, 121,757 values | Peak absolute errors of `1.19e-5` on native CPU and `1.72e-5` on the CPU executor, both in `vq_distance`. |

The two broadcast groups total 161 tensors and 17,965 comparisons, including six additional
bit-pattern checks. Native CPU and the CPU device executor with and without a scope all had
zero error. In the full suite, [Cholesky backward](../libraries/TorchSharp/Cholesky.csxx) with prefixes `[2,3]` and `[2,1]` exposed a
regression from rejecting FP64. A dedicated double precision kernel preserves device submission.
With `ε = 2⁻⁴⁰`, dot `[1+ε,-1]` and `[1+3ε,-1]` with `[1,1]`, `[2,2]` and `[-4,-4]`.
The expected values are `[1,2,-4,3,6,-12] × ε`. Reading or accumulating in FP32 fails this case.

For ordinary floats, `verify_torchsharp.py` uses `math.isclose` and `verify_gpu_tiles.py` uses
`numpy.isclose`, each with `rtol=2e-5` and `atol=5e-6`. The comparisons check rank, every
dimension, dtype, each value and exact integer equality. Zero error applies only to these data.
For empty observations and nonpositive degrees of freedom, PyTorch emits covariance warnings.
The tests still check the classification of NaNs and infinities.

Run the full suite separately. By default the script keeps each group in one project and
batches compilation by check count. These tests include other operations. Inspect failing
coordinates and normalized error as extreme values can produce large absolute errors.

```sh
"$PY" tools/verify_torchsharp.py "$bin" --backend native
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped
```

### Earlier renorm fixes

[Statistics.csxx](../libraries/TorchSharp/Statistics.csxx) and its backward path preceded the broadcast work. The [static](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.OtherOperations.cs#L572) and
[instance](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.cs#L4740) methods retain `float p, long dim, float maxnorm`. Keep the specified dimension,
take the norm over all remaining dimensions and return a new tensor with the original shape
and dtype. For finite orders, combine the direct and projection terms before narrowing once.
For FP16 `[1,-2,3]` with `p=2`, `maxnorm=1` and upstream ones, the second gradient equals
`0.343505859375`. Complex infinity norms use a wider norm, compare at the original precision
and account for tied maxima. With `maxnorm=0`, a zero row keeps its upstream gradient.

The [negative tests](../tests/gpu/TorchStatistics.csxx) cover 18 invalid statistics and norm inputs including nonpositive or
NaN orders, negative or NaN limits, integers, invalid axes and an infinity norm over an empty
axis. Complex types and some compound operations can read back to the host. Device backward
has yet to run on hardware.

Set `x=[[1,2,3],[0,0,0]]` and `y=x.renorm(2,0,1)`. The [version check](../libraries/TorchSharp/Reverse.csxx) follows values read
by the derivative. Mutate `y` under `no_grad()` and then call `y.sum().backward()`. The input stays
unchanged, the first gradient is `0.1527207` and the zero row receives ones. Mutating `x`, or
forming `y.square().sum()` before mutating `y`, must reject backward with no partial gradients.
All three outcomes agree with PyTorch 2.14. Four empty shapes exercise forward and backward,
including an infinity norm that retains an axis of length zero. Tests cover static and
instance calls. This TorchSharp revision declares no `renorm_`.

### Code generation and ABI checks

Use existing CUDA 12.6 headers, Clang with NVPTX support and LLVM/MLIR tools. Set `CUDA_HOME`
and `LLVM_BIN`. Run the full Rust suite when available. Loopback tests require permission
to listen on local ports.

```sh
python3 tools/verify_gpu_rows.py "$bin" --batch-only
python3 tools/verify_gpu_mlir.py "$bin" --llvm-bin "$LLVM_BIN"
for arch in sm_75 sm_80
do
  python3 tools/verify_gpu_ptx.py "$bin" --clang "$LLVM_BIN/clang++" \
    --cuda-path "$CUDA_HOME" --sdk-version 12.6 --arch "$arch"
done
python3 tools/verify_cuda_layout.py "$bin" --cuda-include "$CUDA_HOME/include"
python3 tools/verify_cuda_bindings.py "$bin" --cuda-include "$CUDA_HOME/include"
python3 tools/verify_cuda_routes.py "$bin" --cuda-include "$CUDA_HOME/include" \
  --check docs/gpu-cuda-routes.md --check-ascend-audit docs/gpu-ascend-unsupported.md
CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" RUST_TEST_THREADS=2 CARGO_BUILD_JOBS=2 \
  cargo test --release --locked --offline --no-fail-fast
```

Debug and Release each checked 57 layouts, 392 fields and 513 constants. A test double verified
296 imported calls, six thread aliases and one synthesized entry. The actual CUDA driver,
cross-device protocols and the full set of error codes remain unverified.

## Reproduce on both hardware families

Use the same experimental revision, [project](../examples/TorchBatchBroadcast/TorchBatchBroadcast.csxxproj) and source library on both machines.
The Bash commands assume Linux with the host toolchain and vendor SDK configured. After extracting
the source archive, enter `CSharpX-<commit>`. The [build guide](../README.md) lists Rust with edition 2024,
Cargo, Clang 15 or newer, a system linker and Linux development headers for libcurl and libsqlite3.
`cargo build --offline` needs cached dependencies from the lockfile. Alternatively, point `bin`
at a Linux compiler built from that same commit. The macOS SDK cannot run directly on Linux.
These scripts install no dependencies.

```sh
set -euo pipefail
if [ -d .git ] || [ -f .git ]
then
  git rev-parse HEAD
else
  pwd    # The source archive names its directory after the experimental commit.
fi
cargo build --locked --offline --release
bin="${CARGO_TARGET_DIR:-target}/release/csxx"
"$bin" --version
```

**NVIDIA** requires a working driver, CUDA Toolkit, `nvcc` and shared `libcudart.so`.
Replace the sample SM80 with the installed card's architecture or use `opts=()` for nvcc defaults.

```sh
nvidia-smi
nvcc --version
backend=nvidia
opts=(--cuda-arch sm_80)
```

**Huawei Ascend** requires a configured CANN 9.2 environment, driver, `libascendcl.so` and
`bisheng`. Atlas A2/A3 also require `libnnopbase.so` and `libopapi_nn.so`. Choose the installed
model. The `ascend-a3` backend reuses the A2 `dav-2201` configuration. The `ascend` backend targets
950PR/950DT SIMT. These configurations are device specific.

```sh
npu-smi info
bisheng --version
backend=ascend-a2     # Use ascend-a3 on A3 and ascend on 950PR/950DT.
opts=()
```

**On both hosts**, run the following commands. `verify_gpu_broadcast.py` uses only the Python
standard library. It checks plans for all 12 matrix tile combinations and the FP64 kernel,
then builds and runs the FP32 project on the selected backend. JSON `planned_engines` covers
all four precisions. Trace and value assertions cover only submitted entries. Without Python,
inspect the direct run's trace manually.

```sh
python3 tools/verify_gpu_broadcast.py "$bin" --backend "$backend" "${opts[@]}" \
  | tee "broadcast-$backend.json"
"$bin" gpu run examples/TorchBatchBroadcast --backend "$backend" "${opts[@]}" \
  --trace-launches --release 2>&1 | tee "broadcast-$backend.log"
"$bin" gpu run examples/GpuMatmul --backend "$backend" "${opts[@]}" --release
"$bin" gpu run examples/TorchMatmul --backend "$backend" "${opts[@]}" --release
```

Check each condition before reporting a pass.

1. Every command exits successfully. JSON `execution` is `vendor-backend` and `backend` matches the
   selection. A3 reports `profile` as `ascend-a2`. Reject `check-only`, `cpu-reference`, missing
   compilers or libraries and nonzero operator statuses.
2. Between `CSXX_PRODUCT_BEGIN` and `CSXX_PRODUCT_END` the only launch is
   `CSXX_GPU_LAUNCH|BroadcastMatmul|0`. The other two matrix calls in the trace are
   `BroadcastMatmulT` and `BroadcastMatmulLeftT`, both with zero status.
   Expect `CSXX_PRODUCT_STORAGE|1044|3` and no `CSXX_MATMUL_OFFSETS`. The counters do not
   count kernels inside the driver.
3. The value checks print `Broadcast matmul passed (126 outputs, 150 gradients)`. The lower-level
   example prints `Matmul 33x17 by 17x35, empty sum and guards passed`. The original TorchSharp
   example prints `matmul: 1024 x 1024`.
4. With PyTorch 2.14 CPU and NumPy available, add the following comparisons for four precisions,
   offsets on both sides, empty shapes, version changes and second derivatives. The reference runs
   on CPU. `--backend` selects the CSharpX target. `--device CUDA` is the framework's logical
   device name on both families. Check for `161 tensors, 17965 values` and inspect the errors.
   A GPU plan alone cannot establish whether compound operations accessed the host.

```sh
PY="${PY:-python3}"
"$PY" tools/verify_torchsharp.py "$bin" --backend "$backend" "${opts[@]}" \
  --device CUDA --scoped --group matmul_two_batch_axes --group matmul_broadcast_history
CSXX_TEST_GPU="$backend" cargo test --locked --offline --release --test gpu -- \
  torch_broadcast_matmul_submits_one_product_per_contraction
```

Check `renorm` separately against PyTorch CPU. The CPU complex infinity norm recomputes the norm
at wider precision. The device may classify tied maxima differently. Record the failing index,
real and imaginary parts and NaN status. This comparison awaits actual hardware.

```sh
"$PY" tools/verify_torchsharp.py "$bin" --backend "$backend" "${opts[@]}" \
  --device CUDA --scoped --group statistics_and_renorm --group renorm_precision --group renorm_history
```

The Rust integration test uses the toolchain's default architecture. It also checks `no_grad`,
one-sided gradients, in-place writes and double precision cancellation. It requires exactly one
successful `BroadcastMatmulDouble` submission and no download before reading the result.
For explicit SM targets use the two Python commands with `--cuda-arch`. On failure retain the
commit, model, driver and SDK versions, compiler output, full trace, first failing coordinate and
actual value. First inspect the 60-byte left offset on A2/A3, transpose strides, BF16 precision and
borrowed stream synchronization. For timing, disable tracing, synchronize at the measurement
boundaries and record vendor workspace, transfer volume and latency distribution separately.

## Compiler priorities

These examples compile on the experimental branch. See [compiler tasks, section 4.2](gpu-compiler-tasks.md#42-matrix-layout-and-broadcasting) for
porting locations, formulas and negative cases and [implementation note P0.142](gpu-compiler-next.md#p0142-two-axis-matrix-broadcasting-and-saved-values) for details.

1. Verify supported layouts and dtypes on both families, especially nonzero A2/A3 slice offsets.
   Diagnose measured restrictions before launch and preserve vendor error codes.
2. Add verifiable physical capacity, offset and stride metadata for padded matrices. Keep the
   dense entry. Use the guarded inputs in section 4.2 to test bounds, aliases, backward and pack counts.
3. Extend partial broadcasting beyond two batch axes. Do not advertise CUDA capabilities until
   visibility, co-residency and driver ABI requirements are verified.
