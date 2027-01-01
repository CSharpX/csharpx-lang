//! Standard-dialect, executable reference IR for external MLIR tooling.
//! The signed extent is checked before conversion to an index.
use super::{Module, Op, Plan};
use crate::hir::Type;
use anyhow::Result;
use std::fmt::Write;

pub(in crate::gpu) fn mlir(module: &Module) -> Result<String> {
    let mut out = String::from("module {\n");
    for (&id, plan) in &module.tiles {
        let function = &module.program.functions[id];
        let params = function.locals[..function.param_count]
            .iter()
            .enumerate()
            .map(|(i, ty)| {
                let ty = match ty {
                    Type::Bool => "i1",
                    Type::Float => "f32",
                    Type::Int | Type::UInt => "i32",
                    Type::ULong => "i64",
                    Type::Pointer(inner) if **inner == Type::Half => "memref<?xf16>",
                    Type::Pointer(inner) if **inner == Type::BFloat16 => "memref<?xbf16>",
                    Type::Pointer(inner) if matches!(**inner, Type::Long | Type::ULong) => {
                        "memref<?xi64>"
                    }
                    Type::Pointer(inner) if matches!(**inner, Type::Int | Type::UInt) => {
                        "memref<?xi32>"
                    }
                    Type::Pointer(inner) if **inner == Type::UShort => "memref<?xi16>",
                    Type::Pointer(inner) if matches!(**inner, Type::SByte | Type::Byte) => {
                        "memref<?xi8>"
                    }
                    Type::Pointer(_) => "memref<?xf32>",
                    _ => unreachable!("checked tile argument"),
                };
                format!("%arg{i}: {ty}")
            })
            .collect::<Vec<_>>();
        writeln!(
            out,
            "  func.func @{}({}) {{",
            super::name(function)?,
            params.join(", ")
        )?;
        match plan {
            Plan::Map(map) => body(&mut out, map)?,
            Plan::Rows(row) => row.mlir(&mut out),
            Plan::Movement(plan) => plan.mlir(&mut out)?,
            Plan::Cast(plan) => plan.mlir(&mut out)?,
            Plan::Distance(plan) => plan.mlir(&mut out)?,
            Plan::Quantized(plan) => plan.mlir(&mut out)?,
            Plan::Channel(plan) => plan.mlir(&mut out)?,
            Plan::Norm(norm) => norm.mlir(&mut out)?,
            Plan::Rotary(plan) => plan.mlir(&mut out),
            Plan::Projection(_) => out.push_str(include_str!("projection.mlir")),
            Plan::Matrix(matrix) => matrix.mlir(&mut out)?,
            Plan::Attention(plan) => plan.mlir(&mut out)?,
        }
        writeln!(out, "    return\n  }}")?;
    }
    out.push_str("}\n");
    Ok(out)
}

