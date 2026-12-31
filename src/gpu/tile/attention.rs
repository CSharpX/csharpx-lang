//! Inference SDPA. A row owns one accumulator and shares a KV head with
//! neighboring query heads. No intermediate has shape [heads, rows, keys].
mod layout;
mod mlir;
mod split;
mod vector;

use super::{Backend, E, Function, Type, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const MAX: usize = 256;
const WARP: usize = 32;
const WARPS: usize = 4;
const MIN_SPLIT: usize = 128;
const UB_BYTES: usize = (7 * MAX + 3 * 8) * 4;
const _: () = assert!(UB_BYTES <= super::BUDGET);
const ARGS: &str = "q, k, v, y, heads, groups, rows, keys, depth, width, causal, scale";
const SHAPE: &str = "int32_t heads, int32_t groups, int32_t rows, int32_t keys, int32_t depth, int32_t width, int32_t causal, float scale";
const PTRS: &str = "float* q, float* k, float* v, float* y";

pub(super) fn lowering(backend: Backend) -> &'static str {
    match backend {
        Backend::Cpu => "host-online-attention",
        Backend::Nvidia => "cuda-warp-attention",
        Backend::Ascend => "ascend-warp-attention",
        Backend::AscendA2 => "ascend-vector-attention",
    }
}

#[derive(Serialize)]
pub(in crate::gpu) struct AttentionPlan {
    name: String,
    operation: &'static str,
    dtype: &'static str,
    layout: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    view_args: Option<&'static [&'static str]>,
    shape_args: [&'static str; 8],
    max_head_dim: usize,
    score_storage_bytes: usize,
    simt_warp_width: usize,
    simt_warps_per_block: usize,
    decode_min_keys: usize,
    decode_queries_per_group_tile: usize,
    decode_simt_shared_bytes: usize,
    scratch_bytes: usize,
    line: usize,
}

impl AttentionPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let view_args = match op {
            "gpu_tile_attention" => None,
            "gpu_tile_attention_strided" => Some(layout::VIEW_ARGS),
            _ => return Ok(None),
        };
        let count = 12 + view_args.map_or(0, <[_]>::len);
        ensure!(
            f.param_count == count
                && f.locals[..4]
                    .iter()
                    .all(|t| matches!(t, Type::Pointer(elem) if **elem == Type::Float))
                && f.locals[4..11].iter().all(|t| *t == Type::Int)
                && f.locals[11] == Type::Float
                && f.locals[12..count].iter().all(|t| *t == Type::Int)
                && args.len() == count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, a)| matches!(a.kind, E::Load(j) if i == j)),
            "expected ({PTRS}, {SHAPE}) and any view arguments in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: "online_attention",
            dtype: "f32",
            layout: if view_args.is_some() {
                "strided-BHSD"
            } else {
                "BHSD"
            },
            view_args,
            shape_args: [
                "heads", "groups", "rows", "keys", "depth", "width", "causal", "scale",
            ],
            max_head_dim: MAX,
            score_storage_bytes: 0,
            simt_warp_width: WARP,
            simt_warps_per_block: WARPS,
            decode_min_keys: MIN_SPLIT,
            decode_queries_per_group_tile: 2,
            decode_simt_shared_bytes: split::SHARED,
            scratch_bytes: UB_BYTES,
            line,
        }))
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let layout = self.layout();
        let params = &layout.params;
        let args = &layout.args;
        let guards = layout.guards;
        match backend {
            Backend::AscendA2 => self.vector(out, &layout)?,
            Backend::Cpu => {}
            _ => {
                writeln!(out, "\n__global__ void gpu_{name}({PTRS}, {params}) {{")?;
                split::simt(out, backend, &layout)?;
                simt(out, backend, layout.project)?;
                writeln!(out, "}}")?;
            }
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({PTRS}, {params}, void* stream) {{"
        )?;
        // Check the two-dimensional products before multiplying by the head
        // width. Neither pointer ranges nor int32_t device offsets may wrap.
        writeln!(
            out,
            r#"    if (heads < 0 || groups < 1 || heads % groups || rows < 0 || keys < 0 ||
        depth < 1 || depth > {MAX} || width < 1 || width > {MAX} || causal < 0 || causal > 2 ||
        (causal == 2 && rows > keys)) return 1;
    if (!heads || !rows) return 0;
    const int64_t nq = int64_t(heads) * rows, nk = int64_t(heads / groups) * keys;
    const int maxRows = 2147483647 / (depth > width ? depth : width);
    if (!q || !y || (keys && (!k || !v)) || nq > maxRows || nk > maxRows) return 1;
    const uintptr_t dst = reinterpret_cast<uintptr_t>(y);
    const uintptr_t end = dst + nq * width * sizeof(float);
    if (end < dst) return 1;
    const uintptr_t inputs[] = {{reinterpret_cast<uintptr_t>(q), reinterpret_cast<uintptr_t>(k), reinterpret_cast<uintptr_t>(v)}};
{guards}
    for (int i = 0; i < 3; ++i) {{
        if (sizes[i] < 0) return 1;
        const uintptr_t begin = inputs[i], last = begin + sizes[i] * sizeof(float);
        if (last < begin || (sizes[i] && dst < last && begin < end)) return 1;
    }}"#
        )?;
        match backend {
            Backend::Cpu => cpu(out, layout.project)?,
            Backend::AscendA2 => {
                writeln!(
                    out,
                    "    const int jobs = rows == 1 && !causal && keys >= {MIN_SPLIT}\n        ? (heads / groups) * ((groups - 1) / 2 + 1) : int(nq);\n    gpu_{name}<<<jobs > 8 ? 8 : jobs, 0, stream>>>({args});"
                )?;
                writeln!(out, "    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);")?;
            }
            _ => {
                let (stream, status) = if backend == Backend::Nvidia {
                    (
                        "static_cast<cudaStream_t>(stream)",
                        "static_cast<int>(cudaGetLastError())",
                    )
                } else {
                    ("stream", "aclrtGetLastError(ACL_RT_THREAD_LEVEL)")
                };
                writeln!(
                    out,
                    "    const int blocks = rows == 1 && !causal && keys >= {MIN_SPLIT}\n        ? (heads / groups) * ((groups - 1) / 2 + 1)\n        : int((nq + {WARPS} - 1) / {WARPS});"
                )?;
                writeln!(
                    out,
                    "    gpu_{name}<<<dim3(blocks > 65535 ? 65535 : blocks), dim3({}), 0, {stream}>>>({args});\n    return {status};",
                    WARP * WARPS
                )?;
            }
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }
}

