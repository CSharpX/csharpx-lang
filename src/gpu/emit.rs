//! Emit from checked HIR only. All C++ identifiers except the checked method
//! suffix are compiler-owned, including the names of locals and parameters.
mod abi;
mod body;
mod capture;
mod dynamic;

use super::{Backend, blocks::Plan as BlockPlan, check::Module, records::Entry};
use crate::hir::{Function, Type};
pub(super) use abi::launch_abi;
pub(super) use abi::width;
use anyhow::{Context, Result, bail, ensure};
use std::fmt::Write;

/// UB for serial AIV collectives. All arrays start at a 32-byte boundary,
/// so the actual stride rounds the number of concurrent lanes up to 32.
#[derive(Default, Clone, Copy, serde::Serialize)]
pub(super) struct Frame {
    bytes_per_lane: usize,
    unoptimized_bytes_per_lane: usize,
    lane_sweeps: usize,
    scalar_locals: usize,
    reused_local_slots: usize,
    shared_bytes: usize,
    math_bytes: usize,
    lanes_per_phase: usize,
    max_block_threads: usize,
    unoptimized_max_block_threads: usize,
    ub_bytes: usize,
}

struct SweepUsage {
    peak: usize,
    baseline: usize,
    sweeps: usize,
    scalars: usize,
    reused: usize,
}

impl Frame {
    fn new(sync: super::check::Sync, usage: SweepUsage, shared: usize) -> Result<Self> {
        let peak = usage.peak;
        let math_bytes = if sync.aiv_math {
            64 + sync.aiv_workspace_bytes
        } else {
            0
        };
        let shared_bytes = shared.next_multiple_of(32);
        let free = super::tile::BUDGET.saturating_sub(math_bytes + shared_bytes);
        ensure!(
            free >= peak.max(32),
            "AIV collective exceeds 64 KiB for 32 lanes (lane arrays {peak}, shared {shared_bytes}, math {math_bytes} bytes)"
        );
        let whole = sync.shared || sync.block;
        let groups = if whole {
            (free / peak.max(1)).min(32)
        } else {
            1
        };
        let lanes_per_phase = groups * 32;
        Ok(Self {
            bytes_per_lane: peak / 32,
            unoptimized_bytes_per_lane: usage.baseline / 32,
            lane_sweeps: usage.sweeps,
            scalar_locals: usage.scalars,
            reused_local_slots: usage.reused,
            unoptimized_max_block_threads: if free < usage.baseline.max(32) {
                0
            } else if whole {
                (free / usage.baseline.max(1)).min(32) * 32
            } else {
                1024
            },
            shared_bytes,
            math_bytes,
            lanes_per_phase,
            max_block_threads: if whole { lanes_per_phase } else { 1024 },
            ub_bytes: (shared_bytes + groups * peak).max(32) + math_bytes,
        })
    }
}

pub(super) fn name(f: &Function) -> Result<&str> {
    f.source
        .as_ref()
        .and_then(|(n, _)| n.strip_prefix("Kernels."))
        .context("unexpected synthetic method in GPU module")
}

pub(super) fn ty(t: &Type, backend: Backend) -> Result<String> {
    Ok(match t {
        Type::Void => "void",
        Type::Bool => "bool",
        Type::Byte => "uint8_t",
        Type::SByte => "int8_t",
        Type::UShort | Type::Half | Type::BFloat16 => "uint16_t",
        Type::Short => "int16_t",
        Type::Int => "int32_t",
        Type::UInt => "uint32_t",
        Type::Long => "int64_t",
        Type::ULong => "uint64_t",
        Type::Float => "float",
        Type::Struct(name) => return Ok(super::records::symbol(name)),
        Type::Double if matches!(backend, Backend::Cpu | Backend::Nvidia) => "double",
        Type::Double => "uint64_t",
        Type::Pointer(inner) => {
            let prefix = if backend == Backend::AscendA2 {
                "volatile __gm__ "
            } else {
                ""
            };
            return Ok(format!("{prefix}{}*", ty(inner, backend)?));
        }
        _ => bail!("unsupported device type '{t}'"),
    }
    .into())
}

pub(super) fn params(f: &Function, backend: Backend) -> Result<Vec<String>> {
    f.locals[..f.param_count]
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let t = ty(t, backend).with_context(|| {
                let (name, loc) = f.source.as_ref().expect("device source");
                format!("{loc}: {} parameter {} of {name}", backend.name(), i + 1)
            })?;
            Ok(format!("{t} v{i}"))
        })
        .collect()
}

