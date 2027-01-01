//! Select a single conversion operator between two standard conversions.
//! Candidate discovery is type-only. No operand is evaluated or hoisted
//! until the winning overload and, for calls, the winning method are known.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Identity,
    Implicit,
    Reverse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReceiverKind {
    Direct,
    Lifted,
    Unwrap,
}

#[derive(Clone, Copy)]
pub(super) struct Plan {
    id: usize,
    before: Step,
    after: Step,
    form: ReceiverKind,
}

impl Checker<'_> {
    fn conversion_step(
        &self,
        from: &Type,
        to: &Type,
        value: Option<&Expr>,
        explicit: bool,
    ) -> Option<Step> {
        if from == to {
            Some(Step::Identity)
        } else if value.map_or_else(
            || self.standard_implicit(from, to),
            |v| self.standard_value(v, to),
        ) {
            Some(Step::Implicit)
        } else if explicit
            && self.standard_implicit(to, from)
            && ((from.numeric() || *from == Char) && (to.numeric() || *to == Char)
                || matches!((from, to), (Type::Class(_), Type::Class(_))))
        {
            Some(Step::Reverse)
        } else {
            None
        }
    }

    fn conversion_plans(
        &self,
        source: &Type,
        target: &Type,
        value: Option<&Expr>,
        explicit: bool,
    ) -> Vec<Plan> {
        let mut plans = vec![];
        if self.contracts.conversions.is_empty() || source == target {
            return plans;
        }
        let src = self.nullable_inner(source);
        let dst = self.nullable_inner(target);
        let input = src.as_ref().unwrap_or(source);
        let output = dst.as_ref().unwrap_or(target);
        for (endpoint, source_side) in [(input, true), (output, false)] {
            let (name, bases) = match endpoint {
                Type::Class(n) => (n, source_side || explicit),
                Type::Struct(n) => (n, false),
                _ => continue,
            };
            for owner in self
                .contracts
                .chain(name)
                .take(if bases { usize::MAX } else { 1 })
            {
                let Some(group) = self.contracts.conversions.get(owner) else {
                    continue;
                };
                for &id in group {
                    let method = &self.definitions[id].method;
                    if (!explicit && method.name != ast::IMPLICIT_CONVERSION)
                        || plans.iter().any(|plan: &Plan| plan.id == id)
                    {
                        continue;
                    }
                    let arg = method.conversion_source();
                    let ret = &method.ret;
                    if let Some(before) = self.conversion_step(source, arg, value, explicit)
                        && let Some(after) = self.conversion_step(ret, target, None, explicit)
                    {
                        plans.push(Plan {
                            id,
                            before,
                            after,
                            form: ReceiverKind::Direct,
                        });
                        continue;
                    }
                    // A lifted operation tests HasValue before touching its
                    // payload. Explicit conversion to a non-nullable result
                    // instead unwraps once with the usual Value exception.
                    if src.is_none()
                        || !arg.value_pattern_subject()
                        || self.nullable_inner(arg).is_some()
                    {
                        continue;
                    }
                    let form = if dst.is_some()
                        && ret.value_pattern_subject()
                        && self.nullable_inner(ret).is_none()
                    {
                        ReceiverKind::Lifted
                    } else if explicit {
                        ReceiverKind::Unwrap
                    } else {
                        continue;
                    };
                    let result = if form == ReceiverKind::Lifted {
                        output
                    } else {
                        target
                    };
                    if let Some(before) = self.conversion_step(input, arg, None, explicit)
                        && let Some(after) = self.conversion_step(ret, result, None, explicit)
                    {
                        plans.push(Plan {
                            id,
                            before,
                            after,
                            form,
                        });
                    }
                }
            }
        }
        plans
    }

    pub(super) fn has_user_conversion(&self, from: &Type, to: &Type, value: Option<&Expr>) -> bool {
        !self.contracts.conversions.is_empty()
            && !self.conversion_plans(from, to, value, false).is_empty()
    }

    // C# §10.5 selects the two endpoints independently. A candidate must
    // win both comparisons. Do not add costs across the two endpoints.
    fn conversion_dominates(&self, a: Plan, b: Plan) -> bool {
        let x = &self.definitions[a.id].method;
        let y = &self.definitions[b.id].method;
        let preferred = |p, left: &Type, q, right: &Type, source: bool| {
            if p != q {
                return p < q;
            }
            if left == right {
                return true;
            }
            if source != (p == Step::Reverse) {
                self.standard_implicit(left, right)
            } else {
                self.standard_implicit(right, left)
            }
        };
        preferred(
            a.before,
            x.conversion_source(),
            b.before,
            y.conversion_source(),
            true,
        ) && preferred(a.after, &x.ret, b.after, &y.ret, false)
    }

    pub(super) fn user_conversion(
        &self,
        loc: &Loc,
        value: &Expr,
        ty: &Type,
        explicit: bool,
    ) -> Result<Option<Plan>> {
        if self.contracts.conversions.is_empty() || self.standard_value(value, ty) {
            return Ok(None);
        }
        let plans = self.conversion_plans(&value.ty, ty, Some(value), explicit);
        match plans.as_slice() {
            [] => return Ok(None),
            [single] => return Ok(Some(*single)),
            _ => {}
        }
        let best: Vec<_> = plans
            .iter()
            .copied()
            .filter(|&a| plans.iter().all(|&b| self.conversion_dominates(a, b)))
            .collect();
        if let [single] = best.as_slice() {
            return Ok(Some(*single));
        }
        let mut direct = best.into_iter().filter(|p| p.form == ReceiverKind::Direct);
        if let (Some(plan), None) = (direct.next(), direct.next()) {
            return Ok(Some(plan));
        }
        bail!(
            "{loc}: error CSXX2003: ambiguous user-defined conversion from '{}' to '{ty}' at {} and {}",
            value.ty,
            self.definitions[plans[0].id].method.loc,
            self.definitions[plans[1].id].method.loc
        )
    }

    fn apply_step(&mut self, loc: &Loc, value: Expr, ty: Type, step: Step) -> Result<Expr> {
        match step {
            Step::Identity => Ok(value),
            Step::Implicit => self.convert(loc, value, ty),
            Step::Reverse if value.ty.reference() => {
                if let Some(result) = self.reference_cast_or_as(loc, value.clone(), &ty, false)? {
                    return Ok(result);
                }
                bail!(
                    "{loc}: error CSXX2003: cannot cast '{}' to '{ty}'",
                    value.ty
                );
            }
            Step::Reverse => enums::cast(loc, value, ty, self.overflow),
        }
    }

    pub(super) fn apply_conversion(
        &mut self,
        loc: &Loc,
        mut value: Expr,
        ty: Type,
        plan: Plan,
    ) -> Result<Expr> {
        let mut lift = None;
        let mut result = ty.clone();
        if plan.form == ReceiverKind::Lifted {
            let slot = self.locals.len();
            self.locals.push(value.ty.clone());
            let original = local(slot, value.ty.clone());
            let has = Expr {
                ty: Bool,
                kind: E::Field(Box::new(original.clone()), 1),
            };
            let inner = self.nullable_inner(&value.ty).expect("lifted source");
            result = self.nullable_inner(&ty).expect("lifted target");
            lift = Some((slot, value, has));
            value = Expr {
                ty: inner,
                kind: E::Field(Box::new(original), 0),
            };
        } else if plan.form == ReceiverKind::Unwrap {
            value = self.member(loc, value, "Value")?;
        }
        let method = &self.definitions[plan.id].method;
        let arg = self.apply_step(loc, value, method.conversion_source().clone(), plan.before)?;
        let arg = if method.is_in_param(0) {
            self.in_argument(arg)
        } else {
            arg
        };
        let call = Expr {
            ty: method.ret.clone(),
            kind: E::Call(plan.id, vec![arg]),
        };
        let converted = self.apply_step(loc, call, result, plan.after)?;
        let Some((slot, original, has)) = lift else {
            return Ok(converted);
        };
        let some = Expr {
            ty: ty.clone(),
            kind: E::Struct(None, vec![(0, converted), (1, constant(Bool, 1))]),
        };
        let none = Expr {
            ty: ty.clone(),
            kind: E::Struct(None, vec![]),
        };
        let choice = Expr {
            ty,
            kind: E::Choice(Box::new(has), Box::new(some), Some(Box::new(none))),
        };
        Ok(choices::sequence(slot, original, choice))
    }
}
