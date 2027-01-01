//! Conservative slot facts for scalar vector and span indexing. Walk the
//! resolved tree including exceptional control flow and nested calls.
//! Aliasing the payload is fine. Aliasing the variable that names it is not.
use super::{Builtin, Expr, ExprKind as E, Function, Stmt, Type, walk::walk};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Other,
    Vector,
    Span,
    Counter,
}

#[derive(Default, Debug, Clone)]
pub(crate) struct Facts {
    slots: Vec<Role>,
    small_scanner: bool,
}

pub(crate) struct ByteComparison {
    pub index: usize,
    pub count: usize,
    pub inputs: [(usize, Option<usize>); 2],
}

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
        Stmt::TypeSwitch { cases, .. } => cases.iter().any(|(_, b)| has_loop(b)),
        Stmt::Located(_, inner) => has_loop(inner),
        _ => false,
    }
}

fn ref_element(t: &Type) -> bool {
    matches!(
        t,
        Type::Class(_)
            | Type::String
            | Type::Array(_)
            | Type::Matrix(_, _)
            | Type::ArrayBase
            | Type::Task(_)
    )
}

fn vector(t: &Type) -> bool {
    matches!(
        t,
        Type::Array(item)
            if item.shareable_element()
                || ref_element(item)
                || (!item.span_view() && matches!(**item, Type::Struct(_)))
    )
}

