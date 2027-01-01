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
    pub(super) fn tuple_operand(&self, ty: &Type) -> bool {
        crate::tuples::value(ty)
            || self
                .nullable_inner(ty)
                .as_ref()
                .is_some_and(crate::tuples::value)
    }

    // Lift tuple equality over each operand independently. Do not read a
    // missing payload or invoke its element operators, even for nested tuples.
    fn compare_lifted_tuples(&mut self, loc: &Loc, op: &str, a: Expr, b: Expr) -> Result<Expr> {
        let slot = self.locals.len();
        self.locals.extend([a.ty.clone(), b.ty.clone()]);
        let split = |id, ty: &Type| {
            let value = || local(id, ty.clone());
            if let Some(inner) = self.nullable_inner(ty) {
                let field = |i, ty| Expr {
                    ty,
                    kind: E::Field(Box::new(value()), i),
                };
                (field(1, Bool), field(0, inner))
            } else {
                (constant(Bool, 1), value())
            }
        };
        let (left, x) = split(slot, &a.ty);
        let (right, y) = split(slot + 1, &b.ty);
        let same = self.binary(loc, "==", left.clone(), right)?;
        let test = self.compare_tuples(loc, op, x, y)?;
        let select = |condition, yes, fallback| Expr {
            ty: Bool,
            kind: E::Choice(
                Box::new(condition),
                Box::new(yes),
                Some(Box::new(constant(Bool, i64::from(fallback)))),
            ),
        };
        let result = select(same, select(left, test, op == "=="), op == "!=");
        Ok(sequence(slot, a, sequence(slot + 1, b, result)))
    }

    // Evaluate both operands in full before comparing any element. Only
    // the comparisons short-circuit, including overloaded element operators.
    pub(super) fn compare_tuples(&mut self, loc: &Loc, op: &str, a: Expr, b: Expr) -> Result<Expr> {
        if self.nullable_inner(&a.ty).is_some() || self.nullable_inner(&b.ty).is_some() {
            return self.compare_lifted_tuples(loc, op, a, b);
        }
        let (Type::Struct(left), Type::Struct(right)) = (&a.ty, &b.ty) else {
            unreachable!()
        };
        let lhs = &self.layouts[left.as_str()].fields;
        let rhs = &self.layouts[right.as_str()].fields;
        ensure!(
            lhs.len() == rhs.len(),
            "{loc}: error CSXX2007: tuple arity mismatch"
        );
        let slot = self.locals.len();
        self.locals.extend([a.ty.clone(), b.ty.clone()]);
        let mut results = Vec::with_capacity(lhs.len());
        for (i, ((_, l, _), (_, r, _))) in lhs.iter().zip(rhs).enumerate() {
            let field = |id, owner: &Type, ty: &Type| Expr {
                ty: ty.clone(),
                kind: E::Field(Box::new(local(id, owner.clone())), i),
            };
            let x = field(slot, &a.ty, l);
            let y = field(slot + 1, &b.ty, r);
            let test = if self.tuple_operand(l) && self.tuple_operand(r) {
                self.compare_tuples(loc, op, x, y)?
            } else if let Some(method) = self.operator_candidate(loc, op, &[&x, &y])? {
                self.operator_call(loc, method, vec![x, y])?
            } else {
                self.binary(loc, op, x, y)?
            };
            ensure!(
                test.ty == Bool,
                "{loc}: error CSXX2007: tuple element comparison must return bool"
            );
            results.push(test);
        }
        let test = if op == "==" {
            balanced(results, |x, y| Expr {
                ty: Bool,
                kind: E::Binary("&&".into(), Box::new(x), Box::new(y)),
            })
        } else {
            balanced(results, |x, y| Expr {
                ty: Bool,
                kind: E::Binary("||".into(), Box::new(x), Box::new(y)),
            })
        };
        Ok(sequence(slot, a, sequence(slot + 1, b, test)))
    }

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
        self.bind_pattern_as(loc, name, init, body, flags, None)
    }

    pub(super) fn bind_pattern_as(
        &mut self,
        loc: &Loc,
        name: &str,
        init: &ast::Expr,
        body: &ast::Expr,
        flags: &[String],
        expected: Option<Type>,
    ) -> Result<Expr> {
        let (slot, value) = self.bind_temp(loc, name, init)?;
        let prev_subject = self
            .switch_subject
            .replace((name.to_owned(), slot, value.ty.clone()));
        let mut setup = store(slot, value);
        if !flags.is_empty() {
            let mut resets = Vec::with_capacity(flags.len());
            for flag in flags {
                let id = self.declare(loc, flag, Bool)?;
                resets.push(store(id, constant(Bool, 0)));
            }
            setup = then(setup, balanced(resets, then));
        }
        let body_res = match (&body.kind, expected) {
            (A::Switch(arms, other), Some(target)) => {
                self.switch_value_as(&body.loc, arms, other.as_deref(), Some(target))
            }
            (_, Some(target)) => self.value_as(body, target),
            _ => self.expr(body),
        };
        self.switch_subject = prev_subject;
        Ok(then(setup, body_res?))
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
            Type::Struct(owner) if crate::tuples::is_tuple(owner) => {
                let fields = &self.layouts[owner.as_str()].fields;
                (fields.len(), fields.get(index).map(|f| f.2.clone()))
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
        for (target, source) in [(a, b), (b, a)] {
            if (target.object_root() || self.tuple_operand(target)) && self.implicit(source, target)
            {
                return Ok(target.clone());
            }
        }
        if !self.contracts.conversions.is_empty() && a != b {
            let ab = self.has_user_conversion(a, b, None);
            let ba = self.has_user_conversion(b, a, None);
            if ab != ba {
                return Ok(if ab { b } else { a }.clone());
            }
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
    pub(super) fn branch_type(&self, loc: &Loc, a: &Type, b: &Type) -> Result<Type> {
        if self.unsafe_depth > 0 {
            for (target, source) in [(a, b), (b, a)] {
                if let Type::Pointer(inner) = target
                    && (*source == Null
                        || source == target
                        || (**inner == Void && matches!(source, Type::Pointer(_))))
                {
                    return Ok(target.clone());
                }
            }
        }
        if self.view_of(a, b) || a.memory_of(b) {
            return Ok(a.clone());
        }
        if self.view_of(b, a) || b.memory_of(a) {
            return Ok(b.clone());
        }
        self.result_type(loc, a, b)
    }

    pub(super) fn choice(&mut self, loc: &Loc, test: Expr, yes: Expr, no: Expr) -> Result<Expr> {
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
        other: Option<&ast::Expr>,
    ) -> Result<Expr> {
        self.switch_value_as(loc, arms, other, None)
    }

    pub(super) fn switch_value_as(
        &mut self,
        loc: &Loc,
        arms: &[(ast::Expr, ast::Expr)],
        other: Option<&ast::Expr>,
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
        if other.is_none() {
            let hir_guards: Vec<&Expr> = evaluated.iter().map(|(g, _)| g).collect();
            self.check_switch_exhaustiveness(loc, arms, &hir_guards)?;
        }
        let fallback_val = match other {
            Some(other) => Some(match &other.kind {
                A::Throw(exc) => ArmVal::Throw(exc, other.loc.clone()),
                A::TargetNew(..) | A::Default(None) => ArmVal::Deferred(other),
                _ => ArmVal::Ready(self.expr(other)?),
            }),
            None => None,
        };
        let ready_exprs: Vec<&Expr> = evaluated
            .iter()
            .filter_map(|(_, v)| match v {
                ArmVal::Ready(e) => Some(e),
                _ => None,
            })
            .chain(match &fallback_val {
                Some(ArmVal::Ready(e)) => Some(e),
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
        let mut result = match fallback_val {
            Some(fb) => finish_arm(fb)?,
            None => Expr {
                ty: ty.clone(),
                kind: E::Builtin(crate::hir::Builtin::UnreachableValue, vec![]),
            },
        };
        for (guard, arm) in evaluated.into_iter().rev() {
            let yes = finish_arm(arm)?;
            result = Expr {
                ty: ty.clone(),
                kind: E::Choice(Box::new(guard), Box::new(yes), Some(Box::new(result))),
            };
        }
        Ok(result)
    }

    fn check_switch_exhaustiveness(
        &self,
        loc: &Loc,
        arms: &[(ast::Expr, ast::Expr)],
        hir_guards: &[&Expr],
    ) -> Result<()> {
        let Some((ref subject_name, subject_slot, ref subject_ty)) = self.switch_subject else {
            bail!(
                "{loc}: error CSXX2036: non-exhaustive switch expression (add a discard arm '_ => ...')"
            );
        };
        fn subject_ref(e: &ast::Expr, name: &str) -> bool {
            let receiver = match &e.kind {
                // The accompanying Present is checked separately.
                A::Cast(_, original) => original.as_ref(),
                _ => e,
            };
            matches!(&receiver.kind, A::Name(n) if n == name)
        }
        let is_subj = |e: &ast::Expr| subject_ref(e, subject_name);
        let is_non_null_val =
            |t: &Type| !t.reference() && self.nullable_inner(t).is_none() && *t != Null;

        fn is_total_subpattern(e: &ast::Expr) -> bool {
            match &e.kind {
                A::Bool(true) | A::Capture(None, ..) => true,
                A::Binary(op, a, b) if op == "&&" => {
                    is_total_subpattern(a) && is_total_subpattern(b)
                }
                A::Binary(op, a, b) if op == "||" => {
                    is_total_subpattern(a) || is_total_subpattern(b)
                }
                _ => false,
            }
        }

        let is_total_on_subject = |guard: &ast::Expr| -> bool {
            fn check(
                e: &ast::Expr,
                subject_name: &str,
                subject_ty: &Type,
                non_null_val: bool,
            ) -> bool {
                match &e.kind {
                    A::Bool(true) => true,
                    A::Capture(expected, _, _) => {
                        expected.is_none() || expected.as_ref() == Some(subject_ty)
                    }
                    A::Present(expected, subj) if matches!(&subj.kind, A::Name(n) if n == subject_name) => {
                        non_null_val
                            && (expected.is_none() || expected.as_ref() == Some(subject_ty))
                    }
                    A::Property(path, inner, _) if non_null_val && path.len() == 1 => {
                        let (_, access) = &path[0];
                        let direct = match &access.kind {
                            A::Member(b, _) | A::Position(b, ..) => subject_ref(b, subject_name),
                            _ => false,
                        };
                        direct && is_total_subpattern(inner)
                    }
                    A::Binary(op, a, b) if op == "&&" => {
                        check(a, subject_name, subject_ty, non_null_val)
                            && check(b, subject_name, subject_ty, non_null_val)
                    }
                    A::Binary(op, a, b) if op == "||" => {
                        check(a, subject_name, subject_ty, non_null_val)
                            || check(b, subject_name, subject_ty, non_null_val)
                    }
                    _ => false,
                }
            }
            check(guard, subject_name, subject_ty, is_non_null_val(subject_ty))
        };

        let unguarded: Vec<(&ast::Expr, &Expr)> = arms
            .iter()
            .zip(hir_guards.iter().copied())
            .filter(|((g, _), _)| !matches!(g.qualifier, Some(ast::Qualifier::CaseGuard)))
            .map(|((g, _), hg)| (g, hg))
            .collect();

        if unguarded.iter().any(|(g, _)| is_total_on_subject(g)) {
            return Ok(());
        }

        fn is_trivial_capture_hir(e: &Expr) -> bool {
            match &e.kind {
                E::Const(1) => true,
                E::Sequence(init, rest) => {
                    matches!(init.kind, E::Assign { .. }) && is_trivial_capture_hir(rest)
                }
                E::Binary(op, a, b) if op == "&&" => {
                    is_trivial_capture_hir(a) && is_trivial_capture_hir(b)
                }
                _ => false,
            }
        }

        fn collect_hir_eq_consts(e: &Expr, slot: usize, out: &mut HashSet<i64>) {
            match &e.kind {
                E::Sequence(_, rest) => collect_hir_eq_consts(rest, slot, out),
                E::Binary(op, a, b) if op == "||" => {
                    collect_hir_eq_consts(a, slot, out);
                    collect_hir_eq_consts(b, slot, out);
                }
                E::Binary(op, a, b) if op == "&&" => {
                    if is_trivial_capture_hir(b) {
                        collect_hir_eq_consts(a, slot, out);
                    } else if is_trivial_capture_hir(a) {
                        collect_hir_eq_consts(b, slot, out);
                    }
                }
                E::Binary(op, a, b) if op == "==" => match (&a.kind, &b.kind) {
                    (E::Load(s), E::Const(n)) | (E::Const(n), E::Load(s)) if *s == slot => {
                        out.insert(*n);
                    }
                    _ => {}
                },
                E::Binary(op, a, b) if op == "!=" => match (&a.kind, &b.kind) {
                    (E::Load(s), E::Const(n)) | (E::Const(n), E::Load(s))
                        if *s == slot && (a.ty == Bool || b.ty == Bool) =>
                    {
                        out.insert(i64::from(*n == 0));
                    }
                    _ => {}
                },
                E::Unary(op, inner) if op == "!" => match &inner.kind {
                    E::Load(s) if *s == slot => {
                        out.insert(0);
                    }
                    E::Binary(bop, a, b) if bop == "==" => match (&a.kind, &b.kind) {
                        (E::Load(s), E::Const(n)) | (E::Const(n), E::Load(s))
                            if *s == slot && (a.ty == Bool || b.ty == Bool) =>
                        {
                            out.insert(i64::from(*n == 0));
                        }
                        _ => {}
                    },
                    _ => {}
                },
                E::Load(s) if *s == slot && e.ty == Bool => {
                    out.insert(1);
                }
                _ => {}
            }
        }

        fn flatten_ast_or<'a>(e: &'a ast::Expr, out: &mut Vec<&'a ast::Expr>) {
            if let A::Binary(op, a, b) = &e.kind
                && op == "||"
            {
                flatten_ast_or(a, out);
                flatten_ast_or(b, out);
            } else {
                out.push(e);
            }
        }

        fn flatten_ast_and<'a>(e: &'a ast::Expr, out: &mut Vec<&'a ast::Expr>) {
            if let A::Binary(op, a, b) = &e.kind
                && op == "&&"
            {
                flatten_ast_and(a, out);
                flatten_ast_and(b, out);
            } else {
                out.push(e);
            }
        }

        fn match_bool_pat(e: &ast::Expr) -> Option<bool> {
            match &e.kind {
                A::Pattern(op, _, lit) if op == "==" => match &lit.kind {
                    A::Bool(v) => Some(*v),
                    A::ScalarConstant(Type::Bool, n) => Some(*n != 0),
                    _ => None,
                },
                A::Unary(op, inner) if op == "!" => match_bool_pat(inner).map(|v| !v),
                _ => None,
            }
        }

        fn match_enum_pat(e: &ast::Expr, edef: &ast::EnumType) -> Option<i64> {
            let A::Pattern(op, _, lit) = &e.kind else {
                return None;
            };
            if op != "==" {
                return None;
            }
            match &lit.kind {
                A::ScalarConstant(Type::Enum(d), val) if d.name == edef.name => Some(*val),
                A::Member(_, mname) => edef
                    .members
                    .iter()
                    .find(|(m, _)| m == mname)
                    .map(|(_, v)| *v),
                _ => None,
            }
        }

        let fail_missing = |missing: &[String]| -> Result<()> {
            bail!(
                "{loc}: error CSXX2036: non-exhaustive switch expression on '{subject_ty}' (missing {}; add the remaining cases or a discard arm '_ => ...')",
                missing.join(", ")
            )
        };

        if *subject_ty == Bool {
            let mut vals = HashSet::new();
            for (_, hg) in &unguarded {
                collect_hir_eq_consts(hg, subject_slot, &mut vals);
            }
            let mut missing = Vec::new();
            if !vals.contains(&1) {
                missing.push("true".to_owned());
            }
            if !vals.contains(&0) {
                missing.push("false".to_owned());
            }
            if missing.is_empty() {
                return Ok(());
            }
            return fail_missing(&missing);
        }

        if let Type::Enum(def) = subject_ty
            && !def.flags
            && !def.members.is_empty()
        {
            let mut vals = HashSet::new();
            for (_, hg) in &unguarded {
                collect_hir_eq_consts(hg, subject_slot, &mut vals);
            }
            let missing: Vec<String> = def
                .members
                .iter()
                .filter(|(_, v)| !vals.contains(v))
                .map(|(m, _)| format!("{}.{m}", def.name))
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            return fail_missing(&missing);
        }

        if let Some(inner_ty) = self.expansion.option_inner(subject_ty) {
            let mut has_some = false;
            let mut has_none = false;
            let mut some_bools = HashSet::new();
            let mut some_enums = HashSet::new();
            for (g, _) in &unguarded {
                let mut disjuncts = Vec::new();
                flatten_ast_or(g, &mut disjuncts);
                for d in disjuncts {
                    let mut conjuncts = Vec::new();
                    flatten_ast_and(d, &mut conjuncts);
                    let mut tag: Option<bool> = None; // Some(true) = Some, Some(false) = None
                    let mut unconstrained_val = true;
                    let mut sub_bool = None;
                    let mut sub_enum = None;
                    let mut valid = true;
                    for c in conjuncts {
                        match &c.kind {
                            A::Bool(true) | A::Capture(..) => {}
                            A::Present(expected, subj) if is_subj(subj) => {
                                if expected.as_ref().is_some_and(|t| t != subject_ty) {
                                    valid = false;
                                }
                            }
                            A::Property(path, child, _) if path.len() == 1 => {
                                let A::Member(base, prop) = &path[0].1.kind else {
                                    valid = false;
                                    continue;
                                };
                                if !is_subj(base) {
                                    valid = false;
                                    continue;
                                }
                                match prop.as_str() {
                                    "IsSome" => match match_bool_pat(child) {
                                        Some(v) if tag.is_none() || tag == Some(v) => tag = Some(v),
                                        _ => valid = false,
                                    },
                                    "IsNone" => match match_bool_pat(child) {
                                        Some(v) if tag.is_none() || tag == Some(!v) => {
                                            tag = Some(!v);
                                        }
                                        _ => valid = false,
                                    },
                                    "Value" => {
                                        let total_typed = matches!(
                                            &child.kind,
                                            A::Present(Some(t), _) if *t == inner_ty && is_non_null_val(&inner_ty)
                                        );
                                        if is_total_subpattern(child) || total_typed {
                                            // Remains unconstrained.
                                        } else if inner_ty == Bool
                                            && let Some(bv) = match_bool_pat(child)
                                        {
                                            unconstrained_val = false;
                                            sub_bool = Some(bv);
                                        } else if let Type::Enum(edef) = &inner_ty
                                            && !edef.flags
                                            && let Some(ev) = match_enum_pat(child, edef)
                                        {
                                            unconstrained_val = false;
                                            sub_enum = Some(ev);
                                        } else {
                                            unconstrained_val = false;
                                        }
                                    }
                                    _ => valid = false,
                                }
                            }
                            _ => valid = false,
                        }
                    }
                    if !valid {
                        continue;
                    }
                    match tag {
                        Some(false) if unconstrained_val => has_none = true,
                        Some(true) if unconstrained_val => has_some = true,
                        Some(true) => {
                            if let Some(bv) = sub_bool {
                                some_bools.insert(bv);
                            }
                            if let Some(ev) = sub_enum {
                                some_enums.insert(ev);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !has_some {
                if inner_ty == Bool && some_bools.contains(&true) && some_bools.contains(&false) {
                    has_some = true;
                } else if let Type::Enum(edef) = &inner_ty
                    && !edef.flags
                    && !edef.members.is_empty()
                    && edef.members.iter().all(|(_, v)| some_enums.contains(v))
                {
                    has_some = true;
                }
            }
            let mut missing = Vec::new();
            if !has_some {
                missing.push("Option.Some".to_owned());
            }
            if !has_none {
                missing.push("Option.None".to_owned());
            }
            if missing.is_empty() {
                return Ok(());
            }
            return fail_missing(&missing);
        }

        if let Some((ok_ty, err_ty)) = self.expansion.result_args(subject_ty) {
            let mut has_ok = false;
            let mut has_err = false;
            let mut ok_enums = HashSet::new();
            let mut err_enums = HashSet::new();
            let mut ok_bools = HashSet::new();
            let mut err_bools = HashSet::new();
            for (g, _) in &unguarded {
                let mut disjuncts = Vec::new();
                flatten_ast_or(g, &mut disjuncts);
                for d in disjuncts {
                    let mut conjuncts = Vec::new();
                    flatten_ast_and(d, &mut conjuncts);
                    let mut tag: Option<bool> = None; // Some(true) = Ok, Some(false) = Error
                    let mut unconstrained_ok = true;
                    let mut unconstrained_err = true;
                    let mut sub_ok_enum = None;
                    let mut sub_err_enum = None;
                    let mut sub_ok_bool = None;
                    let mut sub_err_bool = None;
                    let mut valid = true;
                    for c in conjuncts {
                        match &c.kind {
                            A::Bool(true) | A::Capture(..) => {}
                            A::Present(expected, subj) if is_subj(subj) => {
                                if expected.as_ref().is_some_and(|t| t != subject_ty) {
                                    valid = false;
                                }
                            }
                            A::Property(path, child, _) if path.len() == 1 => {
                                let A::Member(base, prop) = &path[0].1.kind else {
                                    valid = false;
                                    continue;
                                };
                                if !is_subj(base) {
                                    valid = false;
                                    continue;
                                }
                                match prop.as_str() {
                                    "IsOk" => match match_bool_pat(child) {
                                        Some(v) if tag.is_none() || tag == Some(v) => tag = Some(v),
                                        _ => valid = false,
                                    },
                                    "IsError" => match match_bool_pat(child) {
                                        Some(v) if tag.is_none() || tag == Some(!v) => {
                                            tag = Some(!v);
                                        }
                                        _ => valid = false,
                                    },
                                    "Value" => {
                                        let total_typed = matches!(
                                            &child.kind,
                                            A::Present(Some(t), _) if *t == ok_ty && is_non_null_val(&ok_ty)
                                        );
                                        if is_total_subpattern(child) || total_typed {
                                        } else if ok_ty == Bool
                                            && let Some(bv) = match_bool_pat(child)
                                        {
                                            unconstrained_ok = false;
                                            sub_ok_bool = Some(bv);
                                        } else if let Type::Enum(edef) = &ok_ty
                                            && !edef.flags
                                            && let Some(ev) = match_enum_pat(child, edef)
                                        {
                                            unconstrained_ok = false;
                                            sub_ok_enum = Some(ev);
                                        } else {
                                            unconstrained_ok = false;
                                        }
                                    }
                                    "Error" => {
                                        let total_typed = matches!(
                                            &child.kind,
                                            A::Present(Some(t), _) if *t == err_ty && is_non_null_val(&err_ty)
                                        );
                                        if is_total_subpattern(child) || total_typed {
                                        } else if err_ty == Bool
                                            && let Some(bv) = match_bool_pat(child)
                                        {
                                            unconstrained_err = false;
                                            sub_err_bool = Some(bv);
                                        } else if let Type::Enum(edef) = &err_ty
                                            && !edef.flags
                                            && let Some(ev) = match_enum_pat(child, edef)
                                        {
                                            unconstrained_err = false;
                                            sub_err_enum = Some(ev);
                                        } else {
                                            unconstrained_err = false;
                                        }
                                    }
                                    _ => valid = false,
                                }
                            }
                            _ => valid = false,
                        }
                    }
                    if !valid {
                        continue;
                    }
                    match tag {
                        Some(true) if unconstrained_err => {
                            if unconstrained_ok {
                                has_ok = true;
                            } else {
                                if let Some(bv) = sub_ok_bool {
                                    ok_bools.insert(bv);
                                }
                                if let Some(ev) = sub_ok_enum {
                                    ok_enums.insert(ev);
                                }
                            }
                        }
                        Some(false) if unconstrained_ok => {
                            if unconstrained_err {
                                has_err = true;
                            } else {
                                if let Some(bv) = sub_err_bool {
                                    err_bools.insert(bv);
                                }
                                if let Some(ev) = sub_err_enum {
                                    err_enums.insert(ev);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !has_ok {
                if ok_ty == Bool && ok_bools.contains(&true) && ok_bools.contains(&false) {
                    has_ok = true;
                } else if let Type::Enum(edef) = &ok_ty
                    && !edef.flags
                    && !edef.members.is_empty()
                    && edef.members.iter().all(|(_, v)| ok_enums.contains(v))
                {
                    has_ok = true;
                }
            }
            if !has_err {
                if err_ty == Bool && err_bools.contains(&true) && err_bools.contains(&false) {
                    has_err = true;
                } else if let Type::Enum(edef) = &err_ty
                    && !edef.flags
                    && !edef.members.is_empty()
                    && edef.members.iter().all(|(_, v)| err_enums.contains(v))
                {
                    has_err = true;
                }
            }
            let mut missing = Vec::new();
            if !has_ok {
                missing.push("Result.Ok".to_owned());
            }
            if !has_err {
                missing.push("Result.Error".to_owned());
            }
            if missing.is_empty() {
                return Ok(());
            }
            return fail_missing(&missing);
        }

        if let Some(inner_ty) = self.nullable_inner(subject_ty) {
            let mut has_null = false;
            let mut has_val = false;
            let mut val_bools = HashSet::new();
            let mut val_enums = HashSet::new();
            for (g, _) in &unguarded {
                let mut disjuncts = Vec::new();
                flatten_ast_or(g, &mut disjuncts);
                for d in disjuncts {
                    let mut conjuncts = Vec::new();
                    flatten_ast_and(d, &mut conjuncts);
                    let mut present = false;
                    let mut null_pat = false;
                    let mut has_val_prop: Option<bool> = None;
                    let mut constrained = false;
                    let mut valid = true;
                    for c in conjuncts {
                        match &c.kind {
                            A::Bool(true) | A::Capture(..) => {}
                            A::Pattern(op, subj, lit)
                                if op == "==" && is_subj(subj) && matches!(lit.kind, A::Null) =>
                            {
                                null_pat = true;
                            }
                            A::Unary(op, inner) if op == "!" => {
                                if let A::Pattern(pop, subj, lit) = &inner.kind
                                    && pop == "=="
                                    && is_subj(subj)
                                    && matches!(lit.kind, A::Null)
                                {
                                    present = true;
                                } else {
                                    valid = false;
                                }
                            }
                            A::Present(expected, subj) if is_subj(subj) => {
                                if expected.is_none() || expected.as_ref() == Some(&inner_ty) {
                                    present = true;
                                } else {
                                    valid = false;
                                }
                            }
                            A::Pattern(op, subj, lit) if op == "==" && is_subj(subj) => {
                                constrained = true;
                                if inner_ty == Bool
                                    && let A::Bool(bv) = &lit.kind
                                {
                                    val_bools.insert(*bv);
                                } else if let Type::Enum(edef) = &inner_ty
                                    && !edef.flags
                                    && let Some(ev) = match_enum_pat(c, edef)
                                {
                                    val_enums.insert(ev);
                                }
                            }
                            A::Property(path, child, _) if path.len() == 1 => {
                                if let A::Member(base, prop) = &path[0].1.kind
                                    && is_subj(base)
                                {
                                    match prop.as_str() {
                                        "HasValue" => has_val_prop = match_bool_pat(child),
                                        "Value" if is_total_subpattern(child) => {}
                                        _ => constrained = true,
                                    }
                                } else {
                                    constrained = true;
                                }
                            }
                            _ => valid = false,
                        }
                    }
                    if !valid {
                        continue;
                    }
                    if (null_pat || has_val_prop == Some(false)) && !constrained {
                        has_null = true;
                    }
                    if (present || has_val_prop == Some(true)) && !constrained {
                        has_val = true;
                    }
                }
            }
            if !has_val {
                if inner_ty == Bool && val_bools.contains(&true) && val_bools.contains(&false) {
                    has_val = true;
                } else if let Type::Enum(edef) = &inner_ty
                    && !edef.flags
                    && !edef.members.is_empty()
                    && edef.members.iter().all(|(_, v)| val_enums.contains(v))
                {
                    has_val = true;
                }
            }
            let mut missing = Vec::new();
            if !has_val {
                missing.push(format!("{inner_ty}"));
            }
            if !has_null {
                missing.push("null".to_owned());
            }
            if missing.is_empty() {
                return Ok(());
            }
            return fail_missing(&missing);
        }

        if subject_ty.reference() {
            let mut has_null = false;
            let mut has_non_null = false;
            for (g, _) in &unguarded {
                let mut disjuncts = Vec::new();
                flatten_ast_or(g, &mut disjuncts);
                for d in disjuncts {
                    let mut conjuncts = Vec::new();
                    flatten_ast_and(d, &mut conjuncts);
                    let mut null_pat = false;
                    let mut present = false;
                    let mut constrained = false;
                    for c in conjuncts {
                        match &c.kind {
                            A::Bool(true) | A::Capture(..) => {}
                            A::Pattern(op, subj, lit)
                                if op == "==" && is_subj(subj) && matches!(lit.kind, A::Null) =>
                            {
                                null_pat = true;
                            }
                            A::Unary(op, inner)
                                if op == "!"
                                    && matches!(
                                        &inner.kind,
                                        A::Pattern(pop, subj, lit)
                                            if pop == "==" && is_subj(subj) && matches!(lit.kind, A::Null)
                                    ) =>
                            {
                                present = true;
                            }
                            A::Present(expected, subj)
                                if is_subj(subj)
                                    && (expected.is_none()
                                        || expected.as_ref() == Some(subject_ty)) =>
                            {
                                present = true;
                            }
                            _ => constrained = true,
                        }
                    }
                    if null_pat && !constrained {
                        has_null = true;
                    }
                    if present && !constrained {
                        has_non_null = true;
                    }
                }
            }
            if has_null && has_non_null {
                return Ok(());
            }
            let mut missing = Vec::new();
            if !has_non_null {
                missing.push("non-null".to_owned());
            }
            if !has_null {
                missing.push("null".to_owned());
            }
            return fail_missing(&missing);
        }

        bail!(
            "{loc}: error CSXX2036: non-exhaustive switch expression on '{subject_ty}' (add a discard arm '_ => ...')"
        )
    }

    pub(super) fn coalesce(&mut self, loc: &Loc, lhs: Expr, rhs: Expr) -> Result<Expr> {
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
