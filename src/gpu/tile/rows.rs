//! Shape-changing reductions and normalized rows. These use an explicit
//! operation in the checked IR so no scalar loop pattern matching is needed.
mod indices;
mod mlir;
mod vector;

use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const WIDTH: usize = 1024;
const WARP: usize = 32;
const LAUNCH_WIDTHS: &[usize] = &[32, 64, 128, 256];
const LANES: usize = LAUNCH_WIDTHS[LAUNCH_WIDTHS.len() - 1];
const WARPS: usize = LANES / WARP;
const _: () = assert!(LANES.is_power_of_two() && WARPS <= WARP);

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Sum,
    ColumnSum,
    ColumnMean,
    SumSquares,
    Mean,
    Prod,
    Max,
    Min,
    MaxWithIndex,
    MinWithIndex,
    ArgMax,
    ArgMin,
    Softmax,
    SafeSoftmax,
    LogSoftmax,
    LogSumExp,
    CrossEntropy,
}

impl Kind {
    fn columns(self) -> bool {
        matches!(self, Self::ColumnSum | Self::ColumnMean)
    }

    fn normalize(self) -> bool {
        matches!(
            self,
            Self::Softmax
                | Self::SafeSoftmax
                | Self::LogSoftmax
                | Self::LogSumExp
                | Self::CrossEntropy
        )
    }

    fn full_output(self) -> bool {
        matches!(self, Self::Softmax | Self::SafeSoftmax | Self::LogSoftmax)
    }
}

#[derive(Serialize)]
pub(in crate::gpu) struct RowPlan {
    name: String,
    dtype: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    index_dtype: Option<&'static str>,
    operation: Kind,
    passes: &'static [&'static str],
    elements_per_tile: usize,
    scratch_bytes: usize,
    normalization_input_scans: Option<[usize; 2]>,
    simt_lanes: usize,
    simt_lane_choices: &'static [usize],
    simt_warp_width: usize,
    simt_block_barriers_per_reduction: [usize; 2],
    simt_shared_bytes: usize,
    line: usize,
}

