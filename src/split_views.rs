//! Elide numeric substrings when a split array cannot escape its local slot.
//! Inspect resolved HIR, including exception paths, before changing any uses.
use crate::hir::{Builtin as B, Expr, ExprKind as E, Program, Stmt, Type};

#[derive(Default, Clone)]
struct Uses {
    references: usize,
    definitions: usize,
    reads: usize,
    parses: usize,
}

fn definition(e: &Expr, statement: bool) -> Option<usize> {
    if statement
        && let E::Assign {
            target,
            value,
            op: None,
            ..
        } = &e.kind
        && let E::Load(slot) = target.kind
        && let E::Builtin(B::Split, args) = &value.kind
        && matches!(&args[1].kind, E::String(s) if s.len() == 1)
    {
        return Some(slot);
    }
    None
}

// Only consume an element directly into an integer parser or as the
// string value of an assignment. Element addresses are never eligible.
fn read(e: &Expr) -> Option<(usize, B)> {
    let (elem, op) = match &e.kind {
        E::Length(base) => {
            if let E::Load(slot) = base.kind {
                return Some((slot, B::ViewLength));
            }
            return None;
        }
        E::Builtin(B::Parse, args) if matches!(e.ty, Type::Int | Type::Byte | Type::Long) => {
            (&args[0], B::ViewInteger)
        }
        E::Assign {
            value, op: None, ..
        } if value.ty == Type::String => (value.as_ref(), B::ViewText),
        _ => return None,
    };
    if let E::Index(base, _) = &elem.kind
        && let E::Load(slot) = base.kind
    {
        return Some((slot, op));
    }
    None
}

pub fn optimize(program: &mut Program) {
    for f in &mut program.functions {
        if !f
            .locals
            .iter()
            .any(|ty| matches!(ty, Type::Array(t) if **t == Type::String))
        {
            continue;
        }
        let mut uses = vec![Uses::default(); f.locals.len()];
        walk(&mut f.body, &mut |e, statement| {
            if let E::Load(i) | E::Address(i) = e.kind {
                uses[i].references += 1;
            }
            if let Some(slot) = definition(e, statement) {
                uses[slot].definitions += 1;
            }
            if let Some((slot, op)) = read(e) {
                uses[slot].reads += 1;
                uses[slot].parses += usize::from(matches!(op, B::ViewInteger));
            }
        });
        let eligible = |slot: usize| {
            let u = &uses[slot];
            slot >= f.param_count
                && u.definitions == 1
                && u.parses > 0
                && u.references == u.reads + 1
        };
        if !(0..uses.len()).any(eligible) {
            continue;
        }
        walk(&mut f.body, &mut |e, statement| {
            if definition(e, statement).is_some_and(eligible)
                && let E::Assign { value, .. } = &mut e.kind
                && let E::Builtin(op, _) = &mut value.kind
            {
                *op = B::SplitView;
            }
            let Some((slot, op)) = read(e) else {
                return;
            };
            if !eligible(slot) {
                return;
            }
            let dst = if let E::Assign { value, .. } = &mut e.kind {
                &mut **value
            } else {
                e
            };
            let args = match std::mem::replace(&mut dst.kind, E::Null) {
                E::Length(a) => vec![*a],
                E::Index(a, i) => vec![*a, *i],
                E::Builtin(B::Parse, mut args) => {
                    let E::Index(a, i) = args.remove(0).kind else {
                        unreachable!()
                    };
                    vec![*a, *i]
                }
                _ => unreachable!(),
            };
            dst.kind = E::Builtin(op, args);
        });
    }
}

// An assignment used as an expression can itself escape. Only a complete
// expression statement is allowed to define a view, even inside a loop.
fn walk(s: &mut Stmt, visit: &mut impl FnMut(&mut Expr, bool)) {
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
        Break | Continue | Return(None) | Unreachable => {}
    }
}

fn expr(e: &mut Expr, statement: bool, visit: &mut impl FnMut(&mut Expr, bool)) {
    visit(e, statement);
    let mut child = |e: &mut Expr| expr(e, false, visit);
    use E::*;
    match &mut e.kind {
        Load(_) | Address(_) | Const(_) | Float(_) | String(_) | Null => {}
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
        Struct(fields) => {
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
