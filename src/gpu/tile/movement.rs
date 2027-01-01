//! Bit-preserving row selection, replacement and triangular masking.
//! The destination has exactly one owner per element. In particular no
//! scatter store competes with a copy of the old row on a different core.
use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const BYTES: usize = 4096;
const MAP: usize = 256;
const _: () = assert!(2 * BYTES + 8 * MAP <= super::BUDGET);

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    GatherRows,
    GatherTokens,
    ReplaceRows,
    Triangle,
}
use Operation::*;

#[derive(Serialize)]
pub(in crate::gpu) struct MovementPlan {
    name: String,
    operation: Operation,
    storage_bits: usize,
    elements_per_tile: usize,
    map_rows_per_tile: usize,
    scratch_bytes: usize,
    line: usize,
}

impl MovementPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let Some((family, bits)) = op.rsplit_once('_') else {
            return Ok(None);
        };
        let (operation, params, map_bytes) = match family {
            "gpu_tile_gather_rows" => (GatherRows, 6, 4),
            "gpu_tile_gather_tokens" => (GatherTokens, 6, 8),
            "gpu_tile_replace_rows" => (ReplaceRows, 7, 4),
            "gpu_tile_triangle" => (Triangle, 8, 0),
            _ => return Ok(None),
        };
        let storage_bits = bits.parse::<usize>()?;
        ensure!(
            matches!(storage_bits, 8 | 16 | 32 | 64),
            "invalid row storage width"
        );
        ensure!(
            f.param_count == params
                && args.len() == params
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "forward all {params} data movement parameters in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation,
            storage_bits,
            elements_per_tile: BYTES * 8 / storage_bits,
            map_rows_per_tile: if operation == Triangle { 0 } else { MAP },
            scratch_bytes: (if operation == ReplaceRows {
                BYTES
            } else {
                2 * BYTES
            }) + map_bytes * MAP,
            line,
        }))
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let t = format!("uint{}_t", self.storage_bits);
        let index = if self.operation == GatherTokens {
            "int64_t"
        } else {
            "int32_t"
        };
        let params = match self.operation {
            Triangle => {
                let fill = if self.storage_bits == 64 {
                    "uint64_t"
                } else {
                    "uint32_t"
                };
                format!(
                    "{t}* x, {t}* dst, int32_t rows, int32_t width, int32_t height, int32_t edge, int32_t upper, {fill} fill"
                )
            }
            _ => {
                let base = if self.operation == ReplaceRows {
                    format!("{t}* x, ")
                } else {
                    String::new()
                };
                format!(
                    "{base}{t}* src, {index}* map, {t}* dst, int32_t available, int32_t rows, int32_t width"
                )
            }
        };
        let args = params
            .split(", ")
            .map(|p| p.rsplit_once(' ').unwrap().1)
            .collect::<Vec<_>>()
            .join(", ");
        let name = &self.name;
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out, &params, &t, index)?,
            _ => {
                writeln!(out, "\n__global__ void gpu_{name}({params}) {{")?;
                out.push_str("    for (int64_t i = int64_t(blockIdx.x) * blockDim.x + threadIdx.x; i < rows * width;\n         i += int64_t(blockDim.x) * gridDim.x) {\n");
                self.lane(out, &t)?;
                out.push_str("    }\n}\n");
            }
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        if self.operation == Triangle {
            out.push_str("    if (height <= 0 || rows % height != 0 || (upper != 0 && upper != 1)) return 1;\n");
        } else {
            out.push_str("    if (available < 0) return 1;\n");
            if self.operation == GatherTokens {
                out.push_str("    if (width > 0 && available % width != 0) return 1;\n");
            }
        }
        out.push_str(r#"    if (rows < 0 || width <= 0 || rows > 2147483647 / width) return 1;
    if (rows == 0) return 0;
    const uintptr_t begin = reinterpret_cast<uintptr_t>(dst), end = begin + sizeof(*dst) * (rows * width);
    if (!begin || (begin % sizeof(*dst)) || end < begin) return 1;
"#);
        if matches!(self.operation, ReplaceRows | Triangle) {
            disjoint(out, "x", "rows * width")?;
        }
        if self.operation != Triangle {
            disjoint(out, "src", "available")?;
            disjoint(out, "map", "rows")?;
        }
        match backend {
            Backend::Cpu => {
                out.push_str("    (void)stream;\n    for (int i = 0; i < rows * width; ++i) {\n");
                self.lane(out, &t)?;
                out.push_str("    }\n    return 0;\n");
            }
            Backend::AscendA2 => {
                writeln!(
                    out,
                    "    gpu_{name}<<<rows < 32 ? rows : 32, 0, stream>>>({args});\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
                )?;
            }
            _ => simt_launch(out, backend, name, &args, "rows * width")?,
        }
        out.push_str("}\n");
        Ok(())
    }

    fn lane(&self, out: &mut String, t: &str) -> Result<()> {
        out.push_str("        const int r = int(i / width), col = int(i % width);\n");
        if self.operation == Triangle {
            writeln!(
                out,
                "        const int delta = col - r % height;\n        dst[i] = (upper ? delta >= edge : delta <= edge) ? x[i] : {t}(fill);"
            )?;
        } else {
            let valid = self.valid();
            let offset = self.offset();
            let fallback = if self.operation == ReplaceRows {
                "x[i]"
            } else {
                "0"
            };
            writeln!(
                out,
                "        const auto p = map[r];\n        dst[i] = {valid} ? src[{offset} + col] : {fallback};"
            )?;
        }
        Ok(())
    }
    fn valid(&self) -> &'static str {
        if self.operation == GatherTokens {
            "p >= 0 && p < available / width"
        } else {
            "p >= 0 && p <= available - width"
        }
    }
    fn offset(&self) -> &'static str {
        if self.operation == GatherTokens {
            "int(p) * width"
        } else {
            "p"
        }
    }
}