fn signature(
    module: &Module,
    id: usize,
    interface: Option<&Entry>,
    backend: Backend,
    vote: bool,
    infer_pointers: bool,
    blocks: Option<&BlockPlan>,
) -> Result<String> {
    let f = &module.program.functions[id];
    let symbol = &module.symbols[id];
    let entry = interface.is_some();
    let qualifier = match (backend, entry) {
        (Backend::Cpu, _) => "static",
        (Backend::AscendA2, _) => "__aicore__ inline",
        (_, true) => "__global__",
        (Backend::Ascend, _) => "__aicore__ inline",
        (Backend::Nvidia, _) => "__device__ inline",
    };
    let mut parameters = if let Some(abi) = interface.filter(|abi| !abi.init.is_empty()) {
        abi.declarations(backend)?
    } else {
        params(f, backend)?
    };
    let mut generics = Vec::new();
    if backend == Backend::AscendA2 && !entry && module.sync[id].atomic_dma {
        generics.push("bool csxx_dma".to_owned());
    }
    let mut result = ty(&f.ret, backend)?;
    if infer_pointers && !entry {
        // AIV distinguishes __gm__ pointers from local pointers. Deduce
        // each argument independently for device helpers, even if the same
        // helper is instantiated with both kinds in a single kernel.
        for (i, param) in parameters.iter_mut().enumerate() {
            if matches!(f.locals[i], Type::Pointer(_)) {
                generics.push(format!("class P{i}"));
                *param = format!("P{i} v{i}");
            }
        }
        if matches!(f.ret, Type::Pointer(_)) {
            result = "auto".into();
        }
    }
    let prefix = if generics.is_empty() {
        String::new()
    } else {
        format!("template<{}>\n", generics.join(", "))
    };
    let wave = backend == Backend::AscendA2 && module.sync[id].grouped();
    if wave {
        ensure!(
            blocks.is_none(),
            "AIV collectives and partitioned block staging require separate entries"
        );
        if !entry {
            ensure!(
                !matches!(f.ret, Type::Pointer(_)),
                "AIV warp helpers cannot return a pointer to a lane frame"
            );
            for (i, param) in parameters.iter_mut().enumerate() {
                let (t, _) = param.rsplit_once(' ').context("invalid lane parameter")?;
                *param = format!("csxx_aiv::Array<{t}> c{i}");
            }
            if f.ret != Type::Void {
                parameters.push(format!("csxx_aiv::Array<{result}> results"));
                result = "void".into();
            }
        }
    }
    module.globals.parameters(&mut parameters, id, backend)?;
    if matches!(backend, Backend::Cpu | Backend::Ascend) && module.sync[id].logical_lane {
        parameters.push(if entry {
            DIMS.into()
        } else {
            "const CsxxLane& csxx_lane".into()
        });
    }
    if !entry && vote && backend == Backend::Ascend {
        parameters.push("__ubuf__ int32_t* csxx_votes".into());
    }
    if backend == Backend::AscendA2 {
        if wave {
            parameters.push(
                "const GpuLane& origin, int start, int count, __ubuf__ uint8_t* storage".into(),
            );
        } else {
            parameters.push("const GpuLane& lane".into());
        }
        if let Some(plan) = blocks {
            plan.signature(&mut parameters);
        }
    }
    Ok(format!(
        "{prefix}{qualifier} {result} gpu_{}({})",
        symbol,
        parameters.join(", ")
    ))
}

const DIMS: &str = "int gx, int gy, int gz, int bx, int by, int bz";
const AXES: &str = "gx, gy, gz, bx, by, bz";

fn packed_lanes(sync: super::check::Sync, backend: Backend) -> Option<usize> {
    (backend != Backend::Nvidia && sync.pack_grid())
        .then(|| sync.frame.map_or(1024, |f| f.max_block_threads))
}

// One AIV owns all writes. Multiple scalar workers updating distinct words of
// the same GM cache line would lose updates. A lane return exits only gpu_NAME.
pub(super) fn aiv_scalar(symbol: &str) -> bool {
    matches!(
        symbol,
        "gpu_fabsf"
            | "gpu_copysignf"
            | "gpu_fminf"
            | "gpu_fmaxf"
            | "gpu_fdimf"
            | "gpu_nextafterf"
            | "gpu_roundf"
            | "gpu_rintf"
            | "gpu_nearbyintf"
            | "gpu_floorf"
            | "gpu_ceilf"
            | "gpu_truncf"
            | "gpu_fmodf"
            | "gpu_remainderf"
            | "gpu_atanf"
            | "gpu_atan2f"
            | "gpu_logbf"
            | "gpu_cbrtf"
            | "gpu_ldexpf"
            | "gpu_scalbnf"
    )
}

