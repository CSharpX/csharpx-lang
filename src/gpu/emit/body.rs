//! Lower the freestanding scalar and pointer subset. Reject other HIR before
//! invoking a toolchain, including in check mode and in unused helpers.
use super::super::soft64;
use super::super::spaces::{Signature, Space};
use super::{Backend, Module, ty};
use crate::hir::{Builtin as B, Expr, ExprKind as E, Stmt as S, Type};
use anyhow::{Context, Result, bail, ensure};
use std::fmt::Write;
mod wave;

#[derive(Default)]
pub(super) struct Features {
    pub(super) reduced: bool,
    pub(super) integer: bool,
}

struct Body<'a> {
    module: &'a Module,
    function: usize,
    backend: Backend,
    entry: bool,
    line: usize,
    code: String,
    declarations: String,
    shared_bytes: i64,
    temps: usize,
    effects: usize,
    features: Features,
    signature: Option<&'a Signature>,
    blocks: Option<&'a super::BlockPlan>,
    wave: Option<wave::Slots>,
}

pub(super) fn emit(
    out: &mut String,
    module: &Module,
    id: usize,
    backend: Backend,
    entry: bool,
    frames: &mut [super::Frame],
) -> Result<Features> {
    let f = &module.program.functions[id];
    let (_, loc) = f.source.as_ref().context("missing GPU source location")?;
    let fresh = || Body {
        module,
        function: id,
        backend,
        entry,
        line: loc.line,
        code: String::new(),
        declarations: String::new(),
        shared_bytes: 0,
        temps: 0,
        effects: 0,
        features: Features::default(),
        wave: None,
        signature: module.spaces.get(id),
        blocks: if backend == Backend::AscendA2 {
            module.blocks.get(&id)
        } else {
            None
        },
    };
    let mut body = fresh();
    if entry && matches!(backend, Backend::Cpu | Backend::Ascend) && module.sync[id].logical_lane {
        writeln!(
            out,
            "    const CsxxLane csxx_lane = csxx_packed_lane(int(threadIdx.x), {});",
            super::AXES
        )?;
    }
    if entry && backend == Backend::Ascend && module.sync[id].vote {
        writeln!(out, "    __ubuf__ int32_t csxx_votes[1];")?;
        body.shared_bytes = 4;
    }
    if backend == Backend::AscendA2 && module.sync[id].grouped() {
        let usage = wave::emit(&mut body, fresh(), &f.body, frames).with_context(|| {
            format!("{}:{}: AIV wave generation", loc.file.display(), body.line)
        })?;
        frames[id] = super::Frame::new(module.sync[id], usage, body.shared_bytes as usize)
            .with_context(|| format!("{loc}: AIV collective frame"))?;
        out.push_str(&body.declarations);
        out.push_str(&body.code);
        return Ok(body.features);
    }
    for (i, t) in f.locals.iter().enumerate().skip(f.param_count) {
        let declaration = match body.signature {
            Some(sig) if matches!(t, Type::Pointer(_)) => body.address_type(t, sig.slots[i])?,
            _ => ty(t, backend).with_context(|| format!("{loc}"))?,
        };
        writeln!(out, "    {declaration} v{i};")?;
    }
    body.stmt(&f.body, 1)
        .with_context(|| format!("{}:{}: GPU code generation", loc.file.display(), body.line))?;
    out.push_str(&body.declarations);
    out.push_str(&body.code);
    Ok(body.features)
}

