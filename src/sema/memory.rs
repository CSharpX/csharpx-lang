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
        match args {
            [] => Ok(Expr {
                ty,
                kind: E::Struct(None, vec![]),
            }),
            [src] | [src, _, _] => {
                let array = self.value_as(src, Type::Array(Box::new(Byte)))?;
                let memory = self.convert_memory(loc, array, ty)?;
                if args.len() == 1 {
                    Ok(memory)
                } else {
                    self.memory_method(loc, memory, "Slice", &args[1..])
                }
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
        let (operation, operands) = match (name, args) {
            ("Slice", [_] | [_, _]) => {
                let op = match (memory.ty.writable_memory(), args.len()) {
                    (true, 1) => "Tail",
                    (true, _) => "Range",
                    (false, 1) => "ReadTail",
                    (false, _) => "ReadRange",
                };
                let mut operands = vec![memory];
                for arg in args {
                    operands.push(self.value_as(arg, Int)?);
                }
                (op, operands)
            }
            ("CopyTo" | "TryCopyTo", [_]) | ("ToArray", []) => {
                let read = self.convert(loc, memory, Type::Struct(stdlib::BYTE_MEMORY.into()))?;
                let mut operands = vec![read];
                if let Some(dest) = args.first() {
                    operands
                        .push(self.value_as(dest, Type::Struct(stdlib::WRITABLE_MEMORY.into()))?);
                }
                (name, operands)
            }
            _ => bail!(
                "{loc}: error CSXX2030: invalid {0}.{name} call. Use Slice(int), Slice(int, int), ToArray(), CopyTo(Memory<byte>) or TryCopyTo(Memory<byte>)",
                memory.ty
            ),
        };
        self.memory_call(loc, operation, operands)
    }
}
