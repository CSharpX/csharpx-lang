//! Strip-mine converged AIV kernels into software warps. Between two
//! exchanges execute the original scalar body once for each live lane.
//! Arguments and lvalues are captured left-to-right, never replayed.
use super::{Backend, Body, E, Expr, S, Type, ty};
use crate::gpu::warp;
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, fmt::Write, ptr::from_ref};

mod liveness;
use super::super::{Frame, SweepUsage};
use liveness::{Layout, Storage, Trace};

pub(super) fn read(t: &Type, place: String) -> String {
    if matches!(t, Type::Struct(_)) {
        format!("csxx_ub_read(&{place})")
    } else {
        place
    }
}

pub(super) fn write(t: &Type, place: &str, value: &str) -> String {
    if matches!(t, Type::Struct(_)) {
        format!("csxx_ub_write(&{place}, {value})")
    } else {
        format!("{place} = {value}")
    }
}

// Keys refer to the immutable HIR that owns the entire statement. No
// pointer is dereferenced and all substitutions expire with that statement.
#[derive(Default)]
pub(super) struct Slots {
    pub(super) values: HashMap<*const Expr, String>,
    pub(super) old: HashMap<*const Expr, String>,
    results: HashMap<*const Expr, String>,
    trace: Option<Trace>,
    layout: Layout,
    sweeps: usize,
}

impl Slots {
    pub(super) fn local(&mut self, i: usize, address: bool) -> String {
        if let Some(trace) = &mut self.trace {
            trace.touch(i, address);
        }
        match self.layout.storage[i] {
            Storage::Scalar => format!("v{i}"),
            Storage::Reuse(slot) => format!("c{slot}[li]"),
            Storage::Own => format!("c{i}[li]"),
        }
    }

    pub(super) fn assign(&mut self, i: usize) {
        if let Some(trace) = &mut self.trace {
            trace.write(i);
        }
    }

    fn clear_expression(&mut self) {
        self.values.clear();
        self.old.clear();
        self.results.clear();
    }
}

struct Wave<'b, 'a> {
    b: &'b mut Body<'a>,
    frames: &'b [Frame],
    output: String,
    bytes: usize,
    peak: usize,
    next: usize,
    scope_id: usize,
    ends: Vec<usize>,
}

pub(super) fn emit(
    b: &mut Body<'_>,
    mut survey: Body<'_>,
    s: &S,
    frames: &[Frame],
) -> Result<SweepUsage> {
    let f = &b.module.program.functions[b.function];
    // Use the exact same split/flush path for measurement and emission.
    // A separate HIR traversal could miss a split inside a captured lvalue.
    let baseline = match run(
        &mut survey,
        s,
        frames,
        Layout::baseline(f.locals.len()),
        Some(Trace::new(f.locals.len())),
    ) {
        Ok(n) => n,
        Err(err) => {
            b.line = survey.line;
            return Err(err);
        }
    };
    let trace = survey.wave.take().unwrap().trace.unwrap();
    let layout = trace.allocate(&f.locals, f.param_count);
    let scalars = layout
        .storage
        .iter()
        .filter(|s| **s == Storage::Scalar)
        .count();
    let reused = layout
        .storage
        .iter()
        .filter(|s| matches!(s, Storage::Reuse(_)))
        .count();
    let peak = run(b, s, frames, layout, None)?;
    let sweeps = b.wave.as_ref().unwrap().sweeps;
    debug_assert!(peak <= baseline);
    Ok(SweepUsage {
        peak,
        baseline,
        sweeps,
        scalars,
        reused,
    })
}

