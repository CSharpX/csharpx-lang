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
        if let A::Group(value) = &node.kind
            && self.tuple_operand(&ty)
        {
            return self.value_as(value, ty);
        }
        if let A::Choice(test, yes, no) = &node.kind
            && (matches!(yes.kind, A::Throw(_)) && matches!(no.kind, A::Throw(_)))
        {
            self.validate_type(&node.loc, &ty)?;
            ensure!(
                !matches!(ty, Void | Type::ByRef(..)),
                "{}: error CSXX2003: invalid target type '{ty}' for conditional throw expression",
                node.loc
            );
            let test = self.condition(test)?;
            let A::Throw(ye) = &yes.kind else {
                unreachable!()
            };
            let A::Throw(ne) = &no.kind else {
                unreachable!()
            };
            let yes_expr = self.throw_expr_as(&yes.loc, ye, ty.clone())?;
            let no_expr = self.throw_expr_as(&no.loc, ne, ty.clone())?;
            return Ok(Expr {
                ty,
                kind: E::Choice(Box::new(test), Box::new(yes_expr), Some(Box::new(no_expr))),
            });
        }
        // A pair such as (int,int)? and (long,long) lacks a natural
        // common type, even when both convert to the requested (long,long)?.
        // Preserve the normal common type first, including intermediate rounding.
        let contextual =
            |arm: &ast::Expr| matches!(arm.kind, A::Throw(_) | A::Default(None) | A::TargetNew(..));
        if let A::Choice(test, yes, no) = &node.kind
            && self.tuple_operand(&ty)
            && !contextual(yes)
            && !contextual(no)
        {
            let test = self.condition(test)?;
            let yes = self.expr(yes)?;
            let no = self.expr(no)?;
            if self.branch_type(&node.loc, &yes.ty, &no.ty).is_ok() {
                let choice = self.choice(&node.loc, test, yes, no)?;
                return self.convert(&node.loc, choice, ty);
            }
            let yes = self.convert(&node.loc, yes, ty.clone())?;
            let no = self.convert(&node.loc, no, ty.clone())?;
            return Ok(Expr {
                ty,
                kind: E::Choice(Box::new(test), Box::new(yes), Some(Box::new(no))),
            });
        }
        let all_contextual_switch = |arms: &[(ast::Expr, ast::Expr)], other: Option<&ast::Expr>| {
            !arms.is_empty()
                && arms.iter().all(|(_, v)| {
                    matches!(v.kind, A::Throw(_) | A::Default(None) | A::TargetNew(..))
                })
                && other.is_none_or(|o| {
                    matches!(o.kind, A::Throw(_) | A::Default(None) | A::TargetNew(..))
                })
        };
        if let A::Switch(arms, other) = &node.kind
            && all_contextual_switch(arms, other.as_deref())
        {
            self.validate_type(&node.loc, &ty)?;
            return self.switch_value_as(&node.loc, arms, other.as_deref(), Some(ty));
        }
        if let A::Bind(name, init, body, flags) = &node.kind
            && let A::Switch(arms, other) = &body.kind
            && all_contextual_switch(arms, other.as_deref())
        {
            self.validate_type(&node.loc, &ty)?;
            return self.bind_pattern_as(&node.loc, name, init, body, flags, Some(ty));
        }
        if let A::TargetNew(args, fields, inits) = &node.kind {
            return self.target_new_as(&node.loc, args, fields, inits.as_ref(), ty);
        }
        // A known vector, span or list target supplies a collection expression's
        // element type, even for [] or [null]. An inferred new[] keeps its own type.
        if matches!(node.qualifier, Some(ast::Qualifier::Collection))
            && let A::NewArray(None, None, values) = &node.kind
        {
            if let Type::Array(item) = &ty {
                return self.array(&node.loc, Some(item), None, values);
            }
            if ty.span_view()
                && let Some(item) = self.span_element(&ty)
            {
                let arr = self.array(&node.loc, Some(&item), None, values)?;
                return self.convert(&node.loc, arr, ty);
            }
            if let Type::Class(name) = &ty
                && let Some((base, _)) = name.split_once('<')
                && matches!(
                    base,
                    crate::stdlib::LIST
                        | crate::stdlib::HASH_SET
                        | crate::stdlib::GENERIC_QUEUE
                        | crate::stdlib::STACK
                )
            {
                let count = ast::Expr {
                    loc: node.loc.clone(),
                    label: None,
                    qualifier: None,
                    kind: A::Integer(values.len().to_string()),
                };
                let base_expr = ast::Expr {
                    loc: node.loc.clone(),
                    label: None,
                    qualifier: None,
                    kind: A::NewInstance(ty.clone(), vec![count], vec![]),
                };
                if values.is_empty() {
                    return self.expr(&base_expr);
                }
                let entries = values.iter().cloned().map(|v| vec![v]).collect();
                return self.collection_init(
                    &node.loc,
                    &base_expr,
                    &ast::Initializers {
                        by_index: false,
                        entries,
                    },
                );
            }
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

    pub(super) fn throw_expr_as(&mut self, loc: &Loc, exc: &ast::Expr, ty: Type) -> Result<Expr> {
        ensure!(
            !matches!(ty, Void | Type::ByRef(..)),
            "{loc}: error CSXX2003: invalid result type '{ty}' for throw expression"
        );
        let value = self.value_as(exc, Type::Class(crate::stdlib::EXCEPTION.into()))?;
        Ok(Expr {
            ty,
            kind: E::Builtin(crate::hir::Builtin::ThrowValue, vec![value]),
        })
    }

    pub(super) fn target_new_as(
        &mut self,
        loc: &Loc,
        args: &[ast::Expr],
        fields: &[(String, ast::Expr)],
        inits: Option<&ast::Initializers>,
        ty: Type,
    ) -> Result<Expr> {
        self.validate_type(loc, &ty)?;
        let construct_ty = self.nullable_inner(&ty).unwrap_or_else(|| ty.clone());
        ensure!(
            matches!(
                construct_ty,
                Type::Struct(_) | Type::Class(_) | Type::Enum(_) | Type::String
            ),
            "{loc}: error CSXX2014: target-typed 'new' cannot construct '{ty}'"
        );
        let new_node = ast::Expr {
            loc: loc.clone(),
            label: None,
            qualifier: None,
            kind: A::NewInstance(construct_ty, args.to_vec(), fields.to_vec()),
        };
        let created = if let Some(elements) = inits {
            self.collection_init(loc, &new_node, elements)?
        } else {
            self.expr(&new_node)?
        };
        self.convert(loc, created, ty)
    }

    pub(super) fn is_addressable_for_in(&self, target: &Expr) -> bool {
        if spans::is_ref_like_type(&target.ty, self.layouts)
            || matches!(&target.kind, E::Index(base, _) if base.ty.span_view() || base.ty.native_buffer())
            || matches!(target.kind, E::Item { .. })
        {
            return false;
        }
        let mut cur = target;
        while let E::Field(parent, idx) = &cur.kind {
            if let Type::Struct(name) = &parent.ty
                && let Some(layout) = self.layouts.get(name.as_str())
                && layout.record.is_some()
                && layout.stored_field(*idx).is_none()
            {
                return false;
            }
            cur = parent;
        }
        match &cur.kind {
            E::Load(_) | E::Static(_) | E::Index(..) | E::Cell(..) | E::Deref(_) => true,
            E::ObjectField(owner, index) => {
                if owner.ty.shared_cell() && target.ty == Type::String {
                    return false;
                }
                matches!(
                    &owner.ty,
                    Type::Class(class) if !self.objects[class][*index].property
                )
            }
            _ => false,
        }
    }

    pub(super) fn borrow_in(&self, loc: &Loc, target: Expr) -> Result<Expr> {
        ensure!(
            !spans::is_ref_like_type(&target.ty, self.layouts)
                && !matches!(&target.kind, E::Index(base, _) if base.ty.span_view() || base.ty.native_buffer()),
            "{loc}: error CSXX2028: pass spans, ref structs and native buffer elements by value, without in, ref or out"
        );
        ensure!(
            self.is_addressable_for_in(&target),
            "{loc}: error CSXX2021: an explicit 'in' argument requires a readable variable, field or array element"
        );
        Ok(Expr {
            ty: Type::ByRef(Box::new(target.ty.clone()), false),
            kind: E::Borrow(Box::new(target)),
        })
    }

    pub(super) fn borrow(&self, loc: &Loc, target: Expr, out: bool) -> Result<Expr> {
        ensure!(
            !spans::is_ref_like_type(&target.ty, self.layouts)
                && !matches!(&target.kind, E::Index(base, _) if base.ty.span_view() || base.ty.native_buffer()),
            "{loc}: error CSXX2028: pass spans, ref structs and native buffer elements by value, without ref or out"
        );
        ensure!(
            !matches!(target.kind, E::Item { .. }),
            "{loc}: error CSXX2021: a collection indexer cannot be passed by reference"
        );
        if let E::Field(owner, index) = &target.kind
            && let Type::Struct(name) = &owner.ty
            && let Some(layout) = self.layouts.get(name.as_str())
            && layout.record.is_some()
        {
            ensure!(
                matches!(layout.stored_field(*index), Some((_, setter)) if setter != ast::Setter::Constructor),
                "{loc}: error CSXX2017: a record struct property or readonly field cannot be passed by reference"
            );
        }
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
        let mut root = &target;
        while let E::Field(parent, _) = &root.kind {
            root = parent;
        }
        if let E::Static(id) = root.kind {
            self.check_static_write(loc, id)?;
        }
        Ok(Expr {
            ty: Type::ByRef(Box::new(target.ty.clone()), out),
            kind: E::Borrow(Box::new(target)),
        })
    }

    pub(super) fn argument(&mut self, node: &ast::Expr) -> Result<Option<Expr>> {
        match &node.kind {
            A::OutVar(declared, name)
                if name == "_" && !matches!(node.qualifier, Some(ast::Qualifier::OutCell(_))) =>
            {
                // An escaped @_ is an ordinary local, in scope throughout
                // the block. A typed declaration can be reused in this call.
                if let Some(ty) = declared {
                    let slot = self.uninitialized(&node.loc, name, ty.clone())?;
                    return self
                        .borrow(&node.loc, local(slot, ty.clone()), true)
                        .map(Some);
                }
                self.scopes
                    .last_mut()
                    .unwrap()
                    .declared
                    .insert(name.clone());
                Ok(None)
            }
            A::OutVar(..) | A::Default(None) | A::TargetNew(..) => Ok(None),
            A::InRef(value) => {
                let target = self.expr(value)?;
                self.borrow_in(&node.loc, target).map(Some)
            }
            A::ByRef(value, true)
                if matches!(node.qualifier, Some(ast::Qualifier::OutDiscard))
                    && matches!(&value.kind, A::Name(name) if name == "_")
                    && self.find("_").is_none()
                    && !self.has_field("_")
                    && !self.has_method("_")
                    && !self.scopes.iter().any(|s| s.declared.contains("_")) =>
            {
                Ok(None)
            }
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
        if matches!(node.kind, A::Default(None) | A::TargetNew(..)) {
            return self.value_as(node, ty.clone());
        }
        let Type::ByRef(element, true) = ty else {
            bail!("{loc}: error CSXX2021: argument requires an out parameter")
        };
        if let A::OutVar(Some(declared), _) = &node.kind {
            ensure!(
                declared == element.as_ref(),
                "{loc}: error CSXX2021: out argument must have type '{element}'"
            );
        }
        if let Some(ast::Qualifier::OutCell(cell)) = &node.qualifier
            && let A::OutVar(_, name) = &node.kind
        {
            let Type::Class(class) = cell.as_ref() else {
                bail!("{loc}: error CSXX2025: unresolved capture cell for '{name}'")
            };
            let (index, field) = self.object_field(loc, class, "Value", false)?;
            ensure!(
                &field.ty == element.as_ref(),
                "{loc}: error CSXX2021: out argument must have type '{element}'"
            );
            let slot = self.uninitialized(loc, name, *cell.clone())?;
            // Allocate where the argument is evaluated, including on
            // subsequent loop iterations. The slot roots the cell while
            // later arguments or the callee trigger a collection.
            let zero = Expr {
                ty: *element.clone(),
                kind: E::Builtin(crate::hir::Builtin::DefaultValue, vec![]),
            };
            let init = Expr {
                ty: *cell.clone(),
                kind: E::NewObject {
                    constructor: None,
                    args: vec![],
                    fields: vec![(index, zero)],
                },
            };
            let target = Expr {
                ty: *element.clone(),
                kind: E::ObjectField(Box::new(store(slot, init)), index),
            };
            return self.borrow(loc, target, true);
        }
        let slot = if matches!(node.qualifier, Some(ast::Qualifier::OutDiscard)) {
            // Every output needs distinct, typed, GC-traced storage. No
            // source variable or definite-assignment obligation is created.
            self.validate_type(loc, element)?;
            let slot = self.locals.len();
            self.locals.push(*element.clone());
            slot
        } else {
            let A::OutVar(_, name) = &node.kind else {
                unreachable!()
            };
            self.uninitialized(loc, name, *element.clone())?
        };
        self.borrow(loc, local(slot, *element.clone()), true)
    }
}
