//! System.Object conversions keep managed references intact. Boxing copies a
//! non-ref-like value into a traced instance, unboxing requires the exact type.
use super::*;
use crate::{hir::Builtin, stdlib};

impl Type {
    pub(super) fn object_root(&self) -> bool {
        matches!(self, Self::Class(name) if name == stdlib::OBJECT)
    }
}

pub(super) fn test(value: Expr, target: &Type) -> Expr {
    // The second operand is a type witness. It never evaluates user code.
    let witness = Expr {
        ty: target.clone(),
        kind: E::Builtin(Builtin::DefaultValue, vec![]),
    };
    Expr {
        ty: Bool,
        kind: E::Builtin(Builtin::ObjectIs, vec![value, witness]),
    }
}

fn unbox(value: Expr, target: Type) -> Expr {
    Expr {
        ty: target,
        kind: E::Builtin(Builtin::UnboxValue, vec![value]),
    }
}

impl Checker<'_> {
    pub(super) fn boxable(&self, ty: &Type) -> bool {
        ty.value_pattern_subject()
            && !spans::contains_ref_like_type(ty, self.layouts)
            && !ty.native_buffer()
            && !ty.native_arena()
            && self
                .nullable_inner(ty)
                .is_none_or(|inner| !inner.native_buffer() && !inner.native_arena())
    }

    pub(super) fn object_pattern(&self, value: Expr, target: &Type) -> Option<Expr> {
        if !value.ty.object_root() {
            return None;
        }
        match target {
            Type::Array(_) | Type::Matrix(..) => Some(null_test(
                Expr {
                    ty: target.clone(),
                    kind: E::Builtin(Builtin::TryArrayCast, vec![value]),
                },
                false,
            )),
            Type::String | Type::ArrayBase => Some(test(value, target)),
            _ if self.boxable(target) && self.nullable_inner(target).is_none() => {
                Some(test(value, target))
            }
            _ => None,
        }
    }

    pub(super) fn object_cast(&mut self, value: Expr, target: &Type, is_as: bool) -> Option<Expr> {
        let slot = self.locals.len();
        let source = local(slot, value.ty.clone());
        let (ok, success, failure) = if let Some(inner) = self.nullable_inner(target) {
            if !self.boxable(&inner) {
                return None;
            }
            // (T?)null is empty, (T?)wrong throws. The as form returns an
            // empty nullable for both null and an incompatible payload.
            let present = if is_as {
                test(source.clone(), &inner)
            } else {
                null_test(source.clone(), false)
            };
            let full = Expr {
                ty: target.clone(),
                kind: E::Struct(
                    None,
                    vec![(0, unbox(source, inner)), (1, constant(Bool, 1))],
                ),
            };
            (present, full, E::Struct(None, vec![]))
        } else if self.boxable(target) {
            return Some(unbox(value, target.clone()));
        } else {
            let matches = self.object_pattern(source.clone(), target)?;
            let ok = if is_as {
                matches
            } else {
                Expr {
                    ty: Bool,
                    kind: E::Binary(
                        "||".into(),
                        Box::new(null_test(source.clone(), true)),
                        Box::new(matches),
                    ),
                }
            };
            let success = Expr {
                ty: target.clone(),
                kind: E::AsInterface(Box::new(source)),
            };
            let failure = if is_as {
                E::Null
            } else {
                E::Builtin(Builtin::InvalidCast, vec![])
            };
            (ok, success, failure)
        };
        let failed = Expr {
            ty: target.clone(),
            kind: failure,
        };
        let result = Expr {
            ty: target.clone(),
            kind: E::Choice(Box::new(ok), Box::new(success), Some(Box::new(failed))),
        };
        self.locals.push(value.ty.clone());
        Some(choices::sequence(slot, value, result))
    }
}

// Run after restoring the body cache and before record lowering. This keeps
// the set of boxed types local to this compilation. HIR calls for record
// equality participate in the normal exception and GC reachability analysis.
pub(super) fn lower(
    definitions: &[Definition],
    functions: &mut [Function],
    contracts: &interfaces::Contracts,
    expansion: &crate::generics::Expansion,
) {
    let mut seen = HashSet::new();
    let mut payloads = Vec::new();
    let mut arrays = Vec::new();
    for f in &mut *functions {
        crate::hir::walk::walk(&mut f.body, &mut |e, _| {
            if let E::Builtin(op @ (Builtin::BoxValue | Builtin::EraseArray), args) = &e.kind {
                let source = &args[0].ty;
                let ty = expansion
                    .nullable_inner(source)
                    .unwrap_or_else(|| source.clone());
                if seen.insert(ty.clone()) {
                    if matches!(op, Builtin::BoxValue) {
                        payloads.push(ty);
                    } else {
                        arrays.push(ty);
                    }
                }
            }
        });
    }
    let this = local(0, Type::Class(stdlib::OBJECT.into()));
    let other = local(1, this.ty.clone());
    let text = |t: &Type| Expr {
        ty: Type::String,
        kind: E::String(expansion.runtime_type_name(t)),
    };
    let guard = |condition, expr| Stmt::If(condition, Box::new(Stmt::Return(Some(expr))), None);
    for (d, f) in definitions.iter().zip(functions) {
        if d.class != stdlib::OBJECT || !d.method.instance {
            continue;
        }
        let mut body = Vec::new();
        for ty in &payloads {
            let value = unbox(this.clone(), ty.clone());
            let result = match d.method.name.as_str() {
                "Equals" => {
                    let equal = Expr {
                        ty: Bool,
                        kind: E::Builtin(
                            Builtin::Equal,
                            vec![value, unbox(other.clone(), ty.clone())],
                        ),
                    };
                    Expr {
                        ty: Bool,
                        kind: E::Binary(
                            "&&".into(),
                            Box::new(test(other.clone(), ty)),
                            Box::new(equal),
                        ),
                    }
                }
                "GetHashCode" => Expr {
                    ty: Int,
                    kind: E::Builtin(Builtin::Hash, vec![value]),
                },
                "ToString" if ty.printable() => Expr {
                    ty: Type::String,
                    kind: E::Builtin(Builtin::ScalarText, vec![value]),
                },
                "ToString" => text(ty),
                _ => continue,
            };
            body.push(guard(test(this.clone(), ty), result));
        }
        if d.method.name == "ToString" {
            body.push(guard(
                test(this.clone(), &Type::String),
                Expr {
                    ty: Type::String,
                    kind: E::AsInterface(Box::new(this.clone())),
                },
            ));
            for array in &arrays {
                let cast = Expr {
                    ty: array.clone(),
                    kind: E::Builtin(Builtin::TryArrayCast, vec![this.clone()]),
                };
                body.push(guard(null_test(cast, false), text(array)));
            }
            let cases = contracts
                .concrete
                .iter()
                .filter(|(_, name)| contracts.derives(name, stdlib::OBJECT))
                .map(|(_, name)| {
                    (
                        name.clone(),
                        Stmt::Return(Some(text(&Type::Class(name.clone())))),
                    )
                })
                .collect();
            body.push(Stmt::TypeSwitch {
                receiver: this.clone(),
                cases,
            });
        } else {
            body.push(std::mem::replace(&mut f.body, Stmt::Unreachable));
        }
        f.body = Stmt::Block(body);
    }
}
