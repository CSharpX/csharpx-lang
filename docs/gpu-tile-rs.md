# Running the 33 tile-rs examples from one CSharpX project

[TorchTiles](../examples/TorchTiles/Program.csxx) combines operations from `TorchSharp.torch` and
`torch.nn.functional`. An [independent PyTorch reference](../tools/verify_gpu_tiles.py) implements
the formulas. The [dispatch table](gpu-tile-dispatch.md) records observed CPU launches and the
compiler's plan for each device. The [compiler tasks](gpu-compiler-tasks.md) and
[implementation notes](gpu-compiler-next.md) cover arguments, addressing, buffers and gradients.

## Reproduce the checks

Build from the repository root. SDK users can replace `target/release/csxx` with `bin/csxx`.
The example itself requires only CSharpX. The numerical comparison requires Python, NumPy and
PyTorch. Select the execution target explicitly. A missing device should cause the run to fail.

```sh
cargo build --locked --release
target/release/csxx run examples/TorchTiles --release
target/release/csxx gpu run examples/TorchTiles --backend cpu --release --trace-launches
python3 tools/verify_gpu_dispatch.py target/release/csxx --check docs/gpu-tile-dispatch.md
python3 tools/verify_gpu_tiles.py target/release/csxx
```

On a Linux host with the vendor SDK configured, run the same project using the line for the
installed device. The `ascend` target selects Ascend 950 SIMT. Both `ascend-a2` and `ascend-a3` use dav-2201.

```sh
python3 tools/verify_gpu_tiles.py target/release/csxx --backend nvidia
python3 tools/verify_gpu_tiles.py target/release/csxx --backend ascend
python3 tools/verify_gpu_tiles.py target/release/csxx --backend ascend-a2
python3 tools/verify_gpu_tiles.py target/release/csxx --backend ascend-a3
```

The example's `--trace` option reads every result back. The compiler's `--trace-launches` option
prints calls and return codes from generated host bindings without reading arguments. Disable
both for throughput measurements and synchronize at both ends of the timed region.
`gpu check` and `gpu plan` check compilation and layout. Hardware runs additionally exercise
drivers, CANN or nvcc, execution order, floating-point behavior and device errors.

## Reference definitions

