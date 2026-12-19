//! Conservative slot facts for scalar vector and span indexing. Walk the
//! resolved tree including exceptional control flow and nested calls.
//! Aliasing the payload is fine. Aliasing the variable that names it is not.
use super::{Expr, ExprKind as E, Function, Stmt, Type, walk::walk};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Other,
    Vector,
    Span,
    Counter,
}

#[derive(Default, Debug, Clone)]
pub(crate) struct Facts(Vec<Role>);

#[derive(Default, Clone)]
struct Use {
    indexed: bool,
    writes: usize,
    escaped: bool,
}

fn local(e: &Expr) -> Option<usize> {
    if let E::Load(i) = e.kind {
        Some(i)
    } else {
        None
    }
}

// A store through a struct field also modifies the struct's storage.
// Writing an element does not rebind its array or span.
fn storage(mut e: &Expr) -> Option<usize> {
    while let E::Field(owner, _) = &e.kind {
        e = owner;
    }
    local(e)
}

fn has_loop(s: &Stmt) -> bool {
    match s {
        Stmt::For(..) | Stmt::While(..) | Stmt::Do(..) => true,
        Stmt::Try {
            body,
            catches,
            finally,
        } => {
            has_loop(body)
                || catches.iter().any(|c| has_loop(&c.body))
                || finally.as_deref().is_some_and(has_loop)
        }
        Stmt::Block(stmts) => stmts.iter().any(has_loop),
        Stmt::If(_, yes, no) => has_loop(yes) || no.as_deref().is_some_and(has_loop),
        Stmt::Located(_, inner) => has_loop(inner),
        _ => false,
    }
}

fn vector(t: &Type) -> bool {
    matches!(t, Type::Array(item) if item.shareable_element())
}

pub(crate) fn analyze(function: &mut Function) -> Facts {
    // Avoid constructing a descriptor for a one-off array lookup.
    if !function.locals.iter().any(|t| vector(t) || t.span_view()) || !has_loop(&function.body) {
        return Facts::default();
    }
    let mut uses = vec![Use::default(); function.locals.len()];
    walk(&mut function.body, &mut |e, statement| match &e.kind {
        E::Index(a, i) if !matches!(i.kind, E::Const(_)) => {
            if let Some(slot) = local(a) {
                uses[slot].indexed = true;
            }
        }
        E::Assign { target, op, .. } => {
            if let Some(slot) = storage(target) {
                uses[slot].writes += 1;
                if local(target).is_none()
                    || ((vector(&target.ty) || target.ty.span_view())
                        && (!statement || op.is_some()))
                {
                    uses[slot].escaped = true;
                }
            }
        }
        E::Address(slot) => uses[*slot].escaped = true,
        E::Borrow(target) => {
            if let Some(slot) = storage(target) {
                uses[slot].escaped = true;
            }
        }
        _ => {}
    });
    let mut roles = vec![Role::Other; uses.len()];
    for (id, u) in uses.iter().enumerate() {
        if u.escaped {
            continue;
        }
        let ty = &function.locals[id];
        if *ty == Type::Int && u.writes == 2 {
            // If a loop accounts for both assignments, nothing else
            // (including a nested statement or finally) writes this slot.
            roles[id] = Role::Counter;
        } else if u.indexed && u.writes == usize::from(id >= function.param_count) {
            if vector(ty) {
                roles[id] = Role::Vector;
            } else if ty.span_view() {
                roles[id] = Role::Span;
            }
        }
    }
    Facts(roles)
}

fn initializer(mut s: &Stmt) -> Option<usize> {
    while let Stmt::Located(_, inner) = s {
        s = inner;
    }
    let Stmt::Expr(e) = s else { return None };
    let E::Assign {
        target,
        op: None,
        value,
        ..
    } = &e.kind
    else {
        return None;
    };
    local(target).filter(|_| matches!(value.kind, E::Const(0)))
}

fn advance(e: &Expr, index: usize) -> bool {
    let E::Assign {
        target, op, value, ..
    } = &e.kind
    else {
        return false;
    };
    if local(target) != Some(index) {
        return false;
    }
    match op.as_deref() {
        Some("+" | "checked+") => matches!(value.kind, E::Const(1)),
        None => matches!(&value.kind, E::Binary(op, a, b)
            if matches!(op.as_str(), "+" | "checked+") && local(a) == Some(index) && matches!(b.kind, E::Const(1))),
        _ => false,
    }
}

impl Facts {
    pub(crate) fn slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, &role)| (role == Role::Vector).then_some(i))
    }

    pub(crate) fn vector(&self, e: &Expr) -> Option<usize> {
        local(e).filter(|&slot| self.0.get(slot) == Some(&Role::Vector))
    }

    // The guard and step may only read the matching counter and vector.
    // The sole assignment to a local vector precedes its first length read
    // by definite assignment. A by-value parameter has no assignments.
    pub(crate) fn for_range(
        &self,
        init: Option<&Stmt>,
        test: Option<&Expr>,
        step: Option<&Expr>,
    ) -> Option<(usize, usize)> {
        let index = initializer(init?)?;
        if self.0.get(index)? != &Role::Counter || !advance(step?, index) {
            return None;
        }
        let E::Binary(op, left, right) = &test?.kind else {
            return None;
        };
        if op != "<" || local(left) != Some(index) {
            return None;
        }
        let slot = match &right.kind {
            E::Length(array) => self.vector(array)?,
            // The compiler verifies the four-field Span layout, including
            // its read-only Count at index 2, before emitting any function.
            E::Field(view, 2) => local(view).filter(|&i| self.0.get(i) == Some(&Role::Span))?,
            _ => return None,
        };
        Some((slot, index))
    }
}
