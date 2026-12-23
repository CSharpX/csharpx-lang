//! Bind synthetic inputs once, without repeating a getter, index or call.
use super::*;

pub(super) fn sequence(slot: usize, value: Expr, result: Expr) -> Expr {
    then(store(slot, value), result)
}

fn then(init: Expr, result: Expr) -> Expr {
    Expr {
        ty: result.ty.clone(),
        kind: E::Sequence(Box::new(init), Box::new(result)),
    }
}

// Match setup and dotted path guards can each contain dozens of steps.
// Keep evaluation in source order without giving code generation a
// recursive chain proportional to the number of members.
fn balanced(mut steps: Vec<Expr>, combine: fn(Expr, Expr) -> Expr) -> Expr {
    if steps.len() <= 1 {
        return steps.pop().expect("missing pattern step");
    }
    let rest = steps.split_off(steps.len() / 2);
    combine(balanced(steps, combine), balanced(rest, combine))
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

    pub(super) fn bind_pattern(
        &mut self,
        loc: &Loc,
        name: &str,
        init: &ast::Expr,
        body: &ast::Expr,
        flags: &[String],
    ) -> Result<Expr> {
        let (slot, value) = self.bind_temp(loc, name, init)?;
        let mut setup = store(slot, value);
        if !flags.is_empty() {
            let mut resets = Vec::with_capacity(flags.len());
            for flag in flags {
                let id = self.declare(loc, flag, Bool)?;
                resets.push(store(id, constant(Bool, 0)));
            }
            setup = then(setup, balanced(resets, then));
        }
        Ok(then(setup, self.expr(body)?))
    }

    pub(super) fn pattern_position(
        &mut self,
        loc: &Loc,
        subject: &ast::Expr,
        index: usize,
        arity: usize,
        label: Option<&str>,
    ) -> Result<Expr> {
        // Generated Deconstruct copies exactly these properties in declaration
        // order. Never infer a positional contract from arbitrary object layout.
        let value = self.expr(subject)?;
        let (count, name) = match &value.ty {
            Type::Class(owner) if self.contracts.records.contains(owner) => {
                let members = &self.objects[owner];
                let n = members.iter().take_while(|f| f.property).count();
                (n, members.get(index).map(|f| f.name.clone()))
            }
            Type::Struct(owner) if self.record_struct(&value.ty).is_some() => {
                let fields = self.layouts[owner.as_str()].positional_fields();
                (fields.len(), fields.get(index).map(|f| f.2.clone()))
            }
            ty => bail!(
                "{loc}: error CSXX2007: positional patterns require a positional record, found '{ty}'"
            ),
        };
        ensure!(
            arity == count,
            "{loc}: error CSXX2007: '{}' expects {count} positional patterns, got {arity}",
            value.ty
        );
        let name = name.unwrap();
        if let Some(label) = label {
            ensure!(
                label == name,
                "{loc}: error CSXX2007: name '{label}' does not match Deconstruct parameter '{name}' at position {}",
                index + 1
            );
        }
        self.member(loc, value, &name)
    }

    pub(super) fn property_test(
        &mut self,
        path: &[(String, ast::Expr)],
        body: &ast::Expr,
        needed: bool,
    ) -> Result<Expr> {
        // Resolve even a discard for accessibility and type diagnostics.
        let mut bindings = Vec::with_capacity(path.len());
        for (name, access) in path {
            let loc = &access.loc;
            let value = self.expr(access)?;
            ensure!(
                !matches!(value.ty, Void | Null | Type::Pointer(_) | Type::ByRef(..)),
                "{loc}: error CSXX2007: invalid property pattern input '{}'",
                value.ty
            );
            let flag = ast::property_ready(name);
            let ready = self.find(&flag);
            let slot = match self.find(name) {
                Some(slot) => slot,
                None if ready.is_some() => {
                    // Cached members outlive an individual switch arm. Put
                    // them next to their flag while keeping user names local.
                    let scope = self
                        .scopes
                        .iter_mut()
                        .rev()
                        .find(|s| s.slots.contains_key(&flag))
                        .unwrap();
                    let slot = self.locals.len();
                    self.locals.push(value.ty.clone());
                    scope.slots.insert(name.clone(), slot);
                    slot
                }
                None => self.declare(loc, name, value.ty.clone())?,
            };
            bindings.push((slot, value, ready));
        }

        let test = self.condition(body)?;
        if !needed && matches!(test.kind, E::Const(_)) {
            // A discard or an empty match on a value type needs no read.
            // Keep only the prefix ending at the last required null guard.
            bindings.pop();
            while bindings
                .last()
                .is_some_and(|(_, value, _)| !value.ty.reference())
            {
                bindings.pop();
            }
        }

        let mut terminal = Some(test);
        let mut checks = Vec::with_capacity(bindings.len() + 1);
        for (index, (slot, value, ready)) in bindings.into_iter().enumerate() {
            let loc = &path[index].1.loc;
            let guard = if index + 1 == path.len() {
                terminal.take().unwrap()
            } else if value.ty.reference() {
                null_test(local(slot, value.ty.clone()), false)
            } else {
                constant(Bool, 1)
            };
            checks.push(if let Some(ready) = ready {
                // A later arm may be the first to reach this member. Mark
                // it ready only after the getter succeeds. Its ordinary
                // rooted local survives a suspending or collecting guard.
                let load = sequence(slot, value, store(ready, constant(Bool, 1)));
                let available = self.binary(loc, "||", local(ready, Bool), load)?;
                self.binary(loc, "&&", available, guard)?
            } else {
                sequence(slot, value, guard)
            });
        }
        checks.extend(terminal);
        Ok(balanced(checks, |left, right| Expr {
            ty: Bool,
            kind: E::Binary("&&".into(), Box::new(left), Box::new(right)),
        }))
    }

    pub(super) fn result_type(&self, loc: &Loc, a: &Type, b: &Type) -> Result<Type> {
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
        if *a == Null && self.nullable_inner(b).is_some() {
            return Ok(b.clone());
        }
        if *b == Null && self.nullable_inner(a).is_some() {
            return Ok(a.clone());
        }
        if let Some(ia) = self.nullable_inner(a) {
            if let Some(ib) = self.nullable_inner(b) {
                if ia == ib || widens(&ib, &ia) {
                    return Ok(a.clone());
                }
                if widens(&ia, &ib) {
                    return Ok(b.clone());
                }
            } else if *b == ia || widens(b, &ia) {
                return Ok(a.clone());
            }
        } else if let Some(ib) = self.nullable_inner(b)
            && (*a == ib || widens(a, &ib))
        {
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
        let fits_target = |val: &Expr, target: &Type| {
            numbers::implicit_constant(val, target)
                || self
                    .nullable_inner(target)
                    .is_some_and(|inner| numbers::implicit_constant(val, &inner))
        };
        let ty = if fits_target(&yes, &no.ty) && !widens(&no.ty, &yes.ty) {
            no.ty.clone()
        } else if fits_target(&no, &yes.ty) && !widens(&yes.ty, &no.ty) {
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
        self.switch_value_as(loc, arms, other, None)
    }

    pub(super) fn switch_value_as(
        &mut self,
        loc: &Loc,
        arms: &[(ast::Expr, ast::Expr)],
        other: &ast::Expr,
        expected: Option<Type>,
    ) -> Result<Expr> {
        enum ArmVal<'e> {
            Ready(Expr),
            Throw(&'e ast::Expr, Loc),
            Deferred(&'e ast::Expr),
        }
        let mut evaluated = Vec::with_capacity(arms.len());
        for (guard, value) in arms {
            self.scopes.push(Scope::default());
            let g = self.condition(guard)?;
            let v = match &value.kind {
                A::Throw(exc) => ArmVal::Throw(exc, value.loc.clone()),
                A::TargetNew(..) | A::Default(None) => ArmVal::Deferred(value),
                _ => ArmVal::Ready(self.expr(value)?),
            };
            self.scopes.pop();
            evaluated.push((g, v));
        }
        let fallback_val = match &other.kind {
            A::Throw(exc) => ArmVal::Throw(exc, other.loc.clone()),
            A::TargetNew(..) | A::Default(None) => ArmVal::Deferred(other),
            _ => ArmVal::Ready(self.expr(other)?),
        };
        let ready_exprs: Vec<&Expr> = evaluated
            .iter()
            .filter_map(|(_, v)| match v {
                ArmVal::Ready(e) => Some(e),
                _ => None,
            })
            .chain(match &fallback_val {
                ArmVal::Ready(e) => Some(e),
                _ => None,
            })
            .collect();
        let ty = if let Some(target) = expected {
            target
        } else if ready_exprs.is_empty() {
            bail!(
                "{loc}: error CSXX2003: cannot determine switch expression type when all arms are throw, default or target-typed new"
            );
        } else if let Some(base) = self.class_candidate(ready_exprs.iter().copied()) {
            base.clone()
        } else {
            let first_ty = &ready_exprs[0].ty;
            let initial = self.result_type(loc, first_ty, first_ty)?;
            ready_exprs[1..]
                .iter()
                .try_fold(initial, |acc, value| self.branch_type(loc, &acc, &value.ty))?
        };
        let mut finish_arm = |arm: ArmVal<'_>| -> Result<Expr> {
            match arm {
                ArmVal::Ready(v) => self.convert(loc, v, ty.clone()),
                ArmVal::Throw(exc, at) => self.throw_expr_as(&at, exc, ty.clone()),
                ArmVal::Deferred(node) => self.value_as(node, ty.clone()),
            }
        };
        let mut result = finish_arm(fallback_val)?;
        for (guard, arm) in evaluated.into_iter().rev() {
            let yes = finish_arm(arm)?;
            result = Expr {
                ty: ty.clone(),
                kind: E::Choice(Box::new(guard), Box::new(yes), Some(Box::new(result))),
            };
        }
        Ok(result)
    }

    pub(super) fn coalesce(&self, loc: &Loc, lhs: Expr, rhs: Expr) -> Result<Expr> {
        if let Some(inner) = self.nullable_inner(&lhs.ty) {
            if rhs.ty != Null && self.nullable_inner(&rhs.ty).is_none() {
                let ty = if numbers::implicit_constant(&rhs, &inner) && !widens(&inner, &rhs.ty) {
                    inner.clone()
                } else {
                    self.result_type(loc, &inner, &rhs.ty)?
                };
                let left = if ty == inner {
                    lhs
                } else {
                    let wide_null = self.expansion.nullable_type(loc, &ty)?;
                    self.convert(loc, lhs, wide_null)?
                };
                let right = self.convert(loc, rhs, ty.clone())?;
                return Ok(Expr {
                    ty,
                    kind: E::Binary("unwrap??".into(), Box::new(left), Box::new(right)),
                });
            }
            let ty = self.result_type(loc, &lhs.ty, &rhs.ty)?;
            let left = self.convert(loc, lhs, ty.clone())?;
            let right = self.convert(loc, rhs, ty.clone())?;
            return Ok(Expr {
                ty,
                kind: E::Binary("??".into(), Box::new(left), Box::new(right)),
            });
        }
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
        let value = self.expr(source)?;
        ensure!(
            !matches!(value.ty, Void | Null | Type::Pointer(_) | Type::ByRef(..)),
            "{loc}: error CSXX2007: invalid pattern or conditional receiver '{}'",
            value.ty
        );
        let nullable_elem = self.nullable_inner(&value.ty);
        ensure!(
            value.ty.reference() || nullable_elem.is_some(),
            "{loc}: error CSXX2007: conditional access requires a reference receiver"
        );
        let null = || Expr {
            ty: Null,
            kind: E::Null,
        };
        let (slot, test, unwrap_prefix) = if let Some(inner) = nullable_elem {
            let raw_slot = self.locals.len();
            let raw_ty = value.ty.clone();
            self.locals.push(raw_ty.clone());
            let unwrapped_slot = self.declare(loc, name, inner.clone())?;
            let has_val = Expr {
                ty: Bool,
                kind: E::Field(Box::new(local(raw_slot, raw_ty.clone())), 1),
            };
            let unwrap_store = store(
                unwrapped_slot,
                Expr {
                    ty: inner,
                    kind: E::Field(Box::new(local(raw_slot, raw_ty)), 0),
                },
            );
            (raw_slot, has_val, Some(unwrap_store))
        } else {
            let slot = self.declare(loc, name, value.ty.clone())?;
            let test = null_test(local(slot, value.ty.clone()), false);
            (slot, test, None)
        };
        ensure!(
            discard || !matches!(access.kind, A::Assign(..)),
            "{loc}: error CSXX2007: a conditional assignment must be a statement"
        );
        let yes = self.expr(access)?;
        let yes = match unwrap_prefix {
            Some(prefix) => then(prefix, yes),
            None => yes,
        };
        let body = if discard {
            Expr {
                ty: Void,
                kind: E::Choice(Box::new(test), Box::new(yes), None),
            }
        } else if yes.ty.reference() {
            let result = self.choice(loc, test, yes, null())?;
            if let Some(other) = fallback {
                if let A::Throw(exc) = &other.kind {
                    let rhs = self.throw_expr_as(&other.loc, exc, result.ty.clone())?;
                    self.coalesce(loc, result, rhs)?
                } else if matches!(other.kind, A::TargetNew(..) | A::Default(None)) {
                    let rhs = self.value_as(other, result.ty.clone())?;
                    self.coalesce(loc, result, rhs)?
                } else {
                    let rhs = self.expr(other)?;
                    self.coalesce(loc, result, rhs)?
                }
            } else {
                result
            }
        } else if let Some(other) = fallback {
            let inner_ty = self
                .nullable_inner(&yes.ty)
                .unwrap_or_else(|| yes.ty.clone());
            let no = match &other.kind {
                A::Throw(exc) => self.throw_expr_as(&other.loc, exc, inner_ty)?,
                A::TargetNew(..) | A::Default(None) => self.value_as(other, inner_ty)?,
                _ => self.expr(other)?,
            };
            if self.nullable_inner(&yes.ty).is_some() {
                let empty = Expr {
                    ty: yes.ty.clone(),
                    kind: E::Struct(None, vec![]),
                };
                let guarded = Expr {
                    ty: yes.ty.clone(),
                    kind: E::Choice(Box::new(test), Box::new(yes), Some(Box::new(empty))),
                };
                self.coalesce(loc, guarded, no)?
            } else {
                self.choice(loc, test, yes, no)?
            }
        } else {
            let nullable_ty = if self.nullable_inner(&yes.ty).is_some() {
                yes.ty.clone()
            } else {
                self.expansion.nullable_type(loc, &yes.ty)?
            };
            let wrapped = self.convert(loc, yes, nullable_ty.clone())?;
            let empty = Expr {
                ty: nullable_ty.clone(),
                kind: E::Struct(None, vec![]),
            };
            Expr {
                ty: nullable_ty,
                kind: E::Choice(Box::new(test), Box::new(wrapped), Some(Box::new(empty))),
            }
        };
        Ok(sequence(slot, value, body))
    }
}
