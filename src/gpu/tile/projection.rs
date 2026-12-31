//! Explicit decode fusion: consume the gate/up dot products in registers.
//! A weight's contiguous dimension is K, not the output feature count.
use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const PARAMS: &str =
    "float* x, float* gate, float* up, float* y, int32_t rows, int32_t k, int32_t n";
const ARGS: &str = "x, gate, up, y, rows, k, n";
const WARPS: usize = 4;
const TILE: usize = 1024;
const GROUP: usize = 8;
// data, weights, products, ReduceSum work area and one aligned scalar.
// The activation reuses the first four slots after the final K tile.
const SCRATCH: usize = 4 * TILE * 4 + 32;
const _: () = assert!(GROUP <= TILE && SCRATCH <= super::BUDGET);

#[derive(Serialize)]
pub(in crate::gpu) struct ProjectionPlan {
    name: String,
    operation: &'static str,
    dtype: &'static str,
    weight_layout: &'static str,
    simt_warps: usize,
    vector_k: usize,
    vector_columns: usize,
    scratch_bytes: usize,
    avoided_intermediate_bytes_per_output: usize,
    line: usize,
}

impl ProjectionPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, "gpu_tile_silu_projection", args)) = single_call(f, functions) else {
            return Ok(None);
        };
        ensure!(
            f.param_count == 7
                && args.len() == f.param_count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected ({PARAMS}) in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: "silu_projection",
            dtype: "f32",
            weight_layout: "NK",
            simt_warps: WARPS,
            vector_k: TILE,
            vector_columns: GROUP,
            scratch_bytes: SCRATCH,
            avoided_intermediate_bytes_per_output: 8,
            line,
        }))
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out)?,
            _ => self.simt(out, backend)?,
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({PARAMS}, void* stream) {{"
        )?;
        out.push_str(
            r#"    if (rows < 0 || k < 0 || n < 0) return 1;
    if (!rows || !n) return 0;
    if (rows > 2147483647 / n || k > 2147483647 / rows || k > 2147483647 / n) return 1;
    const uintptr_t dst = reinterpret_cast<uintptr_t>(y), end = dst + sizeof(float) * (rows * n);
    if (!dst || (dst & 3u) || end < dst) return 1;
"#,
        );
        for (var, size) in [("x", "rows"), ("gate", "n"), ("up", "n")] {
            writeln!(
                out,
                "    const uintptr_t p_{var} = reinterpret_cast<uintptr_t>({var}), e_{var} = p_{var} + sizeof(float) * ({size} * k);\n    if (k && (!p_{var} || (p_{var} & 3u) || e_{var} < p_{var} || (p_{var} < end && dst < e_{var}))) return 1;"
            )?;
        }
        match backend {
            Backend::Cpu => out.push_str(
                r#"    (void)stream;
    for (int row = 0; row < rows; ++row) {
        for (int col = 0; col < n; ++col) {
            float g = 0.0f, u = 0.0f;
            for (int p = 0; p < k; ++p) {
                const float value = x[row * k + p];
                g += value * gate[col * k + p];
                u += value * up[col * k + p];
            }
            y[row * n + col] = (g / (1.0f + expf(-g))) * u;
        }
    }
    return 0;
"#,
            ),
            Backend::AscendA2 => writeln!(
                out,
                "    const int blocks = rows * ((n - 1) / {GROUP} + 1);\n    gpu_{name}<<<blocks > 32 ? 32 : blocks, 0, stream>>>({ARGS});\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
            )?,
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
                    "    const int blocks = (rows * n - 1) / {WARPS} + 1;\n    gpu_{name}<<<dim3(blocks > 65535 ? 65535 : blocks), dim3({}), 0, {stream}>>>({ARGS});\n    return {status};",
                    WARPS * 32
                )?;
            }
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let shuffle = |v: &str| {
            if backend == Backend::Nvidia {
                format!("__shfl_xor_sync(0xffffffffu, {v}, delta)")
            } else {
                format!("asc_shfl({v}, lane ^ delta, 32)")
            }
        };
        writeln!(
            out,
            r#"
__global__ void gpu_{}({PARAMS}) {{
    const int lane = threadIdx.x & 31, warp = threadIdx.x / 32;
    for (int64_t i = int64_t(blockIdx.x) * {WARPS} + warp; i < rows * n; i += int64_t(gridDim.x) * {WARPS}) {{
        const int row = int(i) / n, col = int(i) % n;
        float g = 0.0f, u = 0.0f;
        for (int64_t p = lane; p < k; p += 32) {{
            const float value = x[row * k + p];
            g += value * gate[col * k + p];
            u += value * up[col * k + p];
        }}
        for (int delta = 16; delta; delta /= 2) {{
            g += {};
            u += {};
        }}
        if (!lane) y[i] = (g / (1.0f + expf(-g))) * u;
    }}
}}"#,
            self.name,
            shuffle("g"),
            shuffle("u")
        )?;
        Ok(())
    }

    fn vector(&self, out: &mut String) -> Result<()> {
        let params = PARAMS.replace("float*", "__gm__ float*");
        let sync = "AscendC::PipeBarrier<PIPE_ALL>();";
        writeln!(
            out,
            "\n__global__ __vector__ void gpu_{}({params}) {{",
            self.name
        )?;
        for (var, size) in [
            ("x", "rows*k"),
            ("gate", "n*k"),
            ("up", "n*k"),
            ("y", "rows*n"),
        ] {
            writeln!(
                out,
                "    AscendC::GlobalTensor<float> gm_{var};\n    gm_{var}.SetGlobalBuffer({var}, {size});"
            )?;
        }
        writeln!(
            out,
            r#"    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {SCRATCH});
    auto data = tmp.Get<float>();
    auto weight = data[{TILE}], product = weight[{TILE}], work = product[{TILE}], sum = work[{TILE}];
    const int groups = (n - 1) / {GROUP} + 1;
    const AscendC::DataCopyPadExtParams<float> pad{{false, 0, 0, 0.0f}};
    for (int64_t i = AscendC::GetBlockIdx(); i < rows * groups; i += AscendC::GetBlockNum()) {{
        const int row = int(i) / groups, first = int(i) % groups * {GROUP};
        const int count = n - first < {GROUP} ? n - first : {GROUP};
        float g[{GROUP}] = {{}}, u[{GROUP}] = {{}};
        for (int64_t pos = 0; pos < k; pos += {TILE}) {{
            const int valid = k - pos < {TILE} ? int(k - pos) : {TILE};
            const AscendC::DataCopyExtParams bytes{{1, uint32_t(valid) * 4u, 0, 0, 0}};
            AscendC::DataCopyPad(data, gm_x[row * k + int(pos)], bytes, pad);
            {sync}
            for (int j = 0; j < count; ++j) {{
                const int at = (first + j) * k + int(pos);"#
        )?;
        for (src, acc) in [("gate", "g"), ("up", "u")] {
            writeln!(
                out,
                r#"                AscendC::DataCopyPad(weight, gm_{src}[at], bytes, pad);
                {sync}
                AscendC::Mul(product, data, weight, valid);
                {sync}
                AscendC::ReduceSum<float>(sum, product, work, valid);
                {sync}
                {acc}[j] += sum.GetValue(0);
                {sync}"#
            )?;
        }
        writeln!(
            out,
            r#"            }}
        }}
        for (int j = 0; j < count; ++j) {{
            data.SetValue(j, g[j]);
            weight.SetValue(j, u[j]);
        }}
        {sync}
        AscendC::Muls(product, data, -1.0f, count);
        {sync}
        AscendC::Exp(work, product, count);
        {sync}
        AscendC::Adds(product, work, 1.0f, count);
        {sync}
        AscendC::Div(work, data, product, count);
        {sync}
        AscendC::Mul(product, work, weight, count);
        {sync}
        const AscendC::DataCopyExtParams outBytes{{1, uint32_t(count) * 4u, 0, 0, 0}};
        AscendC::DataCopyPad(gm_y[row * n + first], product, outBytes);
        {sync}
    }}
}}"#
        )?;
        Ok(())
    }
}
