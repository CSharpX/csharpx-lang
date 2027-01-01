# CSharpX kernels and TorchSharp experiment

This branch runs a CSharpX host and type-checks device methods with the same
compiler. Its compatibility target is CSharpX source. It covers part of the
CUDA programming model and a subset of the TorchSharp API. It does
not load existing CUDA binaries, PTX, .NET assemblies or PyTorch models.
There is no dependency on .NET, Python, LibTorch or the upstream TorchSharp package.

The [33 tile-rs cases](gpu-tile-rs.zh-CN.md) run from
[one CSharpX project](../examples/TorchTiles/Program.csxx). Compare the
[observed calls and target mappings](gpu-tile-dispatch.zh-CN.md) using
`python3 tools/verify_gpu_dispatch.py target/debug/csxx`. The independent
numerical oracle `tools/verify_gpu_tiles.py` also needs CPU PyTorch and NumPy.

`csxx gpu run examples/TorchTiles --backend cpu --trace-launches --release`
writes `CSXX_GPU_LAUNCH|name|status` to stderr at each generated host
invocation. Tracing defines `CSXX_GPU_TRACE` and selects a separate host
output name. The status comes from the launcher. No pointers, tensor contents
or completion times are emitted. CPU graph recording defers the record until
the replay actually calls the binding. Driver-internal work and graph
replays inside vendor libraries cannot be seen at this level.

## Run the matrix example

Use the `bin/csxx` from this experimental SDK, or run `cargo build --locked`
in a source checkout and use `target/debug/csxx` in the commands below. The [example project](../examples/TorchMatmul/TorchMatmul.csxxproj)
references the [CSharpX library](../libraries/TorchSharp/TorchSharp.csxxproj).
Its [program](../examples/TorchMatmul/Program.csxx) starts with these lines.

```csharp
using TorchSharp;
using static TorchSharp.torch;

var x = randn(1024, 1024);
var y = matmul(x, x);
```

```sh
csxx run examples/TorchMatmul --release
csxx gpu run examples/TorchMatmul --backend cpu --release
csxx gpu run examples/TorchMatmul --backend nvidia --release
csxx gpu run examples/TorchMatmul --backend ascend --release
csxx gpu run examples/TorchMatmul --backend ascend-a2 --release
```

Each command checks the output shape and recomputes one dot product in double
precision before printing `matmul: 1024 x 1024`. Only run a hardware command
on a matching machine. The CPU executor is explicit. A failed vendor build,
library load or kernel launch is an error.