pub(crate) fn analyze(function: &mut Function, slices: &std::collections::HashSet<usize>) -> Facts {
    // Avoid constructing a descriptor for a one-off array lookup.
    if !function.locals.iter().any(|t| vector(t) || t.span_view()) {
        return Facts::default();
    }
    let looped = has_loop(&function.body);
    let mut uses = vec![Use::default(); function.locals.len()];
    let mut expressions = 0;
    let mut leaf = true;
    walk(&mut function.body, &mut |e, statement| {
        expressions += 1;
        match &e.kind {
            E::Call(id, _) if slices.contains(id) => {}
            E::Call(..)
            | E::InstanceCall(..)
            | E::CollectionInit(..)
            | E::Item { .. }
            | E::Builtin(Builtin::StackBytes(_), _) => leaf = false,
            E::NewObject {
                constructor: Some(_),
                ..
            } if !matches!(&e.ty, Type::Class(n) if n.starts_with("System.") && n.ends_with("Exception")) => {
                leaf = false
            }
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
        }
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
    let small_scanner = leaf
        && expressions <= 128
        && function.param_count <= 6
        && function.locals.len() <= 16
        && matches!(
            function.ret,
            Type::Char
                | Type::SByte
                | Type::Byte
                | Type::Short
                | Type::UShort
                | Type::Int
                | Type::UInt
                | Type::Long
                | Type::ULong
        )
        && roles[..function.param_count]
            .iter()
            .enumerate()
            .any(|(i, r)| {
                matches!(r, Role::Span)
                    || (matches!(r, Role::Vector)
                        && matches!(&function.locals[i], Type::Array(item) if item.shareable_element()))
            });
    Facts {
        slots: if looped { roles } else { Vec::new() },
        small_scanner,
    }
}

fn expression(mut s: &Stmt) -> Option<&Expr> {
    loop {
        match s {
            Stmt::Located(_, inner) => s = inner,
            Stmt::Block(items) if items.len() == 1 => s = &items[0],
            Stmt::Expr(e) => return Some(e),
            _ => return None,
        }
    }
}

fn advance(e: &Expr, index: usize, step: &str) -> bool {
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
        Some(op) if op.strip_prefix("checked").unwrap_or(op) == step => {
            matches!(value.kind, E::Const(1))
        }
        None => matches!(&value.kind, E::Binary(op, a, b)
            if op.strip_prefix("checked").unwrap_or(op) == step && local(a) == Some(index) && matches!(b.kind, E::Const(1))),
        _ => false,
    }
}

pub(crate) fn slice_helper(f: &Function) -> bool {
    f.source.as_ref().is_some_and(|(name, _)| {
        matches!(
            name.as_str(),
            "System.#ByteViewOps.Range" | "System.#ByteViewOps.Tail"
        )
    })
}

pub(crate) fn utf8_helper(f: &Function) -> bool {
    f.source.as_ref().is_some_and(|(name, loc)| {
        loc.file == std::path::Path::new("stdlib/Utf8Parser.csxx")
            && name == "System.Buffers.Text.Utf8Parser.TryParse"
    })
}

impl Facts {
    pub(crate) fn slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, &role)| (role == Role::Vector).then_some(i))
    }

    pub(crate) fn vector(&self, e: &Expr) -> Option<usize> {
        local(e).filter(|&slot| self.slots.get(slot) == Some(&Role::Vector))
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
        let E::Assign {
            target,
            op: None,
            value,
            ..
        } = &expression(init?)?.kind
        else {
            return None;
        };
        let index = local(target)?;
        let E::Binary(op, left, right) = &test?.kind else {
            return None;
        };
        if self.slots.get(index)? != &Role::Counter || local(left) != Some(index) {
            return None;
        }
        let slot = if matches!(value.kind, E::Const(0)) && advance(step?, index, "+") {
            match op.as_str() {
                "<" => self.length(right)?,
                "<=" => self.last(right)?,
                _ => return None,
            }
        } else if op == ">=" && matches!(right.kind, E::Const(0)) && advance(step?, index, "-") {
            self.last(value)?
        } else {
            return None;
        };
        Some((slot, index))
    }

    fn last(&self, e: &Expr) -> Option<usize> {
        let E::Binary(op, length, one) = &e.kind else {
            return None;
        };
        if !matches!(op.as_str(), "-" | "checked-") || !matches!(one.kind, E::Const(1)) {
            return None;
        }
        self.length(length)
    }

    fn length(&self, e: &Expr) -> Option<usize> {
        match &e.kind {
            E::Length(array) => self.vector(array),
            // The compiler verifies the four-field Span layout, including
            // its read-only Count at index 2, before emitting any function.
            E::Field(view, 2) => local(view).filter(|&i| self.slots.get(i) == Some(&Role::Span)),
            _ => None,
        }
    }

    pub(crate) fn inline(&self, f: &Function) -> bool {
        self.small_scanner
            || slice_helper(f)
            || utf8_helper(f)
            || f.source.as_ref().is_some_and(|(name, loc)| {
                loc.file == std::path::Path::new("stdlib/Dictionary.csxx")
                    && matches!(
                        name.rsplit('.').next(),
                        Some("TryGetValue" | "ContainsKey" | "Find" | "GetItem")
                    )
            })
    }

    // Recognize only a comparison of two byte elements, allowing an
    // independent offset on either side. No calls or indirect reads.
    fn byte_input(&self, e: &Expr, i: usize) -> Option<(usize, Option<usize>)> {
        let e = match &e.kind {
            E::Widen(a) => a.as_ref(),
            _ => e,
        };
        let E::Index(array, ix) = &e.kind else {
            return None;
        };
        if e.ty != Type::Byte {
            return None;
        }
        let array = self.vector(array)?;
        if local(ix) == Some(i) {
            return Some((array, None));
        }
        let E::Binary(op, left, right) = &ix.kind else {
            return None;
        };
        if !matches!(op.as_str(), "+" | "checked+") {
            return None;
        }
        let other = match (local(left)?, local(right)?) {
            (a, b) if a == i && b != i => b,
            (a, b) if b == i && a != i => a,
            _ => return None,
        };
        Some((array, Some(other)))
    }

    pub(crate) fn byte_comparison(&self, test: &Expr, body: &Stmt) -> Option<ByteComparison> {
        let E::Binary(and, bound, compare) = &test.kind else {
            return None;
        };
        let E::Binary(lt, index, count) = &bound.kind else {
            return None;
        };
        let E::Binary(eq, a, b) = &compare.kind else {
            return None;
        };
        if and != "&&" || lt != "<" || eq != "==" || index.ty != Type::Int || count.ty != Type::Int
        {
            return None;
        }
        let index = local(index)?;
        let count = local(count)?;
        if self.slots.get(index)? != &Role::Counter
            || count == index
            || !advance(expression(body)?, index, "+")
        {
            return None;
        }
        Some(ByteComparison {
            index,
            count,
            inputs: [self.byte_input(a, index)?, self.byte_input(b, index)?],
        })
    }
}
