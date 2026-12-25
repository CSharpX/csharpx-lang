//! Explicit exceptions use the native call ABI. A throwing method returns a
//! placeholder and a pending exception. Its caller checks before consuming the
//! result. All exits from a protected region share one copy of its finally.
use super::{Emitter, Expr, Function, Label, Stmt, Type, ty};
use crate::hir::Catch;
use std::{collections::HashSet, fmt::Write};

#[derive(Default)]
pub(super) struct Exceptions {
    handler: Option<Label>,
    escape: Option<Label>,
    cleanups: Vec<Cleanup>,
    return_slot: usize,
}

struct Cleanup {
    entry: Label,
    // Each predecessor selects a continuation after this finally completes.
    routes: Vec<(Label, Label)>,
}

impl Exceptions {
    pub(super) fn depth(&self) -> usize {
        self.cleanups.len()
    }
}

fn has_finally(s: &Stmt) -> bool {
    match s {
        Stmt::Try {
            body,
            catches,
            finally,
        } => finally.is_some() || has_finally(body) || catches.iter().any(|c| has_finally(&c.body)),
        Stmt::Located(_, body) | Stmt::Do(_, body) | Stmt::While(_, body) => has_finally(body),
        Stmt::Block(stmts) => stmts.iter().any(has_finally),
        Stmt::If(_, yes, no) => has_finally(yes) || no.as_deref().is_some_and(has_finally),
        Stmt::For(init, _, _, body) => {
            init.as_deref().is_some_and(has_finally) || has_finally(body)
        }
        Stmt::TypeSwitch { cases, .. } => cases.iter().any(|(_, b)| has_finally(b)),
        _ => false,
    }
}

impl Emitter {
    pub(super) fn begin_exceptions(&mut self, f: &Function) {
        self.exceptions = Exceptions::default();
        if f.ret != Type::Void && has_finally(&f.body) {
            // Save the computed value before running cleanup. Track it exactly
            // like a local, including references nested in an inline struct.
            let slot = f.locals.len();
            self.exceptions.return_slot = slot;
            self.line(format_args!("%slot{slot} = alloca {}", ty(&f.ret)));
            self.gc.track(slot, &f.ret);
        }
    }

    pub(super) fn finish_exceptions(&mut self, ret: &Type) {
        debug_assert!(self.exceptions.cleanups.is_empty());
        if let Some(escape) = self.exceptions.escape {
            self.start(escape);
            self.emit_return((*ret != Type::Void).then(|| (ty(ret), "zeroinitializer".into())));
        }
    }

    fn exception_target(&mut self) -> Label {
        if let Some(target) = self.exceptions.handler.or(self.exceptions.escape) {
            return target;
        }
        let escape = self.label("exception.escape");
        self.exceptions.escape = Some(escape);
        escape
    }

    pub(super) fn unwind_fault(&mut self) {
        let target = self.exception_target();
        self.jump(target);
    }

    pub(super) fn check_exception(&mut self) {
        let pending = if self.local_tls {
            let address = self.value("call ptr @csxx_pending_slot()");
            self.value(format_args!("load ptr, ptr {address}"))
        } else {
            self.value("load ptr, ptr @csxx_pending")
        };
        let failed = self.value(format_args!("icmp ne ptr {pending}, null"));
        self.propagate_if(&failed);
    }

    pub(super) fn propagate_if(&mut self, failed: &str) {
        let handler = self.exception_target();
        let resume = self.label("call.ok");
        if self.trace_frames && self.current_method.is_some() {
            let unwind = self.label("call.unwind");
            self.branch(failed, unwind, resume);
            self.start(unwind);
            self.emit_record_frame(false);
            self.jump(handler);
        } else {
            self.branch(failed, handler, resume);
        }
        self.start(resume);
    }

    pub(super) fn throw_exception(&mut self, expr: &Expr) {
        if self.freestanding {
            self.fail(&format!("Unhandled exception. {}", expr.ty));
            return;
        }
        let value = self.full_expr(expr);
        self.throw_operand(&value);
    }

    pub(super) fn throw_operand(&mut self, value: &str) {
        let null = self.value(format_args!("icmp eq ptr {value}, null"));
        self.fault_if(&null, "System.NullReferenceException", "cannot throw null");
        self.line(format_args!("store ptr {value}, ptr @csxx_pending"));
        self.emit_record_frame(true);
        let target = self.exception_target();
        self.jump(target);
    }

    // Only leave finalizers inside the destination's scope. Give each nested
    // hop a distinct predecessor so a shared cleanup can route all its exits.
    pub(super) fn transfer(&mut self, target: Label, depth: usize) {
        if self.open.is_none() {
            return;
        }
        if depth == self.exceptions.depth() {
            self.jump(target);
            return;
        }
        for i in (depth..self.exceptions.depth()).rev() {
            let next = if i == depth {
                target
            } else {
                self.label("finally.next")
            };
            let cleanup = &mut self.exceptions.cleanups[i];
            cleanup.routes.push((self.open.unwrap(), next));
            let entry = cleanup.entry;
            self.jump(entry);
            if i != depth {
                self.start(next);
            }
        }
    }