pub(super) fn disjoint(out: &mut String, arg: &str, count: &str) -> Result<()> {
    writeln!(
        out,
        "    const uintptr_t p_{arg} = reinterpret_cast<uintptr_t>({arg}), e_{arg} = p_{arg} + sizeof(*{arg}) * ({count});\n    if (({count}) != 0 && (!p_{arg} || (p_{arg} % sizeof(*{arg})) || e_{arg} < p_{arg} || (p_{arg} < end && begin < e_{arg}))) return 1;"
    )?;
    Ok(())
}
pub(super) fn simt_launch(
    out: &mut String,
    backend: Backend,
    name: &str,
    args: &str,
    n: &str,
) -> Result<()> {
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
        "    const int blocks = ({n} - 1) / 256 + 1;\n    gpu_{name}<<<dim3(blocks > 65535 ? 65535 : blocks), dim3(256), 0, {stream}>>>({args});\n    return {status};"
    )?;
    Ok(())
}

impl MovementPlan {
    fn vector(&self, out: &mut String, params: &str, t: &str, index: &str) -> Result<()> {
        let params = params
            .split(", ")
            .map(|p| {
                if p.contains('*') {
                    format!("__gm__ {p}")
                } else {
                    p.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let tile = self.elements_per_tile;
        let bytes = self.storage_bits / 8;
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}({params}) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {});
    auto buf = tmp.Get<{t}>();
    AscendC::GlobalTensor<{t}> output;
    output.SetGlobalBuffer(dst, rows * width);
    const AscendC::DataCopyPadExtParams<{t}> pad{{false, 0, 0, 0}};
    const int block = AscendC::GetBlockIdx(), blocks = AscendC::GetBlockNum();
    const int begin = int(int64_t(rows) * block / blocks);
    const int end = int(int64_t(rows) * (block + 1) / blocks);
    const int tile = {tile};"#,
            self.name, self.scratch_bytes
        )?;
        if matches!(self.operation, ReplaceRows | Triangle) {
            writeln!(
                out,
                "    AscendC::GlobalTensor<{t}> base;\n    base.SetGlobalBuffer(x, rows * width);"
            )?;
        }
        // All data movement uses padded DMA with the logical byte count,
        // including the two unaligned subranges of a diagonal row. The pad
        // buffer never aliases the payload or the next index tile.
        if self.operation != ReplaceRows {
            writeln!(out, "    auto blank = buf[tile];")?;
            if self.operation == Triangle {
                match self.storage_bits {
                    8 => writeln!(
                        out,
                        "    auto words = tmp.Get<uint32_t>()[{}];\n    AscendC::Duplicate(words, (fill & 255u) * 0x01010101u, {});",
                        BYTES / 4,
                        BYTES / 4
                    )?,
                    64 => writeln!(
                        out,
                        r#"    if (uint32_t(fill) == uint32_t(fill >> 32)) {{
        auto words = tmp.Get<uint32_t>()[{}];
        AscendC::Duplicate(words, uint32_t(fill), {});
    }} else {{
        for (int j = 0; j < tile && j < width; ++j) blank.SetValue(j, fill);
    }}"#,
                        BYTES / 4,
                        BYTES / 4
                    )?,
                    _ => writeln!(out, "    AscendC::Duplicate(blank, {t}(fill), tile);")?,
                }
                out.push_str("    AscendC::PipeBarrier<PIPE_ALL>();\n");
            } else {
                out.push_str("    bool cleared = false;\n");
            }
        }
        if self.operation == Triangle {
            writeln!(
                out,
                r#"    for (int row = begin; row < end; ++row) {{
        const int64_t boundary = int64_t(row % height) + edge + (upper ? 0 : 1);
        const int cut = boundary <= 0 ? 0 : (boundary >= width ? width : int(boundary));
        for (int side = 0; side < 2; ++side) {{
            const bool keep = side == upper;
            const int stop = side ? width : cut;
            for (int j = side ? cut : 0; j < stop; ) {{
                const int n = stop - j < tile ? stop - j : tile;
                const int dstPos = row * width + j;
                AscendC::DataCopyExtParams span{{1, uint32_t(n * {bytes}), 0, 0, 0}};
                if (keep) {{
                    AscendC::DataCopyPad(buf, base[dstPos], span, pad);
                    AscendC::PipeBarrier<PIPE_ALL>();
                    AscendC::DataCopyPad(output[dstPos], buf, span);
                }} else {{
                    AscendC::DataCopyPad(output[dstPos], blank, span);
                }}
                AscendC::PipeBarrier<PIPE_ALL>();
                j += n;
            }}
        }}
    }}
}}"#
            )?;
            return Ok(());
        }
        let map_offset =
            self.scratch_bytes / (if self.operation == GatherTokens { 8 } else { 4 }) - MAP;
        let distance = if self.operation == GatherTokens {
            "run"
        } else {
            "length"
        };
        let valid = self.valid();
        let offset = self.offset();
        writeln!(
            out,
            r#"    auto offsets = tmp.Get<{index}>()[{map_offset}];
    AscendC::GlobalTensor<{index}> positions;
    positions.SetGlobalBuffer(map, rows);
    AscendC::GlobalTensor<{t}> source;
    if (available) source.SetGlobalBuffer(src, available);
    const AscendC::DataCopyPadExtParams<{index}> indexPad{{false, 0, 0, 0}};
    for (int first = begin; first < end; ) {{
        const int batch = end - first < {MAP} ? end - first : {MAP};
        AscendC::DataCopyExtParams section{{1, uint32_t(batch * sizeof({index})), 0, 0, 0}};
        AscendC::DataCopyPad(offsets, positions[first], section, indexPad);
        AscendC::PipeBarrier<PIPE_ALL>();
        for (int r = 0; r < batch; ) {{
            const auto p = offsets.GetValue(r);
            const bool valid = {valid};
            const int start = valid ? {offset} : 0;
            int run = 1, length = width;
            while (r + run < batch && length <= tile - width) {{
                const auto next = offsets.GetValue(r + run);
                if (valid) {{
                    if (available - start - length < width || next != p + {distance}) break;
                }} else if (p != -1 || next != -1) break;
                ++run;
                length += width;
            }}
            for (int j = 0; j < length; ) {{
                const int n = length - j < tile ? length - j : tile;
                const int dstPos = (first + r) * width + j;
                AscendC::DataCopyExtParams span{{1, uint32_t(n * {bytes}), 0, 0, 0}};
                if (valid) {{
                    AscendC::DataCopyPad(buf, source[start + j], span, pad);
                }} else {{"#
        )?;
        if self.operation == ReplaceRows {
            out.push_str(
                r#"                    AscendC::DataCopyPad(buf, base[dstPos], span, pad);
                }
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::DataCopyPad(output[dstPos], buf, span);
"#,
            );
        } else {
            writeln!(
                out,
                r#"                    if (!cleared) {{
                        auto zeros = tmp.Get<uint32_t>()[{}];
                        AscendC::Duplicate(zeros, uint32_t(0), {});
                        cleared = true;
                    }}
                }}
                AscendC::PipeBarrier<PIPE_ALL>();
                if (valid) AscendC::DataCopyPad(output[dstPos], buf, span);
                else AscendC::DataCopyPad(output[dstPos], blank, span);"#,
                BYTES / 4,
                BYTES / 4
            )?;
        }
        out.push_str(
            r#"                AscendC::PipeBarrier<PIPE_ALL>();
                j += n;
            }
            r += run;
        }
        AscendC::PipeBarrier<PIPE_ALL>();
        first += batch;
    }
}
"#,
        );
        Ok(())
    }
}

