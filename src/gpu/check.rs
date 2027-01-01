//! Bind a standalone GPU module using the same parser and type checker as host code.
use crate::{
    ast::{Access, Class, MemoryProfile, Method, Type},
    generics, hir, namespaces, native_abi, parser, sema,
};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, fmt::Write, path::Path};

pub(super) struct Module {
    pub program: hir::Program,
    pub records: super::records::Records,
    // Indexed by bound function ID, so C++ never has to resolve overloads.
    pub symbols: Vec<String>,
    pub inlined: HashSet<usize>,
    pub generic: super::specialize::Entries,
    pub entries: HashSet<String>,
    /// Entry function IDs for which the CPU backend must execute a block concurrently.
    pub barriers: HashSet<usize>,
    pub sync: Vec<Sync>,
    pub math_profile: Option<String>,
    /// Leaf-first order for pointer effects and AIV helper code generation.
    pub order: Vec<usize>,
    pub effects: Vec<super::effects::Summary>,
    pub warp_masks: super::warp::Masks,
    pub spaces: Vec<super::spaces::Signature>,
    pub tiles: std::collections::BTreeMap<usize, super::tile::Plan>,
    pub blocks: std::collections::BTreeMap<usize, super::blocks::Plan>,
    pub handles: Vec<super::handles::Uses>,
    pub globals: super::globals::Globals,
}