fn run(
    b: &mut Body<'_>,
    s: &S,
    frames: &[Frame],
    layout: Layout,
    trace: Option<Trace>,
) -> Result<usize> {
    b.wave = Some(Slots {
        trace,
        layout,
        ..Slots::default()
    });
    let f = &b.module.program.functions[b.function];
    let mut w = Wave {
        b,
        frames,
        output: String::new(),
        bytes: 0,
        peak: 0,
        next: 0,
        scope_id: 0,
        ends: vec![0; f.locals.len() + 1],
    };
    // Only entry arguments are broadcast. A helper receives writable
    // copies of its arguments from the caller's capture phase.
    let skip = if w.b.entry { 0 } else { f.param_count };
    for (i, t) in f.locals.iter().enumerate().skip(skip) {
        if w.b.broadcast(i) {
            continue;
        }
        let declaration = match w.b.signature {
            Some(sig) if matches!(t, Type::Pointer(_)) => w.b.address_type(t, sig.slots[i])?,
            _ => ty(t, w.b.backend)?,
        };
        match w.b.wave.as_ref().unwrap().layout.storage[i] {
            Storage::Own => w.array(t, &declaration, &format!("c{i}"))?,
            Storage::Scalar => {
                writeln!(w.b.declarations, "    {declaration} v{i};")?;
                continue;
            }
            Storage::Reuse(_) => continue,
        }
        w.ends[i + 1] = w.bytes;
        if i < f.param_count {
            writeln!(
                w.b.code,
                "        {};",
                write(t, &format!("c{i}[li]"), &format!("v{i}"))
            )?;
        }
    }
    // Entries without a per-lane array (broadcast parameters, scalars
    // and aliases) leave the preceding prefix length unchanged.
    for i in 1..w.ends.len() {
        w.ends[i] = w.ends[i].max(w.ends[i - 1]);
    }
    w.stmt(s, false)?;
    w.flush()?;
    let shared = (w.b.shared_bytes as usize).next_multiple_of(32);
    writeln!(
        w.b.declarations,
        "    auto* arena = storage + {shared};\n    const int groups = (count + 31) / 32;"
    )?;
    w.b.code = w.output;
    Ok(w.peak)
}

impl Wave<'_, '_> {
    fn account(&mut self, extra: usize) {
        // Only the final optimized frame is subject to the UB budget.
        self.peak = self.peak.max(self.bytes + extra);
    }

    fn array(&mut self, ty: &Type, t: &str, name: &str) -> Result<()> {
        let size = match ty {
            Type::Struct(name) => {
                self.b
                    .module
                    .records
                    .layouts
                    .get(name)
                    .context("missing record layout in AIV warp")?
                    .size
            }
            _ => super::super::width(ty)?,
        };
        writeln!(
            self.output,
            "    auto* {name} = csxx_aiv::field<{t}>(arena + {} * groups);",
            self.bytes
        )?;
        self.bytes += 32 * size;
        self.account(0);
        Ok(())
    }

    fn slot(&mut self, e: &Expr) -> Result<String> {
        let t = self.b.pointer_type(e)?;
        let name = format!("w{}", self.next);
        self.next += 1;
        self.array(&e.ty, &t, &name)?;
        Ok(name)
    }

    fn flush(&mut self) -> Result<()> {
        if !self.b.code.is_empty() {
            self.b.wave.as_mut().unwrap().sweeps += 1;
            if let Some(trace) = &mut self.b.wave.as_mut().unwrap().trace {
                trace.flush();
            }
            self.output.push_str("    for (int li = 0; li < count; ++li) {\n        GpuLane lane = csxx_aiv::at(origin, start + li);\n");
            self.output.push_str(&self.b.code);
            self.b.code.clear();
            self.output.push_str("    }\n");
        }
        Ok(())
    }

    fn barrier(&self, id: usize) -> bool {
        let sync = self.b.module.sync[id];
        sync.warp || sync.block
    }

    fn split(&self, e: &Expr) -> bool {
        match &e.kind {
            E::Call(id, args) => self.barrier(*id) || args.iter().any(|e| self.split(e)),
            E::Builtin(_, args) => args.iter().any(|e| self.split(e)),
            E::Widen(x) | E::Unary(_, x) | E::Deref(x) | E::Field(x, _) => self.split(x),
            E::Assign {
                target: a,
                value: b,
                ..
            }
            | E::Sequence(a, b)
            | E::Binary(_, a, b) => self.split(a) || self.split(b),
            E::Choice(test, yes, no) => {
                self.split(test) || self.split(yes) || no.as_ref().is_some_and(|e| self.split(e))
            }
            E::Struct(seed, fields) => {
                seed.as_ref().is_some_and(|e| self.split(e))
                    || fields.iter().any(|(_, e)| self.split(e))
            }
            _ => false,
        }
    }