impl MovementPlan {
    pub(super) fn mlir(&self, out: &mut String) -> Result<()> {
        let bits = self.storage_bits;
        let (dst, rows) = match self.operation {
            Triangle => (1, 2),
            ReplaceRows => (3, 5),
            _ => (2, 4),
        };
        let width = rows + 1;
        writeln!(
            out,
            r#"    %lo = arith.constant 0 : index
    %one = arith.constant 1 : index
    %limit = arith.constant 2147483647 : index
    %nrows = arith.index_cast %arg{rows} : i32 to index
    %width = arith.index_cast %arg{width} : i32 to index
    %rok = arith.cmpi sge, %nrows, %lo : index
    %wok = arith.cmpi sgt, %width, %lo : index
    %shape = arith.andi %rok, %wok : i1
    cf.assert %shape, "invalid row dimensions"
    %n = arith.muli %nrows, %width : index
    %fits = arith.cmpi ule, %n, %limit : index
    cf.assert %fits, "row element count exceeds int32""#
        )?;
        let extent = |out: &mut String, arg: usize, ty: usize, count: &str| {
            writeln!(
                out,
                r#"    %size{arg} = memref.dim %arg{arg}, %lo : memref<?xi{ty}>
    %fits{arg} = arith.cmpi ule, %{count}, %size{arg} : index
    cf.assert %fits{arg}, "short row operand {arg}""#
            )
        };
        extent(out, dst, bits, "n")?;
        if matches!(self.operation, Triangle | ReplaceRows) {
            extent(out, 0, bits, "n")?;
        }
        if self.operation == Triangle {
            out.push_str(
                r#"    %height = arith.index_cast %arg4 : i32 to index
    %heightOk = arith.cmpi sgt, %height, %lo : index
    cf.assert %heightOk, "invalid triangle height"
    %rem = arith.remui %nrows, %height : index
    %complete = arith.cmpi eq, %rem, %lo : index
    cf.assert %complete, "incomplete matrix batch"
    %upper = arith.index_cast %arg6 : i32 to index
    %flag = arith.cmpi ule, %upper, %one : index
    cf.assert %flag, "invalid triangle direction"
    %isUpper = arith.cmpi eq, %upper, %one : index
    %edge = arith.index_cast %arg5 : i32 to index
"#,
            );
            let fill = if bits < 32 {
                writeln!(out, "    %fill = arith.trunci %arg7 : i32 to i{bits}")?;
                "%fill"
            } else {
                "%arg7"
            };
            writeln!(
                out,
                r#"    scf.for %r = %lo to %nrows step %one {{
      %local = arith.remui %r, %height : index
      %start = arith.muli %r, %width : index
      scf.for %j = %lo to %width step %one {{
        %i = arith.addi %start, %j : index
        %delta = arith.subi %j, %local : index
        %ge = arith.cmpi sge, %delta, %edge : index
        %le = arith.cmpi sle, %delta, %edge : index
        %keep = arith.select %isUpper, %ge, %le : i1
        %x = memref.load %arg0[%i] : memref<?xi{bits}>
        %y = arith.select %keep, %x, {fill} : i{bits}
        memref.store %y, %arg1[%i] : memref<?xi{bits}>
      }}
    }}"#
            )?;
            return Ok(());
        }
        let token = self.operation == GatherTokens;
        let key = if token { 64 } else { 32 };
        let map = dst - 1;
        let src = dst - 2;
        let size = dst + 1;
        writeln!(
            out,
            r#"    %available = arith.index_cast %arg{size} : i32 to index
    %nonnegative = arith.cmpi sge, %available, %lo : index
    cf.assert %nonnegative, "negative source length""#
        )?;
        extent(out, src, bits, "available")?;
        extent(out, map, key, "nrows")?;
        if token {
            out.push_str(
                r#"    %tail = arith.remui %available, %width : index
    %complete = arith.cmpi eq, %tail, %lo : index
    cf.assert %complete, "partial token row"
    %count = arith.divui %available, %width : index
"#,
            );
        } else {
            out.push_str("    %last = arith.subi %available, %width : index\n");
        }
        writeln!(
            out,
            r#"    scf.for %r = %lo to %nrows step %one {{
      %target = arith.muli %r, %width : index
      %raw = memref.load %arg{map}[%r] : memref<?xi{key}>
      %p = arith.index_cast %raw : i{key} to index"#
        )?;
        if token {
            out.push_str("      %valid = arith.cmpi ult, %p, %count : index\n      %safe = arith.select %valid, %p, %lo : index\n      %offset = arith.muli %safe, %width : index\n");
        } else {
            out.push_str("      %loOk = arith.cmpi sge, %p, %lo : index\n      %hiOk = arith.cmpi sle, %p, %last : index\n      %valid = arith.andi %loOk, %hiOk : i1\n      %offset = arith.select %valid, %p, %lo : index\n");
        }
        writeln!(
            out,
            r#"      scf.for %j = %lo to %width step %one {{
        %i = arith.addi %target, %j : index
        %value = scf.if %valid -> (i{bits}) {{
          %at = arith.addi %offset, %j : index
          %v = memref.load %arg{src}[%at] : memref<?xi{bits}>
          scf.yield %v : i{bits}
        }} else {{"#
        )?;
        if self.operation == ReplaceRows {
            writeln!(
                out,
                "          %fallback = memref.load %arg0[%i] : memref<?xi{bits}>"
            )?;
        } else {
            writeln!(out, "          %fallback = arith.constant 0 : i{bits}")?;
        }
        writeln!(
            out,
            "          scf.yield %fallback : i{bits}\n        }}\n        memref.store %value, %arg{dst}[%i] : memref<?xi{bits}>\n      }}\n    }}"
        )?;
        Ok(())
    }
}
