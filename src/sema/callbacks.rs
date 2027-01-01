//! Marshal.GetFunctionPointerForDelegate uses the delegate's nominal
//! Invoke method. Ordinary interfaces with that spelling are not delegates.
use super::*;

fn native_scalar(ty: &Type) -> bool {
    matches!(
        ty,
        SByte
            | Byte
            | Short
            | UShort
            | Int
            | UInt
            | Long
            | ULong
            | Float
            | Double
            | Type::Enum(_)
            | Type::Pointer(_)
    ) || matches!(ty, Type::Struct(name) if matches!(name.as_str(),crate::stdlib::INT_PTR | crate::stdlib::UINT_PTR))
}

impl Checker<'_> {
    pub(super) fn delegate_pointer(
        &mut self,
        loc: &Loc,
        args: &[ast::Expr],
        explicit: Option<&[Type]>,
    ) -> Result<Expr> {
        let [argument] = args else {
            bail!(
                "{loc}: error CSXX2011: Marshal.GetFunctionPointerForDelegate expects one delegate"
            );
        };
        let mut value = self.expr(argument)?;
        if value.ty == Null && explicit.is_none() {
            return Ok(Expr {
                ty: Type::Struct(crate::stdlib::INT_PTR.into()),
                kind: E::Builtin(crate::hir::Builtin::DelegatePtr(None), vec![value]),
            });
        }
        let target = if let Some(types) = explicit {
            let [target] = types else {
                bail!("{loc}: error CSXX2011: supply exactly one delegate type");
            };
            ensure!(
                self.implicit(&value.ty, target) || value.ty == Null,
                "{loc}: error CSXX2011: delegate type mismatch"
            );
            value = self.convert(loc, value, target.clone())?;
            target
        } else {
            &value.ty
        };
        let Type::Class(name) = target else {
            bail!("{loc}: error CSXX2011: a named delegate is required");
        };
        ensure!(
            self.contracts.delegates.contains(name),
            "{loc}: error CSXX2011: '{name}' is not a delegate type"
        );
        let invoke = if self.expansion.closed_args(name).is_empty() {
            let Some(&[(id, m)]) = self
                .symbols
                .get(&(name.as_str(), "Invoke"))
                .map(Vec::as_slice)
            else {
                bail!("{loc}: error CSXX2011: invalid delegate Invoke signature");
            };
            ensure!(
                (m.ret == Void || native_scalar(&m.ret))
                    && m.params.iter().all(|(_, t, _)| native_scalar(t)),
                "{loc}: error CSXX2011: native delegate callbacks require blittable numeric or pointer parameters and return type"
            );
            Some(id)
        } else {
            None
        };
        Ok(Expr {
            ty: Type::Struct(crate::stdlib::INT_PTR.into()),
            kind: E::Builtin(crate::hir::Builtin::DelegatePtr(invoke), vec![value]),
        })
    }
}