fn body(out: &mut String, p: &super::MapPlan) -> Result<()> {
    use Op::*;
    let n = p.extent_arg;
    writeln!(out, "    %zero = arith.constant 0 : i32")?;
    writeln!(out, "    %ok = arith.cmpi sge, %arg{n}, %zero : i32")?;
    writeln!(out, "    cf.assert %ok, \"negative tile count\"")?;
    writeln!(out, "    %n = arith.index_castui %arg{n} : i32 to index")?;
    writeln!(
        out,
        "    %lo = arith.constant 0 : index\n    %step = arith.constant 1 : index"
    )?;
    writeln!(
        out,
        "    %unit = arith.constant 4 : index\n    %bytes = arith.muli %n, %unit : index\n    %empty = arith.cmpi eq, %n, %lo : index"
    )?;
    if let Some(w) = p.row_width_arg {
        let cap = p.extent_cap(false);
        writeln!(
            out,
            r#"    %positive = arith.cmpi sgt, %arg{w}, %zero : i32
    %width_ok = arith.ori %empty, %positive : i1
    cf.assert %width_ok, "invalid grouped tile width"
    %raw_width = arith.index_castui %arg{w} : i32 to index
    %row_width = arith.select %empty, %step, %raw_width : index
    %tail = arith.remui %n, %row_width : index
    %whole = arith.cmpi eq, %tail, %lo : index
    cf.assert %whole, "incomplete grouped tile row"
    %limit = arith.constant {cap} : index
    %size_ok = arith.cmpi ule, %n, %limit : index
    cf.assert %size_ok, "grouped tile extent overflow""#
        )?;
        if p.layouts().any(|(_, l)| l.broadcast) {
            let row_cap = p.extent_cap(true);
            // A no-op has zero physical row length, even though the safe
            // denominator for the row alignment check above is one.
            writeln!(
                out,
                r#"    %row_size = arith.select %empty, %lo, %raw_width : index
    %row_limit = arith.constant {row_cap} : index
    %row_ok = arith.cmpi ule, %row_size, %row_limit : index
    cf.assert %row_ok, "broadcast row extent overflow""#
            )?;
        }
    }
    for i in p.buffers().keys() {
        let layout = p.layout(*i);
        let groups = layout.groups;
        let (len, bytes) = if groups == 1 && !layout.broadcast {
            ("%n".to_owned(), "%bytes".to_owned())
        } else {
            let extent = if layout.broadcast { "%row_size" } else { "%n" };
            writeln!(
                out,
                "    %groups{i} = arith.constant {groups} : index\n    %size{i} = arith.muli {extent}, %groups{i} : index\n    %bytes{i} = arith.muli %size{i}, %unit : index"
            )?;
            (format!("%size{i}"), format!("%bytes{i}"))
        };
        writeln!(out, "    %len{i} = memref.dim %arg{i}, %lo : memref<?xf32>")?;
        writeln!(out, "    %fits{i} = arith.cmpi ule, {len}, %len{i} : index")?;
        writeln!(
            out,
            "    cf.assert %fits{i}, \"tile extent exceeds argument {i}\""
        )?;
        writeln!(
            out,
            r#"    %p{i} = memref.extract_aligned_pointer_as_index %arg{i} : memref<?xf32> -> index
    %end{i} = arith.addi %p{i}, {bytes} : index
    %nonnull{i} = arith.cmpi ne, %p{i}, %lo : index
    %rem{i} = arith.remui %p{i}, %unit : index
    %aligned{i} = arith.cmpi eq, %rem{i}, %lo : index
    %nowrap{i} = arith.cmpi uge, %end{i}, %p{i} : index
    %valid{i} = arith.andi %aligned{i}, %nowrap{i} : i1
    %present{i} = arith.andi %valid{i}, %nonnull{i} : i1
    %safe{i} = arith.ori %empty, %present{i} : i1
    cf.assert %safe{i}, "invalid tile address""#
        )?;
    }
    for (i, j, both_outputs) in p.aliases() {
        let pair = format!("{i}_{j}");
        writeln!(
            out,
            r#"    %lt{pair} = arith.cmpi ule, %end{i}, %p{j} : index
    %gt{pair} = arith.cmpi ule, %end{j}, %p{i} : index
    %apart{pair} = arith.ori %lt{pair}, %gt{pair} : i1"#
        )?;
        if both_outputs {
            writeln!(
                out,
                "    cf.assert %apart{pair}, \"overlapping tile destinations\""
            )?;
        } else {
            writeln!(
                out,
                r#"    %same{pair} = arith.cmpi eq, %p{i}, %p{j} : index
    %ok{pair} = arith.ori %apart{pair}, %same{pair} : i1
    cf.assert %ok{pair}, "partially overlapping tile buffers""#
            )?;
        }
    }
    writeln!(
        out,
        "    %width = arith.constant {} : index",
        p.elements_per_tile
    )?;
    writeln!(out, "    scf.for %base = %lo to %n step %width {{")?;
    writeln!(out, "      %next = arith.addi %base, %width : index")?;
    writeln!(out, "      %end = arith.minui %next, %n : index")?;
    writeln!(out, "      scf.for %i = %base to %end step %step {{")?;
    let address = |g: Option<super::Group>| {
        g.map_or_else(|| "%i".into(), |g| format!("%gi{}_{}", g.groups, g.index))
    };
    if p.row_width_arg.is_some() {
        writeln!(out, "        %row = arith.divui %i, %row_width : index")?;
        let mut done = std::collections::HashSet::new();
        let mut rows = std::collections::HashSet::new();
        for node in &p.nodes {
            if let LoadRow(_, g) = node.op {
                if rows.is_empty() {
                    writeln!(out, "        %col = arith.remui %i, %row_width : index")?;
                }
                if rows.insert(g.index) && g.index != 0 {
                    let k = g.index;
                    writeln!(
                        out,
                        "        %gate{k} = arith.constant {k} : index
        %shift{k} = arith.muli %gate{k}, %row_width : index
        %col{k} = arith.addi %col, %shift{k} : index"
                    )?;
                }
            }
        }
        let loads = p.nodes.iter().filter_map(|node| {
            if let LoadGroup(_, g) = node.op {
                Some(g)
            } else {
                None
            }
        });
        for g in loads.chain(p.stores().filter_map(|s| s.group)) {
            if !done.insert(g) {
                continue;
            }
            let key = address(Some(g));
            writeln!(
                out,
                "        {key}_pitch = arith.constant {} : index
        {key}_gate = arith.constant {} : index
        {key}_r = arith.muli %row, {key}_pitch : index
        {key}_extra = arith.addi {key}_r, {key}_gate : index
        {key}_offset = arith.muli {key}_extra, %row_width : index
        {key} = arith.addi %i, {key}_offset : index",
                g.groups - 1,
                g.index
            )?;
        }
    }
    let value = |id: usize| {
        if let Splat(arg) = p.nodes[id].op {
            format!("%arg{arg}")
        } else {
            format!("%v{id}")
        }
    };
    for (id, node) in p.nodes.iter().enumerate() {
        let unary = |op: &str, x| format!("{op} {} : f32", value(x));
        let binary = |op: &str, x, y| format!("arith.{op} {}, {} : f32", value(x), value(y));
        let rhs = match node.op {
            Load(i) => format!("memref.load %arg{i}[%i] : memref<?xf32>"),
            LoadRow(i, g) => {
                let col = if g.index == 0 {
                    "%col".into()
                } else {
                    format!("%col{}", g.index)
                };
                format!("memref.load %arg{i}[{col}] : memref<?xf32>")
            }
            LoadGroup(i, g) => format!("memref.load %arg{i}[{}] : memref<?xf32>", address(Some(g))),
            Splat(_) => continue,
            Constant(bits) => format!("arith.constant 0x{bits:08X} : f32"),
            Neg(x) => unary("arith.negf", x),
            Relu(x) => {
                writeln!(out, "        %zero{id} = arith.constant 0.0 : f32")?;
                writeln!(
                    out,
                    "        %neg{id} = arith.cmpf olt, {}, %zero{id} : f32",
                    value(x)
                )?;
                format!("arith.select %neg{id}, %zero{id}, {} : f32", value(x))
            }
            Abs(x) => unary("math.absf", x),
            Sqrt(x) => unary("math.sqrt", x),
            Exp(x) => unary("math.exp", x),
            Log(x) => unary("math.log", x),
            Expm1(x) => unary("math.expm1", x),
            Log1p(x) => unary("math.log1p", x),
            Erf(x) => unary("math.erf", x),
            Erfc(x) => unary("math.erfc", x),
            Tanh(x) => unary("math.tanh", x),
            Sin(x) => unary("math.sin", x),
            Cos(x) => unary("math.cos", x),
            Real(super::real::Unary::Rsqrt, x) => {
                // math-to-libm would emit rsqrtf, absent from standard C libm.
                writeln!(out, "        %one{id} = arith.constant 1.0 : f32")?;
                writeln!(out, "        %sqrt{id} = math.sqrt {} : f32", value(x))?;
                format!("arith.divf %one{id}, %sqrt{id} : f32")
            }
            Real(f, x) => unary(&format!("math.{}", f.name()), x),
            Atan2(y, x) => format!("math.atan2 {}, {} : f32", value(y), value(x)),
            Add(x, y) => binary("addf", x, y),
            Sub(x, y) => binary("subf", x, y),
            Mul(x, y) => binary("mulf", x, y),
            Div(x, y) => binary("divf", x, y),
            Uniform(arg, x, y) => {
                format!("arith.select %arg{arg}, {}, {} : f32", value(x), value(y))
            }
            Select(relation, a, b, x, y) => {
                use super::Relation::*;
                let predicate = match relation {
                    Lt => "olt",
                    Le => "ole",
                    Gt => "ogt",
                    Ge => "oge",
                    Eq => "oeq",
                    Ne => "une",
                };
                writeln!(
                    out,
                    "        %cmp{id} = arith.cmpf {predicate}, {}, {} : f32",
                    value(a),
                    value(b)
                )?;
                format!("arith.select %cmp{id}, {}, {} : f32", value(x), value(y))
            }
        };
        writeln!(out, "        %v{id} = {rhs}")?;
    }
    for store in p.stores() {
        writeln!(
            out,
            "        memref.store {}, %arg{}[{}] : memref<?xf32>",
            value(store.result),
            store.output_arg,
            address(store.group)
        )?;
    }
    writeln!(out, "      }}\n    }}")?;
    Ok(())
}
