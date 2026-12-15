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
                && (method.entry_point() || method.params.iter().all(|(_, ty, _)| input(ty))),
            "{loc}: error CSXX2024: async methods accept at most 64 scalar, string or CancellationToken parameters"
        );
    }
    Ok(())
}

pub(super) fn spawn(loc: &Loc, index: usize, result: Type, args: Vec<Expr>) -> Result<Expr> {
    validate_result(loc, &result)?;
    ensure!(
        args.len() <= 64 && args.iter().all(|arg| input(&arg.ty)),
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
        // The parser admits only literals here. Calls still have to match
        // E::Call below, so built-ins cannot run eagerly on the caller.
        if !matches!(target.kind, ast::ExprKind::Call(..)) {
            let Some(&(id, _)) = self
                .symbols
                .get(&(crate::stdlib::TASK, "Literal"))
                .and_then(|methods| methods.iter().find(|(_, m)| m.ret == call.ty))
            else {
                bail!("{loc}: error CSXX2024: unsupported Task.Run literal");
            };
            return spawn(loc, id, call.ty.clone(), vec![call]);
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
        spawn(loc, id, call.ty, params)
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
