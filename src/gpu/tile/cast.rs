//! Explicit conversions with storage-sized memory traffic. The device ABI is
//! uint16_t for both 16-bit float formats, but the plan retains their identity.
use super::{Backend, E, Function, movement, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const TILE: usize = 2048;
const CAST_BYTES: usize = TILE * (4 + 2 + 4) + 2 * (TILE / 8);
const I8_BYTES: usize = TILE * (4 + 2 + 1);
const _: () = assert!(CAST_BYTES <= super::BUDGET && TILE.is_multiple_of(256));

#[derive(Serialize)]
pub(in crate::gpu) struct CastPlan {
    name: String,
    operation: &'static str,
    source: &'static str,
    destination: &'static str,
    rounding: &'static str,
    elements_per_tile: usize,
    scratch_bytes: usize,
    line: usize,
}

impl CastPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let (source, destination) = match op {
            "gpu_tile_cast_f32_f16" => ("f32", "f16"),
            "gpu_tile_cast_f32_bf16" => ("f32", "bf16"),
            "gpu_tile_cast_f16_f32" => ("f16", "f32"),
            "gpu_tile_cast_bf16_f32" => ("bf16", "f32"),
            "gpu_tile_cast_i8_f32" => ("i8", "f32"),
            _ => return Ok(None),
        };
        ensure!(
            f.param_count == 3
                && args.len() == 3
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind,E::Load(j) if i==j)),
            "expected input, output, count in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: "cast",
            source,
            destination,
            rounding: if source == "f32" {
                "nearest_even"
            } else {
                "exact"
            },
            elements_per_tile: TILE,
            scratch_bytes: if source == "i8" { I8_BYTES } else { CAST_BYTES },
            line,
        }))
    }
    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let raw = |t| match t {
            "f32" => "float",
            "i8" => "int8_t",
            _ => "uint16_t",
        };
        let (src, dst) = (raw(self.source), raw(self.destination));
        let params = format!("{src}* input, {dst}* dst, int32_t count");
        let conversion = if self.source == "i8" {
            "float".to_owned()
        } else {
            format!("csxx_{}_{}", self.source, self.destination)
        };
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out, src, dst, &conversion)?,
            _ => writeln!(
                out,
                r#"
__global__ void gpu_{name}({params}) {{
    for (int64_t i = int64_t(blockIdx.x) * blockDim.x + threadIdx.x; i < count;
         i += int64_t(blockDim.x) * gridDim.x) dst[i] = {conversion}(input[i]);
}}"#
            )?,
        }
        writeln!(
            out,
            r#"
extern "C" int gpu_launch_{name}({params}, void* stream) {{
    if (count < 0) return 1;
    if (count == 0) return 0;
    const uintptr_t begin = reinterpret_cast<uintptr_t>(dst), end = begin + sizeof(*dst) * count;
    if (!begin || (begin % sizeof(*dst)) || end < begin) return 1;"#
        )?;
        movement::disjoint(out, "input", "count")?;
        match backend {
            Backend::Cpu => writeln!(
                out,
                "    (void)stream;\n    for (int i = 0; i < count; ++i) dst[i] = {conversion}(input[i]);\n    return 0;"
            )?,
            Backend::AscendA2 => writeln!(
                out,
                "    const int blocks = (count - 1) / {TILE} + 1;\n    gpu_{name}<<<blocks < 32 ? blocks : 32, 0, stream>>>(input, dst, count);\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
            )?,
            _ => movement::simt_launch(out, backend, name, "input, dst, count", "count")?,
        }
        out.push_str("}\n");
        Ok(())
    }

    fn vector(&self, out: &mut String, src: &str, dst: &str, conversion: &str) -> Result<()> {
        let pack = self.source == "f32";
        let i8_input = self.source == "i8";
        let bf = self.source == "bf16" || self.destination == "bf16";
        let small = if bf { "bfloat16_t" } else { "half" };
        let (read, write) = if pack {
            ("wide", "raw")
        } else if i8_input {
            ("codes", "wide")
        } else {
            ("raw", "wide")
        };
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}(__gm__ {src}* input, __gm__ {dst}* dst, int32_t count) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {});
    const int tile = {TILE};
    auto wide = tmp.Get<float>();
    auto narrow = tmp.Get<{small}>()[2 * tile];
    AscendC::GlobalTensor<{src}> from;
    AscendC::GlobalTensor<{dst}> to;
    from.SetGlobalBuffer(input, count);
    to.SetGlobalBuffer(dst, count);
    const AscendC::DataCopyPadExtParams<{src}> pad{{false, 0, 0, 0}};"#,
            self.name, self.scratch_bytes
        )?;
        if i8_input {
            out.push_str("    auto codes = tmp.Get<int8_t>()[6 * tile];\n");
        } else {
            out.push_str(
                r#"    auto raw = tmp.Get<uint16_t>()[2 * tile];
    auto magnitude = wide[3 * tile / 2];
    auto low = tmp.Get<uint8_t>()[10 * tile];
    auto high = tmp.Get<uint8_t>()[10 * tile + tile / 8];
    auto lowWords = tmp.Get<uint32_t>()[10 * tile / 4];
    auto highWords = tmp.Get<uint32_t>()[10 * tile / 4 + tile / 32];
"#,
            );
        }
        writeln!(
            out,
            r#"    for (int64_t base = int64_t(AscendC::GetBlockIdx()) * tile; base < count;
         base += int64_t(AscendC::GetBlockNum()) * tile) {{
        const int n = int(count - base < tile ? count - base : tile);
        const AscendC::DataCopyExtParams inSpan{{1, uint32_t(n * sizeof({src})), 0, 0, 0}};
        const AscendC::DataCopyExtParams outSpan{{1, uint32_t(n * sizeof({dst})), 0, 0, 0}};
        AscendC::DataCopyPad({read}, from[int(base)], inSpan, pad);
        AscendC::PipeBarrier<PIPE_ALL>();"#
        )?;
        if i8_input {
            out.push_str("        AscendC::Cast(narrow, codes, AscendC::RoundMode::CAST_NONE, n);\n        AscendC::PipeBarrier<PIPE_ALL>();\n");
        }
        if pack {
            out.push_str(
                "        AscendC::Cast(narrow, wide, AscendC::RoundMode::CAST_RINT, n);\n",
            );
        } else {
            out.push_str(
                "        AscendC::Cast(wide, narrow, AscendC::RoundMode::CAST_NONE, n);\n",
            );
        }
        out.push_str("        AscendC::PipeBarrier<PIPE_ALL>();\n");
        if !i8_input {
            // Some CANN targets saturate overflow or flush subnormals. Keep
            // the normal lanes vectorized, and repair outliers from raw bits.
            // Compares requires a multiple of 256 input bytes, even at the tail.
            let (lo, hi) = if bf {
                ("0x1p-126f", "0x1.fep+127f")
            } else {
                ("0x1p-14f", "65504.0f")
            };
            writeln!(
                out,
                r#"        const int rounded = (n + 63) & ~63;
        if (n < rounded) {{
            auto last = magnitude[rounded - 64];
            AscendC::Duplicate(last, 1.0f, 64);
            AscendC::PipeBarrier<PIPE_ALL>();
        }}
        AscendC::Abs(magnitude, wide, n);
        AscendC::PipeBarrier<PIPE_ALL>();
        AscendC::Compares(low, magnitude, {lo}, AscendC::CMPMODE::GE, rounded);
        AscendC::Compares(high, magnitude, {hi}, AscendC::CMPMODE::LT, rounded);
        AscendC::PipeBarrier<PIPE_ALL>();
        for (int j = 0; j < n; j += 32) {{
            const uint32_t ok = lowWords.GetValue(j/32) & highWords.GetValue(j/32);
            if (ok == 0xffffffffu) continue;
            for (int lane = 0; lane < 32 && j + lane < n; ++lane) {{
                if (!(ok & (1u << lane)))
                    {write}.SetValue(j+lane, {conversion}({read}.GetValue(j+lane)));
            }}
        }}
        AscendC::PipeBarrier<PIPE_ALL>();"#
            )?;
        }
        writeln!(
            out,
            "        AscendC::DataCopyPad(to[int(base)], {write}, outSpan);\n        AscendC::PipeBarrier<PIPE_ALL>();\n    }}\n}}"
        )?;
        Ok(())
    }
    pub(super) fn mlir(&self, out: &mut String) -> Result<()> {
        let (s, d) = (self.source, self.destination);
        let op = match s {
            "i8" => "arith.sitofp",
            "f32" => "arith.truncf",
            _ => "arith.extf",
        };
        writeln!(
            out,
            r#"    %zero = arith.constant 0 : index
    %step = arith.constant 1 : index
    %n = arith.index_cast %arg2 : i32 to index
    %positive = arith.cmpi sge, %n, %zero : index
    cf.assert %positive, "negative cast count"
    %a = memref.dim %arg0, %zero : memref<?x{s}>
    %b = memref.dim %arg1, %zero : memref<?x{d}>
    %size = arith.minui %a, %b : index
    %fits = arith.cmpi ule, %n, %size : index
    cf.assert %fits, "cast count exceeds buffer"
    scf.for %i = %zero to %n step %step {{
      %x = memref.load %arg0[%i] : memref<?x{s}>
      %y = {op} %x : {s} to {d}
      memref.store %y, %arg1[%i] : memref<?x{d}>
    }}"#
        )?;
        Ok(())
    }
}