impl RowPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let operation = match op {
            "gpu_tile_row_sum_squares" => Kind::SumSquares,
            "gpu_tile_row_sum" => Kind::Sum,
            "gpu_tile_row_column_sum" => Kind::ColumnSum,
            "gpu_tile_row_column_mean" => Kind::ColumnMean,
            "gpu_tile_row_mean" => Kind::Mean,
            "gpu_tile_row_prod" => Kind::Prod,
            "gpu_tile_row_max" => Kind::Max,
            "gpu_tile_row_min" => Kind::Min,
            "gpu_tile_row_max_index" => Kind::MaxWithIndex,
            "gpu_tile_row_min_index" => Kind::MinWithIndex,
            "gpu_tile_row_argmax" => Kind::ArgMax,
            "gpu_tile_row_argmin" => Kind::ArgMin,
            "gpu_tile_row_safe_softmax" => Kind::SafeSoftmax,
            "gpu_tile_row_softmax" => Kind::Softmax,
            "gpu_tile_row_log_softmax" => Kind::LogSoftmax,
            "gpu_tile_row_log_sum_exp" => Kind::LogSumExp,
            "gpu_tile_row_cross_entropy" => Kind::CrossEntropy,
            _ => return Ok(None),
        };
        let pair = matches!(operation, Kind::MaxWithIndex | Kind::MinWithIndex);
        let indices = pair || matches!(operation, Kind::ArgMax | Kind::ArgMin);
        let extreme = indices || matches!(operation, Kind::Max | Kind::Min);
        let labels = operation == Kind::CrossEntropy;
        let count = if pair || labels { 5 } else { 4 };
        let extra = if pair {
            ", float* values"
        } else if labels {
            ", int* targets"
        } else {
            ""
        };
        let dest = if indices { "long" } else { "float" };
        ensure!(
            f.param_count == count
                && args.len() == count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected (float* input, {dest}* output, int rows, int columns{extra}) in declaration order"
        );
        // Reserve aligned regions for input, reduction workspace and result.
        // Normalization also needs shifted and exponentiated values.
        let normalize = operation.normalize();
        let slots = if normalize {
            4
        } else if extreme || operation == Kind::Prod {
            1
        } else {
            2
        };
        let scratch_bytes = (slots * WIDTH
            + if operation.columns() {
                0
            } else if pair || labels {
                16
            } else {
                8
            })
            * 4;
        ensure!(
            scratch_bytes <= super::BUDGET,
            "row scratch budget exceeded"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            dtype: "f32",
            index_dtype: indices.then_some("i64"),
            operation,
            passes: match operation {
                Kind::SumSquares => &["square", "row_sum"],
                Kind::Sum => &["row_sum"],
                Kind::ColumnSum => &["column_sum"],
                Kind::ColumnMean => &["column_sum", "scale_by_rows"],
                Kind::Mean => &["row_sum", "scale_by_width"],
                Kind::Prod => &["row_prod"],
                Kind::Max => &["row_max", "first_nan_or_first_tie"],
                Kind::Min => &["row_min", "first_nan_or_first_tie"],
                Kind::MaxWithIndex => &["row_max_value_index", "first_nan_or_first_tie"],
                Kind::MinWithIndex => &["row_min_value_index", "first_nan_or_first_tie"],
                Kind::ArgMax => &["row_max_index", "first_nan_or_first_tie"],
                Kind::ArgMin => &["row_min_index", "first_nan_or_first_tie"],
                Kind::SafeSoftmax => &["row_max_finite_floor", "shift_exp_sum", "safe_div"],
                Kind::Softmax => &["row_max", "shift_exp_sum", "shift_exp_div"],
                Kind::LogSoftmax => &["row_max", "shift_exp_sum", "shift_sub_log_sum"],
                Kind::LogSumExp => &["row_max", "shift_exp_sum", "max_add_log_sum"],
                Kind::CrossEntropy => &["row_max", "shift_exp_sum", "log_sum_sub_shifted_target"],
            },
            elements_per_tile: WIDTH,
            scratch_bytes,
            normalization_input_scans: normalize.then_some(if operation.full_output() {
                [1, 2]
            } else {
                [1, 1]
            }),
            simt_lanes: LANES,
            simt_lane_choices: LAUNCH_WIDTHS,
            simt_warp_width: WARP,
            simt_block_barriers_per_reduction: if operation.columns() { [0, 0] } else { [0, 2] },
            simt_shared_bytes: if operation.columns() {
                0
            } else {
                WARPS * if extreme { 8 } else { 4 }
            },
            line,
        }))
    }

    fn normalize(&self) -> bool {
        self.operation.normalize()
    }

    fn extreme(&self) -> bool {
        self.index_dtype.is_some() || matches!(self.operation, Kind::Max | Kind::Min)
    }

    fn pair(&self) -> bool {
        matches!(self.operation, Kind::MaxWithIndex | Kind::MinWithIndex)
    }

    fn maximum(&self) -> bool {
        matches!(
            self.operation,
            Kind::Max | Kind::MaxWithIndex | Kind::ArgMax
        )
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let labels = self.operation == Kind::CrossEntropy;
        let extra = if self.pair() || labels { ", v4" } else { "" };
        let params = if self.pair() {
            "float* v0, int64_t* v1, int32_t v2, int32_t v3, float* v4"
        } else if labels {
            "float* v0, float* v1, int32_t v2, int32_t v3, int32_t* v4"
        } else if self.index_dtype.is_some() {
            "float* v0, int64_t* v1, int32_t v2, int32_t v3"
        } else {
            "float* v0, float* v1, int32_t v2, int32_t v3"
        };
        match backend {
            Backend::AscendA2 if self.operation.columns() => self.column_vector(out)?,
            Backend::AscendA2 if self.extreme() => self.index_vector(out)?,
            Backend::AscendA2 => self.vector(out)?,
            Backend::Cpu => {}
            _ => {
                writeln!(out, "\n__global__ void gpu_{name}({params}) {{")?;
                if self.operation.columns() {
                    self.columns(out, true)?;
                } else if self.extreme() {
                    self.index_simt(out, backend)?;
                } else {
                    self.simt(out, backend)?;
                }
                writeln!(out, "}}")?;
            }
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        let len = if self.operation.full_output() {
            "(v2*v3)"
        } else {
            "v2"
        };
        writeln!(
            out,
            r#"    if (v2 < 0 || v3 < 0) return 1;
    if (!v2) return 0;
    if (!v3 || v2 > 2147483647 / v3 || !v0 || !v1) return 1;
    const uintptr_t x = reinterpret_cast<uintptr_t>(v0), y = reinterpret_cast<uintptr_t>(v1);
    const uintptr_t ex = x + sizeof(*v0)*(v2*v3), ey = y + sizeof(*v1)*{len};
    if (ex < x || ey < y || (x < ey && y < ex)) return 1;"#
        )?;
        if self.pair() || labels {
            out.push_str("    const uintptr_t t = reinterpret_cast<uintptr_t>(v4), et = t + sizeof(*v4)*v2;\n    if (!t || et < t || (t < ey && y < et)) return 1;\n");
            // A second output must also be disjoint from the input.
            if self.pair() {
                out.push_str("    if (t < ex && x < et) return 1;\n");
            }
        }
        match backend {
            Backend::Cpu if self.operation.columns() => self.columns(out, false)?,
            Backend::Cpu if self.extreme() => self.index_cpu(out)?,
            Backend::Cpu => self.cpu(out),
            Backend::AscendA2 if self.operation.columns() => {
                writeln!(out, "    const int blocks = (v2 - 1) / 32 + 1;")?;
                writeln!(
                    out,
                    "    gpu_{name}<<<blocks > 8 ? 8 : blocks, 0, stream>>>(v0, v1, v2, v3);"
                )?;
                writeln!(out, "    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);")?;
            }
            Backend::AscendA2 => {
                writeln!(
                    out,
                    "    gpu_{name}<<<v2 > 8 ? 8 : v2, 0, stream>>>(v0, v1, v2, v3{extra});"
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
                let extent = if self.operation.columns() { "v2" } else { "v3" };
                let mut width = LANES.to_string();
                for &n in LAUNCH_WIDTHS.iter().rev().skip(1) {
                    width = format!("{extent} <= {n} ? {n} : {width}");
                }
                let blocks = if self.operation.columns() {
                    out.push_str("    const int blocks = (v2 - 1) / 256 + 1;\n");
                    "blocks"
                } else {
                    "v2"
                };
                writeln!(
                    out,
                    "    const int lanes = {width};\n    gpu_{name}<<<dim3({blocks} > 65535 ? 65535 : {blocks}), dim3(lanes), 0, {stream}>>>(v0, v1, v2, v3{extra});\n    return {status};"
                )?;
            }
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    // For both axes v2 is the output length and v3 is the reduction
    // length. When summing columns, adjacent lanes own adjacent outputs
    // and read a coalesced slice of each successive physical row.
    fn columns(&self, out: &mut String, simt: bool) -> Result<()> {
        let lanes = if simt {
            "int64_t col = int64_t(blockIdx.x)*blockDim.x + threadIdx.x; col < v2; col += int64_t(gridDim.x)*blockDim.x"
        } else {
            out.push_str("    (void)stream;\n");
            "int64_t col = 0; col < v2; ++col"
        };
        let result = if self.operation == Kind::ColumnMean {
            "total / float(v3)"
        } else {
            "total"
        };
        writeln!(
            out,
            "    for ({lanes}) {{\n        float total = 0.0f;\n        for (int64_t row = 0; row < v3; ++row) total += v0[row*v2+col];\n        v1[col] = {result};\n    }}"
        )?;
        if !simt {
            out.push_str("    return 0;\n");
        }
        Ok(())
    }

    fn cpu(&self, out: &mut String) {
        out.push_str("    (void)stream;\n    for (int64_t row = 0; row < v2; ++row) {\n        const int64_t base = row * v3;\n");
        if self.normalize() {
            out.push_str("        float peak = v0[base];\n        for (int j = 1; j < v3; ++j) peak = fmaxf(peak, v0[base+j]);\n");
            if self.operation == Kind::LogSumExp {
                out.push_str(
                    "        peak = fmaxf(-3.402823466e38f, fminf(peak, 3.402823466e38f));\n",
                );
            }
            if self.operation == Kind::SafeSoftmax {
                // A finite lower bound maps an all -inf row to exp(-inf).
                // A NaN still contaminates the sum, even when fmax ignores it.
                out.push_str("        peak = fmaxf(peak, -3.402823466e38f);\n");
            }
            out.push_str("        double accum = 0.0;\n        for (int j = 0; j < v3; ++j) accum += expf(v0[base+j] - peak);\n");
            if self.operation == Kind::SafeSoftmax {
                out.push_str("        if (accum == 0.0) accum = 1.0;\n");
            }
            out.push_str("        const float sum = float(accum);\n");
        } else if self.operation == Kind::SumSquares {
            out.push_str("        float sum = 0.0f;\n        for (int j = 0; j < v3; ++j) { const float x = v0[base+j]; sum += x * x; }\n");
        } else if self.operation == Kind::Prod {
            out.push_str("        float sum = 1.0f;\n        for (int j = 0; j < v3; ++j) sum *= v0[base+j];\n");
        } else {
            out.push_str("        float sum = 0.0f;\n        for (int j = 0; j < v3; ++j) sum += v0[base+j];\n");
        }
        self.store(out, "int j = 0; j < v3; ++j", false);
        out.push_str("    }\n    return 0;\n");
    }

    fn store(&self, out: &mut String, iteration: &str, simt: bool) {
        let guard = if simt { "if (lane == 0) " } else { "" };
        match self.operation {
            Kind::Max | Kind::Min | Kind::MaxWithIndex | Kind::MinWithIndex | Kind::ArgMax | Kind::ArgMin => unreachable!("extrema handled separately"),
            Kind::ColumnSum | Kind::ColumnMean => unreachable!("columns store separately"),
            Kind::Sum | Kind::SumSquares | Kind::Prod => out.push_str(&format!("        {guard}v1[row] = sum;\n")),
            Kind::Mean => out.push_str(&format!("        {guard}v1[row] = sum / float(v3);\n")),
            Kind::LogSumExp => out.push_str(&format!("        {guard}v1[row] = peak + logf(sum);\n")),
            Kind::CrossEntropy => out.push_str(&format!(r#"        {guard}{{
            const int target = v4[row];
            v1[row] = target >= 0 && target < v3 ? (peak - v0[base+target]) + logf(sum) : 0.0f;
        }}
"#)),
            Kind::Softmax | Kind::SafeSoftmax => out.push_str(&format!("        for ({iteration}) v1[base+j] = expf(v0[base+j] - peak) / sum;\n")),
            Kind::LogSoftmax => out.push_str(&format!("        const float logSum = logf(sum);\n        for ({iteration}) v1[base+j] = (v0[base+j] - peak) - logSum;\n")),
        }
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let shared = if backend == Backend::Nvidia {
            "__shared__"
        } else {
            "__ubuf__"
        };
        let iteration = "int64_t j = lane; j < v3; j += blockDim.x";
        writeln!(out, "    {shared} float work[{WARPS}];")?;
        writeln!(
            out,
            "    const int lane = int(threadIdx.x);\n    const int warpLane = lane & {};\n    const int warps = int(blockDim.x) / {WARP};",
            WARP - 1
        )?;
        out.push_str("    for (int64_t row = blockIdx.x; row < v2; row += gridDim.x) {\n        const int64_t base = row * v3;\n");
        if self.normalize() {
            // Rows that fit in registers only read input once. Use a finite
            // identity for inactive lanes so they never load a tail address.
            out.push_str("        const bool resident = v3 <= int(blockDim.x);\n        float held = 0.0f;\n        float hi = -3.402823466e38f;\n        float partial = 0.0f;\n");
            writeln!(
                out,
                "        if (resident) {{\n            if (lane < v3) hi = held = v0[base+lane];\n        }} else {{\n            for ({iteration}) {{"
            )?;
            // For long rows each lane keeps a running max and normalized
            // sum. Rescale that sum to the global peak once after reduction.
            out.push_str("                const float value = v0[base+j];\n");
            if self.operation == Kind::LogSumExp {
                // Keep the shift finite. exp(+inf) stays infinite, and an
                // all -inf row reduces to log(0). Never hide an earlier NaN.
                out.push_str("                if (value > 3.402823466e38f) { partial += value; hi = 3.402823466e38f; continue; }\n");
            }
            out.push_str("                if (value > hi) {\n                    partial = partial * expf(hi - value) + 1.0f;\n                    hi = value;\n                } else {\n                    partial += expf(value - hi);\n                }\n            }\n        }\n");
            if self.operation == Kind::LogSumExp {
                out.push_str("        hi = fmaxf(-3.402823466e38f, fminf(hi, 3.402823466e38f));\n");
            }
            if self.operation == Kind::SafeSoftmax {
                // For short, exactly full blocks there are no inactive lanes
                // contributing a finite lower bound to the butterfly.
                out.push_str("        hi = fmaxf(hi, -3.402823466e38f);\n");
            }
            out.push_str("        const float localPeak = hi;\n");
            Self::reduce(out, backend, true)?;
            out.push_str("        const float peak = hi;\n        if (resident) {\n            if (lane < v3) {\n                held -= peak;\n                partial = expf(held);\n");
            if matches!(self.operation, Kind::Softmax | Kind::SafeSoftmax) {
                out.push_str("                held = partial;\n");
            }
            out.push_str("            }\n        } else {\n            partial *= expf(localPeak - peak);\n        }\n");
        } else if self.operation == Kind::SumSquares {
            writeln!(
                out,
                "        float partial = 0.0f;\n        for ({iteration}) {{ const float x = v0[base+j]; partial += x * x; }}"
            )?;
        } else if self.operation == Kind::Prod {
            writeln!(
                out,
                "        float partial = 1.0f;\n        for ({iteration}) partial *= v0[base+j];"
            )?;
        } else {
            writeln!(
                out,
                "        float partial = 0.0f;\n        for ({iteration}) partial += v0[base+j];"
            )?;
        }
        Self::fold(out, backend, false, self.operation == Kind::Prod)?;
        if self.operation == Kind::SafeSoftmax {
            out.push_str("        if (partial == 0.0f) partial = 1.0f;\n");
        }
        out.push_str("        const float sum = partial;\n");
        if self.operation.full_output() {
            let cached = if matches!(self.operation, Kind::Softmax | Kind::SafeSoftmax) {
                "held / sum"
            } else {
                "held - logf(sum)"
            };
            writeln!(
                out,
                "        if (resident) {{\n            if (lane < v3) v1[base+lane] = {cached};\n        }} else {{"
            )?;
            self.store(out, iteration, true);
            out.push_str("        }\n");
        } else {
            self.store(out, iteration, true);
        }
        out.push_str("    }\n");
        Ok(())
    }

    // A butterfly leaves the result in every lane. For larger blocks each
    // warp publishes one value; each subgroup of 'warps' lanes folds the same
    // list. A second barrier protects all readers before work[] is reused.
    pub(super) fn reduce(out: &mut String, backend: Backend, maximum: bool) -> Result<()> {
        Self::fold(out, backend, maximum, false)
    }

    fn fold(out: &mut String, backend: Backend, maximum: bool, product: bool) -> Result<()> {
        let v = if maximum { "hi" } else { "partial" };
        let (sync, exchange) = if backend == Backend::Nvidia {
            (
                "__syncthreads()",
                format!("__shfl_xor_sync(0xffffffffu, {v}, stride)"),
            )
        } else {
            (
                "asc_syncthreads()",
                format!("asc_shfl({v}, warpLane ^ stride, {WARP})"),
            )
        };
        let update = if maximum {
            format!("fmaxf({v}, {exchange})")
        } else if product {
            format!("{v} * {exchange}")
        } else {
            format!("{v} + {exchange}")
        };
        writeln!(
            out,
            "        for (int stride = {}; stride; stride >>= 1) {v} = {update};",
            WARP / 2
        )?;
        writeln!(
            out,
            "        if (warps > 1) {{\n            if (warpLane == 0) work[lane / {WARP}] = {v};\n            {sync};\n            {v} = work[warpLane & (warps - 1)];\n            {sync};\n            for (int stride = warps / 2; stride; stride >>= 1) {v} = {update};\n        }}"
        )?;
        Ok(())
    }
}
