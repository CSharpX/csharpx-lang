//! Equality may transitively call user code. Make those calls visible before
//! GC, exception and reachability analysis, including inside generic libraries.
//! Run after body cache restoration so helper indices never enter the cache.
use super::*;
use crate::hir::{Builtin, walk::walk};

#[derive(Clone, Copy)]
struct Methods {
    equals: usize,
    hash: usize,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Operation {
    Operator,
    Equal,
    Hash,
}

pub(super) fn lower(
    functions: &mut Vec<Function>,
    symbols: &Symbols<'_>,
    layouts: &aggregates::Layouts<'_>,
    records: &HashSet<String>,
) -> Result<()> {
    let mut custom = HashMap::new();
    for (&(owner, method), overloads) in symbols {
        if method != "Equals" {
            continue;
        }
        let (ty, is_record) = if let Some(name) = ast::struct_owner(owner) {
            let is_rec = layouts
                .get(name.as_str())
                .is_some_and(|s| s.record.is_some());
            (Type::Struct(name), is_rec)
        } else if records.contains(owner) {
            (Type::Class(owner.into()), true)
        } else {
            continue;
        };
        if !is_record {
            let Some(&(equals, _)) = overloads.iter().find(|(_, m)| {
                m.instance
                    && m.ret == Bool
                    && matches!(m.params.as_slice(), [(_, p, n)] if *p == ty && n != "#other")
            }) else {
                continue;
            };
            let Some(hashes) = symbols.get(&(owner, "GetHashCode")) else {
                continue;
            };
            let Some(&(hash, _)) = hashes
                .iter()
                .find(|(_, m)| m.instance && m.ret == Int && m.params.is_empty())
            else {
                continue;
            };
            custom.insert(ty, Methods { equals, hash });
            continue;
        }
        let [(equals, method)] = overloads.as_slice() else {
            bail!("error CSXX2002: expected one typed Equals method on record '{ty}'");
        };
        if matches!(method.params.as_slice(), [(_, _, name)] if name == "#other") {
            continue;
        }
        let Some([(hash, _)]) = symbols.get(&(owner, "GetHashCode")).map(Vec::as_slice) else {
            bail!(
                "{}: error CSXX2002: expected one GetHashCode method on record '{ty}'",
                method.loc
            );
        };
        custom.insert(
            ty,
            Methods {
                equals: *equals,
                hash: *hash,
            },
        );
    }
    if custom.is_empty() && records.is_empty() {
        return Ok(());
    }
    // Every embedded record class is a call boundary, even for synthesized
    // equality. Never recursively expand its entire object graph in LLVM.
    let mut affected: HashSet<_> = custom.keys().cloned().collect();
    loop {
        let size = affected.len();
        for (&name, layout) in layouts {
            if layout.fields.iter().any(|(_, ty, _)| {
                matches!(ty, Type::Class(n) if records.contains(n)) || affected.contains(ty)
            }) {
                affected.insert(if records.contains(name) {
                    Type::Class(name.into())
                } else {
                    Type::Struct(name.into())
                });
            }
        }
        if affected.len() == size {
            break;
        }
    }
    if affected.is_empty() {
        return Ok(());
    }

    // Intern helpers on first use. Walking the appended helpers also lowers
    // nested fields and terminates on recursive types without inlining them.
    let mut helpers = HashMap::new();
    let mut pending = vec![];
    let mut i = 0;
    while i < functions.len() {
        let next = functions.len();
        walk(&mut functions[i].body, &mut |e, _| {
            let (receiver, operation) = match &e.kind {
                E::Builtin(Builtin::Equal, args) => (&args[0].ty, Operation::Equal),
                E::Builtin(Builtin::Hash, args) => (&args[0].ty, Operation::Hash),
                E::Binary(op, left, _) if matches!(op.as_str(), "==" | "!=") => {
                    (&left.ty, Operation::Operator)
                }
                _ => return,
            };
            let ty = match receiver {
                Type::ByRef(inner, _) => inner.as_ref(),
                ty => ty,
            };
            if !affected.contains(ty) {
                return;
            }
            let (Type::Class(name) | Type::Struct(name)) = ty else {
                unreachable!()
            };
            let id = *helpers
                .entry((receiver.clone(), operation))
                .or_insert_with(|| {
                    let id = next + pending.len();
                    pending.push(helper(
                        receiver,
                        ty,
                        operation,
                        layouts[name.as_str()],
                        custom.get(ty),
                    ));
                    id
                });
            e.kind = match std::mem::replace(&mut e.kind, E::Null) {
                E::Builtin(_, args) => E::Call(id, args),
                E::Binary(op, left, right) => {
                    let call = E::Call(id, vec![*left, *right]);
                    if op == "!=" {
                        E::Unary(
                            "!".into(),
                            Box::new(Expr {
                                ty: Bool,
                                kind: call,
                            }),
                        )
                    } else {
                        call
                    }
                }
                _ => unreachable!(),
            };
        });
        functions.append(&mut pending);
        i += 1;
    }
    Ok(())
}

fn binary(ty: Type, op: &str, a: Expr, b: Expr) -> Expr {
    Expr {
        ty,
        kind: E::Binary(op.into(), Box::new(a), Box::new(b)),
    }
}

fn guard(test: Expr, value: Expr) -> Stmt {
    Stmt::If(test, Box::new(Stmt::Return(Some(value))), None)
}

fn hash(value: Expr) -> Expr {
    Expr {
        ty: Int,
        kind: E::Builtin(Builtin::Hash, vec![value]),
    }
}

fn helper(
    receiver: &Type,
    ty: &Type,
    operation: Operation,
    layout: &ast::Struct,
    methods: Option<&Methods>,
) -> Function {
    let equal = operation != Operation::Hash;
    let ret = if equal { Bool } else { Int };
    let class = ty.reference();
    let left = || local(0, receiver.clone());
    let right = || local(1, ty.clone());
    let mut locals = vec![receiver.clone()];
    if equal {
        locals.push(ty.clone());
    }
    let mut body = vec![];
    if class {
        if operation == Operation::Equal && methods.is_some() {
            // EqualityComparer<T>.Default invokes typed Equals for any two
            // non-null references, even if both point to the same instance.
            body.push(guard(null_test(left(), true), null_test(right(), true)));
            body.push(guard(null_test(right(), true), constant(Bool, 0)));
        } else if equal {
            // The generated class operator is reference identity OR
            // (left is not null AND left.Equals(right)).
            body.push(guard(
                binary(Bool, "ref==", left(), right()),
                constant(Bool, 1),
            ));
            body.push(guard(null_test(left(), true), constant(Bool, 0)));
            if methods.is_none() {
                body.push(guard(null_test(right(), true), constant(Bool, 0)));
            }
        } else {
            // Preserve the collection's normal null-key fault. A missing
            // nested field is guarded separately and contributes a zero.
            body.push(guard(
                null_test(left(), true),
                hash(Expr {
                    ty: Null,
                    kind: E::Null,
                }),
            ));
        }
    }

    let result = if matches!(receiver, Type::ByRef(..)) {
        // A mutable struct location is captured before evaluating the other
        // operand, but its value is read only after that evaluation.
        let value = Expr {
            ty: ty.clone(),
            kind: E::Deref(Box::new(left())),
        };
        E::Builtin(Builtin::Equal, vec![value, right()])
    } else if let Some(methods) = methods {
        let method = if equal { methods.equals } else { methods.hash };
        let mut args = vec![];
        if equal {
            args.push(right());
        }
        if class {
            E::InstanceCall(method, Box::new(left()), args)
        } else {
            // An operator or collection comparison receives a copy. Only
            // direct instance calls can mutate the original struct receiver.
            args.insert(
                0,
                Expr {
                    ty: Type::ByRef(Box::new(ty.clone()), false),
                    kind: E::Address(0),
                },
            );
            E::Call(method, args)
        }
    } else {
        // Match the scalar LLVM path's FNV mixing, with short-circuit field
        // comparisons so a failed earlier comparison skips later user code.
        if !equal {
            locals.push(Int);
            body.push(Stmt::Expr(store(1, constant(Int, -2128831035))));
        }
        for (index, (_, field_type, _)) in layout.fields.iter().enumerate() {
            let field = |owner: Expr| Expr {
                ty: field_type.clone(),
                kind: if class {
                    E::ObjectField(Box::new(owner), index)
                } else {
                    E::Field(Box::new(owner), index)
                },
            };
            if equal {
                let same = Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::Equal, vec![field(left()), field(right())]),
                };
                let different = Expr {
                    ty: Bool,
                    kind: E::Unary("!".into(), Box::new(same)),
                };
                body.push(guard(different, constant(Bool, 0)));
            } else {
                let code = hash(field(left()));
                let code = if field_type.reference() {
                    Expr {
                        ty: Int,
                        kind: E::Choice(
                            Box::new(null_test(field(left()), true)),
                            Box::new(constant(Int, 0)),
                            Some(Box::new(code)),
                        ),
                    }
                } else {
                    code
                };
                let mixed = binary(Int, "^", local(1, Int), code);
                body.push(Stmt::Expr(store(
                    1,
                    binary(Int, "*", mixed, constant(Int, 16777619)),
                )));
            }
        }
        if equal { E::Const(1) } else { E::Load(1) }
    };
    body.push(Stmt::Return(Some(Expr {
        ty: ret.clone(),
        kind: result,
    })));
    Function {
        source: None,
        external: None,
        ffi: None,
        linker_section: None,
        separate_frame: false,
        ret,
        param_count: if equal { 2 } else { 1 },
        locals,
        local_names: vec![],
        body: Stmt::Block(body),
    }
}
