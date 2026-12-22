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
            // Specialized at the closed key type. For these scalar types
            // equality costs one comparison and cannot call user code.
            ("DirectKey", [key]) => {
                let direct = matches!(
                    key.ty,
                    Bool | Char | SByte | Byte | Short | UShort | Int | UInt | Long | ULong
                );
                return Ok(constant(Bool, i64::from(direct)));
            }
            ("Hash", [_]) => (Builtin::Hash, Int),
            ("Equal", [left, right]) if left.ty == right.ty => (Builtin::Equal, Bool),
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
        let index = self.convert(loc, index, method.params[0].1.clone())?;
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
