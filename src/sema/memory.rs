//! Long-lived byte ranges contain only ordinary managed data. A Span
//! exists only after a synchronous borrow, never inside a Memory value.
use super::*;
use crate::stdlib;

impl Type {
    pub(crate) fn byte_memory(&self) -> bool {
        matches!(self, Self::Struct(n) if matches!(n.as_str(), stdlib::WRITABLE_MEMORY | stdlib::BYTE_MEMORY))
    }

    pub(crate) fn writable_memory(&self) -> bool {
        matches!(self, Self::Struct(n) if n == stdlib::WRITABLE_MEMORY)
    }

    pub(crate) fn memory_of(&self, from: &Type) -> bool {
        self.byte_memory()
            && (*from == Null
                || matches!(from, Type::Array(t) if **t == Byte)
                || !self.writable_memory() && from.writable_memory())
    }
}

impl Checker<'_> {
    // Resolve private, non-overloaded library helpers by their unspellable
    // owner. Preserve each expression once, in source evaluation order.
    fn memory_call(&self, loc: &Loc, name: &str, args: Vec<Expr>) -> Result<Expr> {
        let Some([(id, method)]) = self
            .symbols
            .get(&(stdlib::MEMORY_OPS, name))
            .map(Vec::as_slice)
        else {
            bail!("{loc}: missing memory operation '{name}'");
        };
        ensure!(
            method
                .params
                .iter()
                .map(|(_, t, _)| t)
                .eq(args.iter().map(|a| &a.ty)),
            "{loc}: incompatible memory operation '{name}'"
        );
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::Call(*id, args),
        })
    }

    pub(super) fn convert_memory(&self, loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
        let memory = if value.ty.writable_memory() {
            value
        } else {
            self.memory_call(
                loc,
                "Wrap",
                vec![convert(loc, value, Type::Array(Box::new(Byte)))?],
            )?
        };
        if ty.writable_memory() {
            Ok(memory)
        } else {
            self.memory_call(loc, "Freeze", vec![memory])
        }
    }

    pub(super) fn construct_memory(
        &mut self,
        loc: &Loc,
        ty: Type,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let bytes = Type::Array(Box::new(Byte));
        match args.len() {
            0 => Ok(Expr {
                ty,
                kind: E::Struct(None, vec![]),
            }),
            1 => {
                let (mut vals, prefix) =
                    self.evaluate_fixed_args(&ty.to_string(), args, &[("array", bytes)])?;
                let memory = self.convert_memory(loc, vals.remove(0), ty)?;
                Ok(Self::with_prefix(prefix, memory))
            }
            3 => {
                let (mut vals, prefix) = self.evaluate_fixed_args(
                    &ty.to_string(),
                    args,
                    &[("array", bytes), ("start", Int), ("length", Int)],
                )?;
                let op = if ty.writable_memory() {
                    "Range"
                } else {
                    "ReadRange"
                };
                let memory = self.convert_memory(loc, vals.remove(0), ty)?;
                let mut operands = vec![memory];
                operands.extend(vals);
                let sliced = self.memory_call(loc, op, operands)?;
                Ok(Self::with_prefix(prefix, sliced))
            }
            _ => bail!("{loc}: error CSXX2030: expected {ty}(byte[]) or {ty}(byte[], int, int)"),
        }
    }

    pub(super) fn memory_property(&self, loc: &Loc, memory: Expr, name: &str) -> Result<Expr> {
        if name == "Span" {
            let method = if memory.ty.writable_memory() {
                "Borrow"
            } else {
                "ReadBorrow"
            };
            return self.memory_call(loc, method, vec![memory]);
        }
        if matches!(name, "Length" | "IsEmpty") {
            return self.view_property(loc, memory, name);
        }
        bail!(
            "{loc}: error CSXX2030: '{}' exposes Length, IsEmpty and Span",
            memory.ty
        )
    }

    pub(super) fn owner_memory(&self, loc: &Loc, owner: Expr) -> Result<Expr> {
        let Some([(id, method)]) = self
            .symbols
            .get(&(stdlib::BYTE_MEMORY_OWNER, "GetMemory"))
            .map(Vec::as_slice)
        else {
            bail!("{loc}: missing memory owner accessor")
        };
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::InstanceCall(*id, Box::new(owner), vec![]),
        })
    }

    pub(super) fn memory_method(
        &mut self,
        loc: &Loc,
        memory: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let callee = format!("{}.{name}", memory.ty);
        let (operation, operands, steps) = match (name, args.len()) {
            ("Slice", 1 | 2) => {
                let op = match (memory.ty.writable_memory(), args.len()) {
                    (true, 1) => "Tail",
                    (true, _) => "Range",
                    (false, 1) => "ReadTail",
                    (false, _) => "ReadRange",
                };
                let slice_params: &[(&str, Type)] = if args.len() == 1 {
                    &[("start", Int)]
                } else {
                    &[("start", Int), ("length", Int)]
                };
                let (vals, arg_prefix) = self.evaluate_fixed_args(&callee, args, slice_params)?;
                let mut steps = Vec::new();
                let memory = if arg_prefix.is_some() {
                    self.hoist_value(loc, memory, &mut steps)
                } else {
                    memory
                };
                if let Some(p) = arg_prefix {
                    steps.push(p);
                }
                let mut operands = vec![memory];
                operands.extend(vals);
                (op, operands, steps)
            }
            ("CopyTo" | "TryCopyTo", 1) => {
                let (vals, arg_prefix) = self.evaluate_fixed_args(
                    &callee,
                    args,
                    &[("destination", Type::Struct(stdlib::WRITABLE_MEMORY.into()))],
                )?;
                let mut steps = Vec::new();
                let read = self.convert(loc, memory, Type::Struct(stdlib::BYTE_MEMORY.into()))?;
                let read = if arg_prefix.is_some() {
                    self.hoist_value(loc, read, &mut steps)
                } else {
                    read
                };
                if let Some(p) = arg_prefix {
                    steps.push(p);
                }
                let mut operands = vec![read];
                operands.extend(vals);
                (name, operands, steps)
            }
            ("ToArray", 0) => {
                let read = self.convert(loc, memory, Type::Struct(stdlib::BYTE_MEMORY.into()))?;
                (name, vec![read], Vec::new())
            }
            _ => bail!(
                "{loc}: error CSXX2030: invalid {0}.{name} call. Use Slice(int), Slice(int, int), ToArray(), CopyTo(Memory<byte>) or TryCopyTo(Memory<byte>)",
                memory.ty
            ),
        };
        let call = self.memory_call(loc, operation, operands)?;
        Ok(Self::with_prefix(Self::chain_steps(steps), call))
    }
}
