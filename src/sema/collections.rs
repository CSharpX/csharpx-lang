//! Bind the embedded collection library's indexers and private primitives.
use super::*;
use crate::{hir::Builtin, stdlib};

fn collection_type<'a>(loc: &Loc, ty: &'a Type) -> Result<&'a str> {
    if let Type::Class(name) = ty
        && stdlib::collection(name)
    {
        return Ok(name);
    }
    bail!("{loc}: error CSXX2010: '{ty}' is not an indexable collection")
}

fn indexable_type<'a>(loc: &Loc, ty: &'a Type) -> Result<&'a str> {
    if let Type::Class(name) = ty
        && stdlib::indexable_collection(name)
    {
        return Ok(name);
    }
    bail!("{loc}: error CSXX2010: '{ty}' is not an indexable collection")
}

impl<'a> Checker<'a> {
    pub(super) fn queue_operation(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        // The generic method signature has already checked the caller's
        // argument type. Forward the enclosing method's out parameter so
        // definite assignment sees the write even when the queue is empty.
        let mut values = vec![self.this(loc)?];
        let (op, ty) = match (name, args) {
            ("ChannelInit", [capacity]) => {
                values.push(self.value_as(capacity, Int)?);
                (Builtin::ChannelInit, Void)
            }
            ("ChannelBind", [reader]) => {
                values.push(self.expr(reader)?);
                (Builtin::ChannelBind, Void)
            }
            ("ChannelComplete", []) => (Builtin::ChannelComplete, Bool),
            ("ChannelRead" | "ChannelWrite" | "ChannelReadable" | "ChannelWritable", _) => {
                use crate::hir::ChannelOp;
                let op = match name {
                    "ChannelRead" => ChannelOp::Read,
                    "ChannelWrite" => ChannelOp::Write,
                    "ChannelReadable" => ChannelOp::Readable,
                    _ => ChannelOp::Writable,
                };
                for arg in args {
                    values.push(self.expr(arg)?);
                }
                (
                    Builtin::ChannelAsync(op),
                    self.definition.method.ret.clone(),
                )
            }
            ("QueuePush", [value, options @ ..]) => {
                values.push(self.expr(value)?);
                for arg in options {
                    values.push(self.expr(arg)?);
                }
                (Builtin::QueuePush, self.definition.method.ret.clone())
            }
            ("QueueLimit", [capacity]) => {
                values.push(self.value_as(capacity, Int)?);
                (Builtin::QueueLimit, Void)
            }
            ("QueueComplete", []) => (Builtin::QueueComplete, Void),
            ("QueuePop" | "QueuePeek", [arg, options @ ..]) => {
                let Some(output) = self.argument(arg)? else {
                    bail!("{loc}: missing queue output parameter");
                };
                ensure!(
                    matches!(output.ty, Type::ByRef(_, true)),
                    "{loc}: expected queue output parameter"
                );
                values.push(output);
                for arg in options {
                    values.push(self.expr(arg)?);
                }
                (
                    Builtin::QueueRead {
                        remove: name == "QueuePop",
                    },
                    Bool,
                )
            }
            ("QueueClear", []) => (Builtin::QueueClear { dispose: false }, Void),
            ("QueueDispose", []) => (Builtin::QueueClear { dispose: true }, Void),
            ("QueueSnapshot", []) => (Builtin::QueueSnapshot, self.definition.method.ret.clone()),
            _ => bail!("{loc}: invalid queue intrinsic '{name}'"),
        };
        Ok(Expr {
            ty,
            kind: E::Builtin(op, values),
        })
    }