    // Keep scalar loops (including their own jumps) in one lane phase.
    // Never lower a return as a C++ return from the entire group.
    fn grouped(&self, s: &S, in_loop: bool) -> bool {
        match s {
            S::Located(_, inner) => self.grouped(inner, in_loop),
            S::Block(stmts) => stmts.iter().any(|s| self.grouped(s, in_loop)),
            S::Expr(e) => self.split(e),
            S::If(test, yes, no) => {
                self.split(test)
                    || self.grouped(yes, in_loop)
                    || no.as_ref().is_some_and(|s| self.grouped(s, in_loop))
            }
            S::While(test, body) | S::Do(test, body) => {
                self.split(test) || self.grouped(body, true)
            }
            S::For(init, test, step, body) => {
                init.as_ref().is_some_and(|s| self.grouped(s, in_loop))
                    || test.iter().chain(step).any(|e| self.split(e))
                    || self.grouped(body, true)
            }
            S::Break | S::Continue => !in_loop,
            S::Return(_) => true,
            _ => false,
        }
    }

    fn save(&mut self, e: &Expr, text: String) {
        self.b
            .wave
            .as_mut()
            .unwrap()
            .values
            .insert(from_ref(e), text);
    }

    fn capture(&mut self, e: &Expr) -> Result<String> {
        self.prepare(e)?;
        // The previous result array belongs exclusively to this argument.
        // It can serve as a writable helper parameter after the lane sweep.
        if let Some(existing) = self.b.wave.as_ref().unwrap().results.get(&from_ref(e)) {
            return Ok(existing.clone());
        }
        let name = self.slot(e)?;
        let text = self.b.expr(e)?;
        let place = format!("{name}[li]");
        writeln!(self.b.code, "        {};", write(&e.ty, &place, &text))?;
        self.save(e, read(&e.ty, place));
        Ok(name)
    }

