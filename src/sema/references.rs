//! A ref or out parameter denotes the original storage throughout the call.
//! By-reference arguments cannot escape into ordinary value expressions.
use super::*;

impl Checker<'_> {
    pub(super) fn uninitialized(&mut self, loc: &Loc, name: &str, ty: Type) -> Result<usize> {
        let slot = self.declare(loc, name, ty)?;
        self.tracked.push((slot, loc.clone(), name.into()));
        Ok(slot)
    }

    pub(super) fn value_as(&mut self, node: &ast::Expr, ty: Type) -> Result<Expr> {
        // A known vector parameter supplies a collection expression's element
        // type, even for [] or [null]. An inferred new[] keeps its own type.
        if matches!(node.qualifier, Some(ast::Qualifier::Collection))
            && let Type::Array(item) = &ty
            && let A::NewArray(None, None, values) = &node.kind
        {
            return self.array(&node.loc, Some(item), None, values);
        }
        if matches!(node.kind, A::Default(None))
            && !matches!(ty, Void | Type::Pointer(_) | Type::ByRef(..))
        {
            return Ok(Expr {
                ty,
                kind: E::Builtin(crate::hir::Builtin::DefaultValue, vec![]),
            });
        }
        let value = self.expr(node)?;
        self.convert(&node.loc, value, ty)
    }

    fn borrow(&self, loc: &Loc, target: Expr, out: bool) -> Result<Expr> {
        ensure!(
            !target.ty.byte_view()
                && !matches!(&target.kind, E::Index(base, _) if base.ty.byte_view()),
            "{loc}: error CSXX2028: pass byte views and their elements by value, without ref or out"
        );
        ensure!(
            !matches!(target.kind, E::Item { .. }),
            "{loc}: error CSXX2021: a collection indexer cannot be passed by reference"
        );
        if let E::ObjectField(owner, index) = &target.kind
            && let Type::Class(class) = &owner.ty
        {
            ensure!(
                !owner.ty.shared_cell() || target.ty != Type::String,
                "{loc}: error CSXX2027: a shared string cannot be passed by reference"
            );
            let field = &self.objects[class][*index];
            ensure!(
                !field.property && field.setter != ast::Setter::Constructor,
                "{loc}: error CSXX2021: a property or read-only field cannot be passed by reference"
            );
        }
        Ok(Expr {
            ty: Type::ByRef(Box::new(target.ty.clone()), out),
            kind: E::Borrow(Box::new(target)),
        })
    }

    pub(super) fn argument(&mut self, node: &ast::Expr) -> Result<Option<Expr>> {
        match &node.kind {
            A::OutVar(..) | A::Default(None) => Ok(None),
            A::ByRef(value, out) => {
                let target = self.target(value)?;
                self.borrow(&node.loc, target, *out).map(Some)
            }
            _ => self.expr(node).map(Some),
        }
    }

    pub(super) fn finish_argument(
        &mut self,
        node: &ast::Expr,
        value: Option<Expr>,
        ty: &Type,
    ) -> Result<Expr> {
        let loc = &node.loc;
        if let Some(value) = value {
            return self.convert(loc, value, ty.clone());
        }
        if matches!(node.kind, A::Default(None)) {
            return self.value_as(node, ty.clone());
        }
        let A::OutVar(declared, name) = &node.kind else {
            unreachable!()
        };
        let Type::ByRef(element, true) = ty else {
            bail!("{loc}: error CSXX2021: argument requires an out parameter")
        };
        ensure!(
            declared.as_ref().is_none_or(|t| t == element.as_ref()),
            "{loc}: error CSXX2021: out argument must have type '{element}'"
        );
        let slot = self.uninitialized(loc, name, *element.clone())?;
        self.borrow(loc, local(slot, *element.clone()), true)
    }
}
