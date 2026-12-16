//! Bind synthetic inputs once, without repeating a getter, index or call.
use super::*;

pub(super) fn sequence(slot: usize, value: Expr, result: Expr) -> Expr {
    Expr {
        ty: result.ty.clone(),
        kind: E::Sequence(Box::new(store(slot, value)), Box::new(result)),
    }
}

impl Checker<'_> {
    pub(super) fn bind_temp(
        &mut self,
        loc: &Loc,
        name: &str,
        init: &ast::Expr,
    ) -> Result<(usize, Expr)> {
        let value = self.expr(init)?;
        ensure!(
            !matches!(value.ty, Void | Null | Type::Pointer(_) | Type::ByRef(..)),
            "{loc}: error CSXX2007: invalid pattern or conditional receiver '{}'",
            value.ty
        );
        let slot = self.declare(loc, name, value.ty.clone())?;
        Ok((slot, value))
    }

    fn result_type(&self, loc: &Loc, a: &Type, b: &Type) -> Result<Type> {
        ensure!(
            !matches!(a, Void | Type::Pointer(_) | Type::ByRef(..))
                && !matches!(b, Void | Type::Pointer(_) | Type::ByRef(..)),
            "{loc}: error CSXX2003: expected a value in each branch"
        );
        if self.contracts.accepts(a, b) {
            return Ok(a.clone());
        }
        if self.contracts.accepts(b, a) {
            return Ok(b.clone());
        }
        common_type(a, b)
            .filter(|t| !matches!(t, Void | Type::ByRef(..) | Type::Pointer(_)))
            .ok_or_else(|| anyhow!("{loc}: error CSXX2003: incompatible branches '{a}' and '{b}'"))
    }

    // Unlike ??, a conditional can convert its selected array to a view.
    fn branch_type(&self, loc: &Loc, a: &Type, b: &Type) -> Result<Type> {
        if a.view_of(b) || a.memory_of(b) {
            return Ok(a.clone());
        }
        if b.view_of(a) || b.memory_of(a) {
            return Ok(b.clone());
        }
        self.result_type(loc, a, b)
    }

    pub(super) fn choice(&self, loc: &Loc, test: Expr, yes: Expr, no: Expr) -> Result<Expr> {
        // Conditional expressions allow constant conversions when neither
        // branch type widens to the other. Best-common-type inference for
        // switch arms and implicitly typed arrays does not.
        let ty = if numbers::implicit_constant(&yes, &no.ty) && !widens(&no.ty, &yes.ty) {
            no.ty.clone()
        } else if numbers::implicit_constant(&no, &yes.ty) && !widens(&yes.ty, &no.ty) {
            yes.ty.clone()
        } else {
            self.branch_type(loc, &yes.ty, &no.ty)?
        };
        let yes = self.convert(loc, yes, ty.clone())?;
        let no = self.convert(loc, no, ty.clone())?;
        Ok(Expr {
            ty,
            kind: E::Choice(Box::new(test), Box::new(yes), Some(Box::new(no))),
        })
    }

    // A switch chooses a common result type across *all* arms. Converting
    // pairs in a nested ternary can round an int through float before double.
    pub(super) fn switch_value(
        &mut self,
        loc: &Loc,
        arms: &[(ast::Expr, ast::Expr)],
        other: &ast::Expr,
    ) -> Result<Expr> {
        let mut values = Vec::with_capacity(arms.len());
        for (guard, value) in arms {
            values.push((self.condition(guard)?, self.expr(value)?));
        }
        let fallback = self.expr(other)?;
        let candidates = values.iter().map(|(_, value)| value).chain([&fallback]);
        let ty = if let Some(base) = self.class_candidate(candidates) {
            base.clone()
        } else {
            let initial = self.result_type(loc, &fallback.ty, &fallback.ty)?;
            values.iter().try_fold(initial, |ty, (_, value)| {
                self.branch_type(loc, &ty, &value.ty)
            })?
        };
        let mut result = self.convert(loc, fallback, ty.clone())?;
        for (guard, value) in values.into_iter().rev() {
            let yes = self.convert(loc, value, ty.clone())?;
            result = Expr {
                ty: ty.clone(),
                kind: E::Choice(Box::new(guard), Box::new(yes), Some(Box::new(result))),
            };
        }
        Ok(result)
    }

    pub(super) fn coalesce(&self, loc: &Loc, lhs: Expr, rhs: Expr) -> Result<Expr> {
        ensure!(
            lhs.ty.reference() || lhs.ty == Null,
            "{loc}: error CSXX2007: ?? requires a nullable left operand"
        );
        let ty = self.result_type(loc, &lhs.ty, &rhs.ty)?;
        let left = self.convert(loc, lhs, ty.clone())?;
        let right = self.convert(loc, rhs, ty.clone())?;
        Ok(Expr {
            ty,
            kind: E::Binary("??".into(), Box::new(left), Box::new(right)),
        })
    }

    pub(super) fn guard(
        &mut self,
        loc: &Loc,
        name: &str,
        source: &ast::Expr,
        access: &ast::Expr,
        fallback: Option<&ast::Expr>,
        discard: bool,
    ) -> Result<Expr> {
        let (slot, value) = self.bind_temp(loc, name, source)?;
        ensure!(
            value.ty.reference(),
            "{loc}: error CSXX2007: conditional access requires a reference receiver"
        );
        let null = || Expr {
            ty: Null,
            kind: E::Null,
        };
        let test = self.binary(loc, "!=", local(slot, value.ty.clone()), null())?;
        ensure!(
            discard || !matches!(access.kind, A::Assign(..)),
            "{loc}: error CSXX2007: a conditional assignment must be a statement"
        );
        let yes = self.expr(access)?;
        let body = if discard {
            Expr {
                ty: Void,
                kind: E::Choice(Box::new(test), Box::new(yes), None),
            }
        } else if yes.ty.reference() {
            let result = self.choice(loc, test, yes, null())?;
            if let Some(other) = fallback {
                let rhs = self.expr(other)?;
                self.coalesce(loc, result, rhs)?
            } else {
                result
            }
        } else {
            let other = fallback.ok_or_else(|| anyhow!("{loc}: error CSXX2007: use ?? with a value-type conditional access. Nullable value storage is unsupported"))?;
            let no = self.expr(other)?;
            self.choice(loc, test, yes, no)?
        };
        Ok(sequence(slot, value, body))
    }
}