| Command or backend | Implementation for nonempty 2D float32 products | Requirements |
| --- | --- | --- |
| Ordinary `csxx run` | 4 × 8 CPU tiles with `Vector256` and scalar edges | Native CSharpX host toolchain |
| `cpu` | Generated reference loop with a contiguous inner axis | Linux or macOS, C++17 with threads, `clang++` or `CSXX_CXX` |
| `nvidia` | 32 × 32 output tile, 16 × 16 threads and 4 KiB shared memory | Linux, CUDA Toolkit with `nvcc` or `CSXX_NVCC`, shared `libcudart.so` and a compatible driver |
| `ascend` | Same SIMT tile using a unified buffer | Linux, Ascend 950PR/950DT, CANN 9.2, `bisheng` or `CSXX_BISHENG`, `dav-3510` and `--enable-simt` |
| `ascend-a2` or `ascend-a3` | [ACLNN Mm](../runtime/gpu/AscendMm.csxx) with ND descriptors, KEEP_DTYPE and a queried workspace. Tiles use AIV vector instructions. [Staged block kernels](#staged-blocks) use multiple AIV cores. Other independent-lane kernels use one core. | Linux, Atlas A2/A3 with `dav-2201`, CANN 9.2, Bisheng for custom kernels, `libnnopbase.so` and `libopapi_nn.so` |

Use the installed toolkit's environment setup so that compiler executables,
headers and dynamic libraries are discoverable. Both Huawei paths require
`libascendcl.so`. See the [CANN SIMT architecture table](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/programug/Ascendcopdevg/docs/en/guide/programming_guide/language_extension/simt_builtin_keywords.md),
[ACLNN Mm API](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnMm.md)
and [CUDA programming guide](https://docs.nvidia.com/cuda/cuda-programming-guide/02-basics/intro-to-cuda-cpp.html).
Hardware availability, supported shapes and floating-point rounding depend on
the installed software and chip. These are experimental targets.

## Staged blocks

[GpuBlocks](../examples/GpuBlocks/Kernels.csxx) keeps the usual `blockIdx`,
`threadIdx` and `Dim3` API. Place one `BlockRead(ptr, elements)`,
`BlockWrite(ptr, elements)` or `BlockUpdate(ptr, elements)` per pointer
at the beginning of a kernel.
For two interleaved streams use `BlockRead(ptr, elements, 2)` or
`BlockWrite(ptr, elements, 2)`. The optional window count must be a
constant 1 (default) or 2. It never changes the total storage budget or
launch signature. `BlockUpdate` accepts only the two-argument form.
The author guarantees independent blocks, valid indices, complete input
storage and unique output ownership. The compiler checks direct indexed
access and rejects aliases through helper calls and pointer rebinding.
Only `BlockUpdate` allows both reads and writes. Each mutated element
must be private to a single logical thread for the entire launch, including
all of its reads. The declaration supplies no cross-thread synchronization.
On each target the launcher checks count arithmetic,
pointer alignment and overlap with outputs. Read-only ranges can overlap.
Element counts and conditions may use nested int and bool fields of
by-value kernel records. Conditions accept `!`, `&&`, `||` and direct
integer comparisons with zero (`==` and `!=`). A condition cannot read a
pointer, call a function, use a thread index or mutate an argument.
Both the host guard and AIV prologue address
the same flattened launch fields. The generated code cannot infer the
allocated size of an arbitrary raw device pointer.

On A2/A3 `gpu plan` reports `ascend-block-dma` and the buffer expressions in
`block_plans`. Up to 32 AIV cores each process a contiguous range of blocks
in x-major order. Logical lanes run sequentially on their owner core.
Each input has a 4096-byte read cache. Each output combines adjacent writes
up to 1024 bytes before a padded DMA. A gap or the end of the partition
flushes the exact logical byte count. The two-window variant splits each
selected buffer in half, retaining two read pages or two disjoint runs of
writes, with least-recently-used replacement. Writes inside either pending
run replace the buffered value before testing for an append. See
[the FFT butterfly](../libraries/TorchSharp/Kernels.Fourier.Shared.csxx).
An update buffer reserves both
regions, forwards pending writes to loads and refreshes resident values.
Replacing a read page flushes pending writes. Only the modified runs are
stored, even if a read page spans the work of several cores. See the
[factorization kernels](../libraries/TorchSharp/Kernels.Linalg.csxx).
All other targets retain the original
thread mapping. See [the compiler notes](gpu-compiler-next.zh-CN.md) for
the checks, failure cases and limits.

## Atomic updates inside one grid

[GpuGridAtomics](../examples/GpuGridAtomics/Kernels.csxx) exercises all
22 supported 32-bit overloads with the same source. `GridExclusive();`
must be the first statement of the public kernel. This is the caller's
promise that no other grid, device or host thread accesses the atomic
targets until this launch completes. Order earlier and later uses on one
stream or join them with events. Never use it for inter-grid signaling,
host polling or unsynchronized concurrent launches.

NVIDIA, Ascend SIMT and CPU retain their normal atomic operations. A2/A3
use one serial AIV and return the previous value for each logical lane.
The order is one valid serialization. A parallel backend may allocate
tickets in a different order. The compiler tracks calls through helpers
and reports `grid_exclusive` in the effects metadata. The assertion
itself emits no device call.

### Atomic updates from concurrent grids

[GpuAtomicScatter](../examples/GpuAtomicScatter/Kernels.csxx) uses two
nonblocking streams and reuses a helper in a final exclusive kernel.
On A2/A3 an update-only kernel without `GridExclusive` can use
`ascend-atomic-dma`. The result must be discarded at the call site.
Supported operations are `atomicAdd` on `int` and `float`, plus
`atomicSub`, `atomicMin` and `atomicMax` on `int`. An unmarked kernel
cannot use ordinary pointer loads or stores anywhere in its call graph.
[Histogram kernels](../libraries/TorchSharp/Kernels.Histogram.csxx) also
support a checked variant. Declare `BlockRead(input, count)` on each
input and `BlockAtomic(output, bins)` on each Int32 or Float32 atomic
destination. Several lanes may update the same element. Each update
must directly target the declared pointer, with no ordinary target
loads or stores. The host wrapper rejects overlapping output spans.
The caller is responsible for the allocation sizes and index bounds.
Inputs use the existing read windows. Atomic pointers bypass the cache.
Both paths exclude private addresses, collectives, tiles and resource
handles.
Kernels needing an atomic return value still require exclusive ownership
on A2/A3. Never add this promise to a shared counter.

The [write path](../runtime/gpu/aiv_atomic_dma.hpp) uses a 32-byte VECOUT
slot per physical core, enables one atomic mode, writes exactly four bytes
to global memory, resets the mode and waits before reusing the slot.
`gpu plan` reports `atomic_dma` and `atomic_dma_bytes` in each entry's
effects. Use `csxx gpu run examples/GpuAtomicScatter --backend ascend-a2`
on the device. The host model tests scope, guards and interleaving. Hardware
validation must also check alignment, overflow, floating-point rounding and
concurrent submissions with the installed CANN version.

## A2 and A3 software collectives

The same [warp and vote example](../examples/GpuCollectives/Kernels.csxx)
and [block reduction](../examples/GpuReduction/Kernels.csxx) compile for
all targets. On A2/A3 one AIV runs the grid and advances the live lanes
in phases. A phase finishes each lane's arguments before any result is
consumed. A helper with a collective receives copies of the arguments in
UB. An ordinary helper uses its scalar calling convention.

- `ascend-serial-warp` needs space for at most 32 logical lanes. It
  supports active masks, votes, matches, integer reductions, shuffles
  and warp barriers. A short last warp ignores absent lanes. Disjoint
  masks in a converged call work on A2/A3. Use a full or proven active
  mask for the same source to work on 950.
- `ascend-serial-block` retains the whole block for shared storage or
  block synchronization. It supports the same warp operations within
  each group of 32. Thread x varies fastest, followed by y, then z.
- Read `launch_abi.<entry>.aiv_frame` in `csxx gpu plan`. For example,
  `csxx gpu plan examples/GpuCollectives --backend ascend-a2` shows
  `bytes_per_lane` including nested calls, `shared_bytes` rounded up
  to 32 bytes, `math_bytes`, `lanes_per_phase`, `max_block_threads` and
  the total `ub_bytes`. `unoptimized_bytes_per_lane` and
  `unoptimized_max_block_threads` give the same calculation before slot
  reuse. Zero in the latter means the old layout exceeded the budget for
  one warp. `lane_sweeps` counts emitted lane loops, `scalar_locals` counts
  locals used in only one sweep, and `reused_local_slots` counts locals
  assigned to an earlier same-type slot. Loops with exchanges keep their
  carried values alive. Pointer parameters, records and address-taken
  locals retain separate storage. A launch above the reported limit returns 9.
  A combined frame that cannot hold a single warp fails at compile time.
- Use uniform control flow for collectives. Put a conditional collective
  in a uniform `if` statement, keep the return at the end, and express
  collective loop exits in the condition. A grouped function cannot
  allocate a private `stackalloc` array or return a pointer. A scalar
  helper may use private scratch that stays within the call. The path
  preserves the one-grid ownership rule for atomic operations.

The [Clang model](../tests/gpu/aiv_collectives.cpp) runs generated device
bodies with distinct address spaces and guards the UB workspace. Validate
vendor compilation, limits and throughput separately on each target.

## One-layer transformer

[TorchTransformer](../examples/TorchTransformer/Program.csxx) runs a
four-token greedy loop with the same CSharpX source for every backend.
It uses synthetic weights and a 257-row vocabulary. The default is a small
fixture. `--wide` uses the [tile-rs guide](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
layer dimensions of 1,536 features, 12 query heads, two KV heads, 128 channels
and 8,960 intermediate features. The 151,936-column selection case runs
separately in [TorchExtrema](../tests/gpu/TorchExtrema.csxx).

```sh
csxx run examples/TorchTransformer --release
csxx gpu run examples/TorchTransformer --backend cpu --release -- --wide
csxx gpu run examples/TorchTransformer --backend nvidia --release -- --wide
csxx gpu run examples/TorchTransformer --backend ascend-a2 --release -- --wide
python3 tools/verify_gpu_decode.py target/debug/csxx --wide
```

With NumPy and PyTorch installed, the last command checks all 1,028 logits
and four tokens. Pass e.g. `--backend ascend` to test a device. Expected
tokens are 15, 41, 15, 39 for the small case and 206, 118, 157, 115 for
the wide case. Scoped execution checks for zero downloads before reading
the last Int64. These counts cover the CSharpX transfer API and omit internal
runtime operations and external library synchronizations.

The first input uses a checked host offset. Subsequent `argmax` or `argmin`
results retain an exclusive index upper bound. A compatible resident
embedding or axis-zero `index_select` consumes them on the same stream
without a host index map. An in-place mutation invalidates the bound across
all aliases. Training, weight renormalization and unproven indices use the
ordinary checked path.

## What runs where

[`torch.Tensor`](../libraries/TorchSharp/Tensor.csxx) is nested in `TorchSharp.torch`.
Use `using static TorchSharp.torch;` for the short name `Tensor` in new code.
Earlier experimental consumers using `TorchSharp.Tensor` should change that
spelling to `TorchSharp.torch.Tensor`. Each tensor stores shape, element strides,
storage offset and a version counter. Ordinary views and detached aliases
share storage and the counter. `set_` rebinds storage and keeps the
destination's counter. Replacing a module's backing allocation invalidates
the saved versions of every alias.
`shape` and `stride()` return copies. Dimensions and element count are
bounded by `int.MaxValue`. `values` returns the backing array only when a
float32 tensor covers the whole storage in contiguous order. Otherwise it returns a
packed snapshot. Use indexing, `SetValue`, `copy_`, `fill_` or `zero_` to write
through views. In-place copy on a tracked tensor requires `no_grad()` or
detaching it first.

- [Movement](../libraries/TorchSharp/Movement.csxx) includes `movedim`,
  `moveaxis`, `ravel`, `flip`, `fliplr`, `flipud`, `rot90`, `roll`, `tile`
  and `repeat_interleave`. Axis moves share storage. Ravel shares a
  contiguous input and packs a noncontiguous one. Flip allocates independent
  storage and reuses the strided copy kernels with reversed reads. As in the
  referenced TorchSharp overloads, `roll(new long[]{1})` shifts axis 0,
  whereas `roll(1L)` and a span with omitted dimensions shift in flattened
  order. Uniform repeats use a broadcast and a copy. Variable repeat counts
  are checked on the host and the resulting block map is shared by gather
  and its adjoint. Flip and interleave require uniform quantization on
  quantized tensors. Roll accepts unquantized input.
- [Strided views](../libraries/TorchSharp/StridedViews.csxx) support
  `empty_strided`, `as_strided`, `Tensor.unfold`, `select_scatter` and
  `slice_scatter`. The default `storageOffset` is absolute zero, even on
  an input with a nonzero storage offset. Sizes, address spans and
  multiplications are checked before any access. General updates reject
  overlapping destinations. Constant fills can write the same value more
  than once. Scatter produces independent storage, retaining offsets and
  gaps for injective layouts. Backward sums window contributions by logical
  position. For `as_strided` it instead accumulates by storage offset and
  divides among input aliases. Building the offset maps uses host memory.
  Per-channel quantization is unsupported on arbitrary strided views.
- [Metadata updates](../libraries/TorchSharp/MetadataUpdates.csxx)
  `squeeze_`, `unsqueeze_` and `transpose_` modify just the receiver's
  descriptor. The prior shape and strides remain in the gradient graph.
  `detach_` rejects views. `set_` shares unquantized storage of matching
  dtype and device, including the offset and strides, and rejects backward
  through the rebind. Modifying a tracked leaf or a view of it requires
  `no_grad()`.
- [Factories](../libraries/TorchSharp/torch.csxx) include `tensor`, `from_array`,
  `zeros`, `ones`, `full`, `eye`, `rand`, `randn` and their supported `_like`
  variants. [Typed factory overloads](../libraries/TorchSharp/TensorFactories.csxx)
  accept shapes, spans, optional dimension names, dtype and device. As in
  [TorchSharp full](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Factories/full.cs),
  an integral Scalar (including bool) defaults to Int64. An explicit dtype
  takes priority. `x.new_zeros(...)`, `x.new_ones(...)`, `x.new_full(...)`
  and `x.new_empty(...)` inherit the receiver's dtype and device but create
  independent leaves. `x.zeros(...)`, `x.ones(...)`, `x.empty(...)`,
  `x.full(...)` and `x.eye(...)` instead [write to x](../libraries/TorchSharp/FactoryOutput.csxx)
  and return an alias. Storage borrowed with `from_array` cannot grow.
  [Ranges](../libraries/TorchSharp/Ranges.csxx) include `arange`,
  `linspace` and `logspace` with optional `dtype`, `device` and `requires_grad`.
  Following [TorchSharp](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Factories/Tensor.Factories.cs),
  `arange(6)` now produces Int64. Use `arange(6,dtype:float32)` for
  differentiable coordinates. Nonintegral arguments infer the default float
  type. Name a zero bound (`stop:0`) or a zero step (`step:0`) to avoid
  ambiguity with the nullable dtype parameter. See [the range tests](../tests/gpu/TorchRanges.csxx).
  In a scope, requesting an accelerator generates Int64, Int32 and exact
  integer coordinates in FP32 directly on its stream. A bounded Int64
  range can feed `index_select(0,ids)` without copying indices back to the
  host. Other range factories compute on the host and honor placement.
  `empty` returns zero-initialized storage. `tensor` copies input arrays.
  `from_array` and `as_tensor` with a one-dimensional array share the
  original storage on CPU if the dtype is unchanged. This applies to
  all ten real and boolean dtypes. A list is snapshotted, and `tensor(T[,])`
  copies in row-major order, retaining zero-length dimensions. `as_tensor(t)`
  returns an independently disposable alias if `t` needs no conversion.
  See [typed inputs](../libraries/TorchSharp/TensorInputs.csxx) and
  [examples](../tests/gpu/TorchInputs.csxx).
- [Tensor extensions](../libraries/TorchSharp/TensorExtensions.csxx) support
  `data.ToTensor(new long[] { rows, cols })` for all ten real and boolean
  dtypes. Set `doCopy:true` for an independent copy. A scalar can call
  `value.ToTensor(device:CUDA)`. `IntShape()` returns a read-only span,
  `shape.TotalSize()` multiplies dimensions and `dtype.ElementSize()` is
  measured in bytes. `AsParameter()` shares the tensor storage. Scalar
  conversions such as `ToInt64()` and `ToDouble()` accept a single element
  and convert to the requested type. See the [tests](../tests/gpu/TorchExtensions.csxx).
- [Views](../libraries/TorchSharp/Layout.csxx) include `view`, `transpose`, `t`,
  `T`, `mT`, `H`, `mH`, `adjoint`, `permute`, `swapaxes`, `swapdims`, `squeeze`, `unsqueeze`, `expand` and
  `broadcast_to`. `view` rejects incompatible strides. `reshape` and `flatten`
  copy only when needed. `clone` always copies. `contiguous()` packs a strided view.
- [Minimum and maximum](../libraries/TorchSharp/MinMax.csxx) support
  `var (values, indexes) = x.max(-1)`, `x.min(0).indexes`, `aminmax`,
  `amax`, `amin`, `maximum` and `minimum`. When an axis is specified,
  `min` and `max` save the first index and send its element the gradient.
  Global and multi-axis value reductions share the gradient across ties.
  `aminmax` runs two value reductions. An `out` argument must already have
  the exact shape and dtype. Integral and Float64 extrema use host storage.
- [Ranking](../libraries/TorchSharp/Ranking.csxx) includes `topk`, `kthvalue`,
  `sort`, `argsort` and `msort`. The original column breaks ties, including
  signed zeros and NaNs. An unspecified top-k order still returns sorted
  results. `torch.topk` uses `values/indices`, `Tensor.topk` uses
  `values/indexes`, and `Tensor.sort` uses `Values/Indices`.
  On the device, prefixes of up to 32 use a bounded list per lane.
  Longer prefixes merge two buffers of Int32 columns and gather the
  selected values and Int64 indices. Only the selected positions receive
  the gradient. Int64 and Float64 comparisons preserve precision on the host.
  See [ranking and backward tests](../tests/gpu/TorchRanking.csxx).
- [Ordered searches](../libraries/TorchSharp/Search.csxx) include
  `bucketize`, batched `searchsorted` with an optional Int64 sorter and
  `isin` with inversion. An unmodified device `argsort` carries its column
  bound. Arbitrary sorters are validated on the host before launch.
  The four device word widths preserve large integers, subnormals and
  signed zeros. A NaN query inserts at the end and never matches a set.
  Membership tests up to 32 keys scan directly. Larger sets sort first,
  which may require a host sort for integers and Float64. Mixed-type inputs
  may need host conversion. Neither membership path requires unique keys.
- [Histograms](../libraries/TorchSharp/Histogram.csxx) support explicit
  edges, uniform ranges, weights, density, `out` pairs and `histc`.
  Float32 deposits and unweighted or Float32-weighted `bincount` use
  shared device kernels. For pending device inputs larger than 16 bytes,
  [a bounded reduction](../libraries/TorchSharp/Kernels.Bounds.csxx)
  transfers just one pair of extrema to validate `bincount` indices or
  infer Float32 histogram ranges. This shape decision still synchronizes
  the stream. Other dtypes count on the host. The six managed histogram
  selectors return CPU tensors. As in the reference, `histc` is detached,
  while tracked histogram and weighted bincount results reject backward.
  See [the CSharpX tests](../tests/gpu/TorchHistogram.csxx).
- [Covariance, correlation and renormalization](../libraries/TorchSharp/Statistics.csxx)
  support separate frequency and observation weights, complex conjugation,
  arbitrary corrections and non-contiguous dimensions. The weight checks
  synchronize before forming the Gram matrix. The infinity-norm backward
  rule compares input-precision magnitudes with the accumulator-precision
  norm. The CPU reference uses a wider accumulator for ComplexFloat32,
  which can yield NaN gradients for a scaled row without an exact winner.
  For finite orders the scale and input derivatives combine before the
  final conversion to Half or BFloat16.
  See [the CSharpX tests](../tests/gpu/TorchStatistics.csxx).
- [Expert routing](../examples/TorchRouting/Program.csxx) reproduces the
  dimensions of the [tile-rs routing examples](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
  `nn.functional.topk_softmax(logits, k)` and
  `nn.functional.moe_routing(input, gate, k)` are CSharpX additions.
  The gate is `[hidden, experts]`. Both functions return `(weights, indices)`.
  Half and BFloat16 inputs use Float32 routing. For `1 <= k <= 8`,
  the device path normalizes the selected scores without writing a
  separate top-k values tensor. Small inference gates with both dimensions
  at most 256 fuse projection into the same kernel. Training keeps the
  matmul in the graph and scatters the softmax derivative to selected logits.
- [Expert execution](../examples/TorchExperts/Program.csxx) follows tile-rs
  examples 24 and 25. The additions below live in `torch.nn.functional`.
  `moe_token_permute(x, ids, E)` returns packed `[N*K,D]` tokens, an
  Int64 `[N,K]` inverse map and `E+1` exclusive boundaries. Repeated
  assignments and empty experts are valid. `moe_token_unpermute(y, restore,
  weights)` reduces back to `[N,H]`. Call `moe_expert_ffn` for one
  expert or `moe_experts(x, weights, ids, gate, up, down)` for all selected
  experts with gate/up `[E,D,F]` and down `[E,F,H]`. The device inference
  path handles FP32, Int64 IDs and at most 256 experts. It feeds the
  ordered route IDs straight into the gate/up projections and fuses down
  projection with the weighted sum. The example checks four launches
  including routing, a 135,168-byte reusable workspace and no extra
  transfers after inputs are resident. `scope.DeviceScratchBytes` sums
  scratch capacity. `scope.PeakDeviceBytes` includes live tensor blocks
  and scratch in this frame only. Training uses differentiable gathers,
  matrix multiplications and concatenation. Arbitrary IDs are checked on
  the host. Unmodified device routing results carry a checked upper bound.
- [Median and mode](../libraries/TorchSharp/OrderStatistics.csxx) use the
  stable rank order. A global median splits its derivative across ties.
  `median(dim)`, `nanmedian(dim)` and `mode(dim)` return values and indices.
  [Linear quantiles](../libraries/TorchSharp/Quantile.csxx) accept a scalar
  or 1D `q` of the same Float32 or Float64 dtype. The vector of quantiles
  becomes the leading dimension. Validation reads `q` on the host. The FP32
  device path keeps the sorted matrix resident, accumulates repeated samples
  and computes gradients for both inputs. `nanquantile` excludes NaNs unless
  an entire row is NaN. The default axis follows TorchSharp (`-1`).
- [Scans and logical reductions](../libraries/TorchSharp/Scans.csxx) include
  `prod`, `cumsum`, `cumprod`, `logcumsumexp`, `any`, `all` and `count_nonzero`.
  A single warp scans a row in chunks of 32 and carries the final lane to the
  next chunk. The A2/A3 implementation scans a row serially on each AIV core.
  Floating scans use FP32 device arithmetic for Float16, BFloat16 and Float32.
  Integer scans and Float64 run on the host. Products use an exclusive prefix
  and a backward recurrence for gradients, including inputs with multiple zeros.
  An explicit `create_graph:true` builds a differentiable graph per column.
  See [the tests](../tests/gpu/TorchScans.csxx) for zero and empty inputs.
- [Cumulative extrema](../libraries/TorchSharp/PrefixExtrema.csxx) return
  values and Int64 indices for `cummin` and `cummax`. The latest equal
  sample wins, including signed zeros. The latest NaN wins over every
  non-NaN. A 32-lane SIMT scan passes the winning index between chunks.
  A2/A3 split rows across AIV cores. Each winner owns an interval of
  output gradients. Its lane sums the interval without atomic writes.
- [Sampled data](../libraries/TorchSharp/Calculus.csxx) includes `diff` with
  optional endpoints, `gradient` with uniform signed integer spacing, first-
  and second-order edge stencils, `trapezoid`, `trapz` and `cumulative_trapezoid`.
  Pass `dim:` for a single derivative or `dims:` for ordered axes. Trapezoids
  accept a constant step, shared 1D coordinates or broadcastable coordinates.
  Gradients flow through both samples and coordinates. `nansum` skips NaNs
  without clamping infinities. An all-NaN slice has an undefined `nanmean`
  and undefined input gradients. Complex NaN reductions are unsupported.
- [Integer indexing](../libraries/TorchSharp/Indexing.csxx) returns a shared
  view, including rank-zero tensors for `x[i,j].item<float>()`. Negative
  indices, prefix selection, broadcast assignment, `select`, `narrow` and
  positive-step `slice` are supported. Gradients scatter to the input's
  logical coordinates. Multi-element copies into an expanded axis are rejected.
- [Tensor indices](../libraries/TorchSharp/AdvancedIndex.csxx) support
  `x[rows,cols]`, `x[mask]`, `index` and `index_put_` with optional accumulation.
  Integer index tensors broadcast together. A Bool mask consumes a matching
  prefix. Scalar integer indices return views. [Selection](../libraries/TorchSharp/Gather.csxx)
  includes `index_select`, `gather`, `take`, `take_along_dim`, `masked_select`,
  `nonzero`, `argwhere` and `where(condition)`. The host validates offsets
  (downloading pending indices when needed), then device kernels copy
  entire blocks without converting payloads. [Indexed updates](../libraries/TorchSharp/Scatter.csxx)
  include `scatter`, `scatter_add`, `index_add`, `index_copy`, `index_fill`
  and their trailing-underscore forms. FP32 addition and all four storage
  widths for copy run on device. Repeated updates are stable in source
  order. Copy takes the last occurrence and sends its gradient to every
  matching source, as in PyTorch. The in-place variants reject overlapping
  source storage and tracked updates outside `no_grad()`. A dense resident
  destination is updated on stream. Strided writeback and `index_put_` use
  the host. Indices are validated before writing.
  `scatter_add` widens FP16/BF16 to FP32 during reduction. `index_add`
  also widens on the first and last axes of rank > 1 when given Int64
  indices and unit alpha. Other low-precision cases round after each
  update. A non-unit alpha is multiplied in the storage dtype, so an
  architecture-specific fused multiply-add may round differently.
- [Joining and splitting](../libraries/TorchSharp/Joining.csxx) supports
  `cat`, `concat`, `concatenate`, `stack` on tensor arrays, `repeat` and
  the view operations `split`, `chunk`, `tensor_split`, `unbind`. Concatenation
  copies into a single destination and records each differentiable input
  occurrence for backward, including shared or empty tensors.
- [Generator](../libraries/TorchSharp/Generator.csxx) implements MT19937 in CSharpX.
  `manual_seed(long)` returns a wrapper for the process generator. An explicit
  `new Generator(42)` has an independent stream. `get_rng_state` and `set_rng_state`
  use the 5056-byte little-endian PyTorch CPU state, including the spare normal.
  [Sampling](../libraries/TorchSharp/RandomSampling.csxx) supports `rand`, `randn`,
  `randint`, `randperm`, `normal`, `random_`, `uniform_` and `normal_`.
  [Distributions](../libraries/TorchSharp/Distributions.csxx) adds `bernoulli`,
  `poisson`, `multinomial` and the in-place `bernoulli_`, `exponential_`,
  `geometric_`, `cauchy_` and `log_normal_`. Sampling once or without replacement
  uses exponential races and the existing divide and ranking kernels. Multiple
  draws with replacement use a normalized prefix sum per row. Identical scores
  follow the local top-k tie policy. Zero-mass rows are rejected.
  All backends generate random words on the host. Validating probabilities
  and sampling on the host can synchronize device inputs. The
  [reference tests](../tools/verify_torchsharp.py) use PyTorch CPU 2.14
  with `--group generator_sequences --group random_distributions`.
  Native CUDA Philox sequences can differ.
  [Dimension names](../libraries/TorchSharp/NamedDimensions.csxx) are retained
  through the supported factories, slices, axis permutations, broadcasting,
  pointwise operations and matrix products. Arbitrary reshapes can discard names.
- [Operations](../libraries/TorchSharp/Ops.csxx) include `matmul`, `mm`, `mv`,
  `dot`, `bmm`, broadcast `add/sub/mul/div`, `relu`, `t`, `transpose`, `sum`
  and `mean`. Tensor arithmetic accepts unary signs and binary `+ - * /` with
  tensors or numeric scalars on either side. Operators share autograd with
  the named functions. Batched matrix multiplication broadcasts leading axes. `bmm`
  requires two rank-three tensors with equal batch counts.
  [BLAS operations](../libraries/TorchSharp/Blas.csxx) include `inner`,
  `outer`, `ger`, `addr`, `addmv`, `addmm`, `addbmm` and `baddbmm`. A zero
  beta ignores nonfinite addend values and propagates a zero gradient.
- [Statistics](../libraries/TorchSharp/Statistics.csxx) implements `cov`,
  `corrcoef` and `renorm` on both `torch` and `Tensor`. Renormalization
  retains the selected axis and computes a norm over all other axes. Its
  backward pass combines the direct and norm gradients before rounding to
  the input dtype. Backward needs the input values. A write to the output
  under `no_grad()` is allowed unless another operation saved those values.
  Run `tools/verify_torchsharp.py` with `--group statistics_and_renorm
  --group renorm_precision --group renorm_history`. These operations
  can involve host data access, including weight validation.
- [Comparisons](../libraries/TorchSharp/Comparison.csxx) return Bool tensors.
  Use `x is null` for null tests and `object.ReferenceEquals(x, y)` for
  reference identity. `==`, `!=`, `<`, `<=`, `>` and `>=` compare elements.
  Use `&`, `|`, `^` and `~` for elementwise masks. `allclose` returns a scalar
  bool. `torch.where(mask, x, y)` reads x at true positions, y elsewhere.
  `x.masked_fill(mask, value)` replaces true positions. Backward sums
  broadcast gradients and checks that the condition was not modified.
  Same-type comparisons except FP64, Bool logic and the four byte widths
  of selection use [device kernels](../libraries/TorchSharp/DeviceMasks.csxx).
  [Integer maps](../libraries/TorchSharp/Kernels.Bits.Shared.csxx) run
  `& | ^ ~`, `bitwise_left_shift`, `bitwise_right_shift`, `gcd` and `lcm`
  in five integer storage types. Shift counts outside the result width
  produce zero for left shifts or the sign extension for right shifts.
  Mixed-type conversions and some strided inputs can stage through the host.
  [IEEE pointwise operations](../libraries/TorchSharp/Ieee.csxx) implement
  `copysign`, `nextafter`, `fmax`, `fmin`, `heaviside` and `nan_to_num`.
  The [word kernels](../libraries/TorchSharp/Kernels.Ieee.Shared.csxx)
  preserve signed zero and step through subnormal values in the storage
  format. Float64 bit operations run directly on the device. Complex
  replacements process both components and reject complex gradients.
- [Binary exponents](../libraries/TorchSharp/Exponents.csxx) include `frexp`,
  `ldexp` and `ldexp_`. One launch writes both the mantissas and their Int32
  exponents. Scaling real floating tensors by integer exponents normalizes
  subnormals and rounds ties to even in the storage format. This does not
  require a finite intermediate power of two. Non-integral exponents use
  `exp2` and multiplication. The Int32 exponents from `frexp` can be consumed
  directly by `ldexp` without staging.
- [Triangular solves](../libraries/TorchSharp/TriangularSolve.csxx) accept
  left or right systems, broadcast batch dimensions and implicit unit
  diagonals. A matching `@out` may be a strided view. [Cholesky](../libraries/TorchSharp/Cholesky.csxx)
  includes `cholesky_ex`, `cholesky_inverse` and `cholesky_solve`. An
  unchecked factorization returns Int32 status per batch. Zero means success.
  Positive values identify the first failing leading minor (one based).
  Checking the status requires synchronization on an accelerator. The real
  FP32 paths use one lane per factorization or RHS column. Real FP64 uses
  host arithmetic. All four operations support reverse mode.
- [LU](../libraries/TorchSharp/LU.csxx) supports rectangular packed
  factors, one-based Int32 pivots, unpacking and both orientations of
  `lu_solve`. [Linear solves](../libraries/TorchSharp/LinearSolve.csxx)
  include `solve_ex`, `inv_ex`, tensor systems and integer matrix powers.
  `info` records the first zero pivot per input matrix, independent of
  broadcast RHS batches. In an active device scope, unchecked FP32
  solves keep internal pivots on device. Checking status or validating
  externally supplied pivots may download them. Packed LU backward
  assumes a nonsingular leading square factor and locally fixed pivots.
- [Determinants](../libraries/TorchSharp/Determinants.csxx) compute
  `det`, `logdet` and `slogdet` in FP32 or FP64. The log path
  accumulates log magnitudes independently of permutation parity. For
  negative real determinants `logdet` gives NaN. `slogdet` still gives a
  real sign and log magnitude. Use both `create_graph:true` and
  `retain_graph:true` when differentiating the determinant twice.
- [QR](../libraries/TorchSharp/QR.csxx) implements `linalg.qr` with
  `linalg.QRMode.Reduced`, `Complete` and `R`. The last mode returns
  an empty Q. `geqrf` exposes packed Householder reflectors. Use
  `linalg.householder_product` or `orgqr` to form columns of Q, or
  `ormqr` for left and right products. QR backward requires full column
  rank in the leading square factor, and supports reduced QR and
  complete QR when rows do not exceed columns. Use `linalg.qr` for
  differentiation through the factorization. `geqrf` has no backward rule.
- [Singular value decomposition](../libraries/TorchSharp/SVD.csxx) supplies
  `linalg.svd` and `linalg.svdvals` for batches of real Float32 and Float64
  matrices. Both use a [shared Jacobi loop](../libraries/TorchSharp/Kernels.Spectral.Shared.csxx).
  The FP32 device path reads back one status per matrix. The host computes
  in double precision. Values are in descending order. The returned `Vh`
  is the transpose of the right factor. Check reconstruction and
  orthogonality, since equivalent vectors may differ in sign or in a
  repeated subspace. Only the leading `min(m,n)` columns participate in
  backward. Gradients of the singular vectors require separated singular
  values, and rectangular inputs must have full rank. The current path
  computes both factors even when only singular values are requested.
  Nonfinite input, an unrepresentable norm or failure to converge within
  64 sweeps reports an error.
- [Symmetric eigendecomposition](../libraries/TorchSharp/Eigh.csxx) exposes
  `linalg.eigh` and `eigvalsh`. Use `UPLO: 'L'` or `'U'` to select the
  source triangle. Real eigenvalues are ascending. Columns of the second
  result are the corresponding orthonormal eigenvectors. The FP32 device
  and double-precision host implementations share the symmetric Jacobi
  rotation loop. Eigenvector backward requires distinct eigenvalues.
- [General eigendecomposition](../libraries/TorchSharp/Eig.csxx) exposes
  `linalg.eig` and `eigvals` on square batches of float32, float64,
  complex64 and complex128. Both outputs are complex. The device path
  uses single precision, and reads back one status per matrix. The host
  uses double precision. Eigenvalues are unordered. Columns of the
  eigenvector matrix have unit length and arbitrary phase. Check
  `A V = V diag(w)` and use phase-independent losses. Eigenvector
  gradients require distinct eigenvalues and an invertible basis.
  `eigvals` skips the eigenvectors unless needed for backward. Invalid
  data or failure to deflate in 96 shifts signals an error.
- [Pivoted LDL](../libraries/TorchSharp/LDL.csxx) provides `ldl_factor`,
  `ldl_factor_ex` and `ldl_solve` in `torch.linalg` for real symmetric
  matrices. Only the lower triangle supplies data. The `LU` tuple field
  holds packed LD, with one-based Int32 pivots and equal negative pairs
  for 2×2 blocks. Unchecked factorization leaves status on the device.
  The solve validates pivots before indexing and reads back one status
  per output matrix. Backward is unsupported for these entries.
- [Least squares](../libraries/TorchSharp/LeastSquares.csxx) exposes
  `linalg.lstsq(input, other)` and the overload with `rcond`. All targets
  return the default CPU layout, with a batched solution, Int64 rank of
  the original input, empty residuals and empty singular values. The
  reduced SVD projects the RHS directly. Rank decisions near the threshold
  may differ from pivoted QR. The legacy `torch.lstsq(B,A)` expects two
  matrices and full rank. It returns the packed QR or LQ and the complete
  overwritten RHS, including transformed residual rows for tall matrices.
- [Rank and pseudo-inverse](../libraries/TorchSharp/PseudoInverse.csxx)
  support `linalg.matrix_rank`, `linalg.pinv`, `matrix_rank` and `pinverse`.
  A value is kept only if its magnitude exceeds both the absolute
  tolerance and the relative tolerance times the largest magnitude.
  Tensor tolerances broadcast over the batch axes. Real symmetric inputs
  can use the lower triangle with `hermitian: true`. The signed eigenvalues
  are inverted after applying the cutoff. Backward uses the constant-rank
  Moore-Penrose derivative. No derivative is defined for a cutoff change.
- [Matrix norms](../libraries/TorchSharp/MatrixNorms.csxx) cover
  `linalg.matrix_norm`, `linalg.norm` and `linalg.cond`. Matrix order can be
  ±1, ±2, ±infinity, `"fro"` or `"nuc"`. Axes are ordered and may be
  nonadjacent. With no order or axes, `linalg.norm` reduces all entries.
  The spectral and nuclear paths require Float32 or Float64. The default
  condition number and order −2 use the ratio of extreme singular values
  and accept rectangular matrices. Other orders use square matrices.
  The nuclear condition number uses the sum of the singular values and
  the sum of their reciprocals. Inverse-based orders propagate a failed
  factorization as infinity for each affected matrix.
- [Matrix exponentials](../libraries/TorchSharp/MatrixExp.csxx) share
  `matrix_exp` across tensor, `torch` and `torch.linalg` calls. The real FP32
  path uses batched matrix products and solves. Only the column-sum norm
  per matrix is read back to choose scaling. FP64 uses host operations.
  BF16 inputs accumulate in FP32. The reverse pass extracts the upper
  right block of a doubled matrix exponential, so allow workspace for a
  matrix with four times as many elements. Complex inputs are unsupported.
- [Contractions](../libraries/TorchSharp/Contractions.csxx) include
  `tensordot` with counts, paired axes or separate axis arrays, `kron`,
  `vdot`, `linalg.vecdot`, `linalg.cross`, `vander` and `linalg.vander`.
  `chain_matmul` and `linalg.multi_dot` choose a matrix-chain order using
  the shapes. `multi_dot(IList<Tensor>)` snapshots references before reshaping the endpoints.
  The `IEnumerable<Tensor>` overload remains available.
  `cross` takes a tensor for each operand.
  [Complex arithmetic](../libraries/TorchSharp/ComplexMath.csxx) uses
  four real products for complex `matmul`, including batched inputs.
  `vdot` conjugates its first input and `dot` preserves both operands.
  `abs`, `angle`, `sgn`, elementary functions, comparisons, `where`, `sum`
  and `mean` operate on paired lanes. Ordering and complex ReLU are rejected.
  The `complex_arithmetic` group checks both components and gradients.
  `torch.matmul`, `mm` and `mv` use `target:`. `bmm` uses `batch2:`.
  [BLAS updates](../libraries/TorchSharp/Blas.csxx) include `addmm_`,
  `addmv_`, `addr_`, `addbmm_` and `baddbmm_`. An addend may broadcast
  only for an out-of-place product. A zero beta ignores its values.
  These operations compose existing products, reductions, indexing and
  view updates. A matrix multiply and its addend may use separate launches.
- The GPU driver selects [device kernels](../libraries/TorchSharp/Device.csxx)
  for nonempty matrix products, including vectors and broadcast batches.
  Matching batch prefixes or a singleton operand use one `TileBatchMatmul`
  call or its `T`, `LeftT` or `BothT` variant, with two batch counts after M, K, N.
  NVIDIA and Ascend 950 stride the grid Y dimension across batches. A2/A3
  use [aclnnBatchMatMul](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnBatchMatMul.md)
  with rank-three ND descriptors. A shared 2D weight uses one taller
  product when the rows of A can be merged. A physical [B,K,M] transpose
  keeps the batch axis. A partial broadcast with two nontrivial batch axes
  uses the [four-extent overload](#dense-matrix-tiles) for FP32, FP16 and BF16.
  FP64 uses a separate [CSharpX kernel](../libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx)
  with double-precision multiplication and accumulation. For this nonempty
  device path, integer matrices require explicit CPU placement.
  Higher-rank partial broadcasts of FP32, FP16 and BF16
  use individual device calls with offsets, visible as `CSXX_MATMUL_OFFSETS`
  with tracing. A strided view may require packing. Complex products
  compose real products. These rules do not guarantee device residency
  for other operations or storage types.
  [Pointwise](../libraries/TorchSharp/Pointwise.csxx) add, sub, mul, div, neg,
  abs, exp, log, sqrt, square, sigmoid and ReLU use tile entries. Broadcast
  expansion uses host packing or a device gather. Nonempty sum, mean, softmax
  and log_softmax call [row kernels](#row-reductions-and-normalization).
  [Multi-axis reductions](../libraries/TorchSharp/Reductions.csxx) accept
  negative dimensions and `keepdim`. For example,
  `x.sum(new long[] { 0, -1 }, keepdim: true, type: float32)` reduces the
  first and last axes in one pass after packing when necessary. Repeated
  axes are rejected. Empty dimension lists reduce all axes. Integral sums
  default to Int64. For an integral mean, request a floating output type.
  [Wide reductions](../libraries/TorchSharp/WideReduction.csxx) keep
  nonempty integer sums and Float64 sums and means on device. Each pass
  combines up to 512 elements and alternates two scratch buffers. Integer
  addition wraps modulo 2^64. Reassociation may affect the last bits of
  floating sums. Only the last pass divides by the original sample count.
  An exact `int dim` overload keeps `sum(0)` on axis zero even though
  the integer literal zero can also convert to `ScalarType?`.
  [Log reductions](../libraries/TorchSharp/LogReductions.csxx) provide
  `logsumexp` on a single axis or an array of axes. Empty reductions
  return negative infinity. The loss operators `nn.functional.cross_entropy`
  and `nn.functional.nll_loss` accept class indices with optional weights.
  Unsmoothed FP32 cross entropy uses one row tile with a single output
  per label. For unweighted loss, bounded int64 results such as
  `argmax` with ignore_index outside their range stay on device.
  Other labels are checked on the host, including 64-bit ignored IDs.
  This can synchronize device-generated targets. The first derivative
  reuses a fresh softmax allocation. Higher-order derivatives retain a
  differentiable expression. Probability targets, label smoothing and
  reduced-precision cross entropy use tensor operations. FP16 and BF16
  last-axis log-softmax round the sum and log as in the
  [ATen CPU implementation](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/LogSoftmaxKernelImpl.h).
  FP64 follows the host path. Check `classification` in the numerical
  oracle and `--loss-only` in `tools/verify_gpu_rows.py`.
  All 21 loss factories in the pinned [TorchSharp loss declarations](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Losses.cs)
  have [CSharpX modules](../libraries/TorchSharp/LossModules.csxx) and functional forms.
  Use `nn.Reduction.Mean`, `nn.Reduction.Sum` or `nn.Reduction.None`. Code written
  against the earlier experimental `TorchSharp.Reduction` can add
  `using static TorchSharp.torch.nn;` for the short form. Replace the previous
  non-generic `TorchSharp.Modules.Loss` with `TorchSharp.Loss<Tensor,Tensor,Tensor>`
  for a two-input loss. `nn.KLDivLoss()` uses logarithmic targets by default.
  The factory `nn.HingeEmbeddingLoss()` defaults to margin 1, the constructor
  and `functional.hinge_embedding_loss` default to 0. The Gaussian NLL factory
  uses `1e-8f` and the functional form uses `1e-6f`.
  [Pointwise losses](../libraries/TorchSharp/PairMath.csxx) fuse FP32
  unreduced values and each requested first derivative into separate tiles.
  Broadcast packing, weights, reductions, label checks and higher-order
  graphs can require additional operations. BCE range and Gaussian variance
  checks read back a scalar. Half precision retains rounding after each
  operation for BCE, KL and the log products. `logit`, `logit_`, `xlogy`,
  `xlogy_` and `special.xlog1py` include domain and zero-multiplier cases.
  [Real functions](../libraries/TorchSharp/RealMath.csxx) include inverse
  trigonometric and hyperbolic functions, `exp2`, `log2`, `log10`,
  `sinc`, `signbit`, `deg2rad` and `rad2deg`. The two-argument TorchSharp
  `arctan(y,x)` follows `atan2(y,x)`. Dense FP32 uses single-input tiles
  and both orientations of row broadcasting for `atan2`. The derivative
  graph retains the zero mask for `sinc`. At zero its first derivative is
  zero and its second is NaN under the PyTorch 2.14 convention. A tracked
  non-leaf can use `asinh_`, `acosh_` and `atanh_` in the forward pass,
  but backward through those in-place operators raises an exception.
  Use the out-of-place spelling when the gradient is needed.
  [CTC](../libraries/TorchSharp/CTCLoss.csxx) accepts real FP32 or FP64
  log probabilities, concatenated or padded targets and per-example lengths.
  It validates indices on the host. FP32 on a device scans the expanded
  labels in both directions. Above 64 labels each launch spans up to 32 frames
  with 64 output states per item and bounded overlap. FP64 uses the host.
  CTC and class margins reject unsupported second derivatives. Try
  `csxx gpu run examples/TorchLosses --backend cpu --release -- --profile`.
  [Compiler notes](gpu-compiler-next.zh-CN.md#p035-损失函数的舍入边界和-ctc-分块)
  give the state layout, dispatch counts and oracle commands.
  [Variance and standard deviation](../libraries/TorchSharp/Moments.csxx)
  accept the same dimension arrays plus pairs and triples. For example,
  `var (variance, avg) = var_mean(x, (0, 2), unbiased: false, keepdim: true);`
  reduces the two axes in one joint launch after packing. `std_mean`, `std`
  and `var` default to sample statistics. FP16 and BF16 use FP32 internally,
  FP64 runs on the host. For compatibility the instance `var_mean` array
  and span overloads name their first field `std`. It always contains
  variance, including in the global static overload. Tuple deconstruction
  avoids that spelling difference. Backward reuses the saved mean and takes
  zero standard deviation to have zero subgradient on constant rows.
  Noncontiguous axes are packed on device for resident inputs. Random
  generation, empty contractions and some composite operators run on the host.
  Backward uses the same dispatch for its tensor operations.
  By default each call uploads distinct inputs once and downloads the output.
  Ascend initialization and shutdown on the selected device span a call or the outermost
  [device scope](#device-lifetime).
- Mixed slice/tensor index syntax and general Python or LibTorch archive
  serialization remain outside the implemented surface.

## Precision and type conversions

[Run the precision example](../examples/TorchPrecision/Program.csxx) with
`csxx run examples/TorchPrecision --release` or
`csxx gpu run examples/TorchPrecision --backend cpu --release`.
Use the same project on the NVIDIA and Ascend backends.

```csharp
using var scope = NewDisposeScope();
var x = randn(32, 64, dtype: float16, device: CUDA, requires_grad: true);
var w = ones(64, 16, dtype: float16, device: CUDA);
var loss = matmul(x, w).relu().@float().mean();
loss.backward();
```

- [ScalarType](../libraries/TorchSharp/DType.csxx) uses the TorchSharp numeric
  identifiers. Tensor storage supports `Float32`, `Float16`, `BFloat16`,
  `Float64`, `Int64`, `Int32`, `Int16`, `Int8`, `Byte` and `Bool`.
  The affine quantization factories also produce `QInt8`, `QUInt8` and `QInt32`.
  Unsupported formats throw at creation or conversion. The default for
  random floating tensors is float32. [Typed factories](../libraries/TorchSharp/NumericFactories.csxx)
  infer the storage type from CSharpX scalars and arrays. The
  [typed tensor inputs](../libraries/TorchSharp/TypedInputs.csxx) include
  rank 2, 3 and 4 rectangular arrays in all ten real storage types.
  They preserve zero-length dimensions and take a row-major snapshot.
  `tensor` copies arrays. [Array inputs](../libraries/TorchSharp/ArrayInputs.csxx)
  accept `System.Array` in the ten real types, with rank 1 through 32.
  `from_array` and `as_tensor` share compatible CPU storage. A dtype change
  or device transfer gives independent storage. `frombuffer` exposes a
  bounded, flat CPU window. As in the pinned
  [managed factory](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Factories/Tensor.Factories.cs#L352)
  and [native implementation](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/Native/LibTorchSharp/THSTensorFactories.cpp#L211),
  count and offset are measured in source elements. The dtype requests a
  numerical conversion. A negative count takes the suffix. The start must
  identify an existing element, including when count is zero. The window's
  first visible element has storage offset zero. Retain the original array
  for writes, since `values` can be a packed copy for partial windows.
  FP16/BF16
  transfers and offsets count two bytes per element. Scoped dense conversions
  use device kernels. The host `values` projection of a reduced type is a copy.
- `to_type`, `type_as`, `to`, `half`, `bfloat16` and `@float` propagate
  gradients back in the input type for floating results. Integer and boolean
  tensors cannot require gradients. `item<T>()` and `ReadCpuValue<T>(index)`
  require the exact storage type. `item()`, `values` and `GetValue` return
  FP32 projections that can lose precision. Use `item<long>()` for Int64.
  Matrix operands must have matching dtypes. FP16/BF16 arithmetic uses
  FP32 working values and rounds results to the promoted type. Optimizer updates
  and some composite operators perform additional intermediate rounding.
- [Tensor.data<T>()](../libraries/TorchSharp/TensorData.csxx) returns a
  [TensorAccessor<T>](../libraries/TorchSharp/TensorAccessor.csxx). On CPU,
  index and copy operations observe view offsets and strides. One index
  selects a logical element in row-major order. Multiple indices are
  coordinates. Writes invalidate saved gradients. An accelerator accessor
  owns a CPU snapshot. Dispose it after use. `ToArray`, `CopyTo`, `CopyFrom`,
  spans, enumeration and typed equality are available. The accessor uses a
  content hash, so avoid mutating it as a dictionary key. `ToNDArray()`
  copies the logical values into independent `System.Array` storage.
  Scalars become a one-element `T[]`. Ranks 1–32 preserve dimension
  lengths, including zero. Cast the result back to its concrete type,
  for example `(float[,,])accessor.ToNDArray()`. The `Equals(object)`
  override uses the same logical sequence as typed equality, including
  when the receiver is stored in an `object` variable.
- Most [integer and FP64 math](../libraries/TorchSharp/NumericOps.csxx)
  runs on the host. Integer arithmetic preserves 64-bit values, integer sums
  default to Int64 and true division defaults to Float32. Double storage and
  basic arithmetic, matmul and row reductions retain FP64. Device copies and
  gathers support these formats on all targets. Composite operators using
  `values` may still round to FP32. The [tests](../tests/gpu/TorchNumeric.csxx)
  include overlapping aliases, signed boundaries and integers above 2^53.
- The example checks two 6-element uploads (24 bytes total) and a single
  4-byte loss download before backward. The Python oracle checks shape, type
  and every scalar, including broadcasted shared-weight gradients.

## Device selection

The [placement example](../examples/TorchDevice/Program.csxx) runs on each backend.
In a `csxx gpu` application, a common idiom is

```csharp
using var scope = NewDisposeScope();
torch.Device selected = torch.cuda.is_available() ? CUDA : CPU;
var x = randn(7, 5, device: selected);
var w = ones(5, 2, device: selected, requires_grad: true);
var loss = matmul(x, w).relu().cpu().sum();
loss.backward();
```

- `device("cuda:0")`, `device(DeviceType.CUDA, 0)` and `device(0)` target the
  selected accelerator API. NVIDIA and Ascend both use logical CUDA ordinals.
  `torch.cuda.backend` reports the compiled target. Ascend builds also accept
  `npu` and `ascend` strings. Use `torch.cuda.set_device(i)` on the calling thread
  before opening a scope for a nondefault ordinal. Cross-device peer transfers
  are unavailable. Close scopes before switching devices.
- `torch.cuda.device_count()` and `torch.cuda.is_available()` probe the
  selected hardware runtime. Both ordinary native execution and the CPU
  simulator report zero physical accelerators. The explicit simulator
  permits logical CUDA placement for testing. A regular host program rejects it.
  `torch.cuda.is_cudnn_available()` is false. The seed helpers share the host RNG.
- `tensor.cuda()`, `cpu()`, `to(device)`, `to(other)`, `to("cuda")` and
  `to(DeviceType.CPU)` retain first-order gradient edges when copying.
  An explicit CPU operand keeps supported computations on the host. Mixing
  explicit CPU and accelerator tensors requires a transfer except for CPU
  scalars. Without a device argument, eligible operations follow the compiled
  target. `is_cuda`, `device_type` and `device_index` report logical placement.
  Physical residency is separate. Outside a scope, results are host staged.
  `non_blocking` is a hint. Current host transfers are synchronous. The
  `disposeAfter` option is rejected when true.
- Validate both paths with
  `python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --scoped --device CUDA`
  and repeat with `--device CPU`. Use real vendor backends for performance testing.

## Device lifetime

Run `csxx gpu run examples/TorchResident --backend cpu --release` or choose a
vendor backend. The [example](../examples/TorchResident/Program.csxx) uses
`using (var scope = NewDisposeScope()) { ... }`. The GPU path uploads one 31×31
matrix, passes device addresses along `matmul → relu → softmax → sum`, and
copies just four bytes to the host. A regular `csxx run` stays on the CPU.

- [Scopes](../libraries/TorchSharp/DisposeScope.csxx) maintain an ordered stream,
  pinned host staging and reusable input buffers. Nested scopes share the stream.
  Their counters are separate. `StreamSynchronizations` counts explicit waits in
  the scope allocator, excluding driver-internal waits and the A2/A3 ACLNN wait
  required before releasing the matrix workspace.
- [Dense views](../libraries/TorchSharp/Resident.csxx) borrow storage at a byte
  offset. A host read of a view may download the entire backing tensor once.
  Exposing a mutable backing array invalidates the device mirror for all aliases.
  `is_device_resident` describes a mirror, not a proof of a valid lifetime.
- [Strided views](../libraries/TorchSharp/DeviceViews.csxx) on the device
  reuse the stream's input slots for gathers. Contiguous, reshaped and cloned
  copies have independent storage when a copy is needed. Broadcast reads,
  slices and non-final row reductions use the same path. `DevicePacks` counts
  logical strided copies and `DevicePackBytes` counts their output bytes.
  [TorchViews](../examples/TorchViews/Program.csxx) projects a nonzero-offset
  257-token window in two sequence-major caches. Its GPU path reads them
  in place and downloads only the 1,088-byte attention result.
- [Tensor lifetimes](../libraries/TorchSharp/Lifetime.csxx) follow
  `CurrentDisposeScope` on both CPU and device. Each view gets its own
  disposable handle. Move a result and the storage needed by its backward
  graph with `x.MoveToOuterDisposeScope()`. For an independent host result
  use `x.cpu().DetachFromDisposeScope()`. Detaching materializes shared
  mirrors on the host. A disposed handle remains invalid even when a sibling
  view keeps the allocation alive. Use `IsInvalid` to inspect the handle.
- [Scope operations](../libraries/TorchSharp/ScopeItems.csxx) include
  `Attach`, `Detach`, `MoveToOther`, `DisposeEverythingBut` and manual
  registration of other `IDisposable` objects. `DisposablesView` is an array
  snapshot. `DisposeScopeManager.Statistics` counts constructors and explicit
  disposal, including library intermediates. CSharpX has no finalizer that
  updates these counters for unreachable unscoped handles. `LiveDeviceBytes`
  counts registered output buffers. Storage saved for derivatives can stay
  allocated until scope exit. Close in reverse order on the same physical
  thread and avoid spanning `await`. Tasks with independent heaps use
  separate managed scopes even if they run on the same worker.
- Growing a scratch slot with queued work preserves the original address
  until the stream's next normal synchronization. `DeviceScratchBytes`
  includes retired buffers until that fence. On allocation pressure,
  reclaim after a wait and retry at the exact requested size. A host
  overwrite of an existing active buffer still waits for pending reads.

### Splitting and joining views

`diagonal` appends a shared, strided axis. `torch.linalg.diagonal`
defaults to the final two dimensions. `diag` copies the diagonal of a
matrix and embeds a vector in a fresh matrix. `diagflat`, `diag_embed`,
`trace` and `diagonal_scatter` support backward through the selected
entries. The `diagonal_ops` oracle checks arbitrary axes, offsets, empty
and transposed layouts. Quantized input is unsupported.

`tril`, `triu` and `nn.functional.causal_mask(scores, offset)` process the
last two axes of each batch. The causal form keeps columns up through
`row + offset` and fills the rest with negative infinity. Device kernels
preserve unmasked bits, including 64-bit integer payloads, without
building a full Boolean mask. `tril_indices` and `triu_indices` count
the selected coordinates before allocating the row-major int32 or int64
result on the host and can upload it to a requested device.

For device add, subtract, multiply and divide, a shared operand can
cover a full contiguous suffix of the broadcast shape. For example,
`[B,H,S,D] + [1,1,S,D]` reads one row of length `S*D` via `TileLoadRow`.
`[B,H,S,D] + [H,1,D]` requires the general broadcast path. A strided
row can be packed once. The gradient retains the original operand order,
including `alpha` on the second operand and reductions over repeated axes.

[AxisJoining](../libraries/TorchSharp/AxisJoining.csxx) provides `hstack`,
`vstack`, `dstack`, `column_stack`, `row_stack`, `block_diag`, `atleast_1d`,
`atleast_2d` and `atleast_3d`. The three `atleast_*` functions on `torch`
return a sequence as in TorchSharp. The instance methods return one tensor.
Integer section counts in `hsplit`, `vsplit` and `dsplit` require equal
sections. Use `tensor_split` for uneven sections or a vector of cut points.

Inside a disposal scope, `cat` and `stack` on resident tensors of one dtype
copy complete contiguous suffixes directly on the stream. Leading dimensions
must form a constant row stride for a pitched copy. Transposed or expanded
inputs can instead use a stream-ordered scratch allocation. The operation
preserves each input's autograd edge even for repeated aliases. Mixed types
and host-backed inputs use the general promotion path.

## Train a model

[Multihead attention](../libraries/TorchSharp/MultiheadAttention.csxx) accepts
`[length, batch, features]` or unbatched `[length, features]` inputs. It
uses one packed projection for a repeated Q/K/V object, a paired projection
for shared K/V, and separate weights for custom `kdim` or `vdim`. In
`nn.MultiheadAttention` a true entry in `attn_mask` or `key_padding_mask`
blocks a key. In functional scaled dot product attention true allows a key.
`.call(q,k,v)` returns a `Tuple<Tensor,Tensor>` containing the result and
the head-averaged weights. With `need_weights:false` the module uses SDPA,
and the second tensor has `IsInvalid` set. The unmasked evaluation path
can use online attention under `no_grad()`.

[Transformer](../libraries/TorchSharp/Transformer.csxx) composes sequence-first
post-normalization encoder and decoder stacks with ReLU or GELU, residual
dropout and a final normalization on each stack. Standalone
`nn.TransformerEncoder(layer,n)` and `nn.TransformerDecoder(layer,n)`
clone their prototype without advancing the random generator. The layers
start with identical parameter values in separate storage. Call `.to(device)`
on the enclosing module to move all registered parameters. The
[module test](../tests/gpu/TorchTransformerLayers.csxx) exercises cloning,
masks, evaluation, interface dispatch and backward. Run
`tools/verify_torchsharp.py` with `--group multihead_attention --group transformer_layers`
to compare outputs, input gradients and named parameter gradients to PyTorch.

[`nn.RNNCell`, `nn.GRUCell` and `nn.LSTMCell`](../libraries/TorchSharp/RecurrentCells.csxx)
accept a feature vector or a batch matrix. Use `cell.call(x)` for a zero
initial state, `cell.call(x,h)` for RNN/GRU and `cell.call(x,(h,c))` for
LSTM. `weight_ih`, `weight_hh`, `bias_ih` and `bias_hh` are registered in
state-dictionary order. The [tile-rs recurrent examples](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
separate the projections, gates and state update. Here both projections
use dense trainable matrices. [GRU](https://docs.pytorch.org/docs/2.14/generated/torch.nn.GRUCell.html)
uses reset, update and candidate rows. The reset gate multiplies the
hidden projection including its bias. [LSTM](https://docs.pytorch.org/docs/2.14/generated/torch.nn.LSTMCell.html)
uses input, forget, candidate and output rows. Both returned states are
differentiable. `--group recurrent_cells` checks all named parameter
gradients against CPU PyTorch with identical weights.

[`nn.RNN`, `nn.GRU` and `nn.LSTM`](../libraries/TorchSharp/RecurrentScan.csxx)
accept `[time, batch, input]`, `batchFirst:true` or an unbatched
`[time, input]` sequence. State order is layer-major then direction.
Each direction projects all inputs with one linear operation before the
loop. Dropout applies between layers during training. `flatten_parameters()`
checks the lifetime and preserves optimizer references. These kernels do
not require a separate vendor weight buffer.

[`nn.utils.rnn`](../libraries/TorchSharp/PackedSequence.csxx) supports
`pack_padded_sequence`, `pad_packed_sequence`, `pack_sequence` and
`pad_sequence`. Pass CPU integer lengths and `enforce_sorted:false` for
unsorted inputs. A stable counting sort builds the live batch sizes and
the inverse permutation. Packed scans process only the active prefix and
restore the original batch order for final states and unpacked outputs.
Padding never contributes a gradient. `batch_sizes` and returned lengths
stay on CPU. The other metadata follows the data device. Run
`--group recurrent_layers --group packed_sequences` in
[`verify_torchsharp.py`](../tools/verify_torchsharp.py) to compare dense,
ragged and bidirectional outputs, both final states and input/parameter
gradients against PyTorch.

[`DeviceRecurrent`](../libraries/TorchSharp/DeviceRecurrent.csxx) fuses
the FP32 GRU or LSTM gates and their first derivatives using grouped maps.
Cells with two biases use `TileLoadGroupRow` to read the projected
biases inside the gates. Both projection gradients also feed the
corresponding bias reductions. A sequence under `no_grad()` can take
the same path. For a trainable input bias, the sequence keeps a single
batched bias operation and reduction across all time steps. A cell with
only one bias falls back to a separate bias operation.
LSTM emits two dense state planes and shares the same gradient between
the two projected inputs. `create_graph:true` recomputes the gates using
differentiable operations. Other dtypes use the composed path. Rectangular
slice adjoints use a zero fill and pitched device copy. A non-unit slice
with multiple outer rows can still take the host path.

The [recurrent test](../tests/gpu/TorchRecurrent.csxx) counts submissions
after placing the inputs and parameters. These are CPU executor counts,
including copies and the reduction that seeds backward. The measurement
uses three rows, 17 input features and 65 hidden features.

| Cell | Composed forward / backward | Fused forward / backward | Fused backward uploads / downloads |
|---|---:|---:|---:|
| GRU | 22 / 46 | 3 / 18 | 1 / 0 |
| LSTM | 20 / 52 | 3 / 24 | 1 / 0 |

Use `verify_gpu_rows.py --grouped-only` and `verify_gpu_mlir.py` to
compare eight gate kernels with finite differences at seven widths.
Use `verify_torchsharp.py --group recurrent_higher --group device_slice_gradients`
for higher derivatives, shared states and slice adjoints.

`nn.Linear`, `nn.LayerNorm`, `nn.RMSNorm` and `nn.Embedding` accept
`device` and `dtype` at construction. [Embedding](../libraries/TorchSharp/Embedding.csxx)
uses Int32 or Int64 token IDs of any rank and appends one feature dimension.
`nn.Embedding_from_pretrained` defaults to a frozen shared weight when no
conversion is requested. A new embedding zeros its padding row. A pretrained
one retains its value. Both skip that row in backward. `max_norm` modifies
each selected row at most once after validating every index. Optional
`scale_grad_by_freq` divides each gradient contribution by that token's
frequency in this invocation. Lookup reuses device block selection. The
frequency table and renormalization run on the host. The dense FP32
gradient kernel handles padding and frequency divisors in the same pass.
`sparse:true` raises `NotSupportedException`.

[`nn.EmbeddingBag` and `nn.EmbeddingBag_from_pretrained`](../libraries/TorchSharp/EmbeddingBag.csxx)
accept fixed-width rows or a flat vector with ordered offsets. Supply an end
sentinel with `include_last_offset:true`. `EmbeddingBagMode.Mean` excludes
padding from its divisor. Empty bags return zeros. `Max` saves the first
winner per column. `Sum` also differentiates `perSampleWeights`. As in the
[TorchSharp binding](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/EmbeddingBag.cs),
negative module `padding_index` disables padding. The additional
`nn.functional.embedding_bag` interprets `padding_idx:-1` as the last row.
Int32 and Int64 both work for fixed and variable lengths.

Building on [tile-rs row gathering](https://yijunyu.github.io/ascend-rs-docs/zh/print.html),
[`BagReduce`](../libraries/TorchSharp/Kernels.csxx) reads selected rows
directly into a per-column reduction. Device execution avoids the intermediate
tokens-by-width tensor. FP16, BF16 and FP32 share FP32 accumulation, while
FP64 uses the host. The backward kernels scatter into a dense table, optionally
count occurrences for frequency scaling, and compute sample gradients by dot
product. Arbitrary IDs, offsets and `max_norm` require host validation.
Fixed-width indices with a proven device range can stay on device. Sparse
gradients, frequency scaling for max and higher derivatives are unsupported.

Run `csxx run examples/TorchTrain --release` or select a device using
`csxx gpu run examples/TorchTrain --backend nvidia --release`. The
[training example](../examples/TorchTrain/Program.csxx) fits a line from zero
weights in 24 steps. It checks both parameters and the mean square error.

- [Autograd](../libraries/TorchSharp/Autograd.csxx) supports reverse mode,
  explicit upstream gradients, `retain_grad()`, `retain_graph`,
  accumulation at leaves, `detach()` and `zero_grad()`. All paths sharing
  a tensor contribute before its derivative is applied. Saved inputs have
  version checks for view, `SetValue` and optimizer writes. Direct writes through
  `values` or an external array bypass these checks. Avoid them while a graph
  is live. Release happens on backward unless `retain_graph: true` is passed.
- [Multiple roots and higher derivatives](../libraries/TorchSharp/Reverse.csxx)
  use `autograd.grad(outputs, inputs, grad_outputs)` and
  `autograd.backward(tensors, grad_tensors, inputs: targets)` with `IList<Tensor>`.
  `grad` retains the `Tensor[]` overload for array callers. Duplicate roots and shared paths
  contribute once per edge. Requested gradients are returned in input order.
  `allow_unused: true` yields `null` for a disconnected input. `grad` leaves
  ordinary leaf gradients alone. Non-leaves with `retain_grad()` accumulate.
  With `create_graph: true`, derivative rules use recorded tensor operations.
  Pass `retain_graph: true` to `grad` when the derivative needs to traverse
  the original forward graph again. The
  [reverse graph test](../tests/gpu/TorchReverse.csxx) checks three derivatives
  of a cubic. `tools/verify_torchsharp.py --group reverse_derivatives` checks
  products with a Hessian through matmul, softmax, slicing and repeated gathers.
  This does not guarantee higher derivatives for every operation. A nested
  `using var guard = autograd.detect_anomaly();` checks backward outputs for
  NaNs and reports the operation and element index. This can read device data
  on the host. Forward stack traces are unavailable.
- [Arithmetic updates](../libraries/TorchSharp/Arithmetic.csxx) include
  `add_` with optional scalar scale, `sub_`, `mul_`, `subtract_` and
  `torch.multiply_`. They return the same handle, preserve view storage,
  and reject unsafe casts, shape expansion of the destination and partial
  overlaps. A dense resident FP32 destination can reuse the same tile for
  reading and writing, including row broadcasts. For a differentiable
  non-leaf the library snapshots the prior value and rebinds its gradient
  edges. [Updates through tracked views](../libraries/TorchSharp/ViewUpdates.csxx)
  of a non-leaf record an indexed write on the original base. Earlier
  sibling views and later consumers see the updated storage. The map
  groups aligned contiguous runs. A transposed or diagonal view may
  require one logical offset per element and a full base snapshot.
  A tracked leaf, its views and a separate operand whose graph already
  depends on the destination are still rejected. A saved value overwritten
  by a self-multiply fails during backward. See [arithmetic tests](../tests/gpu/TorchArithmetic.csxx)
  and [view mutation tests](../tests/gpu/TorchViewUpdates.csxx).
- [Division and residues](../libraries/TorchSharp/Division.csxx) accept
  `div` and `divide` with `RoundingMode.None`, `trunc` or `floor`, plus
  `true_divide`, `floor_divide`, `fmod`, `remainder` and in-place variants.
  Rounded `div` has zero gradients. Backward through `floor_divide` raises
  an error, as verified against [PyTorch 2.14](https://docs.pytorch.org/docs/2.14/generated/torch.div.html)
  in the local reference environment. A nonzero `fmod` result follows the dividend
  sign. A nonzero `remainder` follows the divisor. The FP32 kernel handles
  either row broadcast direction. Integer quotients and residues on GPU
  use Int64 intermediates for UInt8 and signed 8/16/32/64-bit inputs. The
  [tests](../tests/gpu/TorchDivision.csxx) check values beyond 2^53 and
  distinguish signed zeros. An integer divisor tensor needs a four-byte
  status transfer and stream synchronization before an update is visible.
  A checked host scalar normally avoids both. Zero divisors and an
  unrepresentable Int64 quotient raise exceptions before changing the
  destination. Mixed storage casts may stage data on the host.
- [Powers](../libraries/TorchSharp/Power.csxx) implement scalar and tensor
  exponents in `pow` and `pow_`. Negative integral scalars on integral
  bases raise an error. Negative entries in an integral tensor use the
  integer result for each base, including parity at -1. Products keep
  their low bits without a floating point conversion. FP32 supports a
  scalar kernel argument, either row broadcast direction and dense pairs.
  Scalar ±0.5 uses the square root or reciprocal square root. Tensor
  exponents have independent broadcast-reduced gradients. An exponent
  requiring a gradient also needs the saved output during backward.
  `float_power` promotes both operands to Float64 or ComplexFloat64.
  `float_power_` requires the destination to have that exact type.
  [Logarithmic sums](../libraries/TorchSharp/PairMath.csxx) use a stable
  shifted formula for `logaddexp` and `logaddexp2`. One launch-wide bool
  selects the base in the real FP32 forward and derivative tiles.
  The natural-base version also accepts complex arguments.
  See [power edge cases](../tests/gpu/TorchPower.csxx) and
  `tools/verify_torchsharp.py --group tensor_powers`.
- [Three-input operations](../libraries/TorchSharp/Compound.csxx) include
  `addcmul`, `addcdiv`, `lerp` and their in-place tensor methods. Each
  dense FP32 operation uses a single tile launch. `lerp` can also load
  a weight row directly. Other repeated rows use one indexed kernel.
  Half and bfloat16 paths use FP32 arithmetic and round the result to
  storage. `addcmul` also handles five integer dtypes. `addcdiv` rejects
  two integer division operands. The [lerp expression](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/Lerp.h)
  switches endpoints at absolute weight 0.5. Endpoint dtypes must match.
  Only a rank-zero weight can use a different dtype. See
  [compound tests](../tests/gpu/TorchCompound.csxx) and `--group compound_pointwise`.
- [Gradient recording](../libraries/TorchSharp/GradMode.csxx) is local to
  a physical thread. Use `using (no_grad()) { parameter.copy_(value); }`,
  `enable_grad()`, `set_grad_enabled(mode)` and `is_grad_enabled()`.
  Explicit factory flags still apply. A shared-storage view keeps its flag
  without adding an edge. Dispose guards in reverse order on their original
  thread. A guard is not a task context, so avoid spanning suspension points.
- [Initializers](../libraries/TorchSharp/Init.csxx) cover the 18 names in
  [TorchSharp nn.init](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Init.cs).
  `nn.init.CalculateFanInAndFanOut(weight)` returns a named tuple. Kaiming,
  Xavier, Glorot, constant, Dirac, identity, normal, uniform, sparse,
  orthogonal and truncated normal fills run under `no_grad()`, preserve views
  and update the storage version. Linear and convolution reset directly in
  the parameter dtype. Truncation follows the two rejection paths in
  [PyTorch 2.14](https://github.com/pytorch/pytorch/blob/v2.14.0/torch/nn/init.py).
  Orthogonal initialization uses host Householder QR. These initializers
  can synchronize a device tensor. Run the `initializers` group of the
  numerical oracle to check draws and both generator states.
- [Scalar](../libraries/TorchSharp/Scalar.csxx) retains 64-bit integer payloads
  for `Tensor.ToScalar()`, `fill_(Scalar)` and `nn.init.constant_`.
  Implicit conversions accept real primitives, Half, BFloat16 and
  `(float,float)` and `System.Numerics.Complex`. A nonzero imaginary
  component cannot be filled into real storage.
- [Fourier transforms](../libraries/TorchSharp/Fourier.csxx) expose
  all 22 declarations in the pinned `torch.fft` namespace. Use
  `fft.fft_(x)` for the forward transform and `fft.ifft(y)` for its inverse.
  The trailing underscore follows TorchSharp's naming for a method inside
  a class named `fft`. The operation returns a new tensor. For an odd
  real signal length, pass that length to `irfft` to recover the original.
  The [engine](../libraries/TorchSharp/FourierEngine.csxx) supports
  complex64 and complex128 and corresponding real input, with integral
  inputs promoted to FP32. Half and BFloat16 transforms are not available.
  Complex64 device passes share a [Stockham stage](../libraries/TorchSharp/Kernels.Fourier.Shared.csxx)
  with the host. The latter computes in FP64, including for complex64 input.
  Twiddle generation is on the host. The `fourier` differential group covers
  spectra, frequencies, shifts and reverse mode.
- [Complex views](../libraries/TorchSharp/ComplexViews.csxx) support
  `complex64` and `complex128` with two adjacent real lanes. Use
  `item<(float,float)>()` or `item<System.Numerics.Complex>()` for a
  scalar. CPU `as_tensor` and `from_array` preserve the caller's storage.
  `tensor` copies it. `view_as_complex` requires a final axis of length
  two with unit stride, even outer strides and an even storage offset.
  `conj()` aliases both lanes. `conj().imag` is a signed writable view.
  Call `resolve_conj()` before `view_as_real()` on a conjugated tensor.
  Complex outputs need explicit complex gradient seeds.
  [Complex storage tests](../tests/gpu/TorchComplex.csxx) exercise
  borrowed arrays, subranges, transfers, adjoints and rejected layouts.
  The `complex_views` differential group also checks random draws and RNG
  state. Device copies use [unsigned lane kernels](../libraries/TorchSharp/Kernels.Complex.csxx)
  to preserve FP64 data without requiring native FP64 arithmetic.
- [Modules](../libraries/TorchSharp/Modules.csxx) include Linear, Sequential,
  ReLU, Tanh, Sigmoid, Softmax, LogSoftmax, Flatten and Dropout. Use
  `nn.Parameter(t)` for a trainable leaf sharing storage. Shared parameters
  are returned once by Sequential. Training mode controls dropout.
- [Dropout](../libraries/TorchSharp/Dropout.csxx) includes elementwise,
  1D, 2D, 3D, alpha and feature alpha forms. The host generator draws
  once per element or channel. The input can stay on device for the
  multiply and optional shift. Evaluation, zero probability, unit
  probability and empty tensors consume no draws. The functional alpha
  variants default to evaluation. As with `copy_`, use `no_grad()` to
  modify a tracked tensor in place. The `dropout_masks` comparison checks
  outputs, gradients, a transposed view and the final generator state.
- [GELU](../libraries/TorchSharp/Gaussian.csxx) uses the Gaussian integral by
  default. `nn.GELU(TorchSharp.Modules.GELU.Approximate.tanh)` selects the
  cubic tanh approximation. `nn.functional.quick_gelu(x)` uses the separate
  1.702 sigmoid formula from [tile-rs](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
  `torch.special` exposes `erf`, `erfc`, `erfcx`, `erfinv`, `ndtr`, `ndtri`,
  `expit`, `softmax` and `log_softmax`. The static `torch.erfinv` computes the
  inverse like `Tensor.erfinv()` and PyTorch. The [pinned TorchSharp forwarding
  method](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.PointwiseOps.cs#L700)
  calls `input.erf()` in that revision.
- [Bessel and Airy](../libraries/TorchSharp/Bessel.csxx) support `torch.i0`,
  `i0_` and all 16 related `torch.special` methods. Only the I0/I1 pair
  and their exponentially scaled forms track gradients. The longer
  `modified_bessel_i*` names expose the separate nondifferentiable operations.
  A [shared kernel](../libraries/TorchSharp/Kernels.Bessel.Shared.csxx)
  computes in FP32 on device. Half and BFloat16 inputs round once at output.
  This avoids a length-dependent BF16 result seen with CPU PyTorch's `i0e`
  scalar tail. Double inputs use FP64 on host. Regenerate the scaled amplitude
  tables with `python3 tools/generate_bessel.py` (mpmath 1.3.0) or pass
  `--check` to compare them with the checked-in tables.
- [Gamma and zeta](../libraries/TorchSharp/Gamma.csxx) implement
  `lgamma`, `digamma`, `polygamma`, `mvlgamma` and their in-place variants.
  `igamma` and `igammac` are the lower and upper regularized integrals.
  `torch.special` supplies the corresponding names and Hurwitz `zeta`.
  Incomplete gamma and zeta support gradients for the second argument.
  Requesting a derivative of the shape or exponent raises an error.
  The [shared implementation](../libraries/TorchSharp/Kernels.Gamma.Shared.csxx)
  uses FP32 on device and FP64 on host. Near very large gamma shapes
  the single-precision transition retains PyTorch's `log1p` rounding.
  The test report also prints `max(abs(actual-reference)/max(1,abs(reference)))`
  to give absolute differences near poles some context.
- [Special functions](../libraries/TorchSharp/Special.csxx) include
  `entr`, `sigmoid`, `sigmoid_`, the four Chebyshev families and their
  shifted variants, both Hermite conventions, Laguerre and Legendre.
  [The shared polynomial kernel](../libraries/TorchSharp/Kernels.Orthogonal.Shared.csxx)
  broadcasts the argument and order, truncates finite orders toward zero
  and returns zero for negative integer orders. Nonfinite or out-of-range
  positive orders yield NaN. Polynomial outputs are untracked. Float32
  inputs can stay on device, float64 uses the host, and integral inputs
  promote to float32. The optional `out` accepts strided destinations.
- [In-place updates](../libraries/TorchSharp/InPlace.csxx) on a dense
  resident FP32 tensor reuse the allocation. `nn.functional.gelu(x, inplace:true)`
  returns a distinct alias. `copy_` between resident tensors of equal dtype
  can gather and scatter views on device. Shared storage takes a snapshot
  on the same stream. Tracked destinations require `no_grad()`. See
  [TorchGelu](../tests/gpu/TorchGelu.csxx) for version checks.
- [Gated activations](../libraries/TorchSharp/Activations.csxx) include
  `nn.SiLU`, `nn.GLU`, `nn.Mish` and `nn.LogSigmoid`. Use
  `nn.functional.silu_mul(gate, up)` to combine the two projections of a
  SwiGLU layer. One map evaluates the sigmoid and both products before
  rounding back to the storage dtype. The two input gradients reduce over
  broadcast dimensions separately. See [TorchGates](../tests/gpu/TorchGates.csxx).
- [Piecewise activations](../libraries/TorchSharp/ActivationFactories.csxx)
  include ELU, CELU, SELU, ReLU6, LeakyReLU, RReLU, Hardtanh, Hardsigmoid,
  Hardswish, Threshold, both shrink operators, Softsign, Tanhshrink,
  Softplus, Softmin and Softmax2d. PReLU registers a learnable scalar or
  channel weight. RReLU uses the midpoint slope in both modes, following
  the three-argument [TorchSharp binding](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/Native/LibTorchSharp/THSTensor.cpp).
  [TorchActivation](../examples/TorchActivation/Program.csxx) checks
  three FP32 maps and their gradients without intermediate downloads.
  With `create_graph:true` derivatives use tensor operations. Hardsigmoid
  rejects second derivatives as in PyTorch 2.14. Reduced Softsign and
  Tanhshrink round the intermediate denominator and tanh output.
- [Channel normalization](../libraries/TorchSharp/ChannelNorm.csxx) exposes
  `nn.BatchNorm1d/2d/3d`, `nn.InstanceNorm1d/2d/3d`, `nn.GroupNorm`,
  `nn.LocalResponseNorm` and their `nn.functional` counterparts. The modules
  register affine parameters and persistent running statistics with
  `state_dict`. BatchNorm accepts `momentum = null` for a cumulative average.
  Training uses population variance for the output and Bessel correction
  within each contributing row for the running variance. Evaluation uses
  the running state when available. See [TorchChannelNorm](../examples/TorchChannelNorm/Program.csxx)
  for a four-way check with independent scalar reference calculations.
  Pass `-- --profile` to inspect the measured region after inputs become
  resident and before downloading outputs. Four FP32 channel tiles cover
  training, evaluation, input and affine gradients. The CPU device model
  submits six operations for the example, including the batch counter and
  running statistics. See [the lowering and measurements](gpu-compiler-next.zh-CN.md#p030-跨批次归约直接读-ncs不物化广播和转置).
- [Clamp](../libraries/TorchSharp/Clamp.csxx) supports scalar and broadcast
  tensor bounds, `clip`, `clamp_min`, `clamp_max` and in-place forms.
  Following [PyTorch 2.14](https://github.com/pytorch/pytorch/blob/v2.14.0/torch/csrc/autograd/FunctionsManual.cpp#L1345-L1428),
  scalar bounds exclude ties in backward. Ordered tensor bounds split
  ties equally. Equal bounds retain the input derivative at equality.
  Reversed bounds send the gradient to the upper bound. Earlier PyTorch
  builds can differ here. The library still requires `no_grad()` to
  mutate a tracked non-leaf.
- [Distances and norms](../libraries/TorchSharp/Distances.csxx) include
  `cdist` with all three `compute_mode` options, `dist`, `norm`,
  `linalg.vector_norm`, `nn.CosineSimilarity`, `nn.PairwiseDistance` and
  `nn.functional.normalize`. For Euclidean distance the default switches to
  matrix multiplication above 25 points on either side. Choose
  `compute_mode.donot_use_mm_for_euclid_dist` to avoid cancellation for
  nearly identical vectors. Half and BF16 inputs accumulate in FP32.
  [TorchVq](../examples/TorchVq/Program.csxx) implements the
  [tile-rs vector quantization example](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
  `nn.functional.vq_distance(x,book)` returns squared distances.
  `nn.functional.vector_quantize(x,book)` returns the chosen vectors and Int64
  indices. Argmin breaks ties by first occurrence. Gradients for selected codes
  accumulate into the codebook. There is no straight-through gradient for x.
- [Convolution](../libraries/TorchSharp/Convolution.csxx) covers `nn.Conv1d`,
  `Conv2d`, `Conv3d` and their `ConvTranspose` counterparts, including groups,
  dilation, batched and unbatched inputs and optional bias. Functional calls
  accept spatial arrays in 2D and 3D, modules accept tuples. Use
  `nn.Conv2d(4, 8, (3, 5), stride: (1, 2), padding: (1, 2), groups: 2)`.
  `nn.functional.conv2d_padding` accepts `Padding.Same` with stride 1. Use
  `nn.functional.pad` for explicit trailing-dimension pairs in reverse axis
  order. Constant, reflection, replication and circular padding are available.
  [TorchConv](../examples/TorchConv/Program.csxx) checks a channels-last
  pointwise convolution in one matrix dispatch. General convolutions use
  [unfold and fold](../libraries/TorchSharp/Fold.csxx). These materialize
  `B * Cin * kernel_volume * output_volume` elements for forward convolution,
  or `B * Cout * kernel_volume * input_volume` for transposed convolution.
  Half and BF16 windows preserve bits on extraction and sum overlaps in FP32.
  Float64 window operations run on the host.
- [FractionalMaxPool2d and FractionalMaxPool3d](../libraries/TorchSharp/FractionalPool.csxx)
  take a kernel and exactly one output size or ratio. Each plane receives
  two or three samples from the shared generator. Source order is W,H
  for [2D](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/FractionalMaxPool2d.cpp)
  and D,H,W for [3D](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/FractionalMaxPool3d.cpp).
  The last window ends at the input boundary even for one output.
  The first pass uploads the samples and computes FP32 values and Int64
  winners together. The reverse pass bounds possible intervals and
  checks saved indices. It consumes no random numbers. The second
  derivative gathers from the same winners. The seed sequence follows
  CPU PyTorch. Each vendor's native RNG can produce a different sequence.
- [Pooling](../libraries/TorchSharp/Pooling.csxx) handles fixed and adaptive
  average and max pooling in one to three dimensions. Both functional and
  module forms accept an optional batch. Use `forward_with_indices` or the
  `_with_indices` function to retain plane-local Int64 positions.
  [TorchPool](../examples/TorchPool/Program.csxx) uses max pooling followed by
  global adaptive averaging in two device dispatches. A saved max index is
  reused for the transpose and higher derivatives. A2/A3 split independent
  output blocks over AIV cores. Reduced precision uses FP32 bridge buffers
  and rounds the gradient contributions and overlap updates to storage
  precision. Float64 runs on the host. The standalone TorchSharp
  `avg_pool2d_backward` defaults to stride 1. Autograd always uses the
  actual forward stride. The 3D backward defaults to the kernel dimensions.
  [MaxUnpool and LP pooling](../libraries/TorchSharp/PoolExtensions.csxx)
  compose existing scatter and tensor operations. Pass `output_size` for
  odd dimensions. Scatter currently validates the indices on the host and
  picks the last source at a collision. Upstream permits nondeterministic
  results for repeated unpool indices. Use distinct winners for portability.
- [Affine grids and grid sampling](../libraries/TorchSharp/Vision.csxx)
  support NCHW and NCDHW. One homogeneous basis is shared across the
  batch. Grid coordinates are ordered x,y,z. Nearest uses ties to even.
  Bilinear uses eight neighbors for 3D. `GridSampleMode.Bicubic` is a
  2D extension to the pinned TorchSharp enum. Zero, border and reflection
  padding include coordinate derivatives. As in the
  [documented grid convention](https://docs.pytorch.org/docs/2.14/generated/torch.nn.functional.grid_sample.html),
  a NaN coordinate means -1. Some CPU implementations instead propagate
  NaN for linear filtering. Input gradients use atomic adds on SIMT and
  one grid-exclusive serial launch per chunk on A2/A3. Floating-point
  accumulation order may differ. Coordinate gradients reduce channels
  in a fixed order. FP64 uses the host. FP16/BF16 use FP32 bridge buffers.
  Double backward through sampling explicitly fails.
  [TorchGrid](../tests/gpu/TorchGrid.csxx) checks identities, alias-free
  output, overlapping gradients, ties, singleton depth and device residency.
- [Pixel and channel shuffles, Identity and Bilinear](../libraries/TorchSharp/Shuffle.csxx)
  share view, layout-copy and matrix operations with the rest of the
  library. Identity returns an alias. Pixel shuffle returns separate
  storage even for factor one. For zero-sized batches the inverse uses
  the saved input shape, including cases where ATen 2.14 rejects the
  gradient. [One-hot encoding](../libraries/TorchSharp/OneHot.csxx)
  accepts Int64 labels. With a known upper bound such as a fresh
  `argmax` and enough classes, encoding is one launch with no readback.
  For unknown device labels it reads one Int64 for range validation or
  width inference. See [TorchShuffle](../tests/gpu/TorchShuffle.csxx).
- [Upsample and interpolate](../libraries/TorchSharp/Interpolation.csxx)
  accept one to three spatial axes. Nearest, nearest-exact, linear,
  bilinear, bicubic and trilinear share the same CSharpX geometry on
  NVIDIA and Ascend. Area delegates to adaptive average pooling. See
  [the PyTorch reference](https://docs.pytorch.org/docs/2.14/generated/torch.nn.functional.interpolate.html)
  for the mode, scale and alignment conventions. A resident FP32 pass
  needs one launch, plus one for antialias normalization. The transpose
  gathers the contributing output ranges without atomics. Reduced types
  use FP32 device computation. Antialiasing supports 2D FP32, FP64 and
  byte images. FP64 uses the host path. Byte interpolation uploads one
  packed coefficient table for linear or cubic filtering and rounds each
  axis independently. [TorchResize](../tests/gpu/TorchResize.csxx)
  checks device residency, byte ties and the adjoint on a non-square image.
- [Rounding](../libraries/TorchSharp/Rounding.csxx) supports `round` with
  positive and negative decimals, `trunc`, `fix`, `floor`, `ceil`, `frac` and
  their in-place methods. [Torch rounding](https://docs.pytorch.org/docs/2.14/generated/torch.round.html)
  resolves midpoint ties to even. Use `nearbyintf` on the device. CUDA `roundf`
  resolves them away from zero. Fractional part passes through the gradient.
  The other five operations have zero derivative.
- [Affine quantization](../libraries/TorchSharp/Quantization.csxx) provides
  `quantize_per_tensor(input, scale, zero_point, qint8)`,
  `quantize_per_channel(input, scales, zero_points, axis, quint8)`,
  `dequantize`, `int_repr` and the five scalar or channel parameter accessors.
  FP32 input becomes a typed integer payload. `int_repr()` copies those
  bytes. Scalar reads on a quantized tensor project to FP32.
  A channel reshape must keep the channel coordinate intact.
  Integer zero points are added after rounding, floating channel offsets
  before rounding. Both `fake_quantize_per_tensor_affine` and
  `fake_quantize_per_channel_affine` save a mask before saturation for the
  input gradient. Parameters are host snapshots, so resident parameter tensors
  require a read at construction. Weight-only `nn.functional.linear` uses
  the fused projection for symmetric QInt8 weights with a scalar or axis-0
  scale and floating tile input. Other quantizers materialize a float weight.
  The TorchSharp .NET binary record only carries dtype, shape and bytes.
  Use `destination.Load(reader)` with the original quantization parameters.
  [Tests](../tests/gpu/TorchQuantized.csxx) cover this case and strided views.
- [Weight-only INT8](../examples/TorchInt8/Program.csxx) adds the CSharpX
  extensions `var (q, s) = nn.functional.quantize_weights(weight)` and
  `nn.functional.dequant_linear(x, q, s, bias)`. Each row of `[N,K]` has
  one FP32 scale, with 127 signed levels per side and round-to-nearest-even.
  A zero or entirely nonfinite row uses scale 1. NaNs encode as 0 and
  infinities saturate. The projection accumulates in FP32, reusing each
  signed byte across up to four rows of `[...,K]`. It preserves FP32,
  FP16 or BF16 input type after optional bias. Only the floating input,
  scales and bias can receive gradients. Backward materializes float codes.
  `tools/verify_gpu_rows.py --quantized-only` checks the emitted loop bodies
  and memory traffic on host models. See the
  [compiler notes](gpu-compiler.zh-CN.md#int8-权重与投影) for the tile ABI.
- [Decode projections](../libraries/TorchSharp/Projection.csxx) use
  `nn.functional.silu_projection(x, gate, up)` or `silu_projection(x, gate_up)`
  with two [N,K] weights or one stacked [2N,K] weight. This CSharpX extension
  fuses two dot products and the SiLU product in a single dispatch for one to
  eight dense FP32 rows without gradient recording. Training, strided inputs
  and other real formats retain the two `linear` operations and `silu_mul`.
  `DisposeScope.Dispatches` counts calls to `BeginDispatch`, which may submit
  more than one physical kernel. [TorchProjection](../tests/gpu/TorchProjection.csxx)
  checks the allocation count, submissions and differentiable path.
- [Custom modules](../libraries/TorchSharp/Module.csxx) derive from
  `nn.Module<Tensor,Tensor>` or its two- to six-input siblings. Call
  `RegisterComponents()` after initializing child module and `Parameter`
  fields. The compiler visits those instance fields, including private ones.
  Register properties, ordinary collection elements and buffers explicitly. See the
  [shared-weight test](../tests/gpu/TorchModule.csxx) for a trainable example.
  Named queries return arrays with named members and support deconstruction.
  `parameters()` returns `Tensor[]` to retain the identity of explicit tensor
  arguments to `Linear`. Disposing a module releases its registry and prevents
  `call`. Shared children and the device allocation scope have separate lifetimes.
- [Registered containers](../tests/gpu/TorchContainers.csxx) include
  `nn.ModuleList<T>`, `nn.ModuleDict<T>`, their non-generic factory overloads,
  `nn.ParameterList` and `nn.ParameterDict`. Each shares its ordered entries
  with the module registry. Inserting or removing a list item renumbers the
  following keys. Dictionary entries retain insertion order. State dictionaries
  retain shared paths, and parameter enumeration deduplicates by identity.
  Use `nn.Sequential(("dense", linear), ("relu", nn.ReLU()))` for named
  layers. Value tuples, `System.Tuple<string,nn.Module<Tensor,Tensor>>`
  and enumerable inputs are accepted. `seq[((int?)0,(int?)2)]` preserves
  names and shares the selected layers. Its integer indexer now returns the
  upstream `nn.IModule<Tensor,Tensor>`. The one- to six-input module classes
  implement the corresponding nested interfaces.
  Enumeration uses snapshots. The containers implement generic `IEnumerable`
  and expose the collection operations directly. BCL `IList` and `IDictionary`
  casts, live enumerator invalidation and `System.Range` slicing are pending.
- [Module placement](../libraries/TorchSharp/ModulePlacement.csxx) uses ordinary
  CSharpX extension methods. With `using TorchSharp;` and `using static TorchSharp.torch;`,
  `Linear same = layer.to(CUDA, float16).cpu();` preserves the concrete type of
  `layer` (import `TorchSharp.Modules` for `Linear`). Use `.to(device)`,
  `.to(type)`, `.to(other)`, `.cuda()`, `.cpu()`, `.half()`, `.bfloat16()`,
  `.@float()` or `.@double()`. The transfer stages each unique backing store
  before publishing it to registered parameters, gradients and all buffers.
  Integral and boolean buffers keep their dtype. Requesting an integer module
  dtype throws. Complex buffers retain their paired layout when transferred
  between devices or when their real lanes change between FP32 and FP64.
  Selecting a complex module dtype directly is unsupported. Old views keep their original
  offsets and strides. Optimizers keep the same parameter objects. New resident
  weights use the active disposal scope. Recasting a resident weight inside an
  inner scope preserves the original owner's lifetime. See the
  [migration tests](../tests/gpu/TorchModulePlacement.csxx). The overloads
  accept `non_blocking`. Host staging and CPU reads can still synchronize.
  `_to` is public here because the compiler lacks `protected internal`.
- [state_dict](../libraries/TorchSharp/StateDict.csxx) exposes live parameter
  and persistent buffer references, including every name of a tied weight.
  Clone entries for an independent snapshot. `load_state_dict` checks keys
  and shapes before copying under `no_grad()`, supports `string[] skip` and
  returns deconstructible missing and unexpected key lists.
- [Module checkpoints](../libraries/TorchSharp/ModuleIO.csxx) support `save`,
  `load`, `save_state_dict` and `nn.Module.Create<T>`. See the binary format below.
- [Losses](../libraries/TorchSharp/Losses.csxx) include MSE, L1, cross entropy
  and binary cross entropy with logits. Class indices use integer-valued
  float32 tensors in this subset. Dense targets use the logits' shape.
- [Optimizers](../libraries/TorchSharp/OptimizerFactories.csxx) accept parameters
  and named parameters. `torch.optim.Optimizer` exposes `parameters()`, `zero_grad()`,
  `LearningRate`, `step(closure)` and `Dispose()`. SGD with momentum and Nesterov,
  Adam and AdamW with optional AMSGrad, Adagrad, Adadelta, RMSProp, ASGD, Rprop,
  Adamax, NAdam and RAdam have single-pass updates per dense resident FP32
  parameter. `AdamW` follows TorchSharp's default `weight_decay=0`. Set it
  explicitly for decoupled decay. Missing gradients skip the update and state
  clock. State buffers stay with the parameter across shorter gradient scopes.
  Strided parameters, overlapping parameter/gradient storage and other floating
  dtypes use a host path. LBFGS runs fixed-step two-loop recursion and requires
  a closure. Scalar convergence tests synchronize with the device. Parameter
  groups, optimizer serialization and line search remain out of scope here.
  Run `csxx gpu run examples/TorchOptimizer --backend cpu --release -- --profile`
  to check the training loop and its communication counters.

An optional comparison tool uses CPU PyTorch on matching input values.
From a source checkout with PyTorch installed, run
`python3 tools/verify_torchsharp.py target/debug/csxx`. It compares the host
and reference executor by default. Use `--backend nvidia`, `--backend ascend`
or `--backend ascend-a2` to qualify one device against the same cases.

### TorchSharp binary checkpoints

```csharp
using TorchSharp;
using static TorchSharp.torch;

var model = nn.Linear(8, 4);
model.save("linear.dat");
var restored = nn.Linear(8, 4);
restored.load("linear.dat");
```

This is the [TorchSharp module format](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Module.cs#L874-L1059).
Each entry has a .NET UTF-8 string key and a [tensor record](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/TensorExtensionMethods.cs#L396-L551).
The entry count, byte lengths, type codes, rank and dimensions use unsigned
LEB128. The payload uses little-endian storage bits. Use `Tensor.Save` or
`TensorExtensionMethods.Load(reader)` for a single record. The lowercase
LibTorch archive functions use a separate format. There is no pickle
interpreter in this reader.

- Passing a file path or a Stream gives the method ownership of the stream.
  Pass your own `BinaryReader` or `BinaryWriter` with `leaveOpen: true` for
  nested records. `WriteBytesToStream` and `ReadBytesFromStream` handle raw
  bytes without a header and leave the stream open.
- `string[] skip` filters saved keys or skips matching records on input.
  Strict file loading still compares the file count to the whole state.
  Use `strict: false` for a partial file. `loadedParameters` reports whether
  each key exists on the destination, including skipped keys.
- The [tensor reader](../libraries/TorchSharp/TensorIO.csxx) checks the
  complete metadata and available bytes before applying a seekable file.
  It stages one payload at a time, preserves references to existing model
  parameters and invalidates stale device mirrors. Concurrent file changes
  or I/O errors during the second pass can still interrupt the load.
  Non-seekable input stages all selected tensors before applying them and
  limits an individual payload to Int32.MaxValue bytes.
- The ten current storage types support scalars, empty axes and strided
  views. The tensor format does not store an autograd graph, strides, a
  module constructor, an optimizer or a device ordinal.

`python3 tools/verify_torchsharp_checkpoint.py target/debug/csxx` builds
an independent .NET 10 BinaryWriter fixture without restoring packages.
The test compares file bytes, all FP16 and BF16 bit patterns, signed zero,
large integers, UTF-8 keys and two multi-byte shape prefixes. The test
can also take `--backend nvidia`, `--backend ascend` or `--backend ascend-a2`.

## Attention and feature normalization

Two CSharpX extensions support token-by-token inference from the
[tile-rs design](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
The [cache regression](../tests/gpu/TorchKV.csxx) covers the complete sequence.

```csharp
using var scope = NewDisposeScope();
using var guard = no_grad();
nn.functional.rotary_tables(2048, 128, out Tensor cos, out Tensor sin, device: CUDA);
var cache = new nn.KVCache(2048);
// q, k and v have shape [batch, heads, 1, 128] at each step.
var query = nn.functional.rotary_embedding(q, cos, sin, cache.length);
cache.append(nn.functional.rotary_embedding(k, cos, sin, cache.length), v);
var context = nn.functional.scaled_dot_product_attention(query, cache.keys, cache.values, enable_gqa: true);
```

`TileRotary(x,cos,sin,y,rows,sequence,width)` rotates split-half pairs in
FP32, with a shared `[sequence,width/2]` table for all heads. Pass the table
window starting at the desired position. Each kernel owns both channels
of a pair. Exact in-place use is allowed, partial overlap is rejected.
The library uses a separate output, converts FP16 and BF16 for computation,
and switches to a differentiable graph when any operand requires gradients.

For adjacent channels, pass `interleaved:true` to `rotary_embedding`,
`mla_prepare`, `mla_decompress_q` or `mla_compress_kv`. This matches
example 10 of [tile-rs](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
`TileRotaryInterleaved` and `TileMlaPrepareInterleaved` use the same
arguments as their split-half variants. On A2/A3 each core reuses
byte offsets across rows and performs the permutation locally with
[Ascend C Gather](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0092.html).
The interleaved tile uses 45,056 bytes of scratch for up to 1,024 pairs.
Use one layout consistently when constructing a cache and its queries.

`KVCache` allocates on the first append. It preserves all leading axes and
allows a separate value width. Each append issues two pitched D2D copies if
the cache is resident. The storage belongs to the first append's scope.
Use `MoveToOuterDisposeScope()` before exiting a nested creation scope.
`clear()` resets length and retains storage. Exposed prefixes are views.
Use `clone()` for an independent snapshot. The cache is inference-only.
After appending one or more tokens, call `cache.attend(query, enable_gqa:true)`
to align the queries with the **last** L keys. This makes one attention
dispatch on the supported inference path even when a prefix already exists.
The standard SDPA causal flag continues to start at position zero.

[TorchMla](../examples/TorchMla/Program.csxx) follows the four MLA stages
in the [tile-rs examples](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
These are extensions under `torch.nn.functional`. The projection weights
are right-hand matrices `[in,out]`. Given rotary tables of width R/2,
`mla_decompress_q` normalizes a compressed query before projecting it and
rotates the last R channels. `mla_compress_kv` projects first, normalizes
only the first C channels and rotates the last R. For the packed `[C|R]`
layout call `mla_attention_packed(q,k,R)`. Its default scale is `1/sqrt(C)`.
Supply `value` to override the default view of key content. The separate
input variant `mla_attention(qc,qr,ckv,kr,v)` concatenates the score inputs.

```csharp
using var cache = new nn.MLACache(capacity, R);
// Inside the loop, with no_grad() and an active device scope
var q = mla_decompress_q(mla_compress_q(x, downQ), upQ, cos, sin, cache.length);
var kv = mla_compress_kv(x, downKV, cos, sin, cache.length);
cache.append(kv);
var context = cache.attend(q);
```

`nn.MLACache` keeps one allocation. Values are a prefix view of each key
row with a row stride of C+R. Each resident append copies one pitched block.
Read `storage_bytes` for its capacity in bytes. Dispose the cache after the
last use of its views. Training uses the composed operations without a cache.

`nn.functional.scaled_dot_product_attention` accepts an optional `scale`
following [PyTorch](https://docs.pytorch.org/docs/2.14/generated/torch.nn.functional.scaled_dot_product_attention.html).
Omitting it selects `1/sqrt(query.size(-1))`. Explicit values, including
zero and negative scales, apply before masking in both the differentiable
path and the streaming inference kernel.

[TorchAttention](../examples/TorchAttention/Program.csxx) projects Q, K and V
in one linear operation and splits the result into two heads using views.
It checks the first causal row and backpropagates through a residual connection.

```sh
csxx run examples/TorchAttention --release
csxx gpu run examples/TorchAttention --backend nvidia --release
csxx gpu run examples/TorchAttention --backend ascend --release
csxx gpu run examples/TorchAttention --backend ascend-a2 --release
```

[LayerNorm and RMSNorm](../libraries/TorchSharp/Normalization.csxx) normalize
one or more trailing dimensions. Their weights and optional LayerNorm bias
are trainable. [Inference](../libraries/TorchSharp/DeviceNorm.csxx) uses
`TileRmsNorm` or `TileLayerNorm` for FP32 buffers on a single stream.
Reduced precision casts to FP32 for the calculation. Bias without weight and
calls requiring gradients use differentiable primitives. The CSharpX extension
`nn.functional.add_rms_norm(x, residual, shape, weight, out Tensor sum, eps:1e-6)`
also returns the residual sum. FP32 inference computes both outputs in
`TileAddRmsNorm`. No input buffer may overlap a write. NVIDIA and Ascend SIMT
cache at most eight numbers per lane while the Ascend A2/A3 vector version
reserves 32,800 bytes of UB. All versions use the statistics of the whole row,
including when it spans more than one 2,048-element chunk.

[Scaled dot product attention](../libraries/TorchSharp/Attention.csxx)
accepts broadcastable additive float masks, dropout probability `p`, the
[TorchSharp parameter](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Transformer.cs)
`is_casual`, the alias `is_causal` and `enable_gqa`. All-negative-infinity
rows yield zeros in attention. Ordinary softmax retains its NaN behavior.
GQA splits the query head axis into KV heads and groups. Broadcast batch
offsets reuse each K and V matrix. The backward pass folds grouped gradients
into the original heads. The training path stores the score matrix. FP16 and
BF16 inputs use FP32 intermediates and round the final result to the input
dtype. Additive masks can be FP32 or match the query dtype. Boolean masks
select the allowed positions. All-false rows yield zero in attention.
`TileSafeSoftmax` clamps the row peak from below at `-FLT_MAX` and
uses one as the divisor for an exactly zero sum of exponentials. It
preserves NaN and positive infinity behavior. Explicit and causal masks
stay on the stream for scoped FP32 attention, including rows with no valid
key. See [the compiler notes](gpu-compiler-next.zh-CN.md) `P0.65` and
`verify_torchsharp.py --group safe_attention` for the reverse-mode checks.

### Online inference and GQA decode

Run [TorchDecode](../examples/TorchDecode/Program.csxx) on the CPU executor
with `csxx gpu run examples/TorchDecode --backend cpu --release`. Replace
`cpu` with the target backend on a machine with its toolkit and device.
This [tile-rs decode](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
workload uses 12 query heads, two KV heads and 128 channels. The fixture
supplies a complete 257-token cache and checks every output element.
For a single query at the end of an existing cache, pass all visible keys
without `is_causal`. The causal option implements the upper-left triangle.

With `p=0`, no mask and no need to record gradients, the [dispatcher](../libraries/TorchSharp/OnlineAttention.csxx)
uses `TileAttention` for equal leading batch shapes, matching K/V head
counts, and key/value widths from 1 to 256. Inputs with reduced precision
are converted to FP32. Other shapes retain the composed implementation.
Use `gpu plan examples/TorchDecode --backend ascend-a2` to inspect the
device algorithm. The tile signature takes contiguous FP32 Q, K, V and
output pointers, followed by total query heads including batch, query
heads per KV head, L, S, E, Ev, a causal mode and FP32 scale.
Mode 0 uses all keys. Mode 1 uses `min(S,i+1)` and mode 2 uses
`S-L+i+1` for zero-based query i. Mode 2 requires S≥L.
Q is [heads,L,E], K and V are [heads/groups,S,E or Ev] and output is
[heads,L,Ev]. Each tensor must fit signed 32-bit element indexing. The
output must be disjoint from inputs. Empty KV returns zeros. A row keeps
its running maximum, denominator and value accumulator. No L×S buffer is
allocated. Warp shuffles reduce the dot product on NVIDIA and Ascend 950.
For L=1, S≥128 and the causal flag off, the device pairs adjacent query
heads within a KV group. Both consume a single load of K and V. An odd
final head stays within its own group. The [SIMT implementation](../src/gpu/tile/attention/split.rs)
divides the keys into four contiguous ranges and combines partial maxima,
denominators and unnormalized values in 8,448 bytes of shared memory.
The [A2/A3 implementation](../src/gpu/tile/attention/vector.rs) uses a
single AIV core per pair, with 7,264 bytes of UB. Each K tile is reused for V.
CPU and MLIR check the four-part reduction sequentially. Run
`python3 tools/verify_gpu_rows.py target/debug/csxx --decode` to check
the generated device bodies and count loads using a CPU model.

`TileAttentionStrided` extends the same signature with `kvHeads` per batch
and three sets of signed 32-bit integers in Q, K, V order. Each set is
`(offset, batchStride, headStride, rowStride, capacity)` in elements.
Pass allocation bases. The final channel axis must be contiguous, other
axes can have nonnegative strides including zero. Capacity is the element
count of the original allocation. Each partial address is checked against
it before launch. Output stays dense. The [layout adapter](../libraries/TorchSharp/DeviceViews.csxx)
borrows these device inputs without packing. Incompatible batch or channel
strides cause a gather for the affected input only. `gpu plan` lists these
arguments under `view_args`. The [executable MLIR](../src/gpu/tile/attention/mlir.rs)
also checks each declared capacity against its memref.

### Sampling and speculative verification

[TorchSampling](../examples/TorchSampling/Program.csxx) runs the shapes of
[tile-rs samples 31–33](https://yijunyu.github.io/ascend-rs-docs/zh/print.html).
These three operations extend `torch.nn.functional`.

- `sample_top_p(logits, temperature:0.7, top_p:0.9, generator:g)` returns one
  Int64 token per row with a final dimension of one. The prefix includes the
  first probability reaching the cutoff. Ties favor lower token IDs.
  A second overload accepts Float32 uniforms in `[0,1)` of shape `[...]`
  or `[...,1]`. Supply valid draws and a row with at least one finite logit,
  no NaNs, and optionally masked values of negative infinity. There is no
  synchronizing input scan. Use the explicit draws for deterministic replay.
  One dispatch covers up to 256 columns and 65535 rows. Larger vocabularies
  reuse the two Int32 merge buffers, one as an FP32 CDF. Threshold decisions
  can vary across evaluation orders within floating-point roundoff.
- `speculative_decode(draft_tokens, target_logits, threshold:0.5)` accepts a
  valid Int64 token if its probability reaches the threshold. A rejected ID
  maps to the target argmax. `draft_verify` also returns FP32 probabilities
  and a Boolean acceptance mask. These decisions are independent per row.
  The caller owns the prefix policy, KV truncation and residual sampling.
- `mtp_draft_head(hidden, projection)` maps `[rows,D]` and `[heads,D,V]` to
  `[heads,rows,V]` with a broadcast matrix product. Gradients from every
  head accumulate into the shared input. Both selection operators are
  inference-only. Training uses the unselected logits.

Run `tools/verify_torchsharp.py` with `--group decoding_samples` for the
numerical comparison. `tools/verify_gpu_collectives.py` exercises both
generated SIMT bodies with the CPU collective runtime. The A2/A3 lane
model in `cargo test --test gpu aiv_ranking` includes 151936 columns.

## Write a kernel

A module starts at `Kernels.csxx`. Place it beside `Program.csxx` in a
standalone directory or in the executable's source project graph.
To split a module, declare `static unsafe partial class Kernels` in the
entry file and in sibling files such as `Kernels.Spectral.csxx`. The entry
file is read first, followed by the other parts in filename order. Each
part has its own imports and aliases. Public entries, private helpers,
device symbols and plain records share one device module. A source project
loads only files from the same source directory and project. When inspecting
the module, pass `Kernels.csxx` or its directory. A non-partial entry keeps
single-file behavior. A library with a dual CPU/device build can wrap the
contents of each device file in `#if CSXX_GPU`.

To share a numerical algorithm with a host reference, use a companion
whose name ends in `.Shared.csxx`, for example `Kernels.Product.Shared.csxx`.
The GPU compiler reads the file with `CSXX_GPU`. The host compiler reads
the same file without that symbol. Give the host class a different name
to avoid a collision with the generated launch bindings. Both views can
reuse a common body and independently choose precision and address space.

```cs
#if CSXX_GPU
using Real = float;
static unsafe partial class Kernels {
    private static Real Product(Real x, Real y)
#else
using Real = double;
static class Reference {
    public static Real Product(Real x, Real y)
#endif
    {
        return x*y;
    }
}
```

Ordinary companions and the entry remain device-only during `gpu run`.
In standalone directories only the shared companions are added to the
host sources alongside `Program.csxx`. Source projects keep their normal
file ownership and per-project preprocessor options.

See [vector addition](../examples/GpuVectorAdd/Program.csxx) for upload,
launch, synchronization, download and cleanup.

```csharp
static unsafe class Kernels
{
    public static void Add(float* a, float* b, float* output, int count)
    {
        int i = blockIdx.x * blockDim.x + threadIdx.x;
        if (i < count) output[i] = a[i] + b[i];
    }
}
```

The compiler exposes this entry as `Kernels.Add(grid, block, a, b, output,
count)` with an optional last `nint stream`. Supply two ints for a 1D launch
or two `new Dim3(x, y, z)` values. Pass device pointers as `nint`. Positive
dimensions must fit the portable launch limits of 65,535 blocks, 1,024
threads per block and 64 threads along block z. Invalid dimensions return 9.
Check the returned status and synchronize before reading device results.

```sh
csxx gpu check examples/GpuVectorAdd --backend ascend-a2
csxx gpu emit examples/GpuVectorAdd/Kernels.csxx --backend nvidia
csxx gpu build examples/GpuVectorAdd --backend nvidia --release
csxx gpu run examples/GpuVectorAdd --backend cpu
csxx gpu run examples/GpuReduction --backend cpu --release
```

`check` validates CSharpX and lowering without invoking an SDK. A single
kernel file checks only device code. `emit` prints the generated device source
and launch wrappers. `build` prints the host executable path. Keep its
content-keyed device library next to the executable. `run` also forwards
arguments after `--`. The [CUDA-style runtime](../runtime/gpu/Cuda.csxx)
provides allocation, pinned host buffers, copies, memset, streams and events.
All lengths are bytes. Success is zero. `Cuda.Check` throws on failure and
preserves the numeric status. Native error numbers differ across vendors.

[GpuDevices](../examples/GpuDevices/Program.csxx) queries the selected
device and chooses a block width before launching a 259-element kernel.
[DeviceProperties.csxx](../runtime/gpu/DeviceProperties.csxx) uses the
64-bit [CUDA 12.6 device ABI](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html),
including `cudaGetDeviceProperties_v2` and the reserved end of `cudaDeviceProp`.
Read the UTF-8 `Name` property or use the fixed `name` buffer in unsafe code.
The CPU reference exposes one device. On [AscendCL 9.2](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/04_device_management.md)
the core count denotes vector cores. Global memory and L2 capacity come
from `aclrtGetDeviceInfo`. Warp and block limits are available on 950 only.
Unmapped fields are zero. Use `cudaDeviceGetAttribute` when availability matters.
`cudaChooseDevice` selects the first device meeting the portable capacity
requirements on non-CUDA targets. CUDA version queries still return
`cudaErrorNotSupported` there.

`cudaInitDevice(device, deviceFlags, flags)` initializes the device without
changing the caller's current context. `deviceFlags` only applies when
`flags` includes `cudaInitDeviceFlagsAreValid`. The CPU and Ascend paths
support automatic scheduling and implicit `cudaDeviceMapHost`, also
reported by `cudaGetDeviceFlags`. Mapping can still fail for individual
allocations. Unknown bits and contradictory schedules return
`cudaErrorInvalidValue`. Explicit wait strategies, local-memory retention
and forced synchronous memory operations return `cudaErrorNotSupported`.

On Ascend, [PrimaryContext.csxx](../runtime/gpu/PrimaryContext.csxx) uses
a short-lived POSIX thread to select the default device context and
[retrieve it](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/runtimeapi/aclcppdevg_03_0062.html). The calling thread keeps its
original context, including the case where it has none. A repeated
`cudaInitDevice` for an already open device does not take another
[CANN device reference](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/runtimeapi/aclcppdevg_03_0040.html). Select it with
`cudaSetDevice` or adopt the prepared reference with the next `cudaInit`.
Match each successful `cudaInit` with `cudaShutdown(device)`. If a
prepared device is never adopted, release it with `cudaShutdown(device)`
or select it and call `cudaDeviceReset()`. Finish using its streams and
events before reset. A caller using raw ACL APIs must keep its own
context and initialization references balanced. The
[two-device test](../tests/gpu/AscendPrimary.csxx) uses a native test
double, including failure injection during rollback.

[GpuLaunch](../examples/GpuLaunch/Program.csxx) calls a public, explicitly
dimensioned kernel through `Cuda.Kernel("Affine")` and `cudaLaunchKernel`.
Each entry of the `nint*` argument array points to **the argument's storage**.
For a device pointer, pass the address of the local holding that pointer.
Use the original scalar widths. A byte, bool and Half occupy 1, 1 and 2 bytes.
Struct parameters follow the scalar field order in the emitted kernel signature.
Use the ordinary typed launch when working with aggregate arguments.
Kernel handles belong to the compiled module. Do not serialize them.

`csxx gpu plan examples/GpuLaunch --backend cpu` includes a `launch_abi`
entry for each kernel, even in a module without tile operations or records.
Read `parameters` in argument order. `field_path` starts with the original
argument name. `record_offset` is relative to that argument. `raw_offset`,
`raw_bytes` and `align` describe the flattened device parameter area.
`raw_extent` ends at the last byte used, without trailing padding.
`host_index` counts the C bridge arguments, including launch dimensions
and stream. `host_bytes` uses 4 bytes for bool and narrow integers.
`portable_capture_offset` indexes a third layout with eight-byte slots and
no stream. This is used for CPU and editable Ascend captures. The CPU-only
`cpu_capture_offset` field is preserved for older consumers.
Only use `Cuda.Kernel` if `raw_launch` is true. A tile has its own geometry,
and an `aclnn` entry has no C launch symbol. Null fields mark layouts that
do not apply. [The PTX checker](../tools/verify_gpu_ptx.py) compares the
ordered scalar widths to Clang output for every generated CUDA entry.

`launch_abi[name].effects` reports conservative `reads`, `writes` and
`atomics` as zero-based **source parameter indices**. An atomic update
appears in all three lists. Reads of the pointer value alone, private arrays
and block-local shared memory do not count as global buffer accesses.
`block_sync` and `warp_collective` report explicit source intrinsics,
including those inside helpers. Check tile plans separately for scratch
requirements and synchronization added by lowering. The
[analysis](../src/gpu/effects.rs) does not prove that distinct arguments
point to disjoint storage. Resolve aliases before using these sets to
schedule work or recycle temporary allocations.

[Launch.csxx](../runtime/gpu/Launch.csxx) passes `dim3` by value to CUDART.
For 950, A2/A3 and the CPU model, the compiler emits a dispatch table to route
the same argument list through the existing checked launcher. Those targets
accept `cudaLaunchKernelExC` with zero dynamic shared memory. Its attribute
array accepts `cudaLaunchAttributeIgnore`, the stream's existing priority,
cooperative launch, a preferred shared memory carveout and disabled features.
The carveout is a preference only. On a fixed memory partition it has no
effect. Occupancy queries and function resource statistics require NVIDIA.
Unknown, private and tile entry names return a zero
handle. Tile plans retain control of their own geometry and temporary storage.

For a [cooperative grid](../examples/GpuGridSync/Kernels.csxx), use the CSharpX
intrinsic `__grid_sync()`. All threads in the entire grid must reach each
barrier in the same order. The compiler checks control flow through helper
calls, including branches on block indices and block vote results. Typed
launchers select `cudaLaunchCooperativeKernel` on NVIDIA and pass the address
of each original-width value. With raw CUDA handles, explicitly request
cooperative launch and check [occupancy](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXECUTION.html)
before selecting a multi-block grid. The CSharpX helper
`CooperativeGridCapacity(out int blocks, nint func, int blockSize)` returns
the full grid limit at zero dynamic shared memory. NVIDIA uses the current
device's multiprocessor count and CUDART occupancy. CPU and Ascend use one
physical block. They can pack several logical blocks if the entry uses
grid barriers and no block barriers, votes, shared storage or warp operations.
`gpu plan` reports `packed_grid_max_threads` for eligible kernels. Divide it
by the logical block size to get the grid capacity. This limit includes AIV
scratch space. Other cooperative launches allow one logical block. Larger
grids fail with `cudaErrorCooperativeLaunchTooLarge` (720), including during
capture and graph updates. Capture preserves the cooperative attribute.
Disabling it for a node that requires a grid barrier is an error.

[DeviceControl.csxx](../runtime/gpu/DeviceControl.csxx) adds PCI bus IDs,
resource limits, cache and shared bank configuration, graph memory statistics,
RDMA visibility and the legacy thread entry points. On NVIDIA, these use
the CUDA runtime. On Ascend, a PCI identifier is available on PCIe systems.
Read it with `cudaDeviceGetPCIBusId(out string id, device)` or a native
buffer of at least 13 bytes. `cudaDeviceGetByPCIBusId(out int index, id)`
accepts a full ID, an omitted domain or an omitted function. A virtual PCI ID
is local to the VM or container. HCCS and UB may have no PCI ID at all.

For automatic device selection use `Check(cudaInit(out int selected))` and
pair it with `cudaShutdown(selected)`. [GpuDevices](../examples/GpuDevices)
uses the selected ordinal for its properties and launch. NVIDIA delegates
[device priorities](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html)
to CUDART. CPU and Ascend copy `cudaSetValidDevices`'s list on the calling
host thread. A zero length restores the default order. A rejected update
keeps the prior list. The next automatic open tries candidates in order.
It stops on failed runtime initialization or incomplete cleanup. Registration
does not change the current device. `cudaInit(ordinal)` and `cudaSetDevice`
remain explicit. Portable callers must still open a context before using
memory or stream operations.

For 950 SIMT, set stack and printf limits *before* the first device selection.
`cudaInit(device, (cudaLimitStackSize, stackBytes), (cudaLimitPrintfFifoSize, fifoBytes))`
does this between `aclInit` and `aclrtSetDevice`, using unsigned 64-bit byte
counts. Consult the [CANN resource limits](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/25-02_Enumerations.md)
for valid sizes. CANN applies these settings process-wide. A later change may
require a device reset and reselection to take effect. A failed initialization
releases the acquired runtime reference. Earlier successful limit writes can
remain in effect. The CPU model and A2/A3 report `cudaErrorUnsupportedLimit`.
The CPU and Ascend emitters decide the shared allocation from the kernel.
They accept valid device, legacy thread and per-function cache preferences
as hints, following the [CUDA fixed-partition rules](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html).
The cache preference reads back as `cudaFuncCachePreferNone`. These hints
do not resize the [SIMT data cache](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/programug/Ascendcopdevg/docs/en/guide/programming_guide/programming_model/ai_core_simt_programming/memory_hierarchy.md) or change UB layout.
The [bank width setters](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE__DEPRECATED.html)
validate the enum and leave the fixed layout unchanged. A function hint
also requires a recognized kernel handle. The CPU model reports four-byte
shared words. Ascend reports `cudaErrorNotSupported` for the width query
because its [UB bank organization](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/programug/Ascendcopdevg/docs/en/guide/operator_practice/simd_operator_optimization/memory_access/avoid_ub_bank_conflict/avoid_bank_conflict_npu_arch_3510.md)
cannot be expressed by the CUDA four/eight-byte modes. External graphics
memory and RDMA controls remain unsupported outside NVIDIA.

[DriverInterop.csxx](../runtime/gpu/DriverInterop.csxx) exposes the CUDA 12.6
[driver entry point queries](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DRIVER__ENTRY__POINT.html).
Pass the base symbol name or a native UTF-8 pointer. Check the returned runtime
status, `driverStatus` and `funcPtr` before using the requested driver ABI.
`cudaGetExportTable` accepts a 16-byte UUID by reference. Driver exports and
device notifications require NVIDIA. Notification callbacks must be native,
with storage valid until unregistration. A local managed trampoline is rejected.
The deprecated double conversion calls use CUDART on NVIDIA. CPU and Ascend
both retain the host binary64 representation, including NaN payloads.

[Peers.csxx](../runtime/gpu/Peers.csxx) forwards
[peer operations](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__PEER.html)
to NVIDIA. For Ascend, select the source device, query the directional pair
with `cudaDeviceCanAccessPeer`, enable access to the destination with flags 0,
then submit copies and wait for completion before disabling access.
The wrapper checks access status and never enables access implicitly.
Pitched 3D peer copies share the existing slice and row checks. Cross-device
copies on real hardware still need validation, including stream support for
the selected interconnect. The CPU backend can only copy within device 0.

To validate layouts directly from a CUDA installation, use
`python3 tools/verify_cuda_layout.py target/debug/csxx --cuda-include "$CUDA_HOME/include"`.
This compiles a small C oracle and compares each field offset and size,
struct size, alignment and numeric constant in Debug and Release. Set
`CSXX_TEST_CUDA_INCLUDE` to the same directory when running `cargo test --test gpu`
to compile the calling-convention fixtures against the installed headers.

[GpuStreams](../examples/GpuStreams/Program.csxx) allocates on one stream,
records an event after the first kernel and uses `cudaStreamWaitEvent` on
the second stream before updating, downloading and freeing 1,027 values.
The [stream API](../runtime/gpu/Streams.csxx) also exposes creation flags,
priority ranges, handle IDs, pinned allocation and `cudaEventRecordWithFlags`.

* NVIDIA forwards to [CUDA streams](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__STREAM.html),
  [events](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EVENT.html)
  and the [stream-ordered allocator](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY__POOLS.html).
  Check driver support for memory pools before relying on this example.
* Ascend clamps priority to the native range and preserves CUDA creation flags
  for queries. Use explicit event dependencies across independent streams.
  CUDA legacy default-stream barriers and the host sleep policy of
  `cudaEventBlockingSync` are not emulated. Allocation is eager.
  `cudaFreeAsync` synchronizes that stream before freeing. A failed wait
  leaves the allocation live. See CANN 9.2 [streams](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/06_stream_management.md)
  and [events](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/07_event_management.md).
* Outside capture, CPU calls finish synchronously and use monotonic host
  timestamps. IPC events must have timing disabled.

### Device variables and symbols

The [symbol example](../examples/GpuSymbols/Kernels.csxx) defines storage
once per module and device. A literal or a `const int` supplies the capacity.
Use a scalar for a single element. All storage starts at zero.

```csharp
static unsafe class Kernels
{
    public const int Width = 64;
    public static readonly int[] Factors = new int[Width];
    public static int Total;

    public static void Count(int* input)
    {
        if (threadIdx.x == 0) Total += Factors[0] * input[0];
    }
}
```

The generated host properties `Kernels.Factors` and `Kernels.Total` are
opaque `nint` symbols. Pass them to `cudaGetSymbolSize`, `cudaGetSymbolAddress`
or `cudaMemcpyToSymbol` and `cudaMemcpyFromSymbol`. The last two support
async calls, graph nodes and graph updates. Count and offset are **bytes**.
Use a pinned buffer and wait on the stream before reusing it. A device
address returned by the runtime is borrowed. Its lifetime ends at reset.
Only a device write is forbidden for `readonly` fields. Upload constants on
the host before consuming them. See the [host program](../examples/GpuSymbols/Program.csxx).

CUDA emits `__device__` and `__constant__` storage. The portable paths use
one allocation per referenced field and device. The graph launcher resolves
hidden arguments again during replay. A portable symbol-copy node is
represented as a validated linear copy, so its queried type and update
constraints follow the linear node. For native CANN RI capture, resolve the
addresses before capture to avoid first-use allocation inside RI. The
example exercises the editable `cudaStreamBeginCaptureToGraph` path.

This subset supports numeric scalars and one-dimensional numeric arrays in
ordinary kernels. Readonly fields share a 64 KiB limit. Array rebinding,
managed array operations, explicit initializers other than `new T[capacity]`,
static constructors, and symbols in tile or block kernels are unsupported.
Use `const int` for device indexing limits. The compiler checks writes
through aliases including helper returns. As with device pointers, callers
must keep indices within the allocated capacity and coordinate concurrent
writes. Run `python3 tools/verify_gpu_images.py target/debug/csxx` to check
the generated Ascend code against the host model.

### External memory, graphics resources and semaphores

[ExternalResources.csxx](../runtime/gpu/ExternalResources.csxx) binds CUDA
12.6 external memory, graphics mapping, external semaphore and semaphore
graph calls on NVIDIA. Supply handles created by a compatible graphics API.
For example, a buffer imported from Vulkan uses a `cudaExternalMemoryHandleDesc`
with `type = cudaExternalMemoryHandleTypeOpaqueFd`, the actual allocation
size in `size` and a freshly exported descriptor in `handle.fd`. Follow the
[CUDA import ownership rules](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXTRES__INTEROP.html).
On successful opaque fd import the driver takes ownership of the fd.
Release mapped external buffers with `cudaFree`, mipmaps with
`cudaFreeMipmappedArray`, then release the import with `cudaDestroyExternalMemory`.
Graphics resources have a separate map, use, unmap and unregister lifecycle.
Never free a borrowed graphics mapping with `cudaFree`.

The async semaphore calls take native addresses of equally long handle and
parameter arrays. Zero the entire payload including reserved fields first.
For timeline semaphores, set `p.@params.fence.value`. Signal and wait use the
v2 binary entry points. Complete pending operations before destroying the
semaphores. The ABI probes [use test handles](../tests/gpu/CudaExternal.csxx)
and do not exercise an actual graphics driver.

The [portable memory implementation](../runtime/gpu/ExternalMemory.csxx)
accepts a specific host-backed subset under `cudaExternalMemoryHandleTypeOpaqueFd`.
The Linux producer supplies a read-write [memfd](https://man7.org/linux/man-pages/man2/memfd_create.2.html)
with the exact declared size and at least [F_SEAL_SHRINK](https://man7.org/linux/man-pages/man2/F_GET_SEALS.2const.html).
The Darwin CPU test uses a private unlinked file of fixed size. Its producer
must keep that size stable. The consumer takes ownership of its descriptor
only on success. A graphics driver may export an opaque tiled allocation
with a different layout. This route does not import such allocations.
Each mapped view needs its own disjoint interval. For a mip chain, use
the portable dense row layout with each level rounded up to 128 bytes
and a 128-byte-aligned starting offset. Release all views before destroy.

Ascend registers the host mapping with the [CANN host memory API](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-02_host_memory_management.md).
The device alias goes to kernels. Copies resolve the original host address
and direction. Stream-ordered host copies and fills use fresh callback data
for each explicit graph replay. Native RI capture of a one-use packet is
unsupported. The device, driver and OS must accept the host registration.
Run `python3 tools/verify_gpu_external_memory.py target/active/debug/csxx --backend cpu`
for an independent producer or select a supported Ascend backend on Linux.

On Linux the CPU and Ascend paths can import a whole [DRM syncobj](https://docs.kernel.org/gpu/drm-mm.html#drm-sync-objects)
via `cudaExternalSemaphoreHandleTypeOpaqueFd` (binary) or
`cudaExternalSemaphoreHandleTypeTimelineSemaphoreFd`. The exporter must
supply a DRM opaque object FD. A sync_file exports one fence and is
incompatible. A Vulkan opaque descriptor need not be a DRM syncobj.
The import requires libdrm.so.2, access to a render node and the relevant
kernel capability. It consumes the descriptor only on success. Graphics
mappings and other semaphore types still return
`cudaErrorNotSupported`. Use IPC below to share vendor allocations.

Submit distinct handles, zero flags and a zero binary value. Signal
strictly increasing positive timeline points. Waiting for zero is immediate.
A binary wait consumes one signal. Arrange an independent producer or signal
first. CPU waits block the submitting thread. Ascend waits block an ACL
host worker and must never depend on a callback queued behind the wait.
These are host waits and provide no external mapping cache maintenance.

Explicit graphs and `cudaStreamBeginCaptureToGraph` copy both input arrays.
Keep imports alive through every launch. An executable update must preserve
the semaphore count. Native CANN RI capture rejects the single-use callback.
Synchronize the stream or device to observe async DRM failures before
destroying the imports. See the [test double](../tests/gpu/drm_sync.c)
and the [Linux owner test](../tools/verify_gpu_semaphores.py).

```sh
python3 tools/verify_gpu_semaphores.py target/release/csxx --backend cpu
python3 tools/verify_gpu_semaphores.py target/release/csxx --backend ascend-a2
```

The owner test exports two descriptors to a separate CSharpX process.
The child waits, runs a kernel and signals a 64-bit point. The owner checks
the binary reset and queries the timeline. Exit 77 means a missing Linux DRM
prerequisite. Use `--check-only` for compile checks without the driver.

### Interprocess memory and events

`csxx gpu run examples/GpuIpc --backend cpu --release` launches a second
copy of the same CSharpX executable. The parent sends two 64-byte handles
through the child process pipe. The child waits for the producer's event,
updates 2,051 integers, and releases both imports before the parent reads
back the result and checks 13 untouched guards. Use `--backend nvidia`,
`ascend`, `ascend-a2` or `ascend-a3` on a machine that supports both forms of
IPC. Both processes use device 0. Handles are backend specific and sensitive.
Share a dedicated allocation with a trusted process only.

[Ipc.csxx](../runtime/gpu/Ipc.csxx) forwards [CUDA IPC](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html)
directly. On Ascend, when `IpcRequiresProcessId` is true, the receiver calls
`cudaIpcGetProcessId` and the owner grants that physical PID access through
`cudaIpcSetImportPid` before sharing the handle. CANN PID validation stays on.
Use a device allocation base, close every imported reference, then free the
exported allocation. Device reset reports not ready while a share remains live.
The [CANN 9.2 event table](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/07_event_management.md)
lists IPC events for 950PR and Atlas A2/A3, with exclusions including 950DT.
Driver errors propagate on unsupported configurations.

The [CPU model](../runtime/gpu/CpuIpc.csxx) uses actual shared file mappings
only when `CSXX_GPU_IPC_DIR` names a dedicated private directory before
allocation. The example creates and removes its own directory. Keep all
operations on the creating worker in each process. Imported events are
already complete in this synchronous executor and cannot be recorded.
The model validates data sharing and ownership. It cannot validate hardware
stream timing or the device PID trust list.

### Stream and graph attributes

[Attributes.csxx](../runtime/gpu/Attributes.csxx) uses one 64-byte explicit
union for `cudaStreamAttrValue`, `cudaKernelNodeAttrValue` and
`cudaLaunchAttributeValue`. Getters take `out`, setters take `ref`.
`cudaStreamCopyAttributes(dst,src)` and `cudaGraphKernelNodeCopyAttributes(src,dst)`
use opposite argument order in the CUDA 12.6 headers. NVIDIA sends the original
attribute IDs and records to CUDART, including cluster and event fields.
The portable graph keeps a priority hint across parameter replacement,
clone and graph update. Instantiating with `UseNodePriority` remains unsupported.

- CPU records host wait policies for queries and copies. Its stream work
  already completes synchronously. CUDA stream flags remain independent.
  `cudaStreamAttachMemAsync` accepts the base of a whole managed allocation,
  with length zero or its size. Rebinding replaces the previous association.
  Destroying the owning stream restores the creation policy. The caller
  remains responsible for ordering device access to this region.
- [CANN stream creation](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/06_stream_management.md)
  sets priority. The wrapper queries it through ACL and rejects changes to
  a different priority. Explicit host wait policies and managed stream
  attachment return `cudaErrorNotSupported`. Neither portable backend
  provides CUDA L2 cache reservation, multi-device cooperative launch, or remote
  synchronization domains.

### Host functions

[GpuHost](../examples/GpuHost/Program.csxx) places one host function between
two copy/kernel sequences. Declare a static `[UnmanagedCallersOnly]` method
with signature `void Finish(nint data)`. Obtain its native entry point with
`Marshal.GetFunctionPointer(Callbacks.Finish)` and pass the address and
unmanaged payload to `cudaLaunchHostFunc(stream,fn,data)`. Keep the payload
alive until the final stream use, including all replays of captured work.

- NVIDIA calls [cudaLaunchHostFunc](https://docs.nvidia.com/cuda/archive/12.6.3/cuda-runtime-api/group__CUDART__EXECUTION.html).
  Ascend calls [aclrtLaunchHostFunc](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/runtimeapi/aclcppdevg_03_1959.html).
  A runtime worker may execute the function. Use only unmanaged data,
  avoid allocations and exceptions, and keep the callback independent
  of device APIs. An explicit stream wait is the host completion boundary.
- The separate `Marshal.GetFunctionPointerForDelegate` path supports
  synchronous reverse interop on the current managed heap. Queuing one of
  these weak pointers as a host function is unsupported. The binding checks
  `Marshal.IsLocalDelegatePointer` at submission. See
  [delegate lifetime and tests](gpu-compiler-next.zh-CN.md#p17-流回调与委托).
- CPU finishes the function inline or records the function address and
  the payload address as a graph node. Capturing never invokes the function.
  The ordering test checks that 4 becomes `(4+7)*3+7`. The replay test
  applies the captured operation twice to the same address.
- The deprecated `cudaStreamAddCallback(stream,callback,data,0U)` uses
  `void Notify(nint stream,int status,nint data)`. NVIDIA supplies the
  completion status. CPU supplies success after synchronous work and
  invalidates stream capture on this call. Ascend returns
  `cudaErrorNotSupported` because its host function receives no status.

### Stream-ordered memory pools

[GpuPools](../examples/GpuPools/Program.csxx) selects a new pool, uses both
`cudaMallocAsync` and `cudaMallocFromPoolAsync`, checks the completed results,
reads current and peak counters, then trims the cache and restores the caller's
pool. [Pools.csxx](../runtime/gpu/Pools.csxx) implements the CUDA 12.6 host
ABI including 64-bit thresholds and the 64-byte export record. Use `ref int`
for reuse options and `ref ulong` for the release threshold or a high-water
reset. Read these attributes with `out int` and `out ulong` respectively.

NVIDIA forwards all 15 pool functions to
[cudart](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY__POOLS.html).
On CPU and Ascend [PortablePools.csxx](../runtime/gpu/PortablePools.csxx)
handles allocation, accounting and access. [PoolSharing.csxx](../runtime/gpu/PoolSharing.csxx)
implements the four export and import functions for POSIX file descriptors.
The reported capability includes this software implementation. Remote write
access and host locations remain unsupported. Captured allocations belong
to the graph and cannot be exported from the pool. Select the owning device
before allocating. Free on the last consuming stream, or join all consumers
with events first. No stream dependency is inferred by this allocator.

* Only completed blocks of exactly the requested byte count can be reused.
  Reuse options round-trip but never enable speculative recycling. A lowered
  threshold takes effect at the next successful synchronization. Accounting
  measures requested bytes, without driver rounding. Peak resets retain the
  current usage as the new baseline.
* Destroying a selected custom pool restores the default. Outstanding
  allocations remain valid until explicitly freed. A failed physical release
  leaves the record and counters available for retry.
* As with [CUDA device reset](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html),
  quiesce other threads and explicitly release asynchronous allocations.
  The Ascend adapter drains cached ACL buffers before reset. It reports
  `cudaErrorNotReady` for active leases. Retry shutdown after releasing them.
  CPU shutdown drains cache storage. CPU device reset remains unsupported.

### Cross-process pool allocations

`csxx gpu run examples/GpuPoolIpc --backend cpu --release` launches two
processes. The [example](../examples/GpuPoolIpc/Program.csxx) gives a child
one inheritable duplicate of a read-only pool descriptor. Use SCM_RIGHTS
for an existing process. Sending the integer value alone does not transfer
a descriptor. Use the same backend and device numbering on both sides.
The portable format is private to this runtime. Only trusted peers should
receive either the descriptor or any 64-byte allocation records.

1. Create a pinned device pool with `cudaMemHandleTypePosixFileDescriptor`.
   Export the pool to an `int` through a pointer. Import using the descriptor
   **value** cast to `nint`, then close the caller's copy. Imported pools
   cannot allocate, become a device's current pool or export new handles.
2. Wait for the allocation and producer writes to complete. Export the base
   pointer. When `IpcRequiresProcessId` is true, obtain the receiver's bare PID
   with `cudaIpcGetProcessId` there, then call the extension
   `cudaMemPoolSetImportPid(pointer,pid)` in the owner before handing over the
   token. The CANN IPC key retains all 64 bytes. Hardware and driver support
   for the underlying CANN IPC functions is still required.
3. Import the token with the corresponding pool. Release every imported
   reference with `cudaFree` or `cudaFreeAsync`, complete that stream and
   notify the owner before it frees the original. Ordinary `cudaIpc*` handles
   are separate. Shared allocations bypass the idle cache. A reused metadata
   slot gets a new token. A close error keeps the allocation available for a
   release retry and revokes the old export record.

CPU sharing requires the private `CSXX_GPU_IPC_DIR` described above and
the creating worker for all calls in each process. The example sets it
before the first device query. The CPU check preserves 13 guards after
2,051 updates. The [CANN ABI test](../tests/gpu/AscendAbi.csxx) checks
authorization, close failures, release order and retries with a test double.

### Stream capture and graph replay

[GpuGraph](../examples/GpuGraph/Program.csxx) captures a device copy,
a kernel taking a struct with a half-precision scale and a fused tile activation.
It instantiates the graph once, destroys the source graph and replays the
executable on another stream with four different inputs. Scalar values are
captured by value. Pointers retain their addresses. Keep all buffers valid
through the last use, including pinned host memory for captured transfers.

```sh
csxx gpu run examples/GpuGraph --backend cpu --release
csxx gpu check examples/GpuGraph --backend nvidia
csxx gpu check examples/GpuGraph --backend ascend-a2
```

* [Graphs.csxx](../runtime/gpu/Graphs.csxx) binds the CUDA 12.6
  [stream capture](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__STREAM.html)
  and [graph APIs](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html).
  The current unversioned capture query links to `cudaStreamGetCaptureInfo_v2`.
  The full `_v3` overload exposes a driver-owned edge-data array.
* On Ascend, `cudaStreamBeginCapture` uses [CANN 9.2 model running instances](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/15_model_running_instance_management.md).
  One immutable captured instance backs all its executable handles. Same-stream
  submissions reuse an event. Switching streams or dropping the last handle
  waits for the outstanding submission. Concurrent access to a busy instance
  returns `cudaErrorNotReady`. Retry a failed final release before freeing buffers.
  The model has no editable node handles. Requesting a full dependency
  array or updating its dependency set returns `cudaErrorNotSupported`.
* [GpuCapture](../examples/GpuCapture/Program.csxx) uses
  `cudaStreamBeginCaptureToGraph` on all targets. It forks through an event,
  builds two matrices on separate streams, inserts a join node with the
  borrowed dependency array and replays a matrix tile three times. Run
  `csxx gpu run examples/GpuCapture --backend cpu --release`.
* For both CPU capture APIs and Ascend capture into an existing graph, the
  [portable recorder](../runtime/gpu/GraphCapture.csxx) builds an editable
  DAG. Captured kernels, tiles, copies, pitched fills, external event nodes
  and host functions use the same parameter storage as explicit nodes.
  [Event records](../runtime/gpu/GraphEvents.csxx) snapshot dependencies.
  Join side work back to the origin or capture end returns 904. The
  [dependency set](../runtime/gpu/GraphFrontier.csxx) is borrowed until
  the next stream operation or capture end. Copy handles before that point.
  `cudaStreamSetCaptureDependencies` replaces the set. The default adds to it.
  Only zero edge data is supported on portable backends.
* Query and instantiate a graph during capture, keeping its nodes and
  graph alive. Synchronization, synchronous device allocation or
  nested graph launches invalidate portable capture. Querying capture status
  on stream zero during a blocking capture returns 906 without invalidating
  it. Submitting work to stream zero creates a conflict. End invalidated
  captures on the origin stream. The portable recorder drops graphs it
  created. If you supplied the graph it remains yours with completed edits.
* CPU and Ascend support `cudaGraphInstantiateFlagAutoFreeOnLaunch`. Pass
  `cudaGraphInstantiateFlagUpload` to `cudaGraphInstantiateWithParams`.
  Upload checks the handles
  because the capture is already ready to submit. Use the editable path
  for graph-owned allocations. Allocate outside opaque RI capture.
  A2/A3 ACLNN matmul may allocate workspace and synchronize at replay.
  Use the editable graph path for these tiles. The RI path still requires
  a separate workspace lifetime plan.

### Conditional graphs

The [conditional graph example](../examples/GpuConditional/Program.csxx)
creates a WHILE node, captures one step into its body, then appends a nested
IF node. `cudaGraphConditionalHandleCreate` returns an opaque `ulong`.
Use `cudaGraphCondAssignDefault` for a value applied once per outer launch.
Without this flag initialize the condition in an upstream kernel. Call
`cudaGraphSetConditional(handle, value)` from a single device lane. Pass
the handle directly as a `ulong` parameter through ordinary helper calls.
The compiler rejects arithmetic on these handles. A conditional node has
`size = 1U` in CUDA 12.6. Read the returned child handle from the borrowed
array `p.conditional.phGraph_out`. Its parent owns it.

The [CUDA 12.6 graph restrictions](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#conditional-graph-nodes)
apply. Associate a handle with exactly one conditional. Do not clone a
conditional graph, embed it as a child, or instantiate it twice at once.
Prefer device buffers for body operations. Kernels, empty nodes, eligible
linear memory copies and fills, ordinary child graphs and nested conditions
are supported. A WHILE body must eventually clear the condition.

NVIDIA uses native conditional graphs and CUDA device linking. Portable
graphs store logical handles in captured packets. Only graph execution can
bind them to actual addresses. The CPU executor reads the predicate after
the preceding synchronous node. On Ascend the editable DAG uploads initial
values once and synchronizes the launch stream for a four-byte predicate
read on each test, including the final false WHILE test. This path needs a
host round trip per decision. Use `cudaStreamBeginCaptureToGraph` for body
capture. Native CANN RI models remain opaque. The portable implementation
limits nested graphs to 64 levels. Destroy the executable before resetting
the device. Re-run the same source with `csxx gpu run examples/GpuConditional
--backend cpu --release` or select a hardware target.

### Graph memory nodes

Run `csxx gpu run examples/GpuGraphMemory --backend cpu --release` or
select a device backend. [GpuGraphMemory](../examples/GpuGraphMemory/Program.csxx)
captures an asynchronous allocation, fill, kernel, copy and free. It checks
the address returned by both nodes, destroys the original graph and replays
the executable four times. [GraphMemory.csxx](../runtime/gpu/GraphMemory.csxx)
also provides explicit allocation and free nodes and the `alloc` and `free`
arms of `cudaGraphNodeParams`. Use `ref` for creation and `out` for queries.
Treat the returned access descriptor pointer as borrowed from the node.

* NVIDIA uses [CUDA graph memory nodes](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#graph-memory-nodes).
  CPU and editable Ascend graphs reserve storage when recording a node.
  The address remains stable. The portable runtime counts live bytes as
  used and physical allocations as reserved. It releases idle unreferenced
  storage eagerly. `cudaDeviceGraphMemTrim` can retry failed driver frees.
  A live graph's reserved address may occupy device memory between replays.
  The portable allocator does not alias separate nonoverlapping lifetimes.
* Order a local free after its allocation by a dependency path. With no
  local free, the caller can free the result, launch another graph to free
  it, or instantiate with `cudaGraphInstantiateFlagAutoFreeOnLaunch`.
  The last option only frees outstanding allocations on the next launch.
  Free the final live allocation explicitly, even after dropping the graph.
* Graphs containing these nodes cannot be cloned, made into children or
  instantiated twice concurrently. Removing their edges and nodes is
  rejected. The portable path supports the current device and no IPC
  handles. It rejects peer grants and whole-graph updates for these graphs.
  Changes to ordinary compatible nodes remain available. Launch preflight
  protects allocation state. A driver error after a partial submission
  cannot undo earlier writes. Synchronize concurrent consumers explicitly.

### Graph user objects

Use [CUDA user objects](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#cuda-user-objects)
for unmanaged resources shared between a graph and its executable instances.
Create the object with a static `[UnmanagedCallersOnly] void Destroy(nint data)`
and pass `Marshal.GetFunctionPointer(Destroy)`. Its data must remain valid
until the callback runs. A managed delegate tied to the creating heap cannot
be queued. The destructor must never call CUDA, wait on graph work or throw.

```csharp
Check(cudaUserObjectCreate(out nint owner,data,release,1U,cudaUserObjectNoDestructorSync));
Check(cudaGraphRetainUserObject(graph,owner,1U,cudaGraphUserObjectMove));
```

After a successful move the graph owns that reference. On failure the
caller still needs to release it. Without the move flag, the graph retains
additional references. Cloning and instantiating copy the multiplicity of
each reference, including nested owners. Updates replace the corresponding
references only after validating the complete candidate. A previous Ascend
launch retains old references through the next successful completion fence.
The [portable implementation](../runtime/gpu/GraphUsers.csxx) dispatches
callbacks on a worker outside the graph lock. Scheduler admission failure
falls back to direct invocation outside the lock. Signal completion from
the callback if needed. No CUDA wait operation waits for a destructor.
See the [lifetime tests](../tests/gpu/GraphUsers.csxx).

### Explicit graph nodes

[GpuDag](../examples/GpuDag/Program.csxx) adds the download before the
kernel and connects them by dependencies. It clones the graph, updates a
kernel, disables and enables it, then launches both executables after dropping
the source graphs. Run `csxx gpu run examples/GpuDag --backend cpu --release`
or select the target device. Check all seven results against 259 integers.

* NVIDIA uses the [CUDA 12.6 graph API](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html).
  The CPU and Ascend implementations provide empty, kernel, copy, fill, native
  host function, event record, event wait, allocation and free nodes in explicit graphs.
  [GraphDag.csxx](../runtime/gpu/GraphDag.csxx) validates each batch of
  dependencies, takes a snapshot at instantiation and rejects cycles.
  Independent nodes share a single submission stream in topological order.
  Editing or cloning opaque stream captures, extended dependency annotations,
  device launch, priority scheduling and packed kernel `extra` parameters are
  outside this portable subset.
* [GraphGeneric.csxx](../runtime/gpu/GraphGeneric.csxx) declares the
  256-byte `cudaGraphNodeParams` tagged union and the generic add and set
  APIs. Start with `default`, set `type`, fill one union arm and pass the
  record by `ref`. Clear the entire record before changing its type.
  `eventWait.@event` and `eventRecord.@event` escape the C# keyword.
* Child graph nodes snapshot their input. `cudaGraphChildGraphNodeGetGraph`
  returns an editable borrowed graph. Replacing or deleting the node or
  dropping its parent invalidates the borrow. Clones and executables own
  independent copies. CPU and Ascend reject an ancestor as a new child and
  bound nesting to 64 child levels. A failed nested update leaves every
  previously installed parameter in place.
* `cudaGraphDebugDotPrint(graph, path, 0U)` exports the topology and
  node labels. CPU and Ascend label each dependency by input index and
  put embedded graphs in subgraph clusters. Enable parameter and handle
  flags only for private diagnostics as they can expose addresses.
* [GraphUpdate.csxx](../runtime/gpu/GraphUpdate.csxx) pairs exits by creation
  order and predecessors by edge insertion order. A full update snapshots
  parameters and checks every pair before committing. The original node
  handles, enable state and any outstanding Ascend fence stay with the
  executable. Failed updates report a result code, node and offending
  dependency when applicable. Portable updates require 1D pointer copies
  in the same direction and preserve 2D fill geometry. Keep memory kinds
  and device contexts unchanged. Opaque captures cannot be updated this way.
* Use `Kernel("Name")` and the same `void**` table as `cudaLaunchKernel`.
  The table and scalar payload are copied when adding or replacing the node.
  Returned argument tables are borrowed. Keep device buffers, pinned host
  buffers, events, function pointers and callback data valid through replay.
  A managed delegate trampoline cannot be submitted as an asynchronous host
  function. Retain the source node while using it to update an executable.
* [GraphData.csxx](../runtime/gpu/GraphData.csxx) interprets memset width in
  elements of 1, 2 or 4 bytes and pitch in bytes. Ascend uses
  [CANN word fills](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-03_memory_copy_and_set.md) for aligned words and byte fills
  for a partial word. If a submission fails partway through, already queued
  operations may still run. Check the launch result and the final release.
  A failed wait leaves the executable intact for retry.

### Pinned and mapped memory

[GpuMemory](../examples/GpuMemory/Program.csxx) writes 1,024 host integers,
passes a mapped pointer to the kernel and checks `cudaMemcpyDefault` on
linear, pitched and volume transfers. Run `csxx gpu run examples/GpuMemory
--backend cpu --release` or select a device supporting host mappings.
[Memory.csxx](../runtime/gpu/Memory.csxx) distinguishes allocated host
buffers (`cudaFreeHost`), registered caller memory (`cudaHostUnregister`)
and device or managed allocations (`cudaFree`). Preserve every allocation
until the last stream using it completes. Unregister external storage before
freeing it in the original allocator.

* NVIDIA uses the [CUDA Runtime](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html)
  and [pointer queries](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__UNIFIED.html).
* Ascend uses [CANN 9.2 host memory](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-02_host_memory_management.md).
  Use default or mapped allocation flags. Pass the mapped device address to
  kernels and the original host address to copies. Distinct mapped aliases
  are rejected by the copy and fill routines. Register caller-owned pageable
  memory only on Linux kernels newer than 5.10. Portable registration, I/O
  memory and write-combined allocation are unavailable. The global mode of
  `cudaMallocManaged` requires native UVM support on the selected product.
* CPU emulates one address space. Mappings are aliases, and the metadata
  records ownership and checks bounds for transfers starting in a tracked
  range. The emulator performs no OS page locking, cache-policy changes or
  read-only protection. Arbitrary external pointers remain the caller's
  responsibility.

### Managed memory

[GpuManaged](../examples/GpuManaged/Program.csxx) uses one 2 MiB allocation
for host initialization, device updates and verification. There is no
explicit copy. Set `CSXX_TEST_GPU_UVM=nvidia` or `CSXX_TEST_GPU_UVM=ascend-a2`
on a machine with UVM support when running `cargo test --test gpu managed_`.
The default runs on the CPU and checks all four device target names.

* NVIDIA calls both ordinal and `cudaMemLocation` forms of
  [advice and prefetch](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html).
* [Managed.csxx](../runtime/gpu/Managed.csxx) translates advice and range
  attribute values to the [CANN enumerations](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/25-02_Enumerations.md).
  [CANN prefetch](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/runtimeapi/aclcppdevg_03_2192.html)
  requires 2 MiB multiples. The adapter never rounds an arbitrary user
  range up. Check the returned device status and explicitly wait for
  completion. Reserved last-prefetch queries and missing UVM symbols
  return `cudaErrorNotSupported`. CANN support varies by chip and driver.
* The CPU executor tracks logical advice and the last requested prefetch
  for each 4 KiB page. Queries intersect all touched pages. No physical
  migration occurs. NUMA-specific locations are unsupported.

[GpuPitch](../examples/GpuPitch/Program.csxx) uses `cudaMallocPitch`,
`cudaMemcpy2D`, `cudaMemset2D` and both async variants. Width and pitch are
in bytes, height in rows. The pitch returned by the allocator can exceed
the requested width. Ascend uses [CANN 2D copies](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-03_memory_copy_and_set.md)
for supported sizes and directions. Other rectangles and fills are submitted
row by row, preserving the stream. Keep all queued buffers alive until a
successful synchronization. `cudaStreamQuery` and `cudaEventQuery` return
`cudaErrorNotReady` (600) for pending work. Hardware builds expose
`cudaMemGetInfo`, `cudaGetLastError`, `cudaPeekAtLastError` and
`cudaDeviceReset`. These four return `cudaErrorNotSupported` (801) on CPU.
Launchers already read and clear the vendor's last error when returning their
status. Check that return value directly.

[GpuVolume](../examples/GpuVolume/Program.csxx) exercises
[`cudaMalloc3D`, `cudaMemcpy3D`, `cudaMemset3D` and their copy and fill async variants](../runtime/gpu/Volume.csxx).
For linear buffers, X and width are measured in bytes. The slice stride is
`pitch * ysize`, independent of the copied height. Initiate a copy with either
`cudaMemcpy3D(ref copy)` or `cudaMemcpy3D(copy)`. NVIDIA calls the CUDA
[Runtime API](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html)
using the native 64-bit [parameter structure](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/structcudaMemcpy3DParms.html).
Ascend and the CPU executor preflight both regions before submitting slices.
They accept pitched linear storage, explicit directions 0–3 and
`cudaMemcpyDefault`. A pitched pointer
does not encode depth. Callers must supply disjoint, sufficiently deep buffers,
obey device-specific alignment limits and preserve them until stream completion.
Run `CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu volume_`
to compile the ABI test double against installed headers.

### Arrays and mip levels

[GpuArrays](../examples/GpuArrays/Program.csxx) moves RGBA pixels through an
image, a mip level, a layered array and a pitched kernel input. Use
`cudaCreateChannelDesc(8, 8, 8, 8, cudaChannelFormatKindUnsigned)` for RGBA8.
As specified by the [CUDA memory API](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html),
`cudaMemcpy2DToArray` and `cudaMemcpy2DFromArray` take X and width in bytes.
For `cudaMemcpy3D` involving an array, the width and each array X coordinate
count elements. A pointer X coordinate always counts bytes.

NVIDIA uses [cudart bindings](../runtime/gpu/Arrays.csxx). The
[portable implementation](../runtime/gpu/PortableArrays.csxx) supports dense
one-, two- and four-component interleaved arrays with signed or unsigned
8/16/32-bit components and 16/32-bit floating components. A mip chain owns
one allocation. Level handles may be copied and queried until the parent
is freed. Layer counts stay fixed across levels. Synchronize outstanding
users and free the parent on its owning device. On Ascend, freeing an array
waits for device work before returning its memory to CANN. Failed frees can
be retried. Shutdown drains remaining descriptors on this device.

Sparse, deferred, compressed, normalized and NV12 storage are unavailable
on the portable path. The corresponding special allocations return 801.
`cargo test --test gpu array_` checks the C ABI and invalid handles, region
bounds, format errors, level clamping, guard values and cleanup.

### Texture and surface objects

[GpuTextures](../examples/GpuTextures/Program.csxx) creates a 2D surface, writes
through it, reads the same array through two samplers in a subsequent kernel,
and exercises linear memory and mipmapped arrays. Run the same source with
`csxx gpu run examples/GpuTextures --backend cpu --release` or change the backend.
Use `ulong` for object handles and pass them directly through kernel and helper
parameters. `gpu plan` lists the handle inputs under `launch_abi.<entry>.images`.

* `tex1Dfetch<int>(id, i)` indexes linear memory by element. `tex1D`, `tex2D`,
  `tex3D` and the 1D/2D layered forms use floating coordinates. The `Lod`
  variants take a final level argument. The sampler selects texel or normalized
  coordinates, point or linear filtering and the addressing mode on each axis.
* `surf2Dwrite<float>(value, id, x * 4, y)` and `surf2Dread<float>(id, x * 4, y)`
  use a byte offset along X. Y, Z and layer are indices. The default boundary
  mode is trap. Pass `cudaBoundaryModeZero` or `cudaBoundaryModeClamp` as the
  last argument to select the other modes.
* NVIDIA uses [cudart objects](../runtime/gpu/Textures.csxx) and device
  intrinsics. On CPU and Ascend the generated wrapper validates and pins
  [portable descriptors](../runtime/gpu/PortableTextures.csxx) for submission.
  Use a separate kernel for surface writes with A2/A3 block staging. Keep
  backing memory and objects alive through execution, including graph replays.
  Destroy the objects first. External pointer owners must keep the entire
  region live and in bounds, including allocations outside the range registry.
* Device calls accept `int`, `uint` or `float`. Portable texture reads support
  one signed/unsigned 8/16/32-bit or FP16/FP32 component. Normalized integer
  reads use 8/16-bit components. Surface accesses require one 32-bit component.
  Vector results, cubemap sampling, sRGB and anisotropic sampling are outside
  this set. The software filter rounds interpolation weights to 8 fractional
  bits. Exact tie and exceptional-value behavior needs hardware comparison.

Run `cargo test --test gpu texture_` for the API, graph and compiler checks.
`python3 tools/verify_gpu_images.py target/release/csxx` compiles and executes
the three Ascend source variants with host models. It does not run CANN hardware.

### Generic kernels

The [generic example](../examples/GpuGeneric/Kernels.csxx) uses a single
`where T : unmanaged` parameter. Both `T*` pointers and scalar `T` are
supported. The host uses `Kernels.Fill<float>(grid, block, output, 1.5f, count)`.
Specialization is fixed at build time. No type tag crosses the device ABI.

```sh
csxx gpu run examples/GpuGeneric --backend cpu --release
csxx gpu check examples/GpuGeneric --backend ascend --specialize 'Copy<int>' --specialize 'Copy<float>'
csxx gpu emit examples/GpuGeneric --backend nvidia --specialize 'Copy<ushort>'
```

Each entry defaults to float, int and uint. Specifying a type replaces that
entry's default list. Repeat the flag to select multiple types. Other entries
keep their defaults. Each selected instance must type-check independently and
meet the backend's parameter restrictions below. The host binder checks every
closed call against the device list, including calls inside generic helpers.
`emit` on a kernel file only checks the device. Unknown entries, duplicates
(including aliases) and unsupported device types are errors.

The [mixed example](../examples/GpuMixed/Kernels.csxx) specializes two
independent unmanaged parameters. Pass each ordered combination in full.
The defaults for two parameters are `<float,float>`, `<int,int>` and
`<uint,uint>`. More parameters use the same three homogeneous defaults.
Explicit casts such as `(U)value` inside a kernel entry are checked after
substitution. Ordinary host methods still follow the usual generic constraints.

```sh
csxx gpu run examples/GpuMixed --backend cpu --release --specialize 'Convert<System.Half,float>' --specialize 'Convert<float,int>'
```

Private helpers support ordinary overload resolution and generic unmanaged
parameters, including inferred arguments. Bound overloads get distinct
device symbols even if the C++ ABI erases their type difference. Public
entries must have unique names. Recursion and calls to public entries from
device code remain invalid.

### Mixed precision

[GpuPrecision](../examples/GpuPrecision/Kernels.csxx) takes `System.Half`
and `CSharpX.BFloat16` scalars and pointers. Both use 16-bit storage and
an unsigned 16-bit C ABI. Use explicit casts to and from float. Arithmetic
on two values of the same format computes in float then rounds once per
operator. For a FP32 accumulator, cast each input to float before multiplication.
Generic specializations use full names, for example
`--specialize 'Copy<System.Half>'`. The storage types are available to
ordinary source code, device kernels and [TorchSharp tensors](#precision-and-type-conversions).

Kernels accept `__float2half`, `__float2half_rn`, `__half2float`,
`__float2bfloat16`, `__float2bfloat16_rn`, `__bfloat162float` and the
four unsigned-short bit reinterpretations. Use `BitConverter.HalfToUInt16Bits`
or `BFloat16ToUInt16Bits` and their inverses on the host. Numeric conversions
use round-to-nearest-even when narrowing floating-point values. NaN payloads
can change during conversion. Explicit integer casts use the same FP32
intermediate and overflow rules as host code. Direct `double` to `Half`
rounds once on the host and all device backends.
The [precision verifier](../tools/verify_gpu_precision.py) checks the adjacent
binary32 and binary64 values around each binary16 midpoint, signed zero,
overflow, NaNs, random bits and subsequent UInt16 conversions.
It also checks [binary64 arithmetic](../tests/gpu/Binary64.csxx) on each
selected GPU backend, with 131,750 input pairs, eight results per pair,
and a final partial block. Arithmetic NaNs are checked by class. Negation
must preserve the payload and flip only the sign bit.

```sh
csxx gpu run examples/GpuPrecision --backend cpu --release
python3 tools/verify_gpu_precision.py target/debug/csxx
```

The optional oracle requires NumPy and PyTorch. Supply a device with
`--backend nvidia`, `--backend ascend` or `--backend ascend-a2`.

### Device subset

- Public static void methods are entries. Private static methods are device
  helpers and can be overloaded. Entry names must be unique. Recursion and device-side launches
  are rejected. Parameters support `int`, `uint`, `long`, `ulong`, `float`,
  `byte`, `sbyte`, `short`, `ushort`, pointers to those types and scalar
  `bool`, plus the two 16-bit floating formats above. Narrow integer and
  bool scalars cross the host launch ABI as 32-bit integers.
  All targets accept `double` and `double*`. CPU and NVIDIA use native
  arithmetic. Ascend runs [software binary64](../src/gpu/builtins/soft64.csxx)
  for addition, subtraction, multiplication, division, remainder, comparisons
  and scalar conversions. `gpu plan` reports `software_fp64` per entry,
  including transitive uses in private helpers. Copies, bit reinterpretation
  and sign changes use raw bits. The host launch ABI keeps the original
  `double` arguments. Software division in particular is expensive. This
  does not enable native FP64 instructions or FP64 tensor-core operations.
- [GpuDescriptors](../examples/GpuDescriptors/Kernels.csxx) declares
  `View2D` beside `Kernels` and `Region` inside it. The generated host
  bindings expose `View2D` and `Kernels.Region`. Pass these by value.
  The compiler flattens the fields to scalar launch arguments and rebuilds
  a private copy in each lane. Nested field access, mutation of a local
  copy, struct initializers, `default` and `sizeof` are supported. Run
  `csxx gpu plan examples/GpuDescriptors --backend ascend-a2` and check
  `value_layouts` for sizes, alignment and offsets. [The compiler](../src/gpu/records.rs)
  checks the layout in C++ using `static_assert`. Use nonempty sequential
  structs with public mutable scalar or embedded value fields. Pointer
  fields, references, methods, auto-properties, explicit offsets, custom
  packing, generic structs and pointers to these structs are unsupported.
  Each descriptor and each expanded entry taking descriptors is limited
  to 256 scalar parameters. Pass device pointers as separate arguments.
- `threadIdx`, `blockIdx`, `blockDim` and `gridDim` have read-only `int` axes
  `x/y/z`. Use scalar arithmetic, casts, conditionals, loops and typed pointer
  indexing. Pointers are unsafe. Callers own size, aliasing, valid shifts,
  divisors, conversion ranges and race-free access. Avoid division by zero
  and signed minimum divided by negative one. Device exceptions are unavailable.
- `int* p = stackalloc int[4];` creates private storage per logical thread.
  [GpuScratch](../examples/GpuScratch/Kernels.csxx) calls the same helper
  with a private array and a global pointer. Generic `T*` works after
  specialization. The count must be constant and the element must be a
  supported scalar. The [stack limits](byte-views.md) are compiler ceilings.
  Use small buffers and inspect device reports for spills and hardware limits.
  Keep a pointer in one address space throughout its lifetime. Do not
  issue device atomics against thread-private addresses.
- Pass a mutable value by address with `int pred = 0; Set(&pred);`.
  The pointer refers to the original per-thread slot. A helper may read
  or update it during the call. Pointers to pointers and returning a
  pointer to a local are unsupported. A value written through an alias
  may vary across lanes even when initialized to a constant.
- All targets support `SharedInt(n)`, `SharedUInt(n)` and
  `SharedFloat(n)` with positive constant lengths totalling at most 48 KiB
  per block. All lanes must reach every `__syncthreads()` in the same order.
  `__syncthreads_count`, `__syncthreads_and` and `__syncthreads_or` accept
  int or bool predicates. The [collectives example](../examples/GpuCollectives/Kernels.csxx)
  exercises repeated votes and helper calls in 3D blocks. Ascend 950 reserves
  four bytes of the block budget for votes. Vendor compilation conservatively
  rejects barriers under potentially lane-dependent control flow. Put the
  condition on the data so that every lane reaches the collective.
  Under `CSXX_SIMT` (CPU, NVIDIA and 950), `__threadfence()` and
  `__threadfence_block()` order memory operations.
  See [GpuAtomics](../examples/GpuAtomics/Kernels.csxx) for a histogram and
  read-modify-write checks. All atomic functions return the previous value.
  `atomicAdd` and `atomicExch` support `int`, `uint` and `float`.
  `atomicSub`, `atomicMin`, `atomicMax`, `atomicCAS`, `atomicAnd`, `atomicOr`
  and `atomicXor` take `int` or `uint`. `atomicInc` and `atomicDec` take `uint`.
  [The intrinsic table](../src/gpu/check.rs) lists 44 single-precision math
  functions including `rsqrtf`, `fmaf`, `log1pf`, `expm1f`, `tanhf` and `erff`.
  Results can vary in the last bits across vendor math libraries.
- [Integer intrinsics](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-math-api/cuda_math_api/group__CUDA__MATH__INTRINSIC__INT.html)
  include `__brev[ll]`, `__clz[ll]`, `__ffs[ll]`, `__popc[ll]`,
  `__fns`, `__byte_perm`, `__funnelshift_l/lc/r/rc`, `__hadd`, `__rhadd`,
  `__mul24`, `__mulhi`, `__mul64hi`, `__sad` and their unsigned forms.
  Use a base from 0 through 31 for `__fns`. The sign of the offset
  controls the search direction. The base participates for either direction.
  `__dp2a_lo`, `__dp2a_hi` and `__dp4a` take three packed `int` or three
  packed `uint` arguments. For signed lanes the low byte `0xff` denotes -1.
  Accumulation wraps at 32 bits. NVIDIA emits native dot instructions from
  SM 6.1. The [portable code](../runtime/gpu/integer.hpp) also covers
  both Ascend implementations. Test [the generated kernels](../tests/gpu/IntegerOps.csxx)
  with `cargo test --test gpu -- integer_intrinsics`.
- [Bit-preserving conversions](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-math-api/cuda_math_api/group__CUDA__MATH__INTRINSIC__CAST.html)
  include `__float_as_int`, `__float_as_uint`, `__int_as_float` and
  `__uint_as_float`. All targets also accept `__double_as_longlong`,
  `__longlong_as_double`, `__hiloint2double`, `__double2hiint` and
  `__double2loint`. They reinterpret the bits, including signed zero
  and NaN payloads. Ordinary numeric casts still perform conversions.
- 32-lane operations include `warpSize`, `__activemask()`, `__syncwarp`,
  `__ballot_sync`, `__any_sync`, `__all_sync` and `__shfl_sync` plus the up,
  down and xor variants. Shuffle widths are powers of two from 1 to 32.
  [CUDA participation rules](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#warp-shuffle-functions)
  require callers and source lanes to participate. NVIDIA uses native masks.
  The CPU model accepts explicit submasks, checks sources and treats
  `__activemask()` as a converged operation over the physical warp including
  tails. Use explicit masks for divergence on the CPU.
- `__match_any_sync(mask, value)` and `__match_all_sync(mask, value, &pred)`
  compare bit patterns, including NaN payloads and signed zeros. They return
  `uint` masks. Initialize `int pred = 0;` before passing its address.
  Inputs may be 32/64-bit signed or unsigned integers, `float` or
  `double`. `__reduce_add_sync`, `__reduce_min_sync` and
  `__reduce_max_sync` accept `int` and `uint`. The `and`, `or` and `xor`
  variants accept `uint`. NVIDIA uses native match from SM 70 and native
  integer reduction from SM 80 with shuffle fallbacks on earlier targets.
  See [GpuCollectives](../examples/GpuCollectives/Kernels.csxx).
- Ascend 950 accepts block-uniform control flow and `0xffffffffu`,
  `__activemask()` or proven aliases through locals and device helpers.
  Every definition, call and return must preserve the full active set.
  Host-supplied masks and indirect writes invalidate this proof.
  Its [shuffle](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_shfl_functions/asc_shfl.md)
  receives a computed absolute source lane. Votes use [asc_ballot](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_vote_functions/asc_ballot.md).
  A full-mask `__syncwarp` uses a stronger block barrier. Partial or unproven
  masks are rejected. A2/A3 use [software collectives](#a2-and-a3-software-collectives).
- [Reduction](../examples/GpuReduction/Kernels.csxx) checks 1003 elements
  with a neutral value in inactive lanes. The expected sum is 503506.
  The CPU reference serializes blocks and creates OS threads for barriers.
  Thread creation failure returns 701 and a mismatched barrier can return 719.
  This executor cannot certify race freedom or hardware performance.
- On A2/A3 a single vector core iterates logical coordinates for independent
  kernels. It also supports software warp and block phases. For atomics
  see [exclusive grid updates](#atomic-updates-inside-one-grid).
  It accepts [scalar operations](../runtime/gpu/aiv_scalar.hpp) and
  [vector-assisted functions](../runtime/gpu/aiv_math.hpp)
  including `expf`, `expm1f`, `logf`, `log1pf`, `sqrtf`, `rsqrtf`,
  `log2f`, `log10f`, `hypotf`, `powf`, `fabsf`, `copysignf`, `nextafterf`,
  `fminf`, `fmaxf`, `fdimf`, `floorf`, `ceilf`, `truncf`, `roundf`, `nearbyintf` and `rintf`.
  The latter two round to nearest with ties to even. `cbrtf`, `logbf`,
  `ldexpf`, `scalbnf`, `atanf` and `atan2f` use scalar arithmetic. `exp2f`,
  `tanf`, `asinf`, `acosf`, `sinhf`, `coshf`, `asinhf`, `acoshf` and `atanhf`
  use vector assistance. `tanf` shares advanced scratch between Sin and Cos.
  [Explicit `fmaf`](../src/gpu/builtins/fma.csxx) on A2/A3 uses a
  48-bit product, sticky alignment and a single nearest-even rounding.
  This path uses scalar operations only. CPU, NVIDIA and Ascend SIMT
  retain the native call.
  [`tgammaf` and `lgammaf`](../src/gpu/builtins/gamma.csxx) use a
  reciprocal Gamma series, recurrence and software binary64 on A2/A3.
  They require no TPipe. Check the cost on the target hardware.
  Float `%`, `%=` and
  `fmodf` truncate the quotient. `remainderf` rounds the quotient to nearest
  with ties to even. Scalar operations require no TPipe. Vector-assisted
  math uses a 64-byte UB area per serial grid plus any advanced scratch.
  This path prioritizes
  compatibility. Use tile operations for dense workloads. Other SIMT math
  functions still require a supported target.

## Verification

```sh
cargo test --locked --bin csxx --test gpu --test torchsharp --test using_static --test ffi2
python3 tools/verify_gpu_ptx.py target/debug/csxx --cuda-path "$CUDA_HOME" --arch sm_80
python3 tools/verify_gpu_collectives.py target/debug/csxx
```

The optional PTX check needs an LLVM clang++ with NVPTX support, CUDA headers
and libdevice. Use `--clang` for a non-default compiler and `--sdk-version 12.6`
if the host SDK version must be overridden. It cross-compiles the host launchers,
checks device entries, shared arrays, barriers and atomics, and needs no GPU.

The GPU tests check source generation, invalid input and failure propagation.
The [Ascend ABI test double](../tests/gpu/ascend_abi.c) checks C call arguments,
event and stream status conversion, repeated initialization, two workspace
sizes and cleanup after an injected ACLNN failure. It needs no device SDK.
Linux and macOS also exercise the C++ reference executor, including a
17 × 19 by 19 × 23 matrix with partial tiles in all three dimensions.
To run the rectangular test, input reuse check and 1024 × 1024 example on a
device, set `CSXX_TEST_GPU` to the installed backend. For example,

```sh
CSXX_TEST_GPU=nvidia cargo test --locked --test gpu torch_device_dispatch
```

Use `ascend`, `ascend-a2` or `ascend-a3` for Huawei devices. Run vector
addition on the same backend. For NVIDIA and Ascend 950, also run the reduction.
The [15-project review](gpu-references.md) records design choices and
the distinction between source portability and driver compatibility.

## Portable elementwise tiles

The [fused affine and ReLU example](../examples/GpuTile/Kernels.csxx) has a single source
for all four targets. Its [host](../examples/GpuTile/Program.csxx) runs 2051 elements
and checks 13 guard elements after the logical end.

```csharp
public static void AffineRelu(float* x, float* bias, float* y, float scale, int count)
{
    float scaled = TileLoad(x) * scale;
    TileStore(y, TileRelu(scaled + TileLoad(bias)), count);
}
```

Use `Kernels.AffineRelu(a, b, c, 2.0f, count, stream)` with device pointers. The
stream is optional. Tile entries choose their own launch dimensions. Each buffer
must contain at least `count` contiguous float32 elements. Exact in-place use is
allowed. Shifted overlaps with a destination and overlap between distinct
destinations are rejected before submission. Each entry ends in one or more
`TileStore` calls with the same count. Compute all loads and temporary
assignments before the first store. All results observe the original input
values. [GpuOptimizer](../examples/GpuOptimizer/Kernels.csxx) writes the
parameter and both moments of Adam in one dispatch. Its loop includes a
partially filled final tile and checks all four buffers, including the gradient.

[`GpuGroupedTiles`](../examples/GpuGroupedTiles/Kernels.csxx) maps a
logical `[rows,width]` slice of physical `[rows,groups,width]` data.
`TileLoadGroup(pointer,width,groups,index)` reads one group.
`TileStoreGroup(pointer,value,count,width,groups,index)` writes one group.
Use literals for the group count and index, one width parameter throughout
the entry and one group count per buffer. Different groups may be written
on one destination, each at most once. For nonempty dispatches,
`width > 0`, `count % width == 0`, and each buffer must hold
`count * groups` elements within the signed 32-bit limit. Overlap checks
use this physical size. Exact input/output aliasing requires equal pitches.
On A2/A3 a short DMA stops at the end of **each** row. Run
`csxx gpu run examples/GpuGroupedTiles --backend cpu --release` for an
in-place two-group update and a simultaneous flat output.

`TileLoadRow(buffer,width)` reads `buffer[i % width]` and
`TileLoadGroupRow(buffer,width,groups,index)` reads
`buffer[index * width + i % width]`. A repeated row occupies exactly
`width * groups` elements. This extent has its own signed 32-bit bound
independent of the batch size. A repeated row is read-only and every
store must be disjoint from it, even with identical pointers. `RowBlend`
in the example applies a shared gain and two of three bias rows while
updating its dense input in place. The reference checks allocate the
three matrices adjacently, so treating a shared row as a full dense
matrix fails the test.

Map expressions may use float locals, scalar float parameters, constants, `+ - * /`, unary
minus, `sqrtf`, `rsqrtf`, `expf`, `exp2f`, `logf`, `log2f`, `log10f`, `log1pf`,
`expm1f`, `fabsf`, `erff`, `erfcf` and `TileRelu`. Supported trigonometric and
hyperbolic maps include `sinf`, `cosf`, `tanf`, `asinf`, `acosf`, `atanf`,
`atan2f`, `sinhf`, `coshf`, `tanhf`, `asinhf`, `acoshf` and `atanhf`.
CPU and SIMT use single-precision functions. The [A2/A3 vector path](../src/gpu/tile/real.rs)
expands the formulas before buffer planning, using polynomials when
`abs(x) < 0.25` for `log1pf` and `abs(x) < 0.125` for `expm1f`.
The plan includes all temporary values and predicates. See the
[portable test kernels](../tests/gpu/TileReal.csxx). Float comparisons can
select per-lane results, including nested `x > 0.0f ? x : slope * x`.
Each comparison may use `<`, `<=`, `>`, `>=`, `==` or `!=`. Both arms must
be pure float tile expressions and can be evaluated for every lane. Keep
pointer arithmetic, side effects, thread coordinates and branches that guard
invalid addresses in ordinary kernels. `mask_bytes` in `gpu plan` counts the
shared predicate storage within `scratch_bytes`.

A [launch-wide choice](../tests/gpu/TileUniform.csxx) may test a direct
`bool` parameter or its negation. Both branches still need to be pure.
CPU and SIMT use a scalar choice. MLIR receives an `i1` argument. A2/A3
select a local buffer handle before the tile loop. A `uniform` node has
`slot: null` in the plan. Both candidate buffers stay live until the last
use of that handle. Only lane comparisons allocate predicate storage.

A map may pass loaded values to private static helpers with `float` parameters,
straight-line `float` locals and one final `float` return. See
[TileHelpers](../tests/gpu/TileHelpers.csxx). Helpers may call other such
helpers. They cannot access pointers, mutate parameters, branch, synchronize,
or read thread coordinates. The planner evaluates arguments once, caches
calls by bound method and argument nodes, and reports `inline_calls` including
cache hits. Limits are 24 nested calls, 4096 helper visits and 512 graph
nodes. A helper shared with an ordinary kernel retains its scalar definition.

A2/A3 use
[Compare](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0066.html) and
[Select](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0070.html) with a packed mask.
The last comparison rounds up to complete 64-float repeats in local storage.
Global reads and writes use only the requested element count.

```sh
csxx gpu plan examples/GpuTile --backend ascend-a2
csxx gpu mlir examples/GpuTile --backend nvidia
csxx gpu emit examples/GpuTile --backend ascend-a2
csxx gpu run examples/GpuTile --backend cpu --release
```

The compiler builds a graph from typed device HIR and deduplicates identical
pure operations. `plan` shows node IDs by array index, zero-based argument
numbers, the inclusive last use and the assigned vector buffer slot.
`scratch_bytes` describes the Ascend vector schedule. The same graph drives
three code generators.

- CPU uses a contiguous scalar loop.
- NVIDIA and Ascend 950 use grid-stride SIMT launches.
- A2/A3 use up to eight vector cores, a [TBuf](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/programug/Ascendcopdevg/docs/en/guide/operator_practice/simd_operator_impl/vector_programming/tbuf_usage.md)
  in unified buffer, vector arithmetic, conservative pipeline barriers and
  [DataCopyPad](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/programug/Ascendcopdevg/docs/en/guide/programming_guide/programming_model/ai_core_simd_programming/cpp_tensor_programming/memory_vector_computation.md)
  for the exact tail byte count. A scratch slot becomes reusable after its
  final use. The planner shrinks the tile from 1024 to at least 64 elements
  to fit a 64 KiB scratch budget, rejecting programs that still exceed it.

`gpu mlir` exports only tile entries as standard MLIR with ranked memrefs and
explicit extent checks. Vendor builds use the graph directly. MLIR is optional.
For the host MLIR reference, lower math to libm before MathToLLVM. LLVM 22
can otherwise lose tiny inputs in `log1p` and `expm1`.
To compile and execute the exported example independently, run
`python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin /path/to/llvm/bin`
from the checkout with MLIR and Clang 22 installed.
Start with the [compiler tasks and acceptance tests in Chinese](gpu-compiler-tasks.zh-CN.md).
The [chronological compiler notes](gpu-compiler-next.zh-CN.md) include earlier probes and completed changes.
The [compiler development guide in Chinese](gpu-compiler.zh-CN.md) describes
front-end changes and proposed longer-term work.

## Dense matrix tiles

The [standalone matrix example](../examples/GpuMatmul/Kernels.csxx) and
[TorchSharp](../libraries/TorchSharp/Kernels.csxx) use the same entry body.

```csharp
public static void Matmul(float* a, float* b, float* c, int m, int k, int n)
    => TileMatmul(a, b, c, m, k, n);
```

The same intrinsic accepts three `System.Half*` or three `CSharpX.BFloat16*`
buffers. `gpu plan` reports the storage dtype, bytes per element and FP32
accumulator. SIMT widens on load and rounds once on store. The MLIR reference
uses `memref<?xf16>` or `memref<?xbf16>` with explicit `extf` and `truncf`.
The Atlas A2/A3 binding uses the matching [ACL data type](https://www.hiascend.com/document/detail/en/canncommercial/850/API/appdevgapi/aclcppdevg_03_1346.html)
with the vendor's KEEP_DTYPE policy. Intermediate precision on ACLNN depends
on the installed software and chip.

Call `Kernels.Matmul(a, b, c, m, k, n, stream)` on the host. The optional
stream is the only additional parameter. Operands have contiguous row-major
shapes M×K, K×N and M×N. Input regions may coincide. The output cannot overlap
either input. Zero M or N does no work. Zero K fills a nonempty output with zeros.
Each nonempty buffer is limited to 2,147,483,647 elements. The caller is
responsible for actual capacity and alignment. The MLIR reference receives
explicit lengths. Its caller must respect the same disjoint output contract.

- `TileMatmulT(a, weight, c, m, k, n)` consumes a row-major N×K weight
  directly. `linear` and `matmul` automatically select this form for a
  transposed dense right operand. One input row uses a warp per output
  channel on NVIDIA and Ascend SIMT. Multiple rows use the regular tiles
  with K-contiguous weight loads. A2/A3 receive K×N logical shape, strides
  `[1,K]` and N×K storage through [aclCreateTensor](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/910/API/aolapi/operatorlist_00019.html).
  The CSharpX caller allocates no transposed copy. CANN's internal workspace
  and timing still require a hardware measurement.
- `TileMatmulLeftT` reads K×M and K×N. `TileMatmulBothT` reads K×M and N×K.
  The logical dimensions M, K, N and row-major M×N output are unchanged.
  Both operations have FP32, FP16 and BF16 overloads and batched variants.
  Left transposes use `a[p*m+row]`. The A2/A3 descriptor has logical shape
  [M,K], strides [1,M] and physical shape [K,M]. SIMT loads adjacent M
  elements and writes them into a padded local tile. The MMA path keeps the
  original accumulator and fragment layout. `gpu plan` exposes both
  `left_transposed` and `right_transposed`. Check the generated models with
  `python3 tools/verify_gpu_rows.py csxx --matrices-only` using the path to
  a built compiler. [TorchMatrixLayouts](../tests/gpu/TorchMatrixLayouts.csxx)
  exercises an offset view and shared right operands with launch tracing.
- `TileBatchMatmul(a,b,c,m,k,n,leftOuter,leftInner,rightOuter,rightInner)`
  preserves the two batch axes independently. For each axis the extents
  must match or one must be 1, including the empty case `0 × 1 → 0`.
  The output is laid out as `[outer,inner,m,n]`. The same four layouts
  apply. The plan contains `batch_shape_args: [[6,7],[8,9]]`. SIMT
  kernels recover the two coordinates inside the grid loop. A2/A3 use
  one [aclnnMatmul](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnMatmul.md)
  invocation with rank-four ND descriptors. No CSharpX-side expansion to
  the output batch size is needed. In training, a non-flattenable batch
  prefix can require a saved copy of the unexpanded operand for the
  opposite gradient. The copies are separate stream operations. In
  `no_grad()` they are skipped. The vendor operator can do internal work.
  Run `python3 tools/verify_gpu_broadcast.py target/release/csxx --backend cpu`
  for the [forward and gradient example](../examples/TorchBatchBroadcast/Program.csxx).
  See the [validation report](gpu-broadcast-validation.zh-CN.md) for
  supported layouts, errors and hardware commands.
- TorchSharp uses `BroadcastMatmulDouble` for FP64 partial broadcasts with
  two nontrivial batch axes. This raw kernel takes the checked output
  extents, four singleton flags and two transpose flags. NVIDIA uses native
  double precision. Ascend uses CSharpX software FP64 with the SIMT or
  block DMA path. `gpu plan` reports the kernel in `launch_abi` with
  `software_fp64` set on Ascend. The three typed matrix tiles above keep
  their separate precision contracts. Run `cargo test --test gpu --
  broadcast_double_runs_generated_products_without_narrowing` for host
  checks of the emitted bodies and `verify_gpu_ptx.py` to check the
  FP64 instructions on CUDA. Both checks can run without vendor devices.
- `csxx gpu plan examples/GpuMatmul --backend nvidia` shows the register
  and block shapes. The [SIMT emitter](../src/gpu/tile/matrix.rs) masks
  reduction tails, uses two barriers for each K tile and writes four guarded
  results per lane. The CPU models in `tools/verify_gpu_rows.py` force a
  single block to traverse multiple tiles and count global input reads.
- Add `--cuda-arch sm_80` to `gpu plan`, `gpu build` and `gpu run` for
  Ampere. Choose the actual target on other machines. For SM80 and above
  the [MMA emitter](../src/gpu/tile/matrix/mma.rs) packs 16-bit operands
  into paired registers and runs eight warps per 32×32 output tile with
  FP32 accumulators. See the [PTX fragment layout](https://docs.nvidia.com/cuda/parallel-thread-execution/index.html#warp-level-matrix-fragment-mma-16816-float).
  Earlier targets and FP32 keep the SIMT path. If omitted, the CUDA
  compiler's default architecture controls `__CUDA_ARCH__`. In that case
  the plan lists alternatives. Architecture is part of the device cache key.
  `verify_gpu_ptx.py --arch sm_75` and `--arch sm_80` check the emitted
  instructions. Validate rounding, registers and occupancy on the target GPU.
- `csxx gpu bindings examples/GpuMatmul --backend ascend-a2` prints the
  CSharpX ACLNN call, including the descriptors, workspace and cleanup.
  `gpu emit` prints only the device side. A pure A2/A3 matrix module needs no
  custom device compilation. Each ACLNN call waits on its own or borrowed
  stream before reclaiming temporary storage. Nonzero statuses propagate.
- `csxx gpu run examples/GpuMatmul --backend cpu --release` tests rectangular
  products, overflow and padding. Repeat on the intended vendor backend.

## Row reductions and normalization

`TileColumnSum(input,output,columns,rows)` and `TileColumnMean` reduce
a row-major `[rows,columns]` input to a vector of `columns` values. The
output length comes first, just as for other reductions. Adjacent SIMT
lanes read adjacent columns. AIV adds strips of at most 1024 columns
using 8192 bytes of scratch. For a contiguous matrix with up to 64 rows,
`sum(0)` and `mean(0)` can skip the transpose. Longer reductions retain
the existing tree implementation. See `P0.68` in [the compiler notes](gpu-compiler-next.zh-CN.md).

Single-output row entries use `TileRowSum`, `TileRowMean`, `TileRowProd`,
`TileRowMax`, `TileRowMin`, `TileRowArgMax`, `TileRowArgMin`, `TileSoftmax`
or `TileLogSoftmax`. Pass the four parameters in declaration order.

```csharp
public static void RowSoftmax(float* x, float* y, int rows, int columns)
{
    TileSoftmax(x, y, rows, columns);
}
```

Call `Kernels.RowSoftmax(x, y, rows, columns)` with an optional stream.
`TileRowVarMean(x, variance, mean, rows, columns, correction)` and
`TileRowStdMean(x, std, mean, rows, columns, correction)` use disjoint
FP32 buffers. Each output contains `rows` elements. Pass 1 for a sample
estimate or 0 for population statistics. An unbiased singleton yields a NaN
and its original mean. Empty rows are handled by the tensor library.

Inputs are contiguous row-major float32. Sum, mean, product and value-only
extrema write one float per row. For both outputs, pass a fifth device buffer
to `TileRowMaxWithIndex(x, indices, rows, columns, values)` or
`TileRowMinWithIndex`. The buffers must be disjoint. The row is scanned once.
The two index reductions accept `long*` as the second argument and write
one Int64 per row. They choose the first NaN or the first matching extremum,
including ties across warps and chunks. See [greedy selection](../tests/gpu/TorchExtrema.csxx).
CUDA and 950 exchange a value and an index per warp, using at most 64 bytes
of shared memory. A2/A3 compare in UB after an exact-length transfer, with
4,128 bytes of scratch for one output and 4,160 for two. On A2/A3 the
product path folds valid pairs in UB at multiples of eight floats and
multiplies the last eight or fewer elements without touching tail padding.
Each reduction reads its input once. An unmasked call to
`logits.argmax(-1,true)` on resident FP32 logits only needs to return eight
bytes per row to the host when the selected index is read.
Normalizations write one float per input element. Input and output must be
disjoint. Zero rows are a no-op. Otherwise columns must be positive and
`rows * columns` must fit a signed int. TorchSharp handles empty axes itself.

The [tile-rs guide](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
illustrates rowwise maximum, shifted exponential sum and normalization.
Here the peak and denominator span the entire row, including tails beyond 1024
columns. CUDA and 950 choose 32, 64, 128 or 256 lanes. Warp shuffles
reduce each group of 32. Larger blocks use two barriers per reduction and up
to 32 bytes of shared memory for warp results. Up to 256 columns fit in
registers. A2/A3 keep up to 1024 columns in UB. These short rows read the
input once. Both GPU paths use online normalization for longer rows, updating
a running maximum and rescaling the partial sum before a second pass writes
output. The CPU and MLIR references keep separate maximum and sum passes.
A2/A3 stream 1024-element chunks on each AIV, using
[ReduceMax](https://www.hiascend.com/en-sg/document/detail/en/canncommercial/850/API/ascendcopapi/atlasascendc_api_07_0076.html)
and [ReduceSum](https://www.hiascend.com/en-sg/document/detail/en/canncommercial/850/API/ascendcopapi/atlasascendc_api_07_0078.html)
with 16,416 bytes of scratch for normalization or 8,224 for reductions.
Floating-point sums may differ by reduction order. Device accumulators are f32.

Inspect `csxx gpu plan examples/TorchMatmul --backend ascend-a2`. Run
`python3 tools/verify_gpu_rows.py target/debug/csxx` to execute generated
row bodies on CPU models of SIMT and Ascend vector operations. The models
exercise 18 widths, guard values, input read counts and non-finite logits. They omit SDK headers, driver calls and
pipeline timing. Run `tools/verify_torchsharp.py` with each real backend for
on-device comparisons including gradients and reductions across inner axes.

## Incremental builds

`CSXX_BUILD_TRACE=1` reports the `gpu-device` stage. Reuse requires a matching
driver, flags, dependency manifest and library digest. Missing dependency
support disables reuse. Use `--no-cache` after changing untracked toolchain
inputs or include search order. Measure in an isolated directory with
`python3 tools/benchmark_gpu_build.py target/debug/csxx --backend cpu`.
Measure the host compiler separately with
`python3 tools/benchmark_gpu_frontend.py target/release/csxx --backend nvidia`.
This command compares cold, unchanged and edited copies of TorchTransformer.
Add `--baseline /path/to/other/csxx --json` to compare compiler builds with
alternating order and independent caches. No device driver is required.

## API inventory

The [gap table](gpu-api.zh-CN.md) compares public method names in selected
owners against [TorchSharp at 8f4def0](https://github.com/dotnet/TorchSharp/tree/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp)
and the [CUDA Runtime 12.6](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/index.html)
header (`CUDART_VERSION 12060`). From a full CSharpX checkout, set
`TORCHSHARP` to the upstream repository and `CUDA_HOME` to the toolkit.
The report reads source text without compiling or loading either dependency.

```sh
cargo run --locked --example gpu_api -- \
    --torchsharp "$TORCHSHARP/src/TorchSharp" \
    --cuda-runtime "$CUDA_HOME/include/cuda_runtime_api.h"
```

Add `--find torch.randn` to print declarations with paths and line numbers,
`--json` for machine-readable lists including overloads or `--markdown` to
regenerate the table. The parser inspects C# syntax trees, combining conditional
branches, and reads public `extern` declarations before the CUDA header's
private version section. It compares whitespace-normalized return types,
method names, type parameters, static modifiers and parameter lists, including
names and defaults. `matching_headers` counts a method name once when at least
one C# overload matches. `matched_overloads` counts individual distinct
declarations, and `unmatched_headers` lists every remaining declaration.
Type aliases, constraints, inheritance, implicit
conversions and overload resolution require separate compiler tests. A match
does not establish support for a particular backend, precision or input shape.

Check calls generated directly from the upstream `torch.nn.functional` declarations.
The generator covers positional arguments, named arguments in reverse order,
omitted optionals and each optional supplied individually by name. Use
`--backend native` to restrict the check to one frontend and `--source path.csxx`
to keep the reproducer. The default checks all six build targets.

```sh
cargo run --locked --example gpu_api -- \
    --torchsharp "$TORCHSHARP/src/TorchSharp" \
    --cuda-runtime "$CUDA_HOME/include/cuda_runtime_api.h" --json > target/gpu-api.json
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch.nn.init
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch.nn --matched-only
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch --matched-only
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch.Tensor --matched-only
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch.autograd
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch.linalg --matched-only
python3 tools/verify_torchsharp_calls.py target/debug/csxx target/gpu-api.json --owner torch.special --matched-only
python3 tools/generate_typed_inputs.py
```

The default check fails for any unmatched declaration. `--matched-only`
limits generation to matched signatures while an owner is being ported.
Container probes include empty and expanded `params` calls and specialize
the generic module argument with `Linear`. Tensor probes instantiate `T` with
`float`. Use `--method tensor --method as_tensor` with `--owner torch`
to isolate the input factories. For `clamp` and `clamp_` the probes
always supply at least one typed bound because omitting both is ambiguous
between the Tensor and Scalar overloads in C# and CSharpX.
The source comparison normalizes
comma spacing in generic types, parameter lists and tuples, and spacing
around default argument delimiters. It preserves quoted defaults.

For code using named arguments on older builds of this branch, update
`nn.functional.linear(weight: …)` to `weights:` and
`nn.functional.log_softmax(input: …)` to `x:`. The six-argument attention
overload keeps TorchSharp's spelling `is_casual`. Calls using `is_causal`,
`scale` or `enable_gqa` select the extended overload.

See the [per-backend CUDA call paths](gpu-cuda-routes.zh-CN.md). The
route check compiles identical public calls and traces the unoptimized
LLVM IR. Its count of unconditional status 801 returns is a lower bound.
The [Ascend failure inventory](gpu-ascend-unsupported.zh-CN.md) distinguishes
the 19 literal returns, two forwarding wrappers and conditional failures.
A successful compilation does not establish support for any device.
For the 303 CUDA 12.6 host names, also test the actual binary declarations.
These checks need Clang, a 64-bit LP64 host and the matching CUDA headers.

```sh
python3 tools/verify_cuda_layout.py target/debug/csxx --cuda-include "$CUDA_HOME/include"
python3 tools/verify_cuda_bindings.py target/debug/csxx --cuda-include "$CUDA_HOME/include"
python3 tools/verify_cuda_routes.py target/debug/csxx --cuda-include "$CUDA_HOME/include" --check docs/gpu-cuda-routes.zh-CN.md --check-ascend-audit docs/gpu-ascend-unsupported.zh-CN.md
```

The second check obtains versioned export names and signatures from Clang's
C AST after preprocessing. It compiles a temporary C library with those
exact declarations. The copied CSharpX runtime calls all 296 imports and
checks the six legacy thread aliases and one local descriptor constructor.
The stubs use high bits, unique argument values, by-value aggregates and
ref/out byte patterns. Both Debug and Release must pass. Pointers exposed
as `nint` are checked at pointer width. This test does not validate the
memory behind an arbitrary raw pointer or run a GPU driver. The API table
is scoped to `cuda_runtime_api.h` and excludes the driver API and separate
toolkit libraries.