    // Called only by compiler-supplied System templates and generated
    // record hashing. These primitives never enter user name lookup.
    pub(super) fn intrinsic(&mut self, loc: &Loc, name: &str, args: &[ast::Expr]) -> Result<Expr> {
        let values = args
            .iter()
            .map(|arg| self.expr(arg))
            .collect::<Result<Vec<_>>>()?;
        let (op, ty) = match (name, values.as_slice()) {
            ("FlatArrayView", [source, witness])
                if self.definition.class == stdlib::ARRAY_CLASS
                    && source.ty == Type::ArrayBase
                    && matches!(&witness.ty, Type::Array(element) if element.validation_witness() ||
                        (element.shareable_element() && !matches!(**element, Type::Enum(_) | Type::Char)) ||
                        (matches!(**element, Type::Struct(_)) && crate::native_abi::is_unmanaged_value(
                            element, self.layouts, &mut HashSet::new()))) =>
            {
                (Builtin::FlatArrayView, witness.ty.clone())
            }
            ("RectangularCopy", [source, lengths])
                if self.definition.class == stdlib::ARRAY_CLASS
                    && matches!(source.ty, Type::Array(_))
                    && matches!(&lengths.ty,Type::Array(element) if **element==Int) =>
            {
                (Builtin::RectangularCopy, Type::ArrayBase)
            }
            // Specialized at the closed key type. For these scalar types
            // equality costs one comparison and cannot call user code.
            ("DirectKey", [key]) => {
                let direct = matches!(
                    key.ty,
                    Bool | Char | SByte | Byte | Short | UShort | Int | UInt | Long | ULong
                );
                return Ok(constant(Bool, i64::from(direct)));
            }
            // A heterogeneous key must use virtual Object methods. Calling
            // the raw identity/hash operations here would lose boxed keys.
            ("Hash", [key]) if key.ty.object_root() && self.definition.class != stdlib::OBJECT => {
                let slot = self.locals.len();
                self.locals.push(key.ty.clone());
                let receiver = local(slot, key.ty.clone());
                let absent = null_test(receiver.clone(), true);
                let hash = self.invoke(loc, receiver, "GetHashCode", &[], false, None)?;
                let result = Expr {
                    ty: Int,
                    kind: E::Choice(
                        Box::new(absent),
                        Box::new(constant(Int, 0)),
                        Some(Box::new(hash)),
                    ),
                };
                return Ok(choices::sequence(slot, key.clone(), result));
            }
            ("Equal", [a, b]) if a.ty.object_root() && b.ty.object_root() => {
                let id = self.symbols[&(stdlib::OBJECT, "Equals")]
                    .iter()
                    .find(|(_, m)| !m.instance && m.params.len() == 2)
                    .expect("System.Object.Equals")
                    .0;
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Call(id, values),
                });
            }
            ("Hash", [_]) => (Builtin::Hash, Int),
            ("Equal", [left, right]) if left.ty == right.ty => (Builtin::Equal, Bool),
            ("Compare", [left, right]) if left.ty == right.ty => {
                if left.ty.validation_witness() {
                    return Ok(constant(Int, 0));
                }
                if left.ty.numeric()
                    || matches!(left.ty, Bool | Char | Type::String | Type::Enum(_))
                {
                    (Builtin::Compare, Int)
                } else if matches!(
                    &left.ty,
                    Type::Struct(s)
                        if self
                            .symbols
                            .get(&(ast::struct_members(s).as_str(), "CompareTo"))
                            .is_some_and(|g| {
                                g.iter().any(|(_, m)| {
                                    m.instance
                                        && m.access == ast::Access::Public
                                        && m.ret == Int
                                        && m.params.len() == 1
                                        && m.params[0].1 == left.ty
                                })
                            })
                ) {
                    let [_, rhs_ast] = args else { unreachable!() };
                    let mut vals = values;
                    let lhs = vals.remove(0);
                    return self.invoke(
                        loc,
                        lhs,
                        "CompareTo",
                        std::slice::from_ref(rhs_ast),
                        false,
                        None,
                    );
                } else if matches!(
                    &left.ty,
                    Type::Class(c)
                        if !self.contracts.is_com_type(c)
                            && self.contracts.chain(c).any(|owner| {
                                self.symbols.get(&(owner, "CompareTo")).is_some_and(|g| {
                                    g.iter().any(|(_, m)| {
                                        m.instance
                                            && m.access == ast::Access::Public
                                            && m.ret == Int
                                            && m.params.len() == 1
                                            && m.params[0].1 == left.ty
                                    })
                                })
                            })
                ) {
                    let elem_ty = left.ty.clone();
                    let Type::Class(c) = &elem_ty else {
                        unreachable!()
                    };
                    let (cmp_id, cmp_m) = self
                        .contracts
                        .chain(c)
                        .find_map(|owner| {
                            self.symbols.get(&(owner, "CompareTo")).and_then(|g| {
                                g.iter()
                                    .find(|(_, m)| {
                                        m.instance
                                            && m.access == ast::Access::Public
                                            && m.ret == Int
                                            && m.params.len() == 1
                                            && m.params[0].1 == elem_ty
                                    })
                                    .copied()
                            })
                        })
                        .unwrap();
                    let mut vals = values;
                    let lhs_val = vals.remove(0);
                    let rhs_val = vals.remove(0);
                    let l_slot = self.locals.len();
                    self.locals.push(elem_ty.clone());
                    let r_slot = self.locals.len();
                    self.locals.push(elem_ty.clone());
                    let l_null = null_test(local(l_slot, elem_ty.clone()), true);
                    let r_null = null_test(local(r_slot, elem_ty.clone()), true);
                    let call_cmp = self.instance_call(
                        local(l_slot, elem_ty.clone()),
                        cmp_id,
                        cmp_m,
                        vec![local(r_slot, elem_ty)],
                    );
                    let when_l_not_null = Expr {
                        ty: Int,
                        kind: E::Choice(
                            Box::new(r_null.clone()),
                            Box::new(constant(Int, 1)),
                            Some(Box::new(call_cmp)),
                        ),
                    };
                    let when_l_null = Expr {
                        ty: Int,
                        kind: E::Choice(
                            Box::new(r_null),
                            Box::new(constant(Int, 0)),
                            Some(Box::new(constant(Int, -1))),
                        ),
                    };
                    let full = Expr {
                        ty: Int,
                        kind: E::Choice(
                            Box::new(l_null),
                            Box::new(when_l_null),
                            Some(Box::new(when_l_not_null)),
                        ),
                    };
                    return Ok(choices::sequence(
                        l_slot,
                        lhs_val,
                        choices::sequence(r_slot, rhs_val, full),
                    ));
                } else {
                    let mut steps = values;
                    steps.push(Expr {
                        ty: Void,
                        kind: E::Builtin(
                            Builtin::Require(crate::hir::Requirement::Operation),
                            vec![
                                constant(Bool, 0),
                                Expr {
                                    ty: Type::String,
                                    kind: E::String(
                                        "Failed to compare two elements in the collection.".into(),
                                    ),
                                },
                            ],
                        ),
                    });
                    let mut iter = steps.into_iter();
                    let mut acc = iter.next().unwrap();
                    for s in iter {
                        acc = Expr {
                            ty: s.ty.clone(),
                            kind: E::Sequence(Box::new(acc), Box::new(s)),
                        };
                    }
                    return Ok(Expr {
                        ty: Int,
                        kind: E::Sequence(Box::new(acc), Box::new(constant(Int, 0))),
                    });
                }
            }
            ("DefaultValue", [value]) => (Builtin::DefaultValue, value.ty.clone()),
            (check, [condition, message])
                if condition.ty == Bool && matches!(message.kind, E::String(_)) =>
            {
                use crate::hir::Requirement;
                let exception = match check {
                    "RequireRange" => Requirement::Range,
                    "RequireArgument" => Requirement::Argument,
                    "RequireKey" => Requirement::Key,
                    "Require" => Requirement::Operation,
                    _ => bail!("{loc}: invalid collection intrinsic '{name}'"),
                };
                (Builtin::Require(exception), Void)
            }
            _ => bail!("{loc}: invalid collection intrinsic '{name}'"),
        };
        Ok(Expr {
            ty,
            kind: E::Builtin(op, values),
        })
    }

    // Each compiler-provided hook has a unique signature. Restrict lookup
    // to the embedded library before bypassing private member visibility.
    fn hook(&self, loc: &Loc, ty: &Type, name: &str) -> Result<Candidate<'a>> {
        let class = collection_type(loc, ty)?;
        let Some(&[method]) = self.symbols.get(&(class, name)).map(Vec::as_slice) else {
            bail!("{loc}: missing collection method '{class}.{name}'");
        };
        Ok(method)
    }

    pub(super) fn item(&self, loc: &Loc, receiver: Expr, index: Expr) -> Result<Expr> {
        let _ = indexable_type(loc, &receiver.ty)?;
        let (get, method) = self.hook(loc, &receiver.ty, "GetItem")?;
        let (set, _) = self.hook(loc, &receiver.ty, "SetItem")?;
        let index = self.convert_scalar(loc, index, method.params[0].1.clone())?;
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::Item {
                receiver: Box::new(receiver),
                index: Box::new(index),
                get,
                set,
            },
        })
    }

    pub(super) fn collection_init(
        &mut self,
        loc: &Loc,
        base: &ast::Expr,
        elements: &ast::Initializers,
    ) -> Result<Expr> {
        let object = self.expr(base)?;
        let name = if elements.by_index { "SetItem" } else { "Add" };
        let (id, method) = self.hook(loc, &object.ty, name)?;
        let mut calls = Vec::with_capacity(elements.entries.len());
        for entry in &elements.entries {
            ensure!(
                entry.len() == method.params.len(),
                "{}: error CSXX2008: '{}' expects {} arguments per initializer",
                entry[0].loc,
                method.name,
                method.params.len()
            );
            let args = entry
                .iter()
                .zip(&method.params)
                .map(|(value, (_, ty, _))| self.value_as(value, ty.clone()))
                .collect::<Result<_>>()?;
            calls.push((id, args));
        }
        Ok(Expr {
            ty: object.ty.clone(),
            kind: E::CollectionInit(Box::new(object), calls),
        })
    }

    pub(super) fn collection_call(
        &self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: Vec<Expr>,
    ) -> Result<Expr> {
        let (id, method) = self.hook(loc, &receiver.ty, name)?;
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::InstanceCall(id, Box::new(receiver), args),
        })
    }
}