pub(super) fn aiv_math(symbol: &str) -> bool {
    matches!(
        symbol,
        "gpu_expf"
            | "gpu_logf"
            | "gpu_sqrtf"
            | "gpu_rsqrtf"
            | "gpu_log1pf"
            | "gpu_expm1f"
            | "gpu_log2f"
            | "gpu_log10f"
            | "gpu_powf"
            | "gpu_hypotf"
            | "gpu_exp2f"
            | "gpu_asinf"
            | "gpu_acosf"
            | "gpu_sinhf"
            | "gpu_coshf"
            | "gpu_asinhf"
            | "gpu_acoshf"
            | "gpu_atanhf"
    ) || super::tiling::mask(symbol) != 0
}

fn aiv_grid(
    out: &mut String,
    module: &Module,
    id: usize,
    abi: &Entry,
    sync: super::check::Sync,
    blocks: Option<&BlockPlan>,
) -> Result<()> {
    let f = &module.program.functions[id];
    let mut args = abi.declarations(Backend::AscendA2)?;
    module
        .globals
        .parameters(&mut args, id, Backend::AscendA2)?;
    args.push(DIMS.into());
    writeln!(
        out,
        "__global__ __vector__ void {}_{}({}) {{",
        if blocks.is_some() || sync.atomic_dma {
            "partitioned"
        } else {
            "serial"
        },
        name(f)?,
        args.join(", ")
    )?;
    out.push_str("    asc_init();\n    asc_dcci_entire_out();\n    asc_sync_data_barrier(mem_dsb_t::DSB_DDR);\n    GpuLane lane = {{}, {}, {bx, by, bz}, {gx, gy, gz}};\n");
    if sync.aiv_math || blocks.is_some() || sync.frame.is_some() || sync.atomic_dma {
        out.push_str("    AscendC::TPipe pipe;\n");
    }
    if sync.aiv_math {
        out.push_str("    AscendC::TBuf<AscendC::TPosition::VECCALC> math;\n    pipe.InitBuffer(math, 64);\n    lane.math = &math;\n");
        if sync.aiv_workspace_bytes != 0 {
            writeln!(
                out,
                "    AscendC::TBuf<AscendC::TPosition::VECCALC> advanced;\n    pipe.InitBuffer(advanced, {});\n    lane.advanced = &advanced;",
                sync.aiv_workspace_bytes
            )?;
        }
    }
    let mut args: Vec<_> = abi.params.iter().map(|p| p.name.clone()).collect();
    module.globals.args(&mut args, id, Backend::AscendA2);
    args.push("lane".into());
    if sync.atomic_dma {
        writeln!(
            out,
            "    AscendC::TBuf<AscendC::TPosition::VECOUT> updates;\n    pipe.InitBuffer(updates, {});\n    lane.updates = &updates;",
            super::atomic::BUFFER_BYTES
        )?;
        if let Some(plan) = blocks {
            plan.grid(out, name(f)?, &mut args)?;
        } else {
            BlockPlan::groups(out, name(f)?, &args)?;
        }
        out.push_str("}\n");
        return Ok(());
    }
    if let Some(plan) = blocks {
        plan.grid(out, name(f)?, &mut args)?;
        out.push_str("}\n");
        return Ok(());
    }
    if let Some(frame) = sync.frame {
        writeln!(
            out,
            "    AscendC::TBuf<AscendC::TPosition::VECCALC> state;\n    pipe.InitBuffer(state, {});\n    auto* storage = reinterpret_cast<__ubuf__ uint8_t*>(state.Get<uint8_t>().GetPhyAddr());",
            frame.ub_bytes - frame.math_bytes
        )?;
    }
    for (group, prefix) in [("blockIdx", "g"), ("threadIdx", "b")] {
        if sync.pack_grid() {
            args.push("0, gx * gy * gz * bx * by * bz, storage".into());
            break;
        }
        if group == "threadIdx" && sync.grouped() {
            if sync.block || sync.shared {
                args.push("0, bx * by * bz, storage".into());
            } else {
                out.push_str("    for (int first = 0; first < bx * by * bz; first += 32)\n");
                args.push(
                    "first, bx * by * bz - first < 32 ? bx * by * bz - first : 32, storage".into(),
                );
            }
            break;
        }
        for axis in ["z", "y", "x"] {
            let i = format!("lane.{group}.{axis}");
            writeln!(out, "    for ({i} = 0; {i} < {prefix}{axis}; ++{i})")?;
        }
    }
    writeln!(out, "        gpu_{}({});", name(f)?, args.join(", "))?;
    out.push_str("    asc_dcci_entire_out();\n    asc_sync_data_barrier(mem_dsb_t::DSB_DDR);\n}\n");
    Ok(())
}