Numbers follow the `tile_kernel` examples in the [tile-rs book](https://yijunyu.github.io/ascend-rs-docs/en/print.html).
Some examples illustrate decomposition or omit parts of the named operation. The checks below
use the published shapes and mathematical objectives. The [public repository](https://github.com/yijunyu/tile-rs)
describes releases and usage. The private Rust code generator was unavailable for comparison.
These checks establish neither binary compatibility nor equivalent performance.

| Case | Shape and operation | What CSharpX checks |
|---:|---|---|
| 1 | 1×4096 GELU | `quick_gelu` uses `x*sigmoid(1.702*x)`. Ordinary `gelu` still defaults to erf. |
| 2 | 1×1024 softmax | Subtract the row maximum before summing exponentials. |
| 3 | 1×768 LayerNorm | Normalize by the mean and population variance with eps=1e-5. The published example body calls only softmax. |
| 4 | 1×4096 RMSNorm | Apply the full root mean square scaling and per-channel gamma with eps=1e-5. |
| 5 | 32×32 by 32×32 | Multiply row-major FP32 matrices. |
| 6 | S=64, D=128 | Non-causal SDPA with scale 1/√128. |
| 7 | N=K=32, D=64 | Check `-2XCᵀ`, then compare the full distance and argmin against sums of squared differences. |
| 8 | BL=32, Ci=Co=64 | View [4,8,64] as [4,64,8] for pointwise convolution. Compare it with the example's [32,64] matrix product. |
| 9 | 1×4096 SiLU | Evaluate `x*sigmoid(x)`. |
| 10 | 1×128 RoPE | Pair adjacent channels. Test position 7 as well as 0 so omitting the rotation fails. |
| 11 | 64×64 causal mask | Keep the diagonal and lower triangle. Write negative infinity above the diagonal. |
| 12 | V=32000, D=128, N=32 | Look up 32 int64 IDs including the first and last row. |
| 13 | N=32, V=32000 | Use `nn.Reduction.None` to retain one loss per sample in [32,1]. |
| 14 | 32×64 transpose | Share storage and check every logical coordinate on read. |
| 15 | 1×4096 affine RMSNorm | Include the full row reduction, broadcast rsqrt and gamma with eps=1e-6. |
| 16 | Top 8 of 32×256 | Select stably and apply softmax to the eight chosen columns. Compare indices and weights. |
| 17 | 32×128 → 256×128 | Scatter to distinct positions, check every gap and gather back to verify the inverse. |
| 18 | 1×1024 | Check FP16 storage and the restored FP32 values separately so returning the original input fails. |
| 19 | 32×128 by 128×64 | Compress MLA queries. |
| 20 | 32×64 by 64×40 | Run RMSNorm before up-projection. Split the result into 32 content channels and 8 channels in adjacent rotary pairs. |
| 21 | 32×128 by 128×40 | Normalize only the first 32 KV channels. Apply RoPE separately to the final eight. |
| 22 | B=S=32, content 32, rotary 8 | Add both dot products for causal attention. Check 1/√32 and the example's 1/5.657 separately. |
| 23 | N=32, D=64, E=32, K=8 | Project, select experts and normalize. Check ordering. |
| 24 | 32×64, FFN=128 | Multiply `SiLU(xWg) * (xWu)` by Wd. |
| 25 | 32×64 → 256×64 | Form stable expert buckets. Check packed values, inverse mapping, 33 boundaries and weighted reconstruction. |
| 26 | B=S=32, D=64 | Compare online normalization in single-block SDPA against PyTorch SDPA. |
| 27 | 32×128 RMSNorm | Omit gamma and use eps=1e-6. |
| 28 | 32×128 symmetric quantization | Produce signed int8 codes and one FP32 scale per row. The published example stores only absmax. |
| 29 | B=N=32, K=64 | Store [N,K] by output channel. Consume int8 weights and scales. The published example divides floating-point weights by 127 and multiplies them back. |
| 30 | 8×256 greedy selection | Keep row argmax in [8,1]. |
| 31 | 8×256 top-p | Use temperature 0.7, p=0.9 and seed 42. Sort stably and sample the truncated distribution by inverse CDF. |
| 32 | 4×256 draft verification | Compute each position's target probability at threshold 0.5. Check acceptance bits and replacement tokens. Exclude residual resampling and cache commits. |
| 33 | 1×64 and four 64×256 heads | Broadcast the left operand over four heads in one `BatchMatmul` launch. Check four rows of logits independently with `einsum`. |

## Tolerances and baseline

Seed each input independently, generate bounded integers and scale by powers of two. Check the
name, dtype and shape of all 49 tensors and all 121,757 values. Require exact integers and booleans,
`abs(actual-reference) <= 5e-6 + 2e-5*abs(reference)` for finite floating-point results, and equal
signs for infinities. Case 31 assumes the specified MT19937 stream and sampling rules. Vendor
random number generators may produce different bit patterns.

The original CPU simulation submitted 55 calls to 31 distinct entries. A2/A3 plans for cases
11, 12, 16, 17, 18, 23, 25, 31 and 32 each contained at least one serial entry. That baseline set
the optimization order. See the [generated table](gpu-tile-dispatch.md) for current results.
Passing these comparisons covers only the operations and inputs listed here.

## Training updates

The [book](https://yijunyu.github.io/ascend-rs-docs/en/print.html) describes in-place buffer updates
for SGD, momentum SGD, Adagrad, RMSprop, Adam and variants. The following tests are separate
from the 33 inference cases.

- [GpuOptimizer](../examples/GpuOptimizer/Kernels.csxx) shows a minimal three-output update.
  [TorchOptimizer](../examples/TorchOptimizer/Program.csxx) calls a four-output update through
  `optim.AdamW`. Its 2,051 weights occupy two full blocks of 1,024 and a tail.
- [Fifteen kernels](../libraries/TorchSharp/Kernels.csxx) share `TileLoad` and `TileStore`.
  The same entry emits SIMT or AIV vector instructions. Each update reads and writes each
  parameter and state once. Gradients are read-only. A missing gradient skips both submission
  and advancement of that parameter's bias correction.
- Run `csxx gpu run examples/TorchOptimizer --backend cpu --release -- --profile`. Expect eight
  submissions over eight steps, zero downloads and zero explicit stream waits in the simulator.
  Initialization still uploads state. Final reads and disposal fall outside the count.
  Hardware throughput remains unmeasured.
- P0.37 and P0.41 in the [compiler notes](gpu-compiler-next.md) describe multi-output constraints,
  the 15 state transitions, gradient aliasing and comparison tests.