    fn collective(&mut self, e: &Expr, id: usize, args: &[Expr]) -> Result<()> {
        let module = self.b.module;
        let symbol = module.program.functions[id].external.as_deref();
        let op = symbol
            .map(|s| {
                if s == "gpu_grid_sync" {
                    return Ok("barrier");
                }
                if let Some(op) = s.strip_prefix("gpu_syncthreads") {
                    return Ok(match op {
                        "" => "barrier",
                        s if s.starts_with("_count_") => "count",
                        s if s.starts_with("_and_") => "and",
                        s if s.starts_with("_or_") => "or",
                        _ => bail!("unknown AIV block vote"),
                    });
                }
                warp::check(module, self.b.function, self.b.backend, s, args)
            })
            .transpose()?;
        if op == Some("activemask") {
            self.save(e, "csxx_aiv::active(csxx_aiv::width(count, li))".into());
            return Ok(());
        }
        let optimizing = self.b.wave.as_ref().unwrap().trace.is_none();
        let reduce = op.is_some_and(|s| s.starts_with("reduce_"));
        let reuse_input = optimizing && reduce && args.get(1).is_some_and(|a| a.ty == e.ty);
        let mut captured = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            if optimizing
                && i == 0
                && reduce
                && let E::Load(slot) = arg.kind
                && self
                    .b
                    .wave
                    .as_ref()
                    .unwrap()
                    .layout
                    .mask_is_stable(self.scope_id, slot)
            {
                captured.push(format!("c{slot}"));
            } else {
                captured.push(self.capture(arg)?);
            }
        }
        let mut args = captured;
        self.flush()?;
        let result = if e.ty == Type::Void {
            self.save(e, "((void)0)".into());
            String::new()
        } else {
            // collect<reduce_*> reads each disjoint cohort completely
            // before writing its results. The input is an owned capture,
            // never a borrowed local. Shuffle reads do not obey this rule.
            let dst = if reuse_input {
                args[1].clone()
            } else {
                self.slot(e)?
            };
            self.save(e, read(&e.ty, format!("{dst}[li]")));
            let slots = self.b.wave.as_mut().unwrap();
            if slots.trace.is_none() {
                slots.results.insert(from_ref(e), dst.clone());
            }
            dst
        };
        let Some(op) = op else {
            let frame = self.frames[id];
            let stride = if self.b.wave.as_ref().unwrap().trace.is_some() {
                frame.unoptimized_bytes_per_lane
            } else {
                frame.bytes_per_lane
            };
            self.account(stride * 32);
            if e.ty != Type::Void {
                args.push(result);
            }
            module.globals.args(&mut args, id, Backend::AscendA2);
            args.push(format!(
                "origin, start, count, arena + {} * groups",
                self.bytes
            ));
            writeln!(
                self.output,
                "    gpu_{}({});",
                module.symbols[id],
                args.join(", ")
            )?;
            return Ok(());
        };
        if let Some(mode) = ["count", "and", "or"].iter().position(|&x| x == op) {
            writeln!(
                self.output,
                "    csxx_aiv::vote(count, {}, {result}, {mode});",
                args[0]
            )?;
            return Ok(());
        }
        if op == "syncwarp" || op == "barrier" {
            // Every GM access is volatile and both phases run on the
            // same AIV, so the phase boundary itself orders the accesses.
            return Ok(());
        }
        let mask = &args[0];
        let input = &args[1];
        if let Some(mode) = warp::SHUFFLES.iter().position(|&s| s == op) {
            let selector = &args[2];
            let width = args
                .get(3)
                .map_or_else(|| "32".into(), |arg| format!("{arg}[li]"));
            writeln!(
                self.b.code,
                "        {result}[li] = csxx_aiv::shuffle({input}, {mask}[li], li, {selector}[li], {width}, {mode}, count);"
            )?;
        } else {
            writeln!(
                self.output,
                "    for (int wi = 0; wi < count; wi += 32)\n        csxx_aiv::collect<csxx_aiv::{op}>(csxx_aiv::width(count, wi), {mask} + wi, {input} + wi, {result} + wi);"
            )?;
            if op == "match_all_sync" {
                writeln!(
                    self.b.code,
                    "        *{}[li] = ({result}[li] != 0u);",
                    args[2]
                )?;
            }
        }
        Ok(())
    }

    // Only materialize an operand when a later exchange might change
    // it. The normal scalar emitter still owns casts and arithmetic.
    fn prepare(&mut self, e: &Expr) -> Result<()> {
        if !self.split(e) {
            return Ok(());
        }
        match &e.kind {
            E::Call(id, args) if self.barrier(*id) => self.collective(e, *id, args)?,
            E::Call(_, args) | E::Builtin(_, args) => {
                for arg in args {
                    self.capture(arg)?;
                }
            }
            E::Widen(x) | E::Unary(_, x) | E::Deref(x) | E::Field(x, _) => self.prepare(x)?,
            E::Binary(op, a, b) => {
                if self.split(b) {
                    ensure!(
                        !matches!(op.as_str(), "&&" | "||"),
                        "move a conditional AIV collective out of the short-circuit expression"
                    );
                    self.capture(a)?;
                    self.prepare(b)?;
                } else {
                    self.prepare(a)?;
                }
            }
            E::Sequence(a, b) => {
                self.prepare(a)?;
                self.discard(a)?;
                self.save(a, "((void)0)".into());
                self.prepare(b)?;
            }
            E::Assign {
                target, op, value, ..
            } => {
                let mut root = &**target;
                while let E::Field(parent, _) = &root.kind {
                    root = parent;
                }
                if let E::Deref(p) = &root.kind {
                    self.capture(p)?;
                }
                if op.is_some() {
                    let old = self.slot(target)?;
                    let lhs = self.b.expr(target)?;
                    writeln!(self.b.code, "        {old}[li] = {lhs};")?;
                    self.b
                        .wave
                        .as_mut()
                        .unwrap()
                        .old
                        .insert(from_ref(&**target), format!("{old}[li]"));
                }
                self.prepare(value)?;
            }
            E::Choice(test, yes, no) => {
                ensure!(
                    !self.split(yes) && !no.as_ref().is_some_and(|x| self.split(x)),
                    "move a conditional AIV collective into a uniform if statement"
                );
                self.prepare(test)?;
            }
            E::Struct(seed, fields) => {
                if let Some(seed) = seed {
                    self.capture(seed)?;
                }
                for (_, e) in fields {
                    self.capture(e)?;
                }
            }
            _ => bail!("unsupported expression across an AIV warp operation"),
        }
        Ok(())
    }

    fn discard(&mut self, e: &Expr) -> Result<()> {
        if !self
            .b
            .wave
            .as_ref()
            .unwrap()
            .values
            .contains_key(&from_ref(e))
        {
            let text = self.b.expr(e)?;
            writeln!(self.b.code, "        (void)({text});")?;
        }
        Ok(())
    }

    // The expression's temporary arrays can be reused immediately after
    // its final lane loop. Locals and arguments persist across phases.
    fn scope(&mut self, body: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        self.flush()?;
        let size = self.bytes;
        let slots = self.b.wave.as_mut().unwrap();
        if let Some(trace) = &mut slots.trace {
            trace.start_scope();
        } else {
            self.bytes = self.ends[slots.layout.scopes[self.scope_id].prefix];
        }
        self.output.push_str("    {\n");
        body(self)?;
        self.flush()?;
        self.output.push_str("    }\n");
        self.bytes = size;
        self.scope_id += 1;
        let slots = self.b.wave.as_mut().unwrap();
        if let Some(trace) = &mut slots.trace {
            trace.end_scope();
        }
        slots.clear_expression();
        Ok(())
    }

    fn test(&mut self, e: &Expr) -> Result<String> {
        // uniform::validate has established that all lanes agree. Still
        // evaluate the test once in *every* lane for its side effects.
        self.flush()?;
        let name = format!("cond{}", self.next);
        self.next += 1;
        writeln!(self.output, "    bool {name} = false;")?;
        self.scope(|w| {
            w.prepare(e)?;
            let value = w.b.expr(e)?;
            writeln!(w.b.code, "        {name} = {value};")?;
            Ok(())
        })?;
        Ok(name)
    }

    fn statement(&mut self, e: &Expr) -> Result<()> {
        if !self.split(e) {
            let text = self.b.discard(e)?;
            writeln!(self.b.code, "        {text};")?;
            return Ok(());
        }
        self.scope(|w| {
            w.prepare(e)?;
            w.discard(e)
        })
    }

    fn stmt(&mut self, s: &S, nested: bool) -> Result<()> {
        match s {
            S::Located(line, inner) => {
                self.b.line = *line;
                self.stmt(inner, nested)?;
            }
            S::Block(items) => {
                for item in items {
                    self.stmt(item, nested)?;
                }
            }
            S::Expr(e) => self.statement(e)?,
            S::Return(ret) => {
                ensure!(
                    !nested,
                    "move the return to the end of the AIV warp function"
                );
                if let Some(e) = ret {
                    self.scope(|w| {
                        w.prepare(e)?;
                        let value = w.b.expr(e)?;
                        writeln!(w.b.code, "        {};", write(&e.ty, "results[li]", &value))?;
                        Ok(())
                    })?;
                }
                self.flush()?;
                self.output.push_str("    return;\n");
            }
            _ if !self.grouped(s, false) => self.b.stmt(s, 2)?,
            S::If(test, yes, no) => {
                let cond = self.test(test)?;
                writeln!(self.output, "    if ({cond}) {{")?;
                self.stmt(yes, true)?;
                self.flush()?;
                if let Some(no) = no {
                    self.output.push_str("    } else {\n");
                    self.stmt(no, true)?;
                    self.flush()?;
                }
                self.output.push_str("    }\n");
            }
            S::While(_, body) | S::Do(_, body) | S::For(_, _, _, body) => {
                if let S::For(Some(init), ..) = s {
                    self.stmt(init, true)?;
                }
                self.flush()?;
                if let Some(trace) = &mut self.b.wave.as_mut().unwrap().trace {
                    trace.enter_loop();
                }
                self.output.push_str("    for (;;) {\n");
                if let S::While(test, _) | S::For(_, Some(test), ..) = s {
                    let cond = self.test(test)?;
                    writeln!(self.output, "        if (!{cond}) break;")?;
                }
                self.stmt(body, true)?;
                if let S::For(_, _, Some(step), _) = s {
                    self.statement(step)?;
                }
                if let S::Do(test, _) = s {
                    let cond = self.test(test)?;
                    writeln!(self.output, "        if (!{cond}) break;")?;
                }
                self.flush()?;
                if let Some(trace) = &mut self.b.wave.as_mut().unwrap().trace {
                    trace.exit_loop();
                }
                self.output.push_str("    }\n");
            }
            S::Break | S::Continue => {
                bail!("move the exit into the loop test of the AIV warp loop")
            }
            _ => bail!("unsupported AIV warp control flow"),
        }
        Ok(())
    }
}
