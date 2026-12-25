//! Visit every expression in the statement tree, including catches and cleanup.
//! The flag marks the outermost expression of an expression statement.
use super::{Expr, ExprKind as E, Stmt};

pub(crate) fn walk(s: &mut Stmt, visit: &mut impl FnMut(&mut Expr, bool)) {
    use Stmt::*;
    match s {
        Throw(e) | Return(Some(e)) => expr(e, false, visit),
        Expr(e) => expr(e, true, visit),
        Located(_, inner) => walk(inner, visit),
        Block(items) => {
            for item in items {
                walk(item, visit);
            }
        }
        If(test, yes, no) => {
            expr(test, false, visit);
            walk(yes, visit);
            if let Some(no) = no {
                walk(no, visit);
            }
        }
        While(test, body) | Do(test, body) => {
            expr(test, false, visit);
            walk(body, visit);
        }
        For(init, test, step, body) => {
            if let Some(init) = init {
                walk(init, visit);
            }
            for e in test.iter_mut().chain(step) {
                expr(e, false, visit);
            }
            walk(body, visit);
        }
        Try {
            body,
            catches,
            finally,
        } => {
            walk(body, visit);
            for catch in catches {
                walk(&mut catch.body, visit);
            }
            if let Some(cleanup) = finally {
                walk(cleanup, visit);
            }
        }
        TypeSwitch { receiver, cases } => {
            expr(receiver, false, visit);
            for (_, body) in cases {
                walk(body, visit);
            }
        }
        Break | Continue | Return(None) | Unreachable => {}
    }
}

fn expr(e: &mut Expr, statement: bool, visit: &mut impl FnMut(&mut Expr, bool)) {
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
        Cell(a, b, c) => {
            child(a);
            child(b);
            child(c);
        }
        Choice(a, b, c) => {
            child(a);
            child(b);
            if let Some(c) = c {
                child(c);
            }
        }
        Matrix(a, b, items) => {
            child(a);
            child(b);
            items.iter_mut().for_each(child);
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
