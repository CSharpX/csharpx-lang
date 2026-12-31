# GPU compiler reading notes

The experiment targets one CSharpX source program. The compiler checks the
kernel once, then emits device code from typed HIR. A matching method name,
a CUDA-compatible binary, and the same floating-point result are three
separate claims. These references inform design and testing. They are not
build dependencies or evidence of hardware validation.

## Start with tile-rs

The [tile-rs architecture guide](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
describes lowering Rust MIR through MLIR to targets including Ascend C.
The [public repository](https://github.com/yijunyu/tile-rs) distributes
installers and [prebuilt releases](https://github.com/yijunyu/tile-rs/releases).
The private code generator was outside this review.

For CSharpX, keep type checking and call resolution in the existing compiler.
Preserve dimensions, element types and synchronization scope until the
target is known. A matrix product can use a tiled SIMT kernel or a dedicated
matrix operator. A CUDA thread index alone cannot describe an Ascend Cube
unit's operand layouts or transfer schedule.

The [sampling example](../examples/TorchSampling/Program.csxx) uses the
public guide’s 8×256 nucleus, 4×256 threshold verification and four 64×256
prediction heads. The implementation uses Int64 token tensors for downstream
TorchSharp indexing. It defines its own stable order and inverse CDF because
the public examples do not specify the private generator’s exact draws.

## Source methods and runtime boundaries

| Source reviewed | Engineering consequence |
| --- | --- |
| [ILGPU matrix multiplication](https://github.com/m4rs-mt/ILGPU/blob/master/Samples/MatrixMultiply/Program.cs#L57-L97) | The sample restricts its tiled path to aligned dimensions. For partial tiles, zero-fill missing operands, synchronize after loading and again before reuse, and guard the final store. Every lane must reach both barriers. |
| [Curius integer division](https://github.com/kassyi/Curius/blob/main/src/Compiler/Kassyi.Curius.Compiler/Resources/Prelude/IntegerDivision.hpp) | Its helpers handle zero divisors and signed minimum divided by minus one explicitly. Keep these inputs outside the portable subset until device failures and integer overflow have defined semantics. |
| [GPUSharp kernel wrapper](https://github.com/berkid89/GPUSharp/blob/main/rust/gpusharp-compiler/src/lib.rs) | An elementwise wrapper can guard an index using slice lengths. Raw device pointers carry no length. Pass extents explicitly and check every buffer's indexing contract. |
| [AclInteroption wrapper](https://github.com/GreatWaller/AclInteroption/blob/main/AclWrapper.cs) | Model execution owns a handle and temporary pinned buffers. Give kernel execution the same explicit ownership rules, including cleanup after partial initialization. Loading an offline model and launching a kernel are distinct operations. |

## Select a lowering for the target

| Source reviewed | Engineering consequence |
| --- | --- |
| [CUDA-ON-ASCEND operator matching](https://github.com/PrasomTR/CUDA-ON-ASCEND/blob/main/src/runtime.cpp#L1409) and [GEMM dispatch](https://github.com/PrasomTR/CUDA-ON-ASCEND/blob/main/src/cublas.cpp#L188-L211) | The shim recognizes some elementwise operations and can execute GEMM on the host. Report which implementation runs. A correct numeric result alone cannot prove device execution. |
| [FlagTree Ascend backend](https://github.com/flagos-ai/FlagTree/blob/triton_v3.5.x/third_party/ascend/backend/compiler.py#L646-L668) | A common intermediate form feeds separate chip-specific compilation paths. Keep architecture selection explicit in compiler options and artifact identities. |
| [Triton Ascend compile modes](https://github.com/triton-lang/triton-ascend/blob/main/third_party/ascend/backend/compiler.py#L1523-L1540) | Atlas A2/A3 use a SIMD pipeline. Reject unsupported SIMT primitives early on those targets. Independent scalar lanes cannot implement a block barrier. |
| [TileLang GEMM](https://github.com/tile-ai/tilelang/blob/main/examples/gemm/example_gemm.py) | Track output tile size, reduction depth, input staging and accumulator type separately. Changing the staging schedule should preserve the public matrix shape contract. |
| [TileLang Ascend GEMM](https://github.com/tile-ai/tilelang-ascend/blob/ascendc_pto/examples/gemm/example_gemm_intrinsic.py) | The Cube example stages inputs through L1 and L0A/L0B, accumulates in L0C and coordinates transfers with events. Its half-precision, aligned example needs separate validation for float32 and irregular dimensions. |

For dense FP32, FP16 and BF16 products on Atlas A2/A3, the [CANN aclnnMm contract](https://gitcode.com/cann/ops-nn/blob/e5906752e6313bb19c817bd62a1e48c4df257753/matmul/mat_mul_v3/docs/aclnnMm_en.md)
offers a way to express the whole operation. Request preserved input precision,
query the workspace size, allocate on the device when needed, and synchronize
before releasing storage. This optimization applies only to a known matrix
product.

## Validate the implementation

| Source reviewed | What to check |
| --- | --- |
| [Triton matrix multiplication](https://github.com/triton-lang/triton/blob/main/python/tutorials/03-matrix-multiplication.py#L297-L325) | Mask the reduction tail independently from the output bounds. Compare every element of a rectangular product with incomplete tiles in all three dimensions. |
| [FlagAttention operator registry](https://github.com/flagos-ai/FlagAttention/blob/main/src/flag_attn/runtime/backend/op_registry.py) | Distinguish an absent specialization from a selected implementation that failed. Surface compilation, loading and launch failures to the caller. |
| [ZLUDA PTX passes](https://github.com/vosen/ZLUDA/blob/master/ptx/src/pass/mod.rs#L64) | Loading existing PTX requires handling identifiers, predicates and special registers. Generating new CUDA source from CSharpX covers a different compatibility boundary. |
| [LLVM MLIR GPU-to-NVVM lowering](https://github.com/llvm/llvm-project/blob/main/mlir/lib/Conversion/GPUToNVVM/LowerGpuOpsToNVVMOps.cpp#L427) | Barrier scope affects instruction selection. Check block synchronization and multidimensional index mapping separately when inspecting generated device code. |
| [Huawei Ascend matmul sample](https://github.com/Ascend/samples/blob/master/cplusplus/level1_single_api/4_op_dev/2_verify_op/acl_execute_matmul/src/main.cpp) | Explicit tensor descriptors encode shapes, format and element type. Verify those fields, stream completion and runtime teardown on a real device with a non-square input. |