fn cpu(out: &mut String, project: &str) -> Result<()> {
    writeln!(
        out,
        r#"    for (int64_t row = 0; row < nq; ++row) {{
{project}
        const int count = causal == 2 ? keys - rows + int(row % rows) + 1
                        : causal && row % rows < keys ? int(row % rows) + 1 : keys;
        const int shards = rows == 1 && !causal && keys >= {MIN_SPLIT} ? {WARPS} : 1;
        float acc[{MAX}] = {{}};
        float peak = -3.402823466e38f, total = 0.0f;
        for (int part = 0; part < shards; ++part) {{
            const int first = int(int64_t(count)*part/shards);
            const int last = int(int64_t(count)*(part+1)/shards);
            float tmp[{MAX}] = {{}};
            float high = -3.402823466e38f, sum = 0.0f;
            for (int j = first; j < last; ++j) {{
                float score = 0.0f;
                for (int c = 0; c < depth; ++c) score += q[qBase+c] * k[kBase+j*kStep+c];
                score *= scale;
                const float hi = score > high ? score : high;
                const float alpha = expf(high-hi), weight = expf(score-hi);
                sum = sum * alpha + weight;
                for (int c = 0; c < width; ++c)
                    tmp[c] = tmp[c] * alpha + weight * v[vBase+j*vStep+c];
                high = hi;
            }}
            if (part == 0) {{
                peak = high;
                total = sum;
                for (int c = 0; c < width; ++c) acc[c] = tmp[c];
            }} else {{
                const float next = high > peak ? high : peak;
                const float a = expf(peak-next), b = expf(high-next);
                total = total*a + sum*b;
                for (int c = 0; c < width; ++c) acc[c] = acc[c]*a + tmp[c]*b;
                peak = next;
            }}
        }}
        for (int c = 0; c < width; ++c)
            y[row*width+c] = total == 0.0f ? 0.0f : acc[c] / total;
    }}
    return 0;"#
    )?;
    Ok(())
}

fn simt(out: &mut String, backend: Backend, project: &str) -> Result<()> {
    let shuffle = if backend == Backend::Nvidia {
        "__shfl_xor_sync(0xffffffffu, score, stride)"
    } else {
        "asc_shfl(score, lane ^ stride, 32)"
    };
    // All decisions around collectives are warp uniform. The other warps of
    // this CTA can have different sequence lengths and can finish early.
    writeln!(
        out,
        r#"    constexpr int W = {WARP}, N = {};
    const int lane = threadIdx.x % W;
    const int64_t begin = int64_t(blockIdx.x) * {WARPS} + threadIdx.x / W;
    for (int64_t row = begin; row < int64_t(heads)*rows; row += int64_t(gridDim.x)*{WARPS}) {{
{project}
        const int count = causal == 2 ? keys - rows + int(row % rows) + 1
                        : causal && row % rows < keys ? int(row % rows) + 1 : keys;
        float query[N], acc[N];
        #pragma unroll
        for (int t = 0; t < N; ++t) {{
            const int c = lane + t * W;
            query[t] = c < depth ? q[qBase+c] : 0.0f;
            acc[t] = 0.0f;
        }}
        float peak = -3.402823466e38f, total = 0.0f;
        for (int j = 0; j < count; ++j) {{
            float score = 0.0f;
            #pragma unroll
            for (int t = 0; t < N; ++t) {{
                const int c = lane + t * W;
                if (c < depth) score += query[t] * k[kBase+j*kStep+c];
            }}
            #pragma unroll
            for (int stride = W/2; stride > 0; stride /= 2)
                score += {shuffle};
            score *= scale;
            const float hi = score > peak ? score : peak;
            const float alpha = expf(peak-hi), weight = expf(score-hi);
            total = total * alpha + weight;
            #pragma unroll
            for (int t = 0; t < N; ++t) {{
                const int c = lane + t * W;
                if (c < width) acc[t] = acc[t] * alpha + weight * v[vBase+j*vStep+c];
            }}
            peak = hi;
        }}
        #pragma unroll
        for (int t = 0; t < N; ++t) {{
            const int c = lane + t * W;
            if (c < width) y[row*width+c] = total == 0.0f ? 0.0f : acc[t] / total;
        }}
    }}"#,
        MAX / WARP
    )?;
    Ok(())
}