pub(super) fn arguments(f: &Function) -> Vec<String> {
    (0..f.param_count).map(|i| format!("v{i}")).collect()
}

// Keep narrow integers in the device signature, and widen at the external
// C boundary to avoid relying on signext/zeroext in a target-specific ABI.
fn widen_integer(t: &Type) -> bool {
    matches!(t, Type::Byte | Type::SByte | Type::Short | Type::UShort)
}

fn launcher(
    out: &mut String,
    module: &Module,
    id: usize,
    abi: &Entry,
    backend: Backend,
    barriers: bool,
    blocks: Option<&BlockPlan>,
) -> Result<()> {
    let f = &module.program.functions[id];
    let name = name(f)?;
    let mut inputs = vec![DIMS.to_owned(), "void* stream".into()];
    // Use i32 for a boolean at the C ABI boundary. C++, LLVM i1 and C#
    // interop do not share a portable standalone bool representation.
    for p in &abi.params {
        inputs.push(format!(
            "{} {}",
            ty(abi::bridge_type(&p.ty), Backend::Cpu)?,
            p.name
        ));
    }
    if backend != Backend::Nvidia {
        module.globals.parameters(&mut inputs, id, Backend::Cpu)?;
    }
    writeln!(
        out,
        "extern \"C\" int gpu_launch_{name}({}) {{",
        inputs.join(", ")
    )?;
    // Division avoids overflowing a product of untrusted launch dimensions.
    out.push_str("    if (gx <= 0 || gy <= 0 || gz <= 0 || bx <= 0 || by <= 0 || bz <= 0 ||\n        gx > 65535 / gy / gz || bz > 64 || bx > 1024 / by / bz) return 9;\n");
    if let Some(frame) = module.sync[id].frame
        && frame.max_block_threads < 1024
    {
        writeln!(
            out,
            "    if (bx * by * bz > {}) return 9;",
            frame.max_block_threads
        )?;
    }
    if let Some(plan) = blocks {
        plan.host_guard(out)?;
    }
    let sync = module.sync[id];
    if sync.grid && backend != Backend::Nvidia {
        if let Some(lanes) = packed_lanes(sync, backend) {
            writeln!(
                out,
                "    if (gx * gy * gz > {lanes} / bx / by / bz) return 720;"
            )?;
        } else {
            out.push_str("    if (gx != 1 || gy != 1 || gz != 1) return 720;\n");
        }
    }
    let mut args = Vec::new();
    for p in &abi.params {
        args.push(
            if let Some(value) = super::soft64::launch_arg(backend, &p.ty, &p.name) {
                value
            } else if p.ty == Type::Bool {
                format!("({} != 0)", p.name)
            } else if widen_integer(&p.ty) {
                format!("static_cast<{}>({})", ty(&p.ty, backend)?, p.name)
            } else {
                p.name.clone()
            },
        );
    }
    for &i in module.globals.hidden(id, backend) {
        let ptr = Type::Pointer(Box::new(module.globals.fields[i].ty.clone()));
        let name = format!("csxx_data{i}");
        args.push(super::soft64::launch_arg(backend, &ptr, &name).unwrap_or(name));
    }
    match backend {
        Backend::Cpu if sync.pack_grid() => {
            args.push(AXES.into());
            writeln!(
                out,
                "    (void)stream;\n    return gpu_launch(dim3(1, 1, 1), dim3(gx * gy * gz * bx * by * bz, 1, 1), true, [=] {{ gpu_{name}({}); }});",
                args.join(", ")
            )?;
        }
        Backend::Cpu => {
            writeln!(
                out,
                "    (void)stream;\n    return gpu_launch(dim3(gx, gy, gz), dim3(bx, by, bz), {barriers}, [=] {{ gpu_{name}({}); }});",
                args.join(", ")
            )?;
        }
        Backend::AscendA2 => {
            args.push(AXES.into());
            if blocks.is_some() || sync.atomic_dma {
                BlockPlan::launch(out, name, &args)?;
            } else {
                writeln!(
                    out,
                    "    serial_{name}<<<1, 0, stream>>>({});",
                    args.join(", ")
                )?;
            }
        }
        Backend::Nvidia if module.sync[id].grid => {
            // CUDART expects an array of addresses, each pointing at the
            // original device ABI width, including narrow values and bools.
            let mut refs = Vec::new();
            for (i, value) in args.iter().enumerate() {
                writeln!(out, "    auto csxx_coop_{i} = {value};")?;
                refs.push(format!("&csxx_coop_{i}"));
            }
            let argv = if refs.is_empty() {
                "nullptr"
            } else {
                writeln!(
                    out,
                    "    void* csxx_coop_args[] = {{ {} }};",
                    refs.join(", ")
                )?;
                "csxx_coop_args"
            };
            writeln!(
                out,
                "    return static_cast<int>(cudaLaunchCooperativeKernel(reinterpret_cast<const void*>(&gpu_{name}), dim3(gx,gy,gz), dim3(bx,by,bz), {argv}, 0, static_cast<cudaStream_t>(stream)));"
            )?;
        }
        Backend::Ascend if sync.pack_grid() => {
            args.push(AXES.into());
            writeln!(
                out,
                "    gpu_{name}<<<dim3(1, 1, 1), dim3(gx * gy * gz * bx * by * bz, 1, 1), 0, stream>>>({});",
                args.join(", ")
            )?;
        }
        Backend::Nvidia | Backend::Ascend => {
            let stream = if backend == Backend::Nvidia {
                "static_cast<cudaStream_t>(stream)"
            } else {
                "stream"
            };
            writeln!(
                out,
                "    gpu_{name}<<<dim3(gx, gy, gz), dim3(bx, by, bz), 0, {stream}>>>({});",
                args.join(", ")
            )?;
        }
    }
    match backend {
        Backend::Cpu => {}
        Backend::Nvidia if module.sync[id].grid => {}
        Backend::Nvidia => out.push_str("    return static_cast<int>(cudaGetLastError());\n"),
        _ => out.push_str("    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);\n"),
    }
    out.push_str("}\n\n");
    if backend == Backend::Nvidia {
        // CUDART expects the registered host stub, not gpu_launch_* (the
        // typed C shim) and not a device address read from the module.
        writeln!(
            out,
            "extern \"C\" const void* gpu_symbol_{name}() {{ return reinterpret_cast<const void*>(&gpu_{name}); }}"
        )?;
    }
    Ok(())
}

