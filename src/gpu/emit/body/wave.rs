//! Strip-mine converged AIV kernels into software warps. Between two
//! exchanges execute the original scalar body once for each live lane.
//! Arguments and lvalues are captured left-to-right, never replayed.
use super::{Backend, Body, E, Expr, S, Type, ty};
use crate::gpu::warp;
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, fmt::Write, ptr::from_ref};

use super::super::Frame;
const MAX_FRAME: usize = crate::gpu::tile::BUDGET;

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
}

struct Wave<'b, 'a> {
    b: &'b mut Body<'a>,
    frames: &'b [Frame],
    output: String,
    bytes: usize,
    peak: usize,
    next: usize,
}

pub(super) fn emit(b: &mut Body<'_>, s: &S, frames: &[Frame]) -> Result<usize> {
    b.wave = Some(Slots::default());
    let f = &b.module.program.functions[b.function];
    let mut w = Wave {
        b,
        frames,
        output: String::new(),
        bytes: 0,
        peak: 0,
        next: 0,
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
        w.array(t, &declaration, &format!("c{i}"))?;
        if i < f.param_count {
            writeln!(
                w.b.code,
                "        {};",
                write(t, &format!("c{i}[li]"), &format!("v{i}"))
            )?;
        }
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
    fn account(&mut self, extra: usize) -> Result<()> {
        self.peak = self.peak.max(self.bytes + extra);
        ensure!(
            self.peak <= MAX_FRAME,
            "AIV warp lane arrays need {} bytes (64 KiB budget including nested helpers). Split the expression or reduce live locals.",
            self.peak
        );
        Ok(())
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
        self.account(0)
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
        let mut args = args
            .iter()
            .map(|e| self.capture(e))
            .collect::<Result<Vec<_>>>()?;
        self.flush()?;
        let result = if e.ty == Type::Void {
            self.save(e, "((void)0)".into());
            String::new()
        } else {
            let dst = self.slot(e)?;
            self.save(e, read(&e.ty, format!("{dst}[li]")));
            dst
        };
        let Some(op) = op else {
            self.account(self.frames[id].bytes_per_lane * 32)?;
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
        self.output.push_str("    {\n");
        body(self)?;
        self.flush()?;
        self.output.push_str("    }\n");
        self.bytes = size;
        *self.b.wave.as_mut().unwrap() = Slots::default();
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
