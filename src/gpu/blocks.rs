//! Independent CUDA blocks with explicitly bounded, disjoint output spans.
//! Keep the CSharpX algorithm and launch ABI. A2/A3 stage contiguous reads
//! and coalesce *only* consecutive stores in a per-core UB buffer.
use super::{Backend, check::Sync, effects, emit};
use crate::hir::{Expr, ExprKind as E, Function, Program, Stmt as S, Type, walk};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
};

const CORES: usize = 32;
const READ_BYTES: usize = 4096;
const WRITE_BYTES: usize = 1024;

pub(super) fn declare(out: &mut String) -> Result<()> {
    for ty in [
        "float",
        "double",
        "long",
        "int",
        "uint",
        "ulong",
        "sbyte",
        "byte",
        "short",
        "ushort",
        "System.Half",
        "CSharpX.BFloat16",
    ] {
        for (word, mode) in [
            ("BlockRead", "read"),
            ("BlockWrite", "write"),
            ("BlockUpdate", "update"),
            ("BlockAtomic", "atomic"),
        ] {
            if mode == "atomic" && !matches!(ty, "float" | "int") {
                continue;
            }
            let suffix = ty.rsplit('.').next().unwrap();
            writeln!(
                out,
                r#"[DllImport("__Internal", EntryPoint = "gpu_block_{mode}_{suffix}")]
    static extern void {word}({ty}* buffer, int elements);"#
            )?;
            if matches!(mode, "read" | "write") {
                writeln!(
                    out,
                    r#"[DllImport("__Internal", EntryPoint = "gpu_block_{mode}_windows_{suffix}")]
    static extern void {word}({ty}* buffer, int elements, int windows);"#
                )?;
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
pub(super) struct Plan {
    max_cores: usize,
    staging_bytes: usize,
    spans: BTreeMap<usize, Span>,
}

#[derive(Serialize)]
struct Span {
    access: Access,
    elements: String,
    bytes: usize,
    windows: usize,
    #[serde(skip)]
    guard: String,
    #[serde(skip)]
    scalar: String,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Access {
    Read,
    Write,
    Update,
    Atomic,
}

impl Span {
    fn reads(&self) -> bool {
        self.access != Access::Write
    }
    fn writes(&self) -> bool {
        self.access != Access::Read
    }
    fn kind(&self) -> &str {
        match self.access {
            Access::Read if self.windows == 2 => "CsxxBlockWindowReader",
            Access::Write if self.windows == 2 => "CsxxBlockWindowWriter",
            Access::Read => "CsxxBlockReader",
            Access::Write => "CsxxBlockWriter",
            Access::Update => "CsxxBlockUpdate",
            Access::Atomic => unreachable!("atomic targets have no block cache"),
        }
    }
}

pub(super) fn root(e: &Expr) -> Option<usize> {
    match &e.kind {
        E::Load(i) => Some(*i),
        E::Binary(op, a, _) if matches!(op.as_str(), "ptr+" | "ptr-") => root(a),
        E::Binary(op, _, b) if op == "revptr+" => root(b),
        _ => None,
    }
}

// Records::bind has already ruled out pointers in records. The host
// launcher and the AIV prologue both see the same flattened leaf names.
fn parameter(e: &Expr, params: usize) -> Option<String> {
    match &e.kind {
        E::Load(i) if *i < params => Some(format!("v{i}")),
        E::Field(base, i) if matches!(base.ty, Type::Struct(_)) => {
            Some(super::records::field_label(&parameter(base, params)?, *i))
        }
        _ => None,
    }
}

// Optional staging ranges may depend on several uniform launch fields.
// Neither branch can inspect a pointer or execute a call. In particular,
// do not allow unchecked arithmetic to leak in through a boolean guard.
fn condition(e: &Expr, params: usize) -> Result<String> {
    Ok(match &e.kind {
        E::Load(_) | E::Field(..) if e.ty == Type::Bool => {
            parameter(e, params).context("expected a boolean parameter or field")?
        }
        E::Unary(op, a) if op == "!" => format!("(!{})", condition(a, params)?),
        E::Binary(op, a, b) if matches!(op.as_str(), "&&" | "||") => {
            format!("({} {op} {})", condition(a, params)?, condition(b, params)?)
        }
        E::Binary(op, a, b)
            if matches!(op.as_str(), "==" | "!=")
                && a.ty == Type::Int
                && matches!(b.kind, E::Const(0)) =>
        {
            let name =
                parameter(a, params).context("expected a direct integer parameter or field")?;
            format!("({name} {op} 0)")
        }
        _ => bail!(
            "block extent condition must combine bool parameters or int parameters compared with zero"
        ),
    })
}

// Extents are launch facts. Accept only a small, total, side-effect-free
// expression language and emit a checked host expression before using the
// same operands in the device prologue.
fn extent(e: &Expr, params: usize, checked: bool) -> Result<String> {
    let sub = |arg: &Expr| extent(arg, params, checked);
    let guard = |value: String| {
        if checked && e.ty == Type::Int {
            format!("csxx_span_count({value})")
        } else {
            value
        }
    };
    Ok(match &e.kind {
        E::Const(n) if e.ty == Type::Int && (0..=i32::MAX.into()).contains(n) => n.to_string(),
        E::Load(_) | E::Field(..) if matches!(e.ty, Type::Int | Type::Bool) => guard(
            parameter(e, params)
                .context("block extent requires a direct parameter or a field of one")?,
        ),
        E::Static(i) if (6..12).contains(i) => {
            ["bx", "by", "bz", "gx", "gy", "gz"][i - 6].to_owned()
        }
        E::Binary(op, a, b) if matches!(op.as_str(), "+" | "*" | "/") && e.ty == Type::Int => {
            let (a, b) = (sub(a)?, sub(b)?);
            if checked {
                let func = match op.as_str() {
                    "+" => "add",
                    "*" => "mul",
                    _ => "div",
                };
                format!("csxx_span_{func}({a}, {b})")
            } else {
                format!("({a} {op} {b})")
            }
        }
        E::Choice(test, yes, Some(no)) => {
            let cond = condition(test, params)?;
            format!("({cond} ? {} : {})", sub(yes)?, sub(no)?)
        }
        _ => bail!(
            "block extent requires non-negative constants, int parameters, gridDim/blockDim, +, *, / or a parameter choice"
        ),
    })
}

type Markers = HashMap<usize, Access>;

fn declaration<'a>(stmt: &'a S, markers: &Markers) -> Option<(Access, usize, &'a [Expr])> {
    let mut s = stmt;
    let mut line = 0;
    while let S::Located(n, inner) = s {
        line = *n;
        s = inner;
    }
    let S::Expr(expr) = s else { return None };
    let E::Call(id, args) = &expr.kind else {
        return None;
    };
    Some((*markers.get(id)?, line, args))
}

fn bind(f: &mut Function, markers: &Markers, atomics: &HashSet<usize>) -> Result<Option<Plan>> {
    let mut total = 0;
    walk::walk(&mut f.body, &mut |e, _| {
        if let E::Call(id, _) = e.kind
            && markers.contains_key(&id)
        {
            total += 1;
        }
    });
    if total == 0 {
        return Ok(None);
    }
    let mut spans = BTreeMap::new();
    let mut body = &mut f.body;
    while let S::Located(_, inner) = body {
        body = inner;
    }
    let S::Block(items) = body else {
        bail!("put block declarations at the start of the kernel body")
    };
    for s in items.iter_mut() {
        let Some((access, line, args)) = declaration(s, markers) else {
            break;
        };
        let (ptr, count, windows) = match args {
            [ptr, count] => (ptr, count, 1),
            [ptr, count, choice] if matches!(access, Access::Read | Access::Write) => {
                let E::Const(windows @ (1 | 2)) = choice.kind else {
                    bail!("line {line}: block windows must be a constant 1 or 2")
                };
                (ptr, count, windows as usize)
            }
            _ => bail!("invalid block declaration"),
        };
        let E::Load(i) = ptr.kind else {
            bail!("line {line}: block declarations require a direct entry parameter")
        };
        ensure!(
            i < f.param_count && !spans.contains_key(&i),
            "line {line}: duplicate or local block buffer"
        );
        let Type::Pointer(t) = &ptr.ty else {
            bail!("expected a pointer")
        };
        let span = Span {
            access,
            windows,
            elements: extent(count, f.param_count, false)
                .with_context(|| format!("line {line}: invalid block extent"))?,
            bytes: match access {
                Access::Read => READ_BYTES,
                Access::Write => WRITE_BYTES,
                Access::Update => READ_BYTES + WRITE_BYTES,
                Access::Atomic => 0,
            },
            guard: extent(count, f.param_count, true)?,
            scalar: emit::ty(t, Backend::AscendA2)?,
        };
        spans.insert(i, span);
        *s = S::Block(Vec::new());
    }
    ensure!(
        total == spans.len(),
        "BlockRead, BlockWrite, BlockUpdate and BlockAtomic must form an unconditional prefix of the entry"
    );
    for (i, t) in f.locals[..f.param_count].iter().enumerate() {
        ensure!(
            !matches!(t, Type::Pointer(_)) || spans.contains_key(&i),
            "missing BlockRead, BlockWrite, BlockUpdate or BlockAtomic for parameter {i}"
        );
    }
    ensure!(
        spans.values().any(Span::writes),
        "expected at least one BlockWrite, BlockUpdate or BlockAtomic output"
    );
    if spans.values().any(|s| s.access == Access::Atomic) {
        ensure!(
            spans
                .values()
                .all(|s| matches!(s.access, Access::Read | Access::Atomic)),
            "BlockAtomic may only be combined with other atomic targets and BlockRead inputs"
        );
    }
    // Each parameter use must root a direct dereference or a direct
    // atomic destination. Count those separately: a normal load of an
    // atomic target is unsafe even when the overall effects include RMW.
    // This rejects aliases through locals, helper calls and mutated base cursors,
    // without constraining stackalloc buffers used by the same algorithm.
    let mut loads = vec![0usize; f.param_count];
    let mut derefs = loads.clone();
    let mut stores = loads.clone();
    let mut updates = loads.clone();
    walk::walk(&mut f.body, &mut |e, _| match &e.kind {
        E::Load(i) if spans.contains_key(i) => loads[*i] += 1,
        E::Call(callee, args) if atomics.contains(callee) => {
            if let Some(i) = args.first().and_then(root)
                && spans.contains_key(&i)
            {
                updates[i] += 1;
            }
        }
        E::Deref(p) => {
            if let Some(i) = root(p)
                && spans.contains_key(&i)
            {
                derefs[i] += 1;
            }
        }
        E::Assign {
            target, op: None, ..
        } => {
            if let E::Deref(p) = &target.kind
                && let Some(i) = root(p)
                && spans.contains_key(&i)
            {
                stores[i] += 1;
            }
        }
        _ => {}
    });
    for (&i, span) in &spans {
        if span.access == Access::Atomic {
            ensure!(
                updates[i] > 0 && loads[i] == updates[i] && derefs[i] == 0,
                "parameter {i}: use BlockAtomic only as a direct atomic destination"
            );
            continue;
        }
        ensure!(
            loads[i] > 0 && loads[i] == derefs[i],
            "parameter {i}: use only direct indexed accesses to a block buffer"
        );
        ensure!(
            span.access == Access::Update || stores[i] == if span.writes() { derefs[i] } else { 0 },
            "parameter {i}: block inputs must be read-only and outputs write-only"
        );
    }
    Ok(Some(Plan {
        max_cores: CORES,
        staging_bytes: spans.values().map(|s| s.bytes).sum(),
        spans,
    }))
}

pub(super) fn collect(
    program: &mut Program,
    entries: &HashSet<String>,
    order: &[usize],
) -> Result<BTreeMap<usize, Plan>> {
    let markers: Markers = program
        .functions
        .iter()
        .enumerate()
        .filter_map(|(id, f)| {
            let s = f.external.as_deref()?.strip_prefix("gpu_block_")?;
            let access = match s.split_once('_')?.0 {
                "read" => Access::Read,
                "write" => Access::Write,
                "update" => Access::Update,
                "atomic" => Access::Atomic,
                _ => return None,
            };
            Some((id, access))
        })
        .collect();
    let atomics = program
        .functions
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            f.external
                .as_deref()?
                .starts_with("gpu_atomic_")
                .then_some(i)
        })
        .collect();
    let mut plans = BTreeMap::new();
    for &id in order {
        let f = &mut program.functions[id];
        let loc = f
            .source
            .as_ref()
            .context("missing device source")?
            .1
            .clone();
        if let Some(plan) =
            bind(f, &markers, &atomics).with_context(|| format!("{loc}: invalid block staging"))?
        {
            ensure!(
                entries.contains(emit::name(f)?),
                "{loc}: block declarations require a public entry"
            );
            plans.insert(id, plan);
        }
    }
    Ok(plans)
}

pub(super) fn validate_effects(
    program: &Program,
    plans: &BTreeMap<usize, Plan>,
    effects: &[effects::Summary],
) -> Result<()> {
    for (&id, plan) in plans {
        for (&i, span) in &plan.spans {
            ensure!(
                if span.access == Access::Atomic {
                    effects[id].exact_atomic(i)
                } else {
                    effects[id].exact_access(i, span.reads(), span.writes())
                },
                "{}: incompatible block effects for parameter {i}",
                emit::name(&program.functions[id])?
            );
        }
    }
    Ok(())
}

impl Plan {
    pub(super) fn atomic(&self) -> bool {
        self.spans.values().any(|s| s.access == Access::Atomic)
    }

    fn staged(&self) -> impl Iterator<Item = (&usize, &Span)> {
        self.spans
            .iter()
            .filter(|(_, s)| s.access != Access::Atomic)
    }

    pub(super) fn check_scratch(&self, sync: Sync) -> Result<()> {
        let bytes = self.staging_bytes
            + if self.atomic() {
                super::atomic::BUFFER_BYTES
            } else {
                0
            }
            + if sync.aiv_math {
                64 + sync.aiv_workspace_bytes
            } else {
                0
            };
        ensure!(
            bytes <= super::tile::BUDGET,
            "block staging and math need {bytes} bytes, exceeding the AIV scratch budget"
        );
        Ok(())
    }

    pub(super) fn access(&self, p: &Expr, write: bool) -> Option<usize> {
        let i = root(p)?;
        self.spans
            .get(&i)
            .filter(|s| s.access != Access::Atomic)
            .filter(|s| if write { s.writes() } else { s.reads() })
            .map(|_| i)
    }

    pub(super) fn host_guard(&self, out: &mut String) -> Result<()> {
        for (&i, s) in &self.spans {
            writeln!(
                out,
                r#"    const int span{i} = {};
    if (span{i} < 0) return 1;
    const uintptr_t ptr{i} = reinterpret_cast<uintptr_t>(v{i}), end{i} = ptr{i} + sizeof(*v{i}) * span{i};
    if (span{i} && (!ptr{i} || ptr{i} % sizeof(*v{i}) || end{i} < ptr{i})) return 1;"#,
                s.guard
            )?;
            for (&j, t) in self.spans.range(..i) {
                if s.writes() || t.writes() {
                    writeln!(
                        out,
                        "    if (span{i} && span{j} && ptr{i} < end{j} && ptr{j} < end{i}) return 1;"
                    )?;
                }
            }
        }
        Ok(())
    }

    fn class(s: &Span) -> String {
        if s.access == Access::Update {
            return format!(
                "CsxxBlockUpdate<{0}, {READ_BYTES} / sizeof({0}), {WRITE_BYTES} / sizeof({0})>",
                s.scalar
            );
        }
        format!(
            "{}<{}, {} / sizeof({})>",
            s.kind(),
            s.scalar,
            s.bytes,
            s.scalar
        )
    }

    pub(super) fn signature(&self, params: &mut Vec<String>) {
        for (&i, s) in self.staged() {
            params.push(format!("{}& io{i}", Self::class(s)));
        }
    }

    pub(super) fn launch(out: &mut String, entry: &str, args: &[String]) -> Result<()> {
        writeln!(
            out,
            "    const int groups = gx * gy * gz;\n    partitioned_{entry}<<<groups > {CORES} ? {CORES} : groups, 0, stream>>>({});",
            args.join(", ")
        )?;
        Ok(())
    }

    pub(super) fn grid(&self, out: &mut String, entry: &str, args: &mut Vec<String>) -> Result<()> {
        if self.staging_bytes == 0 {
            return Self::groups(out, entry, args);
        }
        writeln!(
            out,
            "    AscendC::TBuf<AscendC::TPosition::VECCALC> storage;\n    pipe.InitBuffer(storage, {});",
            self.staging_bytes
        )?;
        let mut offset = 0;
        for (&i, s) in self.staged() {
            let scalar = &s.scalar;
            let data = if offset == 0 {
                format!("storage.Get<{scalar}>()")
            } else {
                format!("storage.Get<{scalar}>()[{offset} / sizeof({scalar})]")
            };
            writeln!(
                out,
                "    {} io{i};\n    io{i}.Init(v{i}, {}, {data});",
                Self::class(s),
                s.elements
            )?;
            args.push(format!("io{i}"));
            offset += s.bytes;
        }
        Self::groups(out, entry, args)?;
        for (&i, s) in self.staged() {
            if s.writes() {
                writeln!(out, "    io{i}.Flush();")?;
            }
        }
        Ok(())
    }

    // Both staged buffers and hardware atomic transfers can assign
    // different logical blocks to different AIVs without GM cache writes.
    pub(super) fn groups(out: &mut String, entry: &str, args: &[String]) -> Result<()> {
        writeln!(
            out,
            r#"    const int core = AscendC::GetBlockIdx(), cores = AscendC::GetBlockNum();
    const int groups = gx * gy * gz;
    const int first = int(int64_t(groups) * core / cores);
    const int limit = int(int64_t(groups) * (core + 1) / cores);
    for (int group = first; group < limit; ++group) {{
        lane.blockIdx = {{group % gx, (group / gx) % gy, group / gx / gy}};
        for (lane.threadIdx.z = 0; lane.threadIdx.z < bz; ++lane.threadIdx.z)
        for (lane.threadIdx.y = 0; lane.threadIdx.y < by; ++lane.threadIdx.y)
        for (lane.threadIdx.x = 0; lane.threadIdx.x < bx; ++lane.threadIdx.x)
            gpu_{entry}({});
    }}"#,
            args.join(", ")
        )?;
        Ok(())
    }
}