pub(super) fn device(module: &mut Module, backend: Backend) -> Result<String> {
    super::uniform::validate(module, backend)?;
    let atomic_dma = backend == Backend::AscendA2 && super::atomic::select(module)?;
    let mut out = String::from("// Generated from CSharpX device HIR.\n#include <stdint.h>\n");
    if let Some(label) = &module.math_profile {
        writeln!(out, "// Ascend math workspace: {label}")?;
    }
    match backend {
        Backend::Cpu => {
            out.push_str("#include <math.h>\n");
            out.push_str(include_str!("../../runtime/gpu/cpu.hpp"));
        }
        Backend::Nvidia => {
            out.push_str("#include <cuda_runtime.h>\n");
            if module.barriers.iter().any(|&id| module.sync[id].grid) {
                // The CUDA 12.6 header otherwise includes libcu++ atomics
                // whose __weak identifiers conflict with Darwin's ObjC macro.
                out.push_str("#if defined(__APPLE__) && defined(__clang__) && !defined(_CG_LIMIT_INCLUDED_DEPENDENCIES)\n#define _CG_LIMIT_INCLUDED_DEPENDENCIES\n#endif\n#include <cooperative_groups.h>\n");
            }
        }
        Backend::Ascend => {
            out.push_str("#include \"acl/acl.h\"\n#include \"simt_api/asc_simt.h\"\n")
        }
        Backend::AscendA2 => {
            let math = module.program.functions.iter().enumerate().any(|(i, f)| {
                f.external.is_none()
                    && !module.inlined.contains(&i)
                    && !module.tiles.contains_key(&i)
                    && module.sync[i].aiv_math
            });
            out.push_str("#include \"acl/acl.h\"\n#include \"c_api/asc_simd.h\"\n");
            if math
                || atomic_dma
                || !module.tiles.is_empty()
                || !module.blocks.is_empty()
                || module.order.iter().any(|&i| module.sync[i].grouped())
            {
                out.push_str("#include \"kernel_operator.h\"\n");
            }
            out.push_str("struct GpuDim { int x, y, z; };\nstruct GpuLane { GpuDim threadIdx, blockIdx, blockDim, gridDim;");
            if math {
                out.push_str(" AscendC::TBuf<AscendC::TPosition::VECCALC>* math = nullptr; AscendC::TBuf<AscendC::TPosition::VECCALC>* advanced = nullptr;");
            }
            if atomic_dma {
                out.push_str(" AscendC::TBuf<AscendC::TPosition::VECOUT>* updates = nullptr;");
            }
            out.push_str(" };\n");
            if math
                || module.sync.iter().enumerate().any(|(id, s)| {
                    s.aiv_scalar
                        && !module.inlined.contains(&id)
                        && !module.tiles.contains_key(&id)
                        && module.program.functions[id].external.is_none()
                })
            {
                out.push_str(include_str!("../../runtime/gpu/aiv_scalar.hpp"));
            }
            if math {
                out.push_str(include_str!("../../runtime/gpu/aiv_math.hpp"));
            }
        }
    }
    if backend != Backend::Nvidia {
        // Statically typed host ABI for host nodes and user object cleanup.
        out.push_str(
            "extern \"C\" int gpu_invoke_host(void (*fn)(void*), void* data) { fn(data); return 0; }\n",
        );
    }
    if !module.blocks.is_empty() {
        out.push_str(include_str!("blocks/guard.hpp"));
        if backend == Backend::AscendA2 {
            out.push_str(include_str!("blocks/staging.hpp"));
        }
    }
    if matches!(backend, Backend::Cpu | Backend::Ascend)
        && module.sync.iter().any(|s| s.logical_lane)
    {
        out.push_str(if backend == Backend::Cpu {
            "#define CSXX_GRID_INLINE inline\n"
        } else {
            "#define CSXX_GRID_INLINE __aicore__ inline\n"
        });
        out.push_str(include_str!("../../runtime/gpu/grid.hpp"));
    }
    module.records.device(&mut out, backend)?;
    let funcs = module
        .program
        .functions
        .iter()
        .enumerate()
        .filter(|(id, f)| f.external.is_none() && !module.inlined.contains(id));
    if backend == Backend::Ascend && funcs.clone().any(|(id, _)| module.sync[id].vote) {
        out.push_str(include_str!("../../runtime/gpu/ascend_vote.hpp"));
    }
    let waves = funcs.clone().any(|(id, _)| module.sync[id].grouped());
    if waves {
        if backend == Backend::AscendA2 {
            module.records.ub_accessors(&mut out)?;
            out.push_str(include_str!("../../runtime/gpu/aiv_warp.hpp"));
        }
        if backend == Backend::Ascend && funcs.clone().any(|(id, _)| module.sync[id].warp) {
            out.push_str(include_str!("../../runtime/gpu/ascend_warp.hpp"));
        }
        if matches!(backend, Backend::Ascend | Backend::Nvidia)
            && funcs
                .clone()
                .any(|(id, _)| module.sync[id].warp_match_reduce)
        {
            if backend == Backend::Nvidia {
                out.push_str("#define CSXX_NV_WARP 1\n");
            }
            out.push_str(include_str!("../../runtime/gpu/warp_device.hpp"));
        }
    }
    let header_end = out.len();
    let mut uses_reduced = false;
    let mut uses_integer = false;
    if backend != Backend::Nvidia
        && module
            .order
            .iter()
            .any(|id| !module.handles[*id].conditions.is_empty())
    {
        let (qualifier, store) = match backend {
            Backend::Cpu => (
                "inline",
                "__atomic_store_n(reinterpret_cast<uint32_t*>(p), v, __ATOMIC_RELAXED);",
            ),
            Backend::Ascend => (
                "__aicore__ inline",
                "*reinterpret_cast<volatile uint32_t*>(p) = v;",
            ),
            Backend::AscendA2 => (
                "__aicore__ inline",
                "*reinterpret_cast<volatile __gm__ uint32_t*>(p) = v;",
            ),
            Backend::Nvidia => unreachable!(),
        };
        writeln!(
            out,
            "{qualifier} void csxx_set_condition(uint64_t p, uint32_t v) {{ {store} }}"
        )?;
    }
    if backend != Backend::Nvidia
        && module
            .order
            .iter()
            .any(|id| !module.handles[*id].images.is_empty())
    {
        uses_reduced = true;
        out.push_str(match backend {
            Backend::Cpu => "#define CSXX_IMAGE_INLINE inline\n#define CSXX_IMAGE_GM\n#define CSXX_IMAGE_CPU\n",
            Backend::Ascend => "#define CSXX_IMAGE_INLINE __aicore__ inline\n#define CSXX_IMAGE_GM\n",
            Backend::AscendA2 => "#define CSXX_IMAGE_INLINE __aicore__ inline\n#define CSXX_IMAGE_GM volatile __gm__\n",
            Backend::Nvidia => unreachable!(),
        });
        out.push_str(include_str!("../../runtime/gpu/image.hpp"));
    }
    if backend == Backend::AscendA2 {
        let mut needs_atomic = false;
        for (id, f) in funcs.clone() {
            let sync = module.sync[id];
            if !sync.atomic {
                continue;
            }
            needs_atomic = true;
            if module.entries.contains(name(f)?) {
                ensure!(
                    sync.exclusive || sync.atomic_dma,
                    "{}: no valid A2/A3 atomic implementation",
                    name(f)?
                );
                ensure!(
                    (sync.atomic_dma || !module.blocks.contains_key(&id))
                        && !module.tiles.contains_key(&id),
                    "GridExclusive atomics require a single serial AIV grid"
                );
            }
        }
        if needs_atomic {
            out.push_str(include_str!("../../runtime/gpu/aiv_atomic.hpp"));
            if atomic_dma {
                out.push_str(include_str!("../../runtime/gpu/aiv_atomic_dma.hpp"));
            }
        }
    }
    module.globals.declarations(&mut out, backend)?;
    let infer_pointers = backend == Backend::AscendA2 && !module.spaces.is_empty();
    let ordered = infer_pointers || (backend == Backend::AscendA2 && waves);
    for (id, f) in funcs.clone() {
        if !ordered && !module.entries.contains(name(f)?) {
            writeln!(
                out,
                "{};",
                signature(module, id, None, backend, module.sync[id].vote, false, None)?
            )?;
        }
    }
    // A helper with a deduced return must precede every call.
    let order: Vec<_> = if ordered {
        module
            .order
            .iter()
            .copied()
            .filter(|i| !module.inlined.contains(i))
            .collect()
    } else {
        funcs.map(|(id, _)| id).collect()
    };
    let mut frames = vec![Frame::default(); module.program.functions.len()];
    for id in order {
        let f = &module.program.functions[id];
        if let Some(plan) = module.tiles.get(&id) {
            uses_reduced |= plan.uses_reduced(backend);
            super::tile::emit(&mut out, plan, f, backend)?;
            continue;
        }
        let entry = module.entries.contains(name(f)?);
        let abi = entry.then(|| module.records.entry(f)).transpose()?;
        writeln!(
            out,
            "\n{} {{",
            signature(
                module,
                id,
                abi.as_ref(),
                backend,
                module.sync[id].vote,
                infer_pointers,
                module.blocks.get(&id)
            )?
        )?;
        if let Some(abi) = &abi {
            out.push_str(&abi.init);
        }
        let features = body::emit(&mut out, module, id, backend, entry, &mut frames)?;
        uses_reduced |= features.reduced;
        uses_integer |= features.integer;
        out.push_str("}\n");
        if let Some(abi) = abi {
            if backend == Backend::AscendA2 {
                if module.sync[id].grouped() {
                    module.sync[id].frame = Some(frames[id]);
                }
                aiv_grid(
                    &mut out,
                    module,
                    id,
                    &abi,
                    module.sync[id],
                    module.blocks.get(&id),
                )?;
            }
            launcher(
                &mut out,
                module,
                id,
                &abi,
                backend,
                module.barriers.contains(&id),
                module.blocks.get(&id),
            )?;
        }
    }
    if uses_integer {
        let qualifier = match backend {
            Backend::Nvidia => "#define CSXX_INT_NV\n#define CSXX_INT_INLINE __device__ inline\n",
            Backend::Cpu => "#define CSXX_INT_CPU\n#define CSXX_INT_INLINE inline\n",
            Backend::Ascend | Backend::AscendA2 => "#define CSXX_INT_INLINE __aicore__ inline\n",
        };
        out.insert_str(header_end, include_str!("../../runtime/gpu/integer.hpp"));
        out.insert_str(header_end, qualifier);
    }
    if uses_reduced {
        let qualifier = match backend {
            Backend::Nvidia => {
                "#define CSXX_NV_REDUCED\n#define CSXX_FP_INLINE __device__ inline\n"
            }
            Backend::Cpu => "#define CSXX_CPU_REDUCED\n#define CSXX_FP_INLINE inline\n",
            Backend::Ascend | Backend::AscendA2 => "#define CSXX_FP_INLINE __aicore__ inline\n",
        };
        out.insert_str(header_end, include_str!("../../runtime/gpu/reduced.hpp"));
        out.insert_str(header_end, qualifier);
    }
    Ok(out)
}