    pub(super) fn return_value(&mut self, expr: Option<&Expr>) {
        let mut result = expr.map(|e| (ty(&e.ty), self.full_expr(e)));
        if self.exceptions.depth() > 0 {
            let slot = self.exceptions.return_slot;
            if let Some((t, value)) = &result {
                self.line(format_args!("store {t} {value}, ptr %slot{slot}"));
            }
            let resume = self.label("return.resume");
            self.transfer(resume, 0);
            self.start(resume);
            if let Some((t, value)) = &mut result {
                *value = self.value(format_args!("load {t}, ptr %slot{slot}"));
            }
        }
        self.emit_return(result);
    }

    pub(super) fn try_block(&mut self, body: &Stmt, catches: &[Catch], finally: Option<&Stmt>) {
        let after = self.label("try.end");
        let outer = self.exceptions.handler;
        let depth = self.exceptions.depth();
        if finally.is_some() {
            let entry = self.label("finally");
            self.exceptions.cleanups.push(Cleanup {
                entry,
                routes: vec![],
            });
        }
        let unwind =
            (finally.is_some() && !self.freestanding).then(|| self.label("finally.unwind"));
        let dispatch = (!catches.is_empty()).then(|| self.label("catch.dispatch"));
        self.exceptions.handler = dispatch.or(unwind).or(outer);
        self.stmt(body);
        self.transfer(after, depth);

        // A throw in a catch bypasses sibling catches.
        self.exceptions.handler = unwind.or(outer);
        if let Some(dispatch) = dispatch {
            self.start(dispatch);
            self.catch_dispatch(catches, after, depth);
        }

        self.exceptions.handler = outer;
        if let Some(finally) = finally {
            if let Some(unwind) = unwind {
                self.start(unwind);
                let target = self.exception_target();
                self.transfer(target, depth);
            }
            if !self.exceptions.cleanups.last().unwrap().routes.is_empty() {
                self.finally_block(finally);
            } else {
                self.exceptions.cleanups.pop();
            }
        }
        self.start(after);
    }

    fn catch_dispatch(&mut self, catches: &[Catch], after: Label, depth: usize) {
        let exception = self.value("load ptr, ptr @csxx_pending");
        let mut clauses = vec![];
        let mut cases = String::new();
        let mut seen = HashSet::new();
        let mut fallback = None;
        for catch in catches {
            let label = self.label("catch");
            clauses.push((label, catch));
            if catch.classes.is_empty() {
                fallback = Some(label);
                break;
            }
            for class in &catch.classes {
                let tag = self.class_tags[class];
                if seen.insert(tag) {
                    write!(cases, " i64 {tag}, label %{label}").unwrap();
                }
            }
        }
        let fallback = fallback.unwrap_or_else(|| self.exception_target());
        if cases.is_empty() {
            self.jump(fallback);
        } else {
            let tag = self.instance_tag(&exception);
            self.end(format_args!(
                "switch i64 {tag}, label %{fallback} [{cases} ]"
            ));
        }
        for (label, catch) in clauses {
            self.start(label);
            self.line(format_args!(
                "store ptr {exception}, ptr %slot{}",
                catch.slot
            ));
            self.line("store ptr null, ptr @csxx_pending");
            self.stmt(&catch.body);
            self.transfer(after, depth);
        }
    }

    fn finally_block(&mut self, body: &Stmt) {
        let cleanup = self.exceptions.cleanups.pop().unwrap();
        self.start(cleanup.entry);
        let mut incoming = vec![];
        let mut cases = String::new();
        for (id, (from, target)) in cleanup.routes.iter().enumerate() {
            incoming.push(format!("[ {id}, %{from} ]"));
            if id != 0 {
                write!(cases, " i32 {id}, label %{target}").unwrap();
            }
        }
        let reason = self.value(format_args!("phi i32 {}", incoming.join(", ")));
        if self.freestanding {
            self.stmt(body);
            if self.open.is_some() {
                let fallback = cleanup.routes[0].1;
                self.end(format_args!(
                    "switch i32 {reason}, label %{fallback} [{cases} ]"
                ));
            }
            return;
        }
        // A nested throw may be handled inside the finally. Only normal
        // completion restores the old exception. A new escaping throw wins.
        let saved = self.value("load ptr, ptr @csxx_pending");
        self.line("store ptr null, ptr @csxx_pending");
        self.gc.suspended.push(saved.clone());
        self.stmt(body);
        self.gc.suspended.pop();
        if self.open.is_some() {
            self.line(format_args!("store ptr {saved}, ptr @csxx_pending"));
            let fallback = cleanup.routes[0].1;
            self.end(format_args!(
                "switch i32 {reason}, label %{fallback} [{cases} ]"
            ));
        }
    }
}