impl Body<'_> {
    fn stmt(&mut self, s: &S, depth: usize) -> Result<()> {
        let pad = "    ".repeat(depth);
        match s {
            S::Located(line, inner) => {
                self.line = *line;
                self.stmt(inner, depth)?;
            }
            S::Block(items) => {
                for item in items {
                    self.stmt(item, depth)?;
                }
            }
            S::Expr(e) => {
                let text = self.discard(e)?;
                writeln!(self.code, "{pad}{text};")?;
            }
            S::If(test, yes, no) => {
                let test = self.condition(test)?;
                writeln!(self.code, "{pad}if {test} {{")?;
                self.stmt(yes, depth + 1)?;
                if let Some(no) = no {
                    writeln!(self.code, "{pad}}} else {{")?;
                    self.stmt(no, depth + 1)?;
                }
                writeln!(self.code, "{pad}}}")?;
            }
            S::While(test, body) | S::Do(test, body) => {
                let test = self.condition(test)?;
                if matches!(s, S::Do(..)) {
                    writeln!(self.code, "{pad}do {{")?;
                    self.stmt(body, depth + 1)?;
                    writeln!(self.code, "{pad}}} while {test};")?;
                } else {
                    writeln!(self.code, "{pad}while {test} {{")?;
                    self.stmt(body, depth + 1)?;
                    writeln!(self.code, "{pad}}}")?;
                }
            }
            S::For(init, test, update, body) => {
                if let Some(init) = init {
                    self.stmt(init, depth)?;
                }
                let test = test
                    .as_ref()
                    .map(|e| self.expr(e))
                    .transpose()?
                    .unwrap_or_default();
                let update = update
                    .as_ref()
                    .map(|e| self.discard(e))
                    .transpose()?
                    .unwrap_or_default();
                writeln!(self.code, "{pad}for (; {test}; {update}) {{")?;
                self.stmt(body, depth + 1)?;
                writeln!(self.code, "{pad}}}")?;
            }
            S::Return(None) => writeln!(self.code, "{pad}return;")?,
            S::Return(Some(value)) => {
                let text = if let Some(sig) = self.signature
                    && matches!(value.kind, E::Null)
                {
                    format!(
                        "static_cast<{}>(nullptr)",
                        self.address_type(&value.ty, sig.output)?
                    )
                } else {
                    self.expr(value)?
                };
                writeln!(self.code, "{pad}return {text};")?;
            }
            S::Break => writeln!(self.code, "{pad}break;")?,
            S::Continue => writeln!(self.code, "{pad}continue;")?,
            _ => bail!("unsupported device control flow"),
        }
        Ok(())
    }

    fn condition(&mut self, test: &Expr) -> Result<String> {
        let value = self.expr(test)?;
        if matches!(test.kind, E::Binary(..) | E::Choice(..) | E::Unary(..)) {
            Ok(value)
        } else {
            Ok(format!("({value})"))
        }
    }

    // Do not materialize unused postfix results in statements and loop steps.
    fn discard(&mut self, e: &Expr) -> Result<String> {
        match &e.kind {
            E::Assign {
                target, op, value, ..
            } => self.assign(target, op.as_deref(), value, false),
            E::Sequence(a, b) => Ok(format!("({}, {})", self.discard(a)?, self.discard(b)?)),
            _ => self.expr(e),
        }
    }

    fn address_type(&self, t: &Type, space: Space) -> Result<String> {
        let Type::Pointer(inner) = t else {
            return ty(t, self.backend);
        };
        match space {
            Space::Global | Space::Null => ty(t, self.backend),
            Space::Private if self.wave.is_some() => {
                Ok(format!("__ubuf__ {}*", ty(inner, self.backend)?))
            }
            Space::Private => Ok(format!("{}*", ty(inner, self.backend)?)),
            Space::Slot(i) if self.wave.is_some() && !self.entry => Ok(format!("P{i}")),
            Space::Slot(i) => Ok(format!("decltype(v{i})")),
        }
    }

    // Recover the address space from the typed summary, without rendering
    // an index, a call or a post-increment a second time in decltype.
    fn pointer_type(&self, e: &Expr) -> Result<String> {
        if let Some(sig) = self.signature
            && matches!(e.ty, Type::Pointer(_))
        {
            self.address_type(&e.ty, sig.expression(e, &self.module.spaces)?)
        } else {
            ty(&e.ty, self.backend)
        }
    }

    fn temp(&mut self, expr: &Expr) -> Result<String> {
        let tmp = format!("t{}", self.temps);
        self.temps += 1;
        let t = self.pointer_type(expr)?;
        writeln!(self.declarations, "    {t} {tmp};")?;
        Ok(tmp)
    }

    fn broadcast(&self, i: usize) -> bool {
        self.entry && self.module.effects[self.function].lane_params.get(i) == Some(&false)
    }

    fn local(&mut self, i: usize, address: bool) -> String {
        if !self.broadcast(i)
            && let Some(w) = &mut self.wave
        {
            w.local(i, address)
        } else {
            format!("v{i}")
        }
    }

    fn lane_place(&mut self, e: &Expr) -> Option<String> {
        if self
            .wave
            .as_ref()?
            .values
            .contains_key(&std::ptr::from_ref(e))
        {
            return None;
        }
        match &e.kind {
            E::Load(i) if !self.broadcast(*i) => Some(self.local(*i, false)),
            E::Field(base, i) => Some(format!("{}.f{i}", self.lane_place(base)?)),
            _ => None,
        }
    }

    fn expr(&mut self, e: &Expr) -> Result<String> {
        if let Some(slots) = &self.wave
            && let Some(value) = slots.values.get(&std::ptr::from_ref(e))
        {
            return Ok(value.clone());
        }
        if let Some(place) = self.lane_place(e) {
            return Ok(wave::read(&e.ty, place));
        }
        let t = ty(&e.ty, self.backend)?;
        Ok(match &e.kind {
            E::Const(n) => match e.ty {
                Type::Double if self.backend.soft64() => {
                    format!("0x{:016x}ull", (*n as f64).to_bits())
                }
                Type::Bool => (*n != 0).to_string(),
                Type::UInt => format!("{}u", *n as u32),
                Type::ULong => format!("{}ull", *n as u64),
                Type::Long if *n == i64::MIN => "(-9223372036854775807ll - 1)".into(),
                Type::Long => format!("{n}ll"),
                Type::Int if *n == i64::from(i32::MIN) => "(-2147483647 - 1)".into(),
                Type::Int => n.to_string(),
                _ => format!("static_cast<{t}>({n})"),
            },
            E::Float(x) if e.ty == Type::Double && self.backend.soft64() => {
                format!("0x{:016x}ull", x.to_bits())
            }
            E::Float(x) if e.ty == Type::Double && x.is_finite() => format!("{x:?}"),
            E::Float(x) if e.ty == Type::Float && (*x as f32).is_finite() => {
                format!("{:?}f", *x as f32)
            }
            E::Load(i) => self.local(*i, false),
            E::Address(i) => {
                ensure!(
                    matches!(&e.ty, Type::Pointer(t) if !matches!(**t, Type::Pointer(_))),
                    "device address-of requires a non-pointer local"
                );
                format!("(&{})", self.local(*i, true))
            }
            E::Null if matches!(e.ty, Type::Pointer(_)) => "nullptr".into(),
            E::Builtin(B::PtrCast, args)
                if e.ty == Type::ULong && matches!(args[0].ty, Type::Pointer(_)) =>
            {
                format!("reinterpret_cast<uint64_t>({})", self.expr(&args[0])?)
            }
            E::Builtin(B::DefaultValue, args) if args.is_empty() => {
                if matches!(e.ty, Type::Pointer(_)) {
                    format!("static_cast<{t}>(nullptr)")
                } else {
                    format!("{t}{{}}")
                }
            }
            E::Builtin(B::SizeOf, args) if args.len() == 1 => {
                format!(
                    "static_cast<int32_t>(sizeof({}))",
                    ty(&args[0].ty, self.backend)?
                )
            }
            E::Builtin(B::PointerSize, _) => "static_cast<int32_t>(sizeof(void*))".into(),
            E::Field(base, field) => format!("({}).f{field}", self.expr(base)?),
            E::Struct(receiver, fields) => {
                // Keep initializer evaluation in source order, regardless of
                // field order, and snapshot the receiver before any writes.
                let seed = if let Some(value) = receiver {
                    self.expr(value)?
                } else {
                    format!("{t}{{}}")
                };
                if fields.is_empty() {
                    return Ok(seed);
                }
                let tmp = self.temp(e)?;
                let mut writes = vec![format!("{tmp} = {seed}")];
                for (i, value) in fields {
                    writes.push(format!("{tmp}.f{i} = {}", self.expr(value)?));
                }
                writes.push(tmp);
                format!("({})", writes.join(", "))
            }
            E::Builtin(B::StackBytes(count), args) if args.is_empty() => {
                ensure!(
                    self.wave.is_none(),
                    "move stackalloc to a scalar helper outside the AIV collective"
                );
                let Type::Pointer(inner) = &e.ty else {
                    bail!("device stackalloc requires an explicit unmanaged pointer");
                };
                let element = ty(inner, self.backend)?;
                if *count == 0 {
                    return Ok(format!("static_cast<{element}*>(nullptr)"));
                }
                let array = format!("private_{}", self.temps);
                self.temps += 1;
                writeln!(self.declarations, "    {element} {array}[{count}] = {{}};")?;
                array
            }
            E::Static(i) if *i < 12 => {
                let prefix = if self.backend == Backend::AscendA2 {
                    "lane."
                } else {
                    ""
                };
                let object = if matches!(self.backend, Backend::Cpu | Backend::Ascend)
                    && self.module.sync[self.function].logical_lane
                {
                    [
                        "csxx_lane.tid",
                        "csxx_lane.bid",
                        "csxx_lane.block",
                        "csxx_lane.grid",
                    ][i / 3]
                } else {
                    ["threadIdx", "blockIdx", "blockDim", "gridDim"][i / 3]
                };
                let axis = ["x", "y", "z"][i % 3];
                format!("static_cast<int32_t>({prefix}{object}.{axis})")
            }
            E::Static(i) => format!("csxx_data{}", i - 12),
            E::Deref(p) => {
                if let Some(i) = self.blocks.and_then(|plan| plan.access(p, false)) {
                    format!("io{i}.Read({})", self.expr(p)?)
                } else {
                    format!("(*{})", self.expr(p)?)
                }
            }
            E::Widen(x)
                if self.backend.soft64() && (e.ty == Type::Double || x.ty == Type::Double) =>
            {
                let value = self.expr(x)?;
                soft64::cast(
                    self.backend,
                    &x.ty,
                    &e.ty,
                    &value,
                    &mut self.features.reduced,
                )?
            }
            E::Widen(x) => format!("static_cast<{t}>({})", self.expr(x)?),
            E::Builtin(B::NumericCast, args) if args.len() == 1 => {
                let value = self.expr(&args[0])?;
                if self.backend.soft64() && (e.ty == Type::Double || args[0].ty == Type::Double) {
                    return soft64::cast(
                        self.backend,
                        &args[0].ty,
                        &e.ty,
                        &value,
                        &mut self.features.reduced,
                    );
                }
                if args[0].ty.floating() && e.ty.integral() {
                    self.features.reduced = true;
                    let kind = match e.ty {
                        Type::Long => "i64",
                        Type::ULong => "u64",
                        Type::UInt => "u32",
                        _ => "i32",
                    };
                    return Ok(format!("static_cast<{t}>(csxx_{kind}({value}))"));
                }
                let conversion = match (&args[0].ty, &e.ty) {
                    (Type::Double, Type::Half) => "f64_f16",
                    (Type::Float, Type::Half) => "f32_f16",
                    (Type::Half, Type::Float) => "f16_f32",
                    (Type::Float, Type::BFloat16) => "f32_bf16",
                    (Type::BFloat16, Type::Float) => "bf16_f32",
                    _ => return Ok(format!("static_cast<{t}>({value})")),
                };
                self.features.reduced = true;
                format!("csxx_{conversion}({value})")
            }
            E::Unary(op, x) if matches!(op.as_str(), "-" | "!" | "~") => {
                let arg = self.expr(x)?;
                if op == "-" && self.backend.soft64() && e.ty == Type::Double {
                    soft64::negate(&arg)
                } else if op == "-" && matches!(e.ty, Type::Int | Type::Long) {
                    format!("static_cast<{t}>(-static_cast<u{t}>({arg}))")
                } else {
                    format!("({op}({arg}))")
                }
            }
            E::Binary(op, a, b) => {
                let before = self.effects;
                let left = self.expr(a)?;
                let right = self.expr(b)?;
                // CSharpX evaluates the left operand first. In C++ only the
                // short-circuit operators already guarantee this ordering.
                if self.effects != before && !matches!(op.as_str(), "&&" | "||") {
                    let tmp = self.temp(a)?;
                    format!(
                        "({tmp} = {left}, {})",
                        binary(op, &tmp, &right, &a.ty, &e.ty, self.backend)?
                    )
                } else {
                    binary(op, &left, &right, &a.ty, &e.ty, self.backend)?
                }
            }
            E::Sequence(a, b) => format!("({}, {})", self.expr(a)?, self.expr(b)?),
            E::Choice(test, yes, Some(no)) => format!(
                "({} ? {} : {})",
                self.expr(test)?,
                self.expr(yes)?,
                self.expr(no)?
            ),
            E::Assign {
                target,
                op,
                value,
                postfix,
            } => self.assign(target, op.as_deref(), value, *postfix)?,
            E::Call(id, args) => self.call(*id, args)?,
            E::Builtin(op, _) => bail!("device kernels do not support {op:?}"),
            _ => bail!("unsupported device expression of type '{}'", e.ty),
        })
    }

    fn assign(
        &mut self,
        target: &Expr,
        op: Option<&str>,
        value: &Expr,
        postfix: bool,
    ) -> Result<String> {
        if let Some(slots) = &mut self.wave
            && let E::Load(i) = target.kind
        {
            slots.assign(i);
        }
        let before = self.effects;
        // A mutable block span has a value-returning Read method. Preserve
        // the original pointer as the lvalue for compound and postfix stores.
        let staged = match &target.kind {
            E::Deref(p) => self.blocks.and_then(|plan| plan.access(p, true)),
            _ => None,
        };
        let mut lhs = match (&target.kind, staged) {
            (E::Deref(p), Some(_)) => format!("(*{})", self.expr(p)?),
            _ => match self.lane_place(target) {
                Some(place) => place,
                None => self.expr(target)?,
            },
        };
        let rhs = self.expr(value)?;
        let mut sequence = vec![];
        // Capture the address once, before evaluating a potentially mutating RHS.
        if let E::Deref(pointer) = &target.kind
            && (op.is_some() || self.effects != before)
        {
            let tmp = self.temp(pointer)?;
            sequence.push(format!("{tmp} = &{lhs}"));
            lhs = format!("(*{tmp})");
        }
        let mut old = None;
        let rhs = if let Some(op) = op {
            let mut previous = if let Some(i) = staged {
                format!("io{i}.Read(&{lhs})")
            } else {
                lhs.clone()
            };
            if let Some(slot) = self
                .wave
                .as_ref()
                .and_then(|w| w.old.get(&std::ptr::from_ref(target)))
            {
                previous.clone_from(slot);
                if postfix {
                    old = Some(slot.clone());
                }
            } else if postfix || self.effects != before {
                let tmp = self.temp(target)?;
                sequence.push(format!("{tmp} = {previous}"));
                previous = tmp.clone();
                if postfix {
                    old = Some(tmp);
                }
            }
            if target.ty.reduced_float() {
                self.features.reduced = true;
                let kind = if target.ty == Type::Half {
                    "f16"
                } else {
                    "bf16"
                };
                let left = format!("csxx_{kind}_f32({previous})");
                let result = binary(op, &left, &rhs, &Type::Float, &Type::Float, self.backend)?;
                format!("csxx_f32_{kind}({result})")
            } else {
                binary(op, &previous, &rhs, &target.ty, &target.ty, self.backend)?
            }
        } else {
            rhs
        };
        self.effects += 1;
        if let Some(i) = staged {
            sequence.push(format!("io{i}.Write(&{lhs}, {rhs})"));
        } else if self.wave.is_some() && matches!(target.ty, Type::Struct(_)) {
            sequence.push(wave::write(&target.ty, &lhs, &rhs));
        } else {
            sequence.push(format!("{lhs} = {rhs}"));
        }
        sequence.extend(old);
        Ok(format!("({})", sequence.join(", ")))
    }

    // One helper can serve an exclusive caller and a hardware DMA caller.
    fn atomic_mode(&self) -> &'static str {
        if !self.module.sync[self.function].atomic_dma {
            "false"
        } else if self.entry {
            "true"
        } else {
            "csxx_dma"
        }
    }

    fn call(&mut self, id: usize, args: &[Expr]) -> Result<String> {
        let f = &self.module.program.functions[id];
        let symbol = f.external.as_deref();
        let serial = self.backend == Backend::AscendA2;
        let ascend = self.backend == Backend::Ascend;
        let before = self.effects;
        let mut values = args
            .iter()
            .map(|arg| {
                if self.signature.is_some() && matches!(arg.kind, E::Null) {
                    Ok(format!(
                        "static_cast<{}>(nullptr)",
                        ty(&arg.ty, self.backend)?
                    ))
                } else {
                    self.expr(arg)
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let mut sequence = vec![];
        if values.len() > 1 && self.effects != before {
            for (v, arg) in values.iter_mut().zip(args) {
                let tmp = self.temp(arg)?;
                sequence.push(format!("{tmp} = {v}"));
                *v = tmp;
            }
        }
        let callee = match symbol {
            None => {
                self.effects += 1;
                self.module.globals.args(&mut values, id, self.backend);
                if matches!(self.backend, Backend::Cpu | Backend::Ascend)
                    && self.module.sync[id].logical_lane
                {
                    values.push(if self.module.sync[self.function].logical_lane {
                        "csxx_lane".into()
                    } else {
                        "csxx_native_lane()".into()
                    });
                }
                if serial {
                    values.push("lane".into());
                } else if ascend && self.module.sync[id].vote {
                    values.push("csxx_votes".into());
                }
                if serial && self.module.sync[id].atomic_dma {
                    format!("gpu_{}<{}>", self.module.symbols[id], self.atomic_mode())
                } else {
                    format!("gpu_{}", self.module.symbols[id])
                }
            }
            Some("gpu_tile_relu") => {
                // A scalar helper can also be called from an ordinary entry.
                // Keep its argument single-evaluation and preserve -0 and NaN.
                let tmp = self.temp(&args[0])?;
                return Ok(format!(
                    "(({tmp} = {}), {tmp} < 0.0f ? 0.0f : {tmp})",
                    values[0]
                ));
            }
            Some(s) if s.starts_with("gpu_int_") => {
                self.features.integer = true;
                super::super::integer::lower(s, self.backend)?
            }
            Some(s) if s.starts_with("gpu_reduced_") => {
                self.features.reduced = true;
                let (code, _) = s[12..]
                    .split_once("__")
                    .context("invalid precision intrinsic")?;
                format!("csxx_{code}")
            }
            Some("gpu_graph_set_conditional") => {
                self.effects += 1;
                if self.backend == Backend::Nvidia {
                    "cudaGraphSetConditional".into()
                } else {
                    "csxx_set_condition".into()
                }
            }
            Some(s) if s.starts_with("gpu_image_") => {
                self.effects += 1;
                let op = &s["gpu_image_".len()..];
                let name = op.strip_suffix("_mode").unwrap_or(op);
                let elem = ty(super::super::image::element(f), self.backend)?;
                if self.backend == Backend::Nvidia {
                    if let Some(mode) = values.last_mut().filter(|_| op.ends_with("_mode")) {
                        *mode = format!("static_cast<cudaSurfaceBoundaryMode>({mode})");
                    }
                    format!("{name}<{elem}>")
                } else {
                    format!("csxx_{name}<{elem}>")
                }
            }
            Some(s) if serial && (super::aiv_math(s) || super::aiv_scalar(s)) => {
                if super::aiv_math(s) {
                    self.effects += 1;
                }
                values.push("lane".into());
                format!("csxx_aiv_{}", &s[4..])
            }
            Some(s) if serial && s.starts_with("gpu_atomic_") => {
                self.effects += 1;
                let op = &s["gpu_atomic_".len()..];
                if self.module.sync[self.function].atomic_dma {
                    values.push("lane".into());
                    format!("csxx_write_{op}<{}>", self.atomic_mode())
                } else {
                    format!("csxx_grid_{op}")
                }
            }
            Some(s) if serial && !(s.starts_with("gpu_shared_") && self.wave.is_some()) => bail!(
                "{} is unavailable on serial Atlas A2/A3",
                s.trim_start_matches("gpu_")
            ),
            Some("gpu_grid_sync") => {
                self.effects += 1;
                // The portable launch wrapper admits just one block for
                // these kernels, so every grid member joins this barrier.
                match self.backend {
                    Backend::Nvidia => "cooperative_groups::this_grid().sync",
                    Backend::Ascend => "asc_syncthreads",
                    Backend::Cpu => "__syncthreads",
                    Backend::AscendA2 => bail!("grid barrier was not split into an AIV phase"),
                }
                .into()
            }
            Some(s @ ("gpu_syncthreads" | "gpu_threadfence" | "gpu_threadfence_block")) => {
                self.effects += 1;
                let prefix = if ascend { "asc_" } else { "__" };
                format!("{prefix}{}", &s[4..])
            }
            Some(s) if s.starts_with("gpu_warp_") => {
                self.effects += 1;
                super::super::warp::lower(
                    self.module,
                    self.function,
                    self.backend,
                    s,
                    args,
                    &mut values,
                )?
            }
            Some(s) if s.starts_with("gpu_syncthreads_") => {
                self.effects += 1;
                let (mode, _) = s["gpu_syncthreads_".len()..]
                    .split_once('_')
                    .context("invalid vote mode")?;
                if ascend {
                    values.push("csxx_votes".into());
                    values.push(
                        match mode {
                            "count" => "0",
                            "and" => "1",
                            "or" => "2",
                            _ => bail!("unknown block vote"),
                        }
                        .into(),
                    );
                    "csxx_block_vote".to_owned()
                } else {
                    format!("__syncthreads_{mode}")
                }
            }
            Some(s) if s.starts_with("gpu_atomic_") => {
                self.effects += 1;
                let (op, _) = s["gpu_atomic_".len()..]
                    .rsplit_once('_')
                    .context("missing atomic type")?;
                if ascend {
                    format!("asc_atomic_{op}")
                } else {
                    super::super::check::ATOMICS
                        .iter()
                        .find(|(key, _, _)| *key == op)
                        .context("unexpected atomic operation")?
                        .1
                        .to_owned()
                }
            }
            Some(s @ ("gpu_shared_int" | "gpu_shared_uint" | "gpu_shared_float")) => {
                ensure!(self.entry, "declare shared memory in the kernel entry");
                let E::Const(count) = args[0].kind else {
                    bail!("shared memory requires a positive constant length");
                };
                ensure!(
                    count > 0 && count <= (49152 - self.shared_bytes) / 4,
                    "static shared memory must have a positive length and fit in 48 KiB per block"
                );
                let storage = if ascend {
                    "__ubuf__"
                } else if self.backend == Backend::Nvidia {
                    "__shared__"
                } else {
                    "static"
                };
                let elem = match s {
                    "gpu_shared_int" => "int32_t",
                    "gpu_shared_uint" => "uint32_t",
                    _ => "float",
                };
                let array = format!("shared_{}", self.shared_bytes);
                self.shared_bytes += count * 4;
                if serial {
                    writeln!(
                        self.declarations,
                        "    auto* {array} = csxx_aiv::field<{elem}>(storage + {});",
                        self.shared_bytes - count * 4
                    )?;
                } else {
                    writeln!(self.declarations, "    {storage} {elem} {array}[{count}];")?;
                }
                return Ok(array);
            }
            Some(s) => s
                .strip_prefix("gpu_")
                .context("unexpected device intrinsic")?
                .to_owned(),
        };
        sequence.push(format!("{callee}({})", values.join(", ")));
        if sequence.len() == 1 {
            Ok(sequence.remove(0))
        } else {
            Ok(format!("({})", sequence.join(", ")))
        }
    }
}

fn binary(
    op: &str,
    a: &str,
    b: &str,
    lhs: &Type,
    result: &Type,
    backend: Backend,
) -> Result<String> {
    if backend.soft64() && *lhs == Type::Double {
        return soft64::binary(backend, op, a, b);
    }
    let t = ty(result, backend)?;
    let op = match op {
        "ptr+" | "revptr+" => "+",
        "ptr-" => "-",
        "ptrdiff" => return Ok(format!("static_cast<int64_t>(({a}) - ({b}))")),
        "+" | "-" | "*" if matches!(result, Type::Int | Type::Long) => {
            return Ok(format!(
                "static_cast<{t}>(static_cast<u{t}>({a}) {op} static_cast<u{t}>({b}))"
            ));
        }
        "<<" | ">>" | ">>>" => {
            let mask = if result.integer_width() == 64 { 63 } else { 31 };
            let lhs = if op != ">>" && matches!(result, Type::Int | Type::Long) {
                format!("static_cast<u{t}>({a})")
            } else {
                a.to_owned()
            };
            let shift = if op == "<<" { "<<" } else { ">>" };
            return Ok(format!("static_cast<{t}>({lhs} {shift} ({b} & {mask}))"));
        }
        "%" if *result == Type::Float => {
            if backend == Backend::AscendA2 {
                return Ok(format!("csxx_aiv_fmodf({a}, {b}, lane)"));
            }
            return Ok(format!("fmodf({a}, {b})"));
        }
        "%" if *result == Type::Double => return Ok(format!("fmod({a}, {b})")),
        "+" | "-" | "*" | "/" | "%" | "==" | "!=" | ">" | "<" | ">=" | "<=" | "||" | "&&" | "|"
        | "&" | "^" => op,
        _ => bail!("unsupported device operator '{op}'"),
    };
    Ok(format!("({a} {op} {b})"))
}
