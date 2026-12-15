//! No live mutable object or stack address may cross into another heap.
use super::*;
use crate::hir::Builtin;

fn input(ty: &Type) -> bool {
    ty.numeric()
        || matches!(ty, Bool | Type::String | Type::Enum(_))
        || matches!(ty, Type::Class(name) if name == crate::stdlib::TOKEN)
        // Only generic body validation uses these unspellable placeholders.
        // Recheck the concrete specialization before generating any native code.
        || matches!(ty, Type::Struct(name) if name.starts_with('<') && name.ends_with('>'))
}

fn allowed(ty: &Type, worker: bool) -> bool {
    input(ty)
        || worker
            && (ty.shared_cell()
                || matches!(ty,Type::Class(n) if n==crate::stdlib::TOKEN_SOURCE)
                || matches!(ty, Type::Array(t) | Type::Matrix(t) if scalar(t)))
}

// Placeholders occur only when validating an open generic body. Check each
// concrete specialization before its storage layout reaches LLVM.
fn scalar(ty: &Type) -> bool {
    ty.shareable_element()
        || matches!(ty, Type::Struct(n) if n.starts_with('<') && n.ends_with('>'))
}

pub(super) fn validate_cell(class: &ast::Class) -> Result<()> {
    if class.name.starts_with("#Shared<") {
        let ty = &class.fields[0].ty;
        ensure!(
            scalar(ty) || *ty == Type::String,
            "{}: error CSXX2027: unsupported cross-thread capture type '{ty}' after specialization",
            class.loc
        );
    }
    Ok(())
}

pub(super) fn validate_result(loc: &Loc, ty: &Type) -> Result<()> {
    ensure!(
        input(ty) || matches!(ty, Void | Type::Array(_) | Type::Matrix(_) | Type::Class(_)),
        "{loc}: error CSXX2024: unsupported task result '{ty}'"
    );
    Ok(())
}

pub(super) fn validate_method(method: &Method) -> Result<()> {
    if method.is_async {
        let loc = &method.loc;
        ensure!(
            matches!(method.ret, Type::Task(_)),
            "{loc}: error CSXX2024: async methods must return Task or Task<T>"
        );
        validate_result(loc, method.result())?;
        // Main runs directly on the initial heap. A normal call to Main must
        // still pass the stricter spawn checks below.
        ensure!(
            method.params.len() <= 64
                && (method.entry_point()
                    || method
                        .params
                        .iter()
                        .all(|(_, ty, _)| allowed(ty, method.name == "#run"))),
            "{loc}: error CSXX2024: async methods accept at most 64 scalar, string or CancellationToken parameters"
        );
    }
    Ok(())
}

pub(super) fn spawn(
    loc: &Loc,
    index: usize,
    result: Type,
    args: Vec<Expr>,
    worker: bool,
) -> Result<Expr> {
    validate_result(loc, &result)?;
    ensure!(
        args.len() <= 64 && args.iter().all(|arg| allowed(&arg.ty, worker)),
        "{loc}: error CSXX2024: tasks can only copy scalar, string or CancellationToken arguments"
    );
    Ok(Expr {
        ty: Type::Task(Box::new(result)),
        kind: E::Builtin(Builtin::Spawn(index), args),
    })
}

pub(super) fn wait(loc: &Loc, task: Expr, discard: bool) -> Result<Expr> {
    wait_op(loc, task, discard, Builtin::Wait)
}

pub(super) fn await_task(loc: &Loc, task: Expr) -> Result<Expr> {
    wait_op(loc, task, false, Builtin::Await)
}

fn wait_op(loc: &Loc, task: Expr, discard: bool, op: Builtin) -> Result<Expr> {
    let Type::Task(result) = &task.ty else {
        bail!(
            "{loc}: error CSXX2024: expected a task, found '{}'",
            task.ty
        );
    };
    Ok(Expr {
        ty: if discard { Void } else { (**result).clone() },
        kind: E::Builtin(op, vec![task]),
    })
}

impl Checker<'_> {
    pub(super) fn task_run(&mut self, loc: &Loc, args: &[ast::Expr]) -> Result<Expr> {
        let [target] = args else {
            bail!("{loc}: error CSXX2024: Task.Run expects a method group or worker lambda");
        };
        let call = self.expr(target)?;
        // Worker lambdas have already become private async entry points.
        // An async static method already queues its body and returns a flat
        // task. Launch once even when it was passed as a method group.
        if matches!(call.kind, E::Builtin(Builtin::Spawn(_), _)) {
            return Ok(call);
        }
        let E::Call(id, params) = call.kind else {
            bail!("{loc}: error CSXX2024: Task.Run requires a synchronous static method");
        };
        ensure!(
            !self
                .symbols
                .values()
                .flatten()
                .any(|(i, m)| *i == id && m.external),
            "{loc}: error CSXX2024: Task.Run requires a CSharpX method"
        );
        spawn(loc, id, call.ty, params, false)
    }

    pub(super) fn interlocked(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        use crate::hir::AtomicOp::*;
        let (op, n) = match name {
            "Increment" => (Increment, 1),
            "Decrement" => (Decrement, 1),
            "Read" => (Read, 1),
            "Add" => (Add, 2),
            "Exchange" => (Exchange, 2),
            "CompareExchange" => (CompareExchange, 3),
            _ => bail!("{loc}: error CSXX2027: unsupported Interlocked operation '{name}'"),
        };
        ensure!(
            args.len() == n && matches!(args[0].kind, A::ByRef(_, false)),
            "{loc}: error CSXX2027: Interlocked.{name} expects {n} arguments starting with a ref variable"
        );
        let first = self.argument(&args[0])?.unwrap();
        let Type::ByRef(inner, _) = &first.ty else {
            unreachable!()
        };
        let ty = *inner.clone();
        ensure!(
            ty == Long || (ty == Int && !matches!(op, Read)),
            "{loc}: error CSXX2027: Interlocked.{name} requires a ref int or ref long (Read requires ref long)"
        );
        let mut values = vec![first];
        for arg in &args[1..] {
            values.push(self.value_as(arg, ty.clone())?);
        }
        Ok(Expr {
            ty,
            kind: E::Builtin(Builtin::Interlocked(op), values),
        })
    }

    pub(super) fn sleep(&mut self, loc: &Loc, args: &[ast::Expr]) -> Result<Expr> {
        let [ms] = args else {
            bail!("{loc}: error CSXX2024: Thread.Sleep expects an integer duration");
        };
        Ok(Expr {
            ty: Void,
            kind: E::Builtin(Builtin::Sleep, vec![self.value_as(ms, Int)?]),
        })
    }
}