// Marshal dimensions as scalars. Never depend on a vendor dim3 struct ABI.
pub(super) fn host_type(t: &Type) -> String {
    match t {
        Type::Pointer(_) => "nint".into(),
        Type::Struct(name) => match name.strip_prefix("Kernels.") {
            Some(nested) => format!("Kernels.@{nested}"),
            None => format!("@{name}"),
        },
        _ => t.to_string(),
    }
}

pub(super) fn bindings(
    module: &Module,
    library: &str,
    backend: Backend,
    trace: bool,
) -> Result<String> {
    let mut out = String::from(
        "using System;\nusing System.Runtime.InteropServices;\npublic readonly record struct Dim3(int x, int y, int z);\n",
    );
    module.records.bindings(&mut out, false)?;
    out.push_str("public static class Kernels\n{\n");
    if trace {
        out.push_str(
            r#"    private static int __csxxTraceLaunch(string kernel, int status)
    {
        System.Console.Error.WriteLine("CSXX_GPU_LAUNCH|" + kernel + "|" + status.ToString());
        return status;
    }
"#,
        );
    }
    if backend != Backend::Nvidia {
        writeln!(
            out,
            r#"    [DllImport("{library}", EntryPoint = "gpu_invoke_host")]
    internal static extern int __csxxInvokeHost(nint fn, nint data);"#
        )?;
    }
    if backend == Backend::Cpu {
        writeln!(
            out,
            r#"    [DllImport("{library}", EntryPoint = "gpu_invoke_callback")]
    internal static extern int __csxxInvokeCallback(nint stream, nint fn, nint data);"#
        )?;
    }
    module.globals.bindings(&mut out, library, backend)?;
    module.records.bindings(&mut out, true)?;
    let mut dynamic = dynamic::Table::default();
    for (id, f) in module.program.functions.iter().enumerate() {
        if f.external.is_some() || !module.entries.contains(name(f)?) {
            continue;
        }
        let name = name(f)?;
        let access = abi::access(module, name, f);
        let mut decl = String::new();
        let mut abi = Vec::new();
        let mut args = String::new();
        for (i, t) in f.locals[..f.param_count].iter().enumerate() {
            let host = host_type(t);
            write!(decl, ", {host} v{i}")?;
        }
        let entry = module.records.entry(f)?;
        for p in &entry.params {
            let t = &p.ty;
            let arg = p.expression();
            abi.push((abi::bridge_type(t).clone(), p.name.clone()));
            if *t == Type::Bool {
                write!(args, ", {arg} ? 1 : 0")?;
            } else if widen_integer(t) {
                write!(args, ", (int){arg}")?;
            } else {
                write!(args, ", {arg}")?;
            }
        }
        let tile = module.tiles.get(&id);
        let binding = capture::Binding {
            backend,
            library,
            name,
            id,
            tile: tile.is_some(),
            grid: module.sync[id].grid,
            grid_limit: packed_lanes(module.sync[id], backend),
            public: access == "public",
            trace,
        };
        dynamic.add(&mut out, &binding, &entry)?;
        binding.emit(
            &mut out,
            &abi,
            tile.and_then(|p| p.acl_type(backend)),
            &module.handles[id],
            &module.globals,
        )?;
        if tile.is_some() {
            let decl = decl.trim_start_matches(", ");
            let args = args.trim_start_matches(", ");
            writeln!(
                out,
                "    {access} static int @{name}({decl}) => csxx_invoke_{id}({args}, IntPtr.Zero);\n    {access} static int @{name}({decl}, nint stream) => csxx_invoke_{id}({args}, stream);"
            )?;
            continue;
        }
        for (dim, axes) in [
            ("int", "grid, 1, 1, block, 1, 1"),
            ("Dim3", "grid.x, grid.y, grid.z, block.x, block.y, block.z"),
        ] {
            for (parameter, stream) in [("", "IntPtr.Zero"), (", nint stream", "stream")] {
                writeln!(
                    out,
                    "    {access} static int @{name}({dim} grid, {dim} block{decl}{parameter})\n        => csxx_invoke_{id}({axes}, {stream}{args});"
                )?;
            }
        }
    }
    dynamic.finish(&mut out, backend)?;
    super::specialize::bindings(&mut out, module)?;
    out.push_str("}\n");
    if module.tiles.values().any(|plan| plan.uses_aclnn(backend)) {
        out.push_str(include_str!("../../runtime/gpu/AscendMm.csxx"));
    }
    Ok(out)
}
