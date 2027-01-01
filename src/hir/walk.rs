//! Visit every expression in the statement tree, including catches and cleanup.
//! The flag marks the outermost expression of an expression statement.
use super::{Expr, ExprKind as E, Stmt};

pub(crate) fn walk(s: &mut Stmt, visit: &mut impl FnMut(&mut Expr, bool)) {
    roots(s, 0, &mut |e, _, kind| {
        expr(e, kind == Root::Statement, visit)
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Root {
    Statement,
    Return,
    Other,
}

/// Expose location and return edges to analyses without making them
/// reproduce the control-flow traversal for loops and exception handlers.
pub(crate) fn roots(s: &mut Stmt, line: usize, visit: &mut impl FnMut(&mut Expr, usize, Root)) {
    use Stmt::*;
    match s {
        Throw(e) => visit(e, line, Root::Other),
        Return(Some(e)) => visit(e, line, Root::Return),
        Expr(e) => visit(e, line, Root::Statement),
        Located(at, inner) => roots(inner, *at, visit),
        Block(items) => {
            for item in items {
                roots(item, line, visit);
            }
        }
        If(test, yes, no) => {
            visit(test, line, Root::Other);
            roots(yes, line, visit);
            if let Some(no) = no {
                roots(no, line, visit);
            }
        }
        While(test, body) | Do(test, body) => {
            visit(test, line, Root::Other);
            roots(body, line, visit);
        }
        For(init, test, step, body) => {
            if let Some(init) = init {
                roots(init, line, visit);
            }
            for e in test.iter_mut().chain(step) {
                visit(e, line, Root::Other);
            }
            roots(body, line, visit);
        }
        Try {
            body,
            catches,
            finally,
        } => {
            roots(body, line, visit);
            for catch in catches {
                roots(&mut catch.body, line, visit);
            }
            if let Some(cleanup) = finally {
                roots(cleanup, line, visit);
            }
        }
        TypeSwitch { receiver, cases } => {
            visit(receiver, line, Root::Other);
            for (_, body) in cases {
                roots(body, line, visit);
            }
        }
        Break | Continue | Return(None) | Unreachable => {}
    }
}

pub(crate) fn expr(e: &mut Expr, statement: bool, visit: &mut impl FnMut(&mut Expr, bool)) {
    visit(e, statement);
    let mut child = |e: &mut Expr| expr(e, false, visit);
    use E::*;
    match &mut e.kind {
        Load(_) | Static(_) | Address(_) | Const(_) | Float(_) | Decimal(_) | String(_) | Null => {}
        Borrow(x)
        | Deref(x)
        | Widen(x)
        | Unary(_, x)
        | Length(x)
        | Field(x, _)
        | ObjectField(x, _)
        | AsInterface(x)
        | IsInstance(x, _) => child(x),
        Binary(_, a, b)
        | Sequence(a, b)
        | Index(a, b)
        | Item {
            receiver: a,
            index: b,
            ..
        }
        | Assign {
            target: a,
            value: b,
            ..
        } => {
            child(a);
            child(b);
        }
        Cell(base, indices) => {
            child(base);
            for index in indices {
                child(index);
            }
        }
        Choice(a, b, c) => {
            child(a);
            child(b);
            if let Some(c) = c {
                child(c);
            }
        }
        Matrix(extents, values) => {
            for v in extents.iter_mut().chain(values) {
                child(v);
            }
        }
        Array(a, items) | InstanceCall(_, a, items) => {
            child(a);
            items.iter_mut().for_each(child);
        }
        RecordCopy(base, fields) | Struct(Some(base), fields) => {
            child(base);
            for (_, e) in fields {
                child(e);
            }
        }
        Struct(None, fields) => {
            for (_, e) in fields {
                child(e);
            }
        }
        NewObject { args, fields, .. } => {
            args.iter_mut().for_each(&mut child);
            for (_, e) in fields {
                child(e);
            }
        }
        CollectionInit(a, items) => {
            child(a);
            for (_, args) in items {
                args.iter_mut().for_each(&mut child);
            }
        }
        Call(_, args) | Builtin(_, args) => args.iter_mut().for_each(child),
    }
}