// Parse declarations separately so source locations are unchanged and user code
// cannot introduce additional imports. The four classes supply Static(0..12)
// in declaration order. Intrinsics are identified by symbol, never by call text.
const PRELUDE: &str = r#"
using System.Runtime.InteropServices;
static unsafe class Kernels {
    const int warpSize = 32;
    const int cudaBoundaryModeZero = 0;
    const int cudaBoundaryModeClamp = 1;
    const int cudaBoundaryModeTrap = 2;
    [DllImport("__Internal", EntryPoint = "gpu_tile_load")]
    static extern float TileLoad(float* source);
    [DllImport("__Internal", EntryPoint = "gpu_tile_store")]
    static extern void TileStore(float* target, float value, int count);
    [DllImport("__Internal", EntryPoint = "gpu_tile_load_row")]
    static extern float TileLoadRow(float* source, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_load_group_row")]
    static extern float TileLoadGroupRow(float* source, int width, int groups, int group);
    [DllImport("__Internal", EntryPoint = "gpu_tile_load_group")]
    static extern float TileLoadGroup(float* source, int width, int groups, int group);
    [DllImport("__Internal", EntryPoint = "gpu_tile_store_group")]
    static extern void TileStoreGroup(float* target, float value, int count, int width, int groups, int group);
    [DllImport("__Internal", EntryPoint = "gpu_tile_relu")]
    static extern float TileRelu(float value);
    [DllImport("__Internal", EntryPoint = "gpu_tile_cast_f32_f16")]
    static extern void TileCast(float* input, System.Half* output, int count);
    [DllImport("__Internal", EntryPoint = "gpu_tile_cast_f32_bf16")]
    static extern void TileCast(float* input, CSharpX.BFloat16* output, int count);
    [DllImport("__Internal", EntryPoint = "gpu_tile_cast_f16_f32")]
    static extern void TileCast(System.Half* input, float* output, int count);
    [DllImport("__Internal", EntryPoint = "gpu_tile_cast_bf16_f32")]
    static extern void TileCast(CSharpX.BFloat16* input, float* output, int count);
    [DllImport("__Internal", EntryPoint = "gpu_tile_cast_i8_f32")]
    static extern void TileCast(sbyte* input, float* output, int count);
    [DllImport("__Internal", EntryPoint = "gpu_tile_triangle_8")]
    static extern void TileTriangle(byte* x, byte* dst, int rows, int width, int height, int edge, int upper, uint fill);
    [DllImport("__Internal", EntryPoint = "gpu_tile_triangle_16")]
    static extern void TileTriangle(ushort* x, ushort* dst, int rows, int width, int height, int edge, int upper, uint fill);
    [DllImport("__Internal", EntryPoint = "gpu_tile_triangle_32")]
    static extern void TileTriangle(uint* x, uint* dst, int rows, int width, int height, int edge, int upper, uint fill);
    [DllImport("__Internal", EntryPoint = "gpu_tile_triangle_64")]
    static extern void TileTriangle(ulong* x, ulong* dst, int rows, int width, int height, int edge, int upper, ulong fill);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_rows_8")]
    static extern void TileGatherRows(byte* src, int* map, byte* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_rows_16")]
    static extern void TileGatherRows(ushort* src, int* map, ushort* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_rows_32")]
    static extern void TileGatherRows(uint* src, int* map, uint* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_rows_64")]
    static extern void TileGatherRows(ulong* src, int* map, ulong* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_tokens_16")]
    static extern void TileGatherTokens(ushort* src, long* map, ushort* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_tokens_32")]
    static extern void TileGatherTokens(uint* src, long* map, uint* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_gather_tokens_64")]
    static extern void TileGatherTokens(ulong* src, long* map, ulong* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_replace_rows_8")]
    static extern void TileReplaceRows(byte* x, byte* src, int* map, byte* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_replace_rows_16")]
    static extern void TileReplaceRows(ushort* x, ushort* src, int* map, ushort* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_replace_rows_32")]
    static extern void TileReplaceRows(uint* x, uint* src, int* map, uint* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_replace_rows_64")]
    static extern void TileReplaceRows(ulong* x, ulong* src, int* map, ulong* dst, int available, int rows, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_quantize_weights")]
    static extern void TileQuantizeWeights(float* input, sbyte* codes, float* scales, int rows, int depth);
    [DllImport("__Internal", EntryPoint = "gpu_tile_dequant_linear")]
    static extern void TileDequantLinear(float* input, sbyte* codes, float* scales, float* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_l2_distance")]
    static extern void TileL2Distance(float* left, float* right, float* output, int batches, int rows, int columns, int depth);
    [DllImport("__Internal", EntryPoint = "gpu_tile_l2_finish")]
    static extern void TileL2Finish(float* leftNorm, float* rightNorm, float* product, int batches, int rows, int columns, int squared);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_sum_squares")]
    static extern void TileRowSumSquares(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_column_sum")]
    static extern void TileColumnSum(float* input, float* output, int columns, int rows);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_column_mean")]
    static extern void TileColumnMean(float* input, float* output, int columns, int rows);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_sum")]
    static extern void TileRowSum(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_mean")]
    static extern void TileRowMean(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_channel_norm")]
    static extern void TileChannelNorm(float* x, float* weight, float* bias, float* avg, float* variance, float* y, int batch, int channels, int spatial, int groups, int flags, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_channel_eval")]
    static extern void TileChannelEval(float* x, float* weight, float* bias, float* avg, float* variance, float* y, int batch, int channels, int spatial, int groups, int flags, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_channel_grad")]
    static extern void TileChannelGrad(float* x, float* grad, float* weight, float* avg, float* variance, float* dx, int batch, int channels, int spatial, int groups, int flags, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_channel_param_grad")]
    static extern void TileChannelParamGrad(float* x, float* grad, float* avg, float* variance, float* dw, float* db, int batch, int channels, int spatial, int groups, int flags, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_var_mean")]
    static extern void TileRowVarMean(float* input, float* variance, float* mean, int rows, int columns, int correction);
    [DllImport("__Internal", EntryPoint = "gpu_tile_std_mean")]
    static extern void TileRowStdMean(float* input, float* std, float* mean, int rows, int columns, int correction);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_prod")]
    static extern void TileRowProd(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_max")]
    static extern void TileRowMax(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_min")]
    static extern void TileRowMin(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_max_index")]
    static extern void TileRowMaxWithIndex(float* input, long* indices, int rows, int columns, float* values);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_min_index")]
    static extern void TileRowMinWithIndex(float* input, long* indices, int rows, int columns, float* values);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_argmax")]
    static extern void TileRowArgMax(float* input, long* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_argmin")]
    static extern void TileRowArgMin(float* input, long* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_rotary")]
    static extern void TileRotary(float* x, float* cos, float* sin, float* y, int rows, int sequence, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_rotary_interleaved")]
    static extern void TileRotaryInterleaved(float* x, float* cos, float* sin, float* y, int rows, int sequence, int width);
    [DllImport("__Internal", EntryPoint = "gpu_tile_mla_prepare")]
    static extern void TileMlaPrepare(float* x, float* cos, float* sin, float* y, int rows, int sequence, int rotaryWidth, int content, int normalize, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_mla_prepare_interleaved")]
    static extern void TileMlaPrepareInterleaved(float* x, float* cos, float* sin, float* y, int rows, int sequence, int rotaryWidth, int content, int normalize, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_silu_projection")]
    static extern void TileSiluProjection(float* input, float* gate, float* up, float* output, int rows, int inner, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_safe_softmax")]
    static extern void TileSafeSoftmax(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_softmax")]
    static extern void TileSoftmax(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_log_softmax")]
    static extern void TileLogSoftmax(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_cross_entropy")]
    static extern void TileCrossEntropy(float* input, float* output, int rows, int columns, int* targets);
    [DllImport("__Internal", EntryPoint = "gpu_tile_row_log_sum_exp")]
    static extern void TileLogSumExp(float* input, float* output, int rows, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_rms_norm")]
    static extern void TileRmsNorm(float* x, float* y, int rows, int columns, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_rms_norm_w")]
    static extern void TileRmsNorm(float* x, float* weight, float* y, int rows, int columns, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_layer_norm")]
    static extern void TileLayerNorm(float* x, float* y, int rows, int columns, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_layer_norm_w")]
    static extern void TileLayerNorm(float* x, float* weight, float* y, int rows, int columns, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_layer_norm_wb")]
    static extern void TileLayerNorm(float* x, float* weight, float* bias, float* y, int rows, int columns, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_add_rms_norm")]
    static extern void TileAddRmsNorm(float* x, float* residual, float* weight, float* sum, float* y, int rows, int columns, float eps);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch")]
    static extern void TileBatchMatmul(float* left, float* right, float* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_f16")]
    static extern void TileBatchMatmul(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_bf16")]
    static extern void TileBatchMatmul(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_t")]
    static extern void TileBatchMatmulT(float* left, float* right, float* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_t_f16")]
    static extern void TileBatchMatmulT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_t_bf16")]
    static extern void TileBatchMatmulT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_lt")]
    static extern void TileBatchMatmulLeftT(float* left, float* right, float* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_lt_f16")]
    static extern void TileBatchMatmulLeftT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_lt_bf16")]
    static extern void TileBatchMatmulLeftT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_tt")]
    static extern void TileBatchMatmulBothT(float* left, float* right, float* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_tt_f16")]
    static extern void TileBatchMatmulBothT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch_tt_bf16")]
    static extern void TileBatchMatmulBothT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftBatches, int rightBatches);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2")]
    static extern void TileBatchMatmul(float* left, float* right, float* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_f16")]
    static extern void TileBatchMatmul(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_bf16")]
    static extern void TileBatchMatmul(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_t")]
    static extern void TileBatchMatmulT(float* left, float* right, float* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_t_f16")]
    static extern void TileBatchMatmulT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_t_bf16")]
    static extern void TileBatchMatmulT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_lt")]
    static extern void TileBatchMatmulLeftT(float* left, float* right, float* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_lt_f16")]
    static extern void TileBatchMatmulLeftT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_lt_bf16")]
    static extern void TileBatchMatmulLeftT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_tt")]
    static extern void TileBatchMatmulBothT(float* left, float* right, float* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_tt_f16")]
    static extern void TileBatchMatmulBothT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_batch2_tt_bf16")]
    static extern void TileBatchMatmulBothT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns, int leftOuter, int leftInner, int rightOuter, int rightInner);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul")]
    static extern void TileMatmul(float* left, float* right, float* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_f16")]
    static extern void TileMatmul(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_bf16")]
    static extern void TileMatmul(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_t")]
    static extern void TileMatmulT(float* left, float* right, float* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_t_f16")]
    static extern void TileMatmulT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_t_bf16")]
    static extern void TileMatmulT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_lt")]
    static extern void TileMatmulLeftT(float* left, float* right, float* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_lt_f16")]
    static extern void TileMatmulLeftT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_lt_bf16")]
    static extern void TileMatmulLeftT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_tt")]
    static extern void TileMatmulBothT(float* left, float* right, float* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_tt_f16")]
    static extern void TileMatmulBothT(System.Half* left, System.Half* right, System.Half* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_matmul_tt_bf16")]
    static extern void TileMatmulBothT(CSharpX.BFloat16* left, CSharpX.BFloat16* right, CSharpX.BFloat16* output, int rows, int depth, int columns);
    [DllImport("__Internal", EntryPoint = "gpu_tile_attention")]
    static extern void TileAttention(float* query, float* key, float* value, float* output,
        int heads, int groups, int rows, int keys, int depth, int width, int causal, float scale);
    [DllImport("__Internal", EntryPoint = "gpu_tile_attention_strided")]
    static extern void TileAttentionStrided(float* query, float* key, float* value, float* output,
        int heads, int groups, int rows, int keys, int depth, int width, int causal, float scale,
        int kvHeads, int qOffset, int qBatch, int qHead, int qRow, int qCapacity,
        int kOffset, int kBatch, int kHead, int kRow, int kCapacity,
        int vOffset, int vBatch, int vHead, int vRow, int vCapacity);
    [DllImport("__Internal", EntryPoint = "gpu_syncthreads")]
    static extern void __syncthreads();
    [DllImport("__Internal", EntryPoint = "gpu_grid_sync")]
    static extern void __grid_sync();
    [DllImport("__Internal", EntryPoint = "gpu_grid_exclusive")]
    static extern void GridExclusive();
    [DllImport("__Internal", EntryPoint = "gpu_graph_set_conditional")]
    static extern void cudaGraphSetConditional(ulong handle, uint value);
    [DllImport("__Internal", EntryPoint = "gpu_threadfence")]
    static extern void __threadfence();
    [DllImport("__Internal", EntryPoint = "gpu_threadfence_block")]
    static extern void __threadfence_block();
    [DllImport("__Internal", EntryPoint = "gpu_shared_float")]
    static extern float* SharedFloat(int count);
    [DllImport("__Internal", EntryPoint = "gpu_shared_int")]
    static extern int* SharedInt(int count);
    [DllImport("__Internal", EntryPoint = "gpu_shared_uint")]
    static extern uint* SharedUInt(int count);
    // GENERATED_INTRINSICS
}
static class threadIdx { public static readonly int x, y, z; }
static class blockIdx  { public static readonly int x, y, z; }
static class blockDim  { public static readonly int x, y, z; }
static class gridDim   { public static readonly int x, y, z; }
"#;

// Keep overload shape and the CUDA spelling in one place. Atomic operations
// return the previous value. Only CAS has both a comparand and a replacement.
pub(super) const ATOMICS: &[(&str, &str, &[&str])] = &[
    ("add", "atomicAdd", &["int", "uint", "float"]),
    ("sub", "atomicSub", &["int", "uint"]),
    ("exch", "atomicExch", &["int", "uint", "float"]),
    ("min", "atomicMin", &["int", "uint"]),
    ("max", "atomicMax", &["int", "uint"]),
    ("inc", "atomicInc", &["uint"]),
    ("dec", "atomicDec", &["uint"]),
    ("cas", "atomicCAS", &["int", "uint"]),
    ("and", "atomicAnd", &["int", "uint"]),
    ("or", "atomicOr", &["int", "uint"]),
    ("xor", "atomicXor", &["int", "uint"]),
];

const MATH: &[(&str, &str)] = &[
    (
        "float x",
        "sqrtf rsqrtf cbrtf expf exp2f expm1f logf log2f log10f log1pf logbf fabsf sinf cosf tanf asinf acosf atanf sinhf coshf tanhf asinhf acoshf atanhf erff erfcf tgammaf lgammaf nearbyintf rintf roundf floorf ceilf truncf",
    ),
    (
        "float x, float y",
        "atan2f hypotf powf fminf fmaxf fdimf fmodf remainderf copysignf nextafterf",
    ),
    ("float x, float y, float z", "fmaf"),
    ("float x, int n", "ldexpf scalbnf"),
];

fn prelude(backend: super::Backend) -> Result<String> {
    let mut decls = String::new();
    super::blocks::declare(&mut decls)?;
    super::image::declare(&mut decls)?;
    super::integer::declare(&mut decls)?;
    let simt = backend != super::Backend::AscendA2;
    if backend.soft64() {
        decls.push_str(include_str!("builtins/soft64.csxx"));
    }
    super::warp::declare(&mut decls)?;
    for (code, result, name, input) in [
        ("f32_f16", "System.Half", "__float2half", "float"),
        ("f32_f16", "System.Half", "__float2half_rn", "float"),
        ("f16_f32", "float", "__half2float", "System.Half"),
        ("f32_bf16", "CSharpX.BFloat16", "__float2bfloat16", "float"),
        (
            "f32_bf16",
            "CSharpX.BFloat16",
            "__float2bfloat16_rn",
            "float",
        ),
        ("bf16_f32", "float", "__bfloat162float", "CSharpX.BFloat16"),
        ("u16_bits", "ushort", "__half_as_ushort", "System.Half"),
        ("u16_bits", "System.Half", "__ushort_as_half", "ushort"),
        (
            "u16_bits",
            "ushort",
            "__bfloat16_as_ushort",
            "CSharpX.BFloat16",
        ),
        (
            "u16_bits",
            "CSharpX.BFloat16",
            "__ushort_as_bfloat16",
            "ushort",
        ),
    ] {
        writeln!(
            decls,
            r#"[DllImport("__Internal", EntryPoint = "gpu_reduced_{code}__{name}")]
    static extern {result} {name}({input} value);"#
        )?;
    }
    for mode in ["count", "and", "or"] {
        for pred in ["int", "bool"] {
            writeln!(
                decls,
                r#"[DllImport("__Internal", EntryPoint = "gpu_syncthreads_{mode}_{pred}")]
    static extern int __syncthreads_{mode}({pred} predicate);"#
            )?;
        }
    }
    for &(op, name, types) in ATOMICS {
        for ty in types {
            let compare = if op == "cas" {
                format!("{ty} compare, ")
            } else {
                String::new()
            };
            writeln!(
                decls,
                r#"[DllImport("__Internal", EntryPoint = "gpu_atomic_{op}_{ty}")]
    static extern {ty} {name}({ty}* address, {compare}{ty} value);"#
            )?;
        }
    }
    if !simt {
        decls.push_str(include_str!("builtins/gamma.csxx"));
    }
    for &(args, names) in MATH {
        for name in names.split_whitespace() {
            if !simt && matches!(name, "tgammaf" | "lgammaf") {
                continue;
            }
            if !simt && name == "fmaf" {
                decls.push_str(include_str!("builtins/fma.csxx"));
                continue;
            }
            writeln!(
                decls,
                r#"[DllImport("__Internal", EntryPoint = "gpu_{name}")]
    static extern float {name}({args});"#
            )?;
        }
    }
    Ok(PRELUDE.replace("// GENERATED_INTRINSICS", &decls))
}

fn parameter(ty: &Type) -> bool {
    use Type::*;
    match ty {
        Bool | Byte | SByte | Short | UShort | Int | UInt | Float | Double | Long | ULong => true,
        Pointer(inner) => {
            inner.reduced_float()
                || matches!(
                    **inner,
                    Int | UInt | Float | Double | Long | ULong | Byte | SByte | Short | UShort
                )
        }
        other => other.reduced_float(),
    }
}

fn signature(m: &Method, records: &HashSet<String>) -> Result<()> {
    let supported = |ty: &Type| {
        parameter(ty)
            || matches!(ty, Type::Struct(p) if records.contains(p) || records.contains(&format!("Kernels.{p}")))
            || matches!(
                if let Type::Pointer(inner) = ty { &**inner } else { ty },
                Type::Struct(p) if m.type_params.contains(p)
            )
    };
    ensure!(
        match m.access {
            Access::Public => m.ret == Type::Void,
            Access::Private => m.ret == Type::Void || supported(&m.ret),
            _ => false,
        },
        "{}: expected a public static void kernel or a private static device helper with a supported return type",
        m.loc
    );
    for (loc, ty, name) in &m.params {
        ensure!(
            supported(ty),
            "{loc}: unsupported GPU parameter type '{ty}' for '{name}'"
        );
    }
    Ok(())
}

fn declarations(class: &Class) -> Result<HashSet<String>> {
    ensure!(
        class.name == "Kernels"
            && class.static_class
            && class.type_params.is_empty()
            && class.json_serializable.is_empty(),
        "{}: expected a non-generic static class Kernels",
        class.loc
    );
    let mut entries = HashSet::new();
    for m in &class.methods {
        ensure!(
            !m.name.starts_with("CsxxF64") && !m.name.starts_with("CsxxGamma"),
            "{}: CsxxF64 and CsxxGamma are reserved for device helpers",
            m.loc
        );
        ensure!(
            !m.instance
                && !m.external
                && !m.is_partial
                && !m.is_async
                && !m.is_params
                && !m.is_panic_handler
                && !m.is_fuzz_target
                && m.visit_fields.is_none()
                && (m.type_params.is_empty()
                    || (m.access == Access::Private && super::specialize::unmanaged_params(m)))
                && m.ffi.is_none()
                && m.linker_section.is_none()
                && m.contracts.is_empty()
                && m.param_defaults.iter().all(Option::is_none)
                && !m.param_scoped.iter().any(|&s| s),
            "{}: GPU methods require ordinary static declarations, unmanaged type parameters and no attributes or optional arguments",
            m.loc
        );
        if m.access == Access::Public {
            entries.insert(m.name.clone());
        }
    }
    ensure!(
        !entries.is_empty(),
        "{}: expected at least one public static void kernel",
        class.loc
    );
    Ok(entries)
}

#[derive(Default, Clone, Copy)]
pub(super) struct Sync {
    pub block: bool,
    pub grid: bool,
    pub local_barrier: bool,
    pub logical_lane: bool,
    pub shared: bool,
    pub frame: Option<super::emit::Frame>,
    pub vote: bool,
    pub warp: bool,
    pub warp_match_reduce: bool,
    pub atomic: bool,
    pub atomic_dma: bool,
    pub exclusive: bool,
    pub software_fp64: bool,
    pub aiv_scalar: bool,
    pub aiv_math: bool,
    pub aiv_advanced: u8,
    pub aiv_workspace_bytes: usize,
}

impl Sync {
    // A physical block can contain multiple logical blocks only if
    // threads cannot observe their physical grouping.
    pub fn pack_grid(self) -> bool {
        self.grid && !self.local_barrier && !self.shared && !self.warp
    }

    pub fn grouped(self) -> bool {
        self.block || self.shared || self.warp
    }
}

struct CallSummary {
    implicit: Vec<HashSet<usize>>,
    barriers: HashSet<usize>,
    sync: Vec<Sync>,
    order: Vec<usize>,
    private: bool,
}

// Visit leaves first. A helper may reach a barrier through any number of
// intervening calls. Counting edges also detects cycles without recursive DFS.
fn check_calls(program: &mut hir::Program, entries: &HashSet<String>) -> Result<CallSummary> {
    let double = super::soft64::Helpers::bind(program);
    let count = program.functions.len();
    let mut implicit = vec![HashSet::new(); count];
    let exclusive = program
        .functions
        .iter()
        .position(|f| f.external.as_deref() == Some("gpu_grid_exclusive"));
    let mut callers = vec![vec![]; count];
    let mut pending = vec![0usize; count];
    let mut sync = vec![Sync::default(); count];
    let mut ready = vec![];
    let mut private = false;
    let mut order = vec![];
    let mut kernels = HashSet::new();
    for (id, function) in program.functions.iter_mut().enumerate() {
        if let Some((name, _)) = &function.source
            && let Some(method) = name.strip_prefix("Kernels.")
            && entries.contains(method)
        {
            kernels.insert(id);
        }
        let symbol = function.external.as_deref().unwrap_or_default();
        sync[id].atomic = symbol.starts_with("gpu_atomic_");
        // The assertion is a property of an entire launch. Never inherit
        // it from a helper or accept a conditional declaration.
        if kernels.contains(&id)
            && let Some(marker) = exclusive
        {
            let mut body = &mut function.body;
            while let hir::Stmt::Located(_, inner) = body {
                body = inner;
            }
            if let hir::Stmt::Block(items) = body
                && let Some(mut first) = items.first()
            {
                while let hir::Stmt::Located(_, inner) = first {
                    first = inner;
                }
                if let hir::Stmt::Expr(e) = first
                    && matches!(e.kind, hir::ExprKind::Call(callee, _) if callee == marker)
                {
                    sync[id].exclusive = true;
                    items.remove(0);
                }
            }
        }
        sync[id].vote = symbol.starts_with("gpu_syncthreads_");
        sync[id].grid = symbol == "gpu_grid_sync";
        sync[id].local_barrier = sync[id].vote || symbol == "gpu_syncthreads";
        sync[id].block = sync[id].grid || sync[id].local_barrier;
        sync[id].shared = symbol.starts_with("gpu_shared_");
        sync[id].warp = symbol.starts_with("gpu_warp_");
        sync[id].warp_match_reduce =
            symbol.starts_with("gpu_warp_match_") || symbol.starts_with("gpu_warp_reduce_");
        sync[id].aiv_scalar = super::emit::aiv_scalar(symbol);
        sync[id].aiv_math = super::emit::aiv_math(symbol);
        sync[id].aiv_advanced = super::tiling::mask(symbol);
        hir::walk::walk(&mut function.body, &mut |expr, _| {
            if let hir::ExprKind::Binary(op, ..) | hir::ExprKind::Assign { op: Some(op), .. } =
                &expr.kind
            {
                sync[id].aiv_scalar |=
                    op == "%" && matches!(expr.ty, Type::Float | Type::Half | Type::BFloat16);
            }
            private |= matches!(
                expr.kind,
                hir::ExprKind::Builtin(hir::Builtin::StackBytes(_), _) | hir::ExprKind::Address(_)
            );
            if let Some(callee) = double.called(expr)
                && implicit[id].insert(callee)
            {
                callers[callee].push(id);
                pending[id] += 1;
                sync[id].software_fp64 = true;
            }
            if let hir::ExprKind::Call(callee, _) = expr.kind {
                callers[callee].push(id);
                pending[id] += 1;
            }
        });
        if pending[id] == 0 {
            ready.push(id);
        }
    }
    for &id in &kernels {
        if let Some(&caller) = callers[id].first() {
            let (name, loc) = program.functions[caller].source.as_ref().unwrap();
            bail!("{loc}: '{name}' cannot call a public kernel from device code");
        }
    }
    if let Some(id) = exclusive {
        ensure!(
            callers[id].is_empty(),
            "put GridExclusive() once at the start of a public kernel"
        );
    }
    while let Some(id) = ready.pop() {
        private |= sync[id].shared && !callers[id].is_empty();
        if program.functions[id].external.is_none() {
            order.push(id);
        }
        for &caller in &callers[id] {
            sync[caller].block |= sync[id].block;
            sync[caller].grid |= sync[id].grid;
            sync[caller].local_barrier |= sync[id].local_barrier;
            sync[caller].shared |= sync[id].shared;
            sync[caller].vote |= sync[id].vote;
            sync[caller].warp |= sync[id].warp;
            sync[caller].warp_match_reduce |= sync[id].warp_match_reduce;
            sync[caller].atomic |= sync[id].atomic;
            sync[caller].software_fp64 |= sync[id].software_fp64;
            sync[caller].aiv_scalar |= sync[id].aiv_scalar;
            sync[caller].aiv_math |= sync[id].aiv_math;
            sync[caller].aiv_advanced |= sync[id].aiv_advanced;
            pending[caller] -= 1;
            if pending[caller] == 0 {
                ready.push(caller);
            }
        }
    }
    if let Some(id) = pending.iter().position(|&n| n > 0) {
        let (name, loc) = program.functions[id].source.as_ref().unwrap();
        bail!("{loc}: '{name}' reaches a recursive device call");
    }
    kernels.retain(|&id| sync[id].block || sync[id].warp);
    // Propagate logical coordinates from packed entry points down through
    // the call graph. A helper can also be used by an unpacked caller.
    for &id in order.iter().rev() {
        sync[id].logical_lane = (kernels.contains(&id) && sync[id].pack_grid())
            || callers[id].iter().any(|&caller| sync[caller].logical_lane);
    }
    Ok(CallSummary {
        implicit,
        barriers: kernels,
        sync,
        order,
        private,
    })
}

#[cfg(test)]
fn check(
    path: &Path,
    source: &str,
    simt: bool,
    requested: &[String],
    profile: &super::tiling::Profile,
) -> Result<Module> {
    let unit = super::sources::parse(path, source, simt)?;
    let backend = if simt {
        super::Backend::Nvidia
    } else {
        super::Backend::AscendA2
    };
    check_units(path, vec![unit], backend, requested, profile)
}

pub(super) fn check_units(
    path: &Path,
    mut files: Vec<crate::ast::File>,
    backend: super::Backend,
    requested: &[String],
    profile: &super::tiling::Profile,
) -> Result<Module> {
    let simt = backend != super::Backend::AscendA2;
    let mut builtins =
        parser::parse_uncached_with_defines(Path::new("<gpu>"), &prelude(backend)?, &[])?;
    // Split modules have to merge partial declarations before specializing
    // user methods. Resolve the intrinsic signatures here as well, in their
    // own scope, so Half and BFloat16 are scalars before ABI validation.
    if files.len() > 1 {
        namespaces::resolve(&mut builtins)?;
        ensure!(
            builtins.len() == 1,
            "unexpected host dependency in GPU prelude"
        );
    }
    let mut classes = builtins.remove(0).classes;
    let builtins = classes.remove(0);
    let mut intrinsics = builtins.methods;
    let image_intrinsics = super::image::templates(&mut intrinsics);
    let split = files.len() > 1;
    let class_count = classes.len() + 1;
    files[0].classes.extend(classes);
    if split {
        // Bind aliases in each original file before merging partial bodies.
        // Keep the intrinsics out of the user declaration and symbol checks.
        for f in &files {
            let c = &f.classes[0];
            ensure!(
                c.is_partial
                    && c.static_class
                    && c.name == "Kernels"
                    && c.type_params.is_empty()
                    && c.methods.iter().all(|m| !m.is_partial),
                "{}: split device files require a non-generic static partial class Kernels and ordinary methods",
                c.loc
            );
        }
        let count = files.len();
        namespaces::resolve(&mut files)?;
        ensure!(
            files.len() == count
                && files[0].classes.len() == class_count
                && files[1..].iter().all(|f| f.classes.is_empty()),
            "{}: GPU kernels cannot depend on host libraries",
            path.display()
        );
        let mut rest = files.split_off(1);
        for f in &mut rest {
            files[0].structs.append(&mut f.structs);
        }
    }
    let mut globals = super::globals::Globals::parse(&mut files[0].classes[0])?;
    let generic = super::specialize::close(&mut files[0].classes[0], requested, &intrinsics)?;
    let record_names = super::records::names(&files[0].structs)?;
    let entries = declarations(&files[0].classes[0])?;
    files[0].classes[0].fields.extend(builtins.fields);
    files[0].classes[0].methods.extend(intrinsics);
    if !split {
        namespaces::resolve(&mut files)?;
    }
    ensure!(
        files.len() == 1 && files[0].classes.len() == class_count,
        "{}: GPU kernels cannot depend on host libraries",
        path.display()
    );
    // Imports and aliases must be resolved before the device ABI whitelist.
    // User externs were rejected by declarations. Only the compiler-provided
    // intrinsic stubs bypass the public/private device signature rules.
    for method in &files[0].classes[0].methods {
        if !method.external {
            signature(method, &record_names)?;
        }
    }
    let mut program =
        generics::check_with_profile(files, sema::Mode::Library, MemoryProfile::Freestanding)?;
    globals.lower(&mut program)?;
    super::image::resolve(&mut program, &image_intrinsics);
    let records = super::records::Records::bind(&mut program, &record_names)?;
    let mut summary = check_calls(&mut program, &entries)?;
    let handles = super::handles::collect(&mut program, &summary.order)?;
    let spaces = if summary.private && !simt {
        super::spaces::infer(&mut program, &entries, &summary.order)?
    } else {
        Vec::new()
    };
    let blocks = super::blocks::collect(&mut program, &entries, &summary.order)?;
    // Block binding removes staging declarations. Infer real accesses once
    // on the normalized HIR for all consumers, including the launch ABI.
    let effects = super::effects::infer(&mut program, &summary.order);
    let warp_masks =
        super::warp::Masks::infer(&mut program, &summary.order, &summary.sync, &effects);
    globals.collect(&program, &summary.order, &effects)?;
    super::blocks::validate_effects(&program, &blocks, &effects)?;
    let tiles = super::tile::collect(&mut program, &entries, profile, !simt)?;
    let inlined =
        super::tile::inlined_only(&mut program, &tiles, &summary.order, &summary.implicit);
    let mut used = HashSet::new();
    let mut symbols = Vec::with_capacity(program.functions.len());
    for (id, f) in program.functions.iter().enumerate() {
        if f.external.is_some() {
            symbols.push(String::new());
            continue;
        }
        let name = super::emit::name(f)?;
        ensure!(
            handles[id].conditions.is_empty()
                || (!tiles.contains_key(&id) && !blocks.contains_key(&id)),
            "{name}: update graph conditions in a separate ordinary kernel"
        );
        ensure!(
            globals.used(id).is_empty() || (!tiles.contains_key(&id) && !blocks.contains_key(&id)),
            "{name}: pass device symbols explicitly to block-staged or whole-tile entries"
        );
        ensure!(
            !tiles.contains_key(&id) || !blocks.contains_key(&id),
            "{name}: block staging and whole-kernel tiles require separate entries"
        );
        if !simt && entries.contains(name) && !tiles.contains_key(&id) {
            let sync = &mut summary.sync[id];
            sync.aiv_workspace_bytes = profile
                .scalar(sync.aiv_advanced)
                .with_context(|| format!("cannot size scalar kernel {name}"))?;
            if let Some(plan) = blocks.get(&id) {
                // AIV block staging owns the declared pointer spans. A surface
                // write bypasses that staging and could race on the same GM line.
                ensure!(
                    !handles[id].images.values().any(|image| image.write),
                    "{name}: surface writes require a separate entry without A2/A3 block staging"
                );
                plan.check_scratch(*sync)?;
            }
        }
        // Distinct CSharpX types can have identical device ABI spellings, e.g.
        // Half and ushort. Keep source names for diagnostics and stable entry ABI.
        let symbol = if native_abi::valid_symbol(name) && used.insert(name) {
            name.to_owned()
        } else {
            ensure!(
                !entries.contains(name),
                "duplicate or invalid GPU entry '{name}'"
            );
            format!("csxx_helper_{id}")
        };
        symbols.push(symbol);
    }
    Ok(Module {
        program,
        records,
        inlined,
        symbols,
        handles,
        globals,
        generic,
        entries,
        barriers: summary.barriers,
        sync: summary.sync,
        math_profile: profile.label.clone(),
        order: summary.order,
        effects,
        warp_masks,
        spaces,
        tiles,
        blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(methods: &str) -> Result<Module> {
        check(
            Path::new("test.csxx"),
            &format!("static unsafe class Kernels {{ {methods} }}"),
            true,
            &[],
            &Default::default(),
        )
    }

    #[test]
    fn every_scalar_math_call_emits_on_all_backends() -> Result<()> {
        use super::super::{Backend, emit, sources};
        let path = Path::new("math.csxx");
        let mut code = String::from(
            "static unsafe class Kernels { public static void MathCalls(float* data, float x, float y, float z, int n) {",
        );
        let mut count = 0;
        for &(params, names) in MATH {
            let args = params
                .split(", ")
                .map(|p| p.split_whitespace().last().unwrap())
                .collect::<Vec<_>>()
                .join(",");
            for name in names.split_whitespace() {
                writeln!(code, "data[{count}]={name}({args});")?;
                count += 1;
            }
        }
        code.push_str("} }");
        assert!(count >= 47);
        for backend in [
            Backend::Cpu,
            Backend::Nvidia,
            Backend::Ascend,
            Backend::AscendA2,
        ] {
            let unit = sources::parse(path, &code, backend != Backend::AscendA2)?;
            let mut module = check_units(path, vec![unit], backend, &[], &Default::default())?;
            let generated = emit::device(&mut module, backend)?;
            assert!(generated.contains("gpu_launch_MathCalls("));
        }
        Ok(())
    }

    #[test]
    fn device_statics_track_readonly_aliases_and_transitive_helpers() -> Result<()> {
        let module = compile(
            "private const int N = 4;
             public static readonly int[] source = new int[N];
             private static int[] hidden = new int[N];
             public static int sum;
             static int Get(int i) => source[i];
             static void Store(int* p) { p[threadIdx.x] = Get(threadIdx.x); }
             public static void OnlyRead(int* p) { Store(p); }
             public static void Both() { Store(hidden); sum += hidden[0]; }",
        )?;
        let effects = &module.effects;
        for (id, f) in module.program.functions.iter().enumerate() {
            if f.external.is_some() {
                continue;
            }
            let used = module.globals.used(id);
            match super::super::emit::name(f)? {
                "OnlyRead" | "Get" | "Store" => {
                    assert_eq!(used, [0]);
                    assert_eq!(effects[id].global(0), (true, false));
                }
                "Both" => {
                    assert_eq!(used, [0, 1, 2]);
                    assert_eq!(effects[id].global(1), (true, true));
                    assert_eq!(effects[id].global(2), (true, true));
                }
                _ => unreachable!(),
            }
        }
        let mut source = String::new();
        module
            .globals
            .bindings(&mut source, "probe", super::super::Backend::Cpu)?;
        assert!(
            source.contains("@source") && !source.contains("@hidden") && !source.contains("@N")
        );
        for code in [
            "public static void Wrong() { values[0] = 1; }",
            "public static void Wrong() { int* ptr = values + 1; ptr[0]++; }",
            "static void Put(int* p) { p[0]=2; } public static void Wrong() { Put(values); }",
            "static int* Alias() => values; public static void Wrong() { Alias()[0]=3; }",
            "public static void Wrong() { atomicAdd(values,2); }",
        ] {
            let err = compile(&format!(
                "static readonly int[] values = new int[4]; {code}"
            ))
            .err()
            .expect("readonly write");
            assert!(
                format!("{err:#}").contains("readonly symbol"),
                "{code}: {err:#}"
            );
        }
        for declaration in [
            "static int[] a;",
            "static float[] a = new int[5];",
            "static int[] a = new int[0];",
            "static readonly double[] a = new double[8193];",
            "static int* a;",
            "static int[] a = new int[3]; static Kernels() { a[0]=1; }",
            "static int[] a = new int[2147483647];",
            "static int Value {get;set;}",
        ] {
            assert!(
                compile(&format!("{declaration} public static void K() {{}}")).is_err(),
                "{declaration}"
            );
        }
        Ok(())
    }

    #[test]
    fn binds_dimensions_intrinsics_and_indirect_barriers() -> Result<()> {
        let mut module = compile(
            "
            public static void Add(float* a, int* b, uint* c) {
                int i = threadIdx.x + threadIdx.y + threadIdx.z +
                    blockIdx.x + blockIdx.y + blockIdx.z +
                    blockDim.x + blockDim.y + blockDim.z +
                    gridDim.x + gridDim.y + gridDim.z;
                float* tmp = SharedFloat(64);
                tmp[i] = sqrtf(a[i]);
                Wait();
                atomicAdd(a + i, tmp[i]);
                atomicAdd(b, 1);
                atomicAdd(c, 1u);
            }
            static void Wait() { Sync(); }
            private static void Sync() { __syncthreads(); }
            public static void NoWait(int* a) { a[0] = 42; }
            ",
        )?;
        assert_eq!(
            module.entries,
            HashSet::from(["Add".into(), "NoWait".into()])
        );
        assert_eq!(module.barriers, HashSet::from([0]));
        assert_eq!(module.program.statics.len(), 12);
        let mut ids = vec![];
        let mut calls = vec![];
        let functions = &mut module.program.functions;
        assert_eq!(functions[0].source.as_ref().unwrap().0, "Kernels.Add");
        hir::walk::walk(&mut functions[0].body, &mut |e, _| match e.kind {
            hir::ExprKind::Static(id) => ids.push(id),
            hir::ExprKind::Call(id, _) => calls.push(id),
            _ => {}
        });
        assert_eq!(ids, (0..12).collect::<Vec<_>>());
        assert_eq!(
            calls
                .into_iter()
                .filter_map(|id| functions[id].external.as_deref())
                .collect::<Vec<_>>(),
            [
                "gpu_shared_float",
                "gpu_sqrtf",
                "gpu_atomic_add_float",
                "gpu_atomic_add_int",
                "gpu_atomic_add_uint"
            ]
        );
        Ok(())
    }

    #[test]
    fn checks_math_and_kernel_abi() -> Result<()> {
        compile(
            "public static void Transform(int n, uint u, float x, long l, ulong v,
                byte* b, sbyte* s, short* t, ushort* r, long* p, ulong* q, float* f) {
                int* tmp = SharedInt(32);
                tmp[threadIdx.x] = n;
                f[0] = fmaf(sinf(x), cosf(x), logf(expf(fabsf(x))));
            }",
        )?;
        Ok(())
    }

    #[test]
    fn aliases_resolve_before_validating_device_signatures() -> Result<()> {
        let path = Path::new("aliases.csxx");
        let src = r#"
            using Scalar = float;
            using Reduced = global::System.Half;
            using D = Descriptor;
            public struct Descriptor { public Scalar scale; }
            static unsafe class Kernels {
                private static Scalar Promote(Reduced x) => (float)x;
                public static void Cast(Reduced* x, Scalar* y, D d) { y[0] = Promote(x[0]) * d.scale; }
            }"#;
        for simt in [true, false] {
            check(path, src, simt, &[], &Default::default())?;
            for invalid in ["decimal", "int[]", "string", "bool", "Descriptor"] {
                let src = src.replace("Scalar = float", &format!("Scalar = {invalid}"));
                assert!(
                    check(path, &src, simt, &[], &Default::default()).is_err(),
                    "{invalid}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn rejects_unsupported_declarations_and_calls() {
        for methods in [
            "static void Hidden() {}",
            "public static int Wrong() => 0;",
            "public static void Wrong(float[] a) {}",
            "public static void Wrong(float* a) { atomicAdd(a, true); }",
            "public static void Wrong(int* a) { a[0] = missing; }",
            "public static void Wrong(decimal b) {}",
            "public static void Wrong(ref int a) {}",
            "public static void Wrong<T>() {}",
            "public static void Wrong() {} static int Helper() => 1; static float Helper() => 2.0f;",
            "public static void Wrong(int n = 3) {}",
            "public static void Wrong() { threadIdx.x = 1; }",
            "public static void Wrong() { Other(); } public static void Other() {}",
            "public static void Wrong() { A(); } static void A() { B(); } static void B() { A(); }",
            "public static void Wrong() {} static float sinf(float x) => x;",
            "public static void Wrong() {} static int x = 1;",
        ] {
            assert!(compile(methods).is_err(), "{methods}");
        }
    }
}
