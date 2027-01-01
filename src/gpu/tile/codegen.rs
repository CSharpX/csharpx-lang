//! The same checked plan is read by the CUDA/950 SIMT, Atlas AIV and
//! reference loop emitters. Counts are element counts except at DMA calls.
use super::{MapPlan as Plan, Op};
use crate::{
    gpu::{
        Backend,
        emit::{arguments, params},
    },
    hir::Function,
};
use anyhow::Result;
use std::fmt::Write;

pub(in crate::gpu) fn emit(
    out: &mut String,
    plan: &Plan,
    f: &Function,
    backend: Backend,
) -> Result<()> {
    let name = &plan.name;
    let count = plan.extent_arg;
    let params = params(f, Backend::Cpu)?;
    let signature = params.join(", ");
    let args = arguments(f).join(", ");
    if backend == Backend::AscendA2 {
        let gm = params
            .iter()
            .map(|p| {
                if p.contains('*') {
                    format!("__gm__ {p}")
                } else {
                    p.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(out, "\n__global__ __vector__ void gpu_{name}({gm}) {{")?;
        vector(out, plan)?;
        writeln!(out, "}}")?;
    } else if backend != Backend::Cpu {
        writeln!(out, "\n__global__ void gpu_{name}({signature}) {{")?;
        writeln!(
            out,
            "    for (int64_t i = int64_t(blockIdx.x) * blockDim.x + threadIdx.x; i < v{count}; i += int64_t(gridDim.x) * blockDim.x) {{"
        )?;
        scalar(out, plan)?;
        writeln!(out, "    }}\n}}")?;
    }
    writeln!(
        out,
        "extern \"C\" int gpu_launch_{name}({signature}, void* stream) {{"
    )?;
    writeln!(
        out,
        "    if (v{count} < 0) return 1;\n    if (v{count} == 0) return 0;"
    )?;
    if let Some(w) = plan.row_width_arg {
        let mut check = format!("v{w} <= 0 || v{count} % v{w} != 0");
        for (arg, broadcast) in [(count, false), (w, true)] {
            let cap = plan.extent_cap(broadcast);
            if cap != i32::MAX as usize {
                write!(check, " || v{arg} > {cap}")?;
            }
        }
        writeln!(out, "    if ({check}) return 1;")?;
    }
    for i in plan.buffers().keys() {
        let size = extent(plan, *i);
        writeln!(
            out,
            "    const uintptr_t p{i} = reinterpret_cast<uintptr_t>(v{i}), e{i} = p{i} + sizeof(float) * {size};\n    if (!p{i} || (p{i} & 3u) || e{i} < p{i}) return 1;"
        )?;
    }
    for (i, j, both_outputs) in plan.aliases() {
        let guard = if both_outputs {
            String::new()
        } else {
            format!("p{i} != p{j} && ")
        };
        writeln!(out, "    if ({guard}p{i} < e{j} && p{j} < e{i}) return 1;")?;
    }
    match backend {
        Backend::Cpu => {
            writeln!(
                out,
                "    (void)stream;\n    for (int64_t i = 0; i < v{count}; ++i) {{"
            )?;
            scalar(out, plan)?;
            writeln!(out, "    }}\n    return 0;")?;
        }
        Backend::AscendA2 => {
            if let Some(w) = plan.row_width_arg {
                writeln!(
                    out,
                    "    int blocks = (v{count} / v{w}) * ((v{w} - 1) / {} + 1);",
                    plan.elements_per_tile
                )?;
            } else {
                writeln!(
                    out,
                    "    int blocks = (v{count} - 1) / {} + 1;",
                    plan.elements_per_tile
                )?;
            }
            writeln!(
                out,
                "    gpu_{name}<<<blocks > 8 ? 8 : blocks, 0, stream>>>({args});"
            )?;
            writeln!(out, "    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);")?;
        }
        Backend::Nvidia | Backend::Ascend => {
            let (stream, status) = if backend == Backend::Nvidia {
                (
                    "static_cast<cudaStream_t>(stream)",
                    "static_cast<int>(cudaGetLastError())",
                )
            } else {
                ("stream", "aclrtGetLastError(ACL_RT_THREAD_LEVEL)")
            };
            writeln!(out, "    int blocks = (v{count} - 1) / 256 + 1;")?;
            writeln!(
                out,
                "    gpu_{name}<<<dim3(blocks > 65535 ? 65535 : blocks), dim3(256), 0, {stream}>>>({args});\n    return {status};"
            )?;
        }
    }
    writeln!(out, "}}\n")?;
    Ok(())
}

fn extent(plan: &Plan, arg: usize) -> String {
    let layout = plan.layout(arg);
    let n = if layout.broadcast {
        plan.row_width_arg.expect("row width")
    } else {
        plan.extent_arg
    };
    match layout.groups {
        1 => format!("v{n}"),
        g => format!("(v{n} * {g})"),
    }
}

fn address(plan: &Plan, g: Option<super::Group>, base: &str) -> String {
    match g {
        None => base.to_string(),
        Some(g) => {
            let w = plan.row_width_arg.expect("group width");
            format!("{base} + (row * {} + {}) * v{w}", g.groups - 1, g.index)
        }
    }
}

fn row_address(plan: &Plan, g: super::Group) -> String {
    let w = plan.row_width_arg.expect("row width");
    if g.index == 0 {
        "col".to_owned()
    } else {
        format!("col + {} * v{w}", g.index)
    }
}

fn scalar(out: &mut String, plan: &Plan) -> Result<()> {
    use Op::*;
    if let Some(w) = plan.row_width_arg {
        writeln!(out, "        const int64_t row = i / v{w};")?;
        if plan.layouts().any(|(_, l)| l.broadcast) {
            writeln!(out, "        const int64_t col = i - row * v{w};")?;
        }
    }
    for (id, node) in plan.nodes.iter().enumerate() {
        let v = match node.op {
            Load(arg) => format!("v{arg}[i]"),
            LoadRow(arg, g) => format!("v{arg}[{}]", row_address(plan, g)),
            LoadGroup(arg, g) => format!("v{arg}[{}]", address(plan, Some(g), "i")),
            Splat(arg) => format!("v{arg}"),
            Constant(bits) => format!("{:?}f", f32::from_bits(bits)),
            Neg(a) => format!("-t{a}"),
            Relu(a) => format!("t{a} < 0.0f ? 0.0f : t{a}"),
            Abs(a) => format!("fabsf(t{a})"),
            Sqrt(a) => format!("sqrtf(t{a})"),
            Exp(a) => format!("expf(t{a})"),
            Log(a) => format!("logf(t{a})"),
            Expm1(a) => format!("expm1f(t{a})"),
            Log1p(a) => format!("log1pf(t{a})"),
            Erf(a) => format!("erff(t{a})"),
            Erfc(a) => format!("erfcf(t{a})"),
            Tanh(a) => format!("tanhf(t{a})"),
            Sin(a) => format!("sinf(t{a})"),
            Cos(a) => format!("cosf(t{a})"),
            Real(f, a) => format!("{}f(t{a})", f.name()),
            Atan2(y, x) => format!("atan2f(t{y}, t{x})"),
            Add(a, b) => format!("t{a} + t{b}"),
            Sub(a, b) => format!("t{a} - t{b}"),
            Mul(a, b) => format!("t{a} * t{b}"),
            Div(a, b) => format!("t{a} / t{b}"),
            Uniform(arg, x, y) => format!("v{arg} ? t{x} : t{y}"),
            Select(relation, a, b, x, y) => {
                use super::Relation::*;
                let cmp = match relation {
                    Lt => "<",
                    Le => "<=",
                    Gt => ">",
                    Ge => ">=",
                    Eq => "==",
                    Ne => "!=",
                };
                format!("t{a} {cmp} t{b} ? t{x} : t{y}")
            }
        };
        writeln!(out, "        const float t{id} = {v};")?;
    }
    for store in plan.stores() {
        writeln!(
            out,
            "        v{}[{}] = t{};",
            store.output_arg,
            address(plan, store.group, "i"),
            store.result
        )?;
    }
    Ok(())
}

fn vector(out: &mut String, plan: &Plan) -> Result<()> {
    use Op::*;
    let width = plan.elements_per_tile;
    let count = plan.extent_arg;
    let slot = |id: usize| {
        plan.nodes[id]
            .slot
            .map_or_else(|| format!("a{id}"), |s| s.to_string())
    };
    let data_bytes = plan.scratch_bytes - plan.math_scratch_bytes - plan.mask_bytes;
    // Every instruction writes a separate, 32-byte aligned UB region.
    // PIPE_ALL protects both cross-pipeline dependencies and slot reuse.
    writeln!(
        out,
        "    AscendC::TPipe pipe;\n    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;"
    )?;
    writeln!(
        out,
        "    pipe.InitBuffer(tmp, {});\n    auto arena = tmp.Get<float>();",
        data_bytes
    )?;
    if plan.mask_bytes > 0 {
        writeln!(
            out,
            "    AscendC::TBuf<AscendC::TPosition::VECCALC> maskTmp;\n    pipe.InitBuffer(maskTmp, {});\n    auto predicate = maskTmp.Get<uint8_t>();",
            plan.mask_bytes
        )?;
    }
    if plan.math_scratch_bytes != 0 {
        writeln!(
            out,
            "    AscendC::TBuf<AscendC::TPosition::VECCALC> mathTmp;\n    pipe.InitBuffer(mathTmp, {});\n    auto workspace = mathTmp.Get<uint8_t>();",
            plan.math_scratch_bytes
        )?;
    }
    for i in 0..data_bytes / (width * 4) {
        writeln!(out, "    auto s{i} = arena[{}];", i * width)?;
    }
    // LocalTensor handles are views. The host bool is uniform across all
    // blocks, so resolve each alias once outside the vector loop. Both source
    // slots are protected through every consumer, including the final stores.
    for (id, node) in plan.nodes.iter().enumerate() {
        if let Uniform(arg, x, y) = node.op {
            writeln!(
                out,
                "    auto sa{id} = v{arg} ? s{} : s{};",
                slot(x),
                slot(y)
            )?;
        }
    }
    for id in plan.buffers().keys() {
        let size = extent(plan, *id);
        writeln!(
            out,
            "    AscendC::GlobalTensor<float> g{id};\n    g{id}.SetGlobalBuffer(v{id}, {size});"
        )?;
    }
    if let Some(w) = plan.row_width_arg {
        // Split at row boundaries, including a short final tile in each row.
        writeln!(
            out,
            "    const int segments = (v{w} - 1) / {width} + 1;
    const int tasks = (v{count} / v{w}) * segments;
    for (int64_t task = AscendC::GetBlockIdx(); task < tasks; task += AscendC::GetBlockNum()) {{
        const int64_t row = task / segments;
        const int col = int(task % segments) * {width};
        const int64_t base = row * v{w} + col;
        const int valid = v{w} - col < {width} ? v{w} - col : {width};"
        )?;
    } else {
        writeln!(
            out,
            "    for (int64_t base = int64_t(AscendC::GetBlockIdx()) * {width}; base < v{count}; base += int64_t(AscendC::GetBlockNum()) * {width}) {{"
        )?;
        writeln!(
            out,
            "        const int valid = v{count} - base < {width} ? int(v{count} - base) : {width};"
        )?;
    }
    writeln!(
        out,
        "        const AscendC::DataCopyExtParams bytes{{1, uint32_t(valid) * 4u, 0, 0, 0}};"
    )?;
    if plan.mask_bytes != 0 {
        // Compare requires whole 256-byte repeats. Initialize the last
        // repeat of each compared slot on a partial tile, before any loads.
        let mut padded = std::collections::BTreeSet::new();
        for node in &plan.nodes {
            if let Select(_, a, b, _, _) = node.op {
                padded.extend([slot(a), slot(b)]);
            }
        }
        writeln!(
            out,
            "        const int rounded = (valid + 63) & ~63;\n        if (valid != rounded) {{"
        )?;
        for id in padded {
            writeln!(
                out,
                "            AscendC::Duplicate(s{id}[rounded - 64], 0.0f, 64);"
            )?;
        }
        writeln!(
            out,
            "            AscendC::PipeBarrier<PIPE_ALL>();\n        }}"
        )?;
    }
    for node in &plan.nodes {
        let Some(dst) = node.slot else { continue };
        let unary = |op: &str, a: usize| format!("{op}(s{dst}, s{}, valid)", slot(a));
        let advanced = |op: &str, a: usize| format!("{op}(s{dst}, s{}, workspace, valid)", slot(a));
        let binary = |op: &str, a: usize, b: usize| {
            format!("{op}(s{dst}, s{}, s{}, valid)", slot(a), slot(b))
        };
        let instr = match node.op {
            Load(i) => format!(
                "DataCopyPad(s{dst}, g{i}[base], bytes, AscendC::DataCopyPadExtParams<float>{{false, 0, 0, 0.0f}})"
            ),
            LoadRow(i, g) => format!(
                "DataCopyPad(s{dst}, g{i}[{}], bytes, AscendC::DataCopyPadExtParams<float>{{false, 0, 0, 0.0f}})",
                row_address(plan, g)
            ),
            LoadGroup(i, g) => format!(
                "DataCopyPad(s{dst}, g{i}[{}], bytes, AscendC::DataCopyPadExtParams<float>{{false, 0, 0, 0.0f}})",
                address(plan, Some(g), "base")
            ),
            Splat(i) => format!("Duplicate(s{dst}, v{i}, valid)"),
            Constant(bits) => format!("Duplicate(s{dst}, {:?}f, valid)", f32::from_bits(bits)),
            Neg(a) => format!("Muls(s{dst}, s{}, -1.0f, valid)", slot(a)),
            Relu(a) => unary("Relu", a),
            Abs(a) => unary("Abs", a),
            Sqrt(a) => unary("Sqrt", a),
            Exp(a) => unary("Exp", a),
            Log(a) => unary("Ln", a),
            Uniform(..) | Expm1(_) | Log1p(_) | Real(..) | Atan2(..) => {
                unreachable!("expanded before vector allocation")
            }
            Erf(a) => advanced("Erf", a),
            Erfc(a) => advanced("Erfc", a),
            Tanh(a) => advanced("Tanh", a),
            Sin(a) => advanced("Sin", a),
            Cos(a) => advanced("Cos", a),
            Add(a, b) => binary("Add", a, b),
            Sub(a, b) => binary("Sub", a, b),
            Mul(a, b) => binary("Mul", a, b),
            Div(a, b) => binary("Div", a, b),
            Select(relation, a, b, x, y) => {
                use super::Relation::*;
                // Invert EQ by swapping arms for unordered != including NaN.
                let cmp = match relation {
                    Lt => "LT",
                    Le => "LE",
                    Gt => "GT",
                    Ge => "GE",
                    Eq | Ne => "EQ",
                };
                let (yes, no) = if relation == Ne { (y, x) } else { (x, y) };
                writeln!(
                    out,
                    "        AscendC::Compare(predicate, s{}, s{}, AscendC::CMPMODE::{cmp}, rounded);\n        AscendC::PipeBarrier<PIPE_ALL>();",
                    slot(a),
                    slot(b)
                )?;
                format!(
                    "Select(s{dst}, predicate, s{}, s{}, AscendC::SELMODE::VSEL_TENSOR_TENSOR_MODE, valid)",
                    slot(yes),
                    slot(no)
                )
            }
        };
        writeln!(
            out,
            "        AscendC::{instr};\n        AscendC::PipeBarrier<PIPE_ALL>();"
        )?;
    }
    for store in plan.stores() {
        writeln!(
            out,
            "        AscendC::DataCopyPad(g{}[{}], s{}, bytes);",
            store.output_arg,
            address(plan, store.group, "base"),
            slot(store.result)
        )?;
    }
    writeln!(out, "        AscendC::PipeBarrier<PIPE_ALL>();\n    }}")?;
    Ok(())
}
