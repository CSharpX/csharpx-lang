//! Propagate source types only where an anonymous function or an extension
//! method needs a target before generic specialization.
use super::arguments::{adapted_item, collection_item, finish_collection};
use super::*;
use crate::generics::Evidence;

impl Context<'_> {
    fn variable(&self, id: &str, at: &Loc) -> Option<(Expr, Option<Type>)> {
        if let Some(b) = self.vars.get(id) {
            return Some((b.value(at), b.ty.clone()));
        }
        if let Some(this) = self.vars.get(RECEIVER)
            && let Some(ty) = this.ty.as_ref().and_then(|t| self.catalog.field(t, id))
        {
            return Some((member(this.value(at), id), Some(ty)));
        }
        if !self.owner.is_empty() {
            let owner_name =
                crate::ast::struct_owner(self.owner).unwrap_or_else(|| self.owner.to_owned());
            let owner_ty = named(
                &owner_name,
                self.type_params
                    .iter()
                    .take_while(|_| !owner_name.is_empty())
                    .cloned()
                    .map(Type::Struct)
                    .collect(),
            );
            // Match exact class arity if the enclosing method also added method type params.
            let arity = self.catalog.arity(&owner_name);
            let owner_ty = match owner_ty {
                Type::Generic(n, mut args) if args.len() > arity => {
                    args.truncate(arity);
                    named(&n, args)
                }
                other => other,
            };
            if let Some(ty) = self.catalog.static_property(&owner_ty, id) {
                return Some((member(expr(at, E::TypeName(owner_ty)), id), Some(ty)));
            }
        }
        None
    }

    pub(super) fn expr(&mut self, e: &mut Expr, expected: Option<&Type>) -> Result<Option<Type>> {
        if let E::Call(id, args) = &e.kind
            && id == "System.Threading.Tasks.Task.Run"
            && matches!(e.qualifier, Some(Qualifier::Type(_)))
            && matches!(
                args.as_slice(),
                [Expr {
                    kind: E::Lambda(_) | E::Name(_),
                    ..
                }]
            )
        {
            return self.worker(e, expected, None).map(Some);
        }
        if matches!(e.kind, E::Lambda(_)) {
            let E::Lambda(lambda) = std::mem::replace(&mut e.kind, E::Null) else {
                unreachable!()
            };
            return self.lambda(e, *lambda, expected, None, false).map(Some);
        }
        if let Some(ty) = expected
            && matches!(e.kind, E::Name(_) | E::Member(..))
            && let Some(actual) = self.group(e, ty)?
        {
            return Ok(Some(actual));
        }
        let at = e.loc.clone();
        let is_guard = matches!(e.kind, E::Guard(..));
        use Type::{Bool, Double, Float, Int, Long};
        let result = match &mut e.kind {
            E::Name(id) => {
                if let Some((value, ty)) = self.variable(id, &at) {
                    if self.vars.contains_key(id) || self.in_lambda {
                        *e = value;
                    }
                    ty
                } else {
                    None
                }
            }
            E::This => {
                if let Some(b) = self.vars.get(RECEIVER) {
                    *e = b.value(&at);
                    b.ty.clone()
                } else {
                    ensure!(
                        !self.in_lambda,
                        "{at}: error CSXX2025: the lambda cannot access this"
                    );
                    None
                }
            }
            E::Integer(s) => Some(crate::sema::numbers::literal(&at, s, false)?.ty),
            E::Float(s) => Some(if s.ends_with(['f', 'F']) {
                Float
            } else {
                Double
            }),
            E::Decimal(_) => Some(Type::Decimal),
            E::Bool(_) => Some(Bool),
            E::String(_) => Some(Type::String),
            E::Null => Some(Type::Null),
            E::Default(t) => t.clone().or_else(|| expected.cloned()),
            E::TypeName(t) | E::ScalarConstant(t, _) => Some(t.clone()),
            E::Cast(t, x) => {
                self.expr(x, None)?;
                Some(t.clone())
            }
            E::Group(x) => self.expr(x, expected)?,
            E::StackAlloc(element, count) => {
                self.expr(count, Some(&Int))?;
                Some(named(stdlib::SPAN, vec![element.clone()]))
            }
            E::NewArray(ty, size, values) => {
                if let Some(n) = size {
                    self.expr(n, None)?;
                }
                let mut elem = ty.clone();
                for value in values {
                    let t = self.expr(value, ty.as_ref())?;
                    if ty.is_none() {
                        elem = common(elem, t);
                    }
                }
                elem.map(|t| Type::Array(Box::new(t)))
            }
            E::NewMatrix(t, a, b, items) => {
                self.expr(a, None)?;
                self.expr(b, None)?;
                for v in items {
                    self.expr(v, Some(t))?;
                }
                Some(Type::Matrix(Box::new(t.clone())))
            }
            E::With(base, fields) => {
                let owner = self.expr(base, None)?;
                for (id, init) in fields {
                    let expected = owner.as_ref().and_then(|ty| self.catalog.field(ty, id));
                    self.expr(init, expected.as_ref())?;
                }
                owner
            }
            E::CollectionInit(base, items) => {
                let owner = self.expr(base, None)?;
                let types = owner
                    .as_ref()
                    .and_then(parts)
                    .map(|p| p.1)
                    .unwrap_or_default();
                for row in &mut items.entries {
                    for (i, item) in row.iter_mut().enumerate() {
                        self.expr(item, types.get(i))?;
                    }
                }
                owner
            }
            E::NewInstance(ty, args, fields) => {
                if self.catalog.signature(ty).is_some() && args.len() == 1 && fields.is_empty() {
                    let ty = ty.clone();
                    let mut value = args.pop().unwrap();
                    self.expr(&mut value, Some(&ty))?;
                    *e = value;
                    Some(ty)
                } else {
                    let signatures = self.catalog.overloads(ty, "<ctor>", Some(self.owner));
                    self.arguments(args, signatures, &[])?;
                    for (id, init) in fields {
                        self.expr(init, self.catalog.field(ty, id).as_ref())?;
                    }
                    Some(ty.clone())
                }
            }
            E::Member(obj, id) => {
                let is_type = matches!(obj.kind, E::TypeName(_));
                let owner = self.expr(obj, None)?;
                if is_type {
                    owner
                        .as_ref()
                        .and_then(|t| self.catalog.static_property(t, id))
                } else {
                    owner.as_ref().and_then(|t| self.catalog.field(t, id))
                }
            }
            E::Assign(lhs, op, rhs) => {
                self.check_write(lhs)?;
                let simple = matches!(lhs.kind, E::Name(_))
                    || matches!(&lhs.kind, E::Member(base, _) if matches!(base.kind, E::Name(_) | E::This));
                let ty = self.expr(lhs, None)?;
                self.expr(rhs, ty.as_ref())?;
                if matches!(op.as_str(), "+=" | "-=")
                    && let Some(t) = &ty
                    && self.catalog.signature(t).is_some()
                {
                    ensure!(
                        simple,
                        "{at}: error CSXX2025: use a local for a compound delegate assignment with a complex receiver"
                    );
                    **rhs = self.delegate_op(&at, t, op, *lhs.clone(), *rhs.clone())?;
                    *op = "=".into();
                }
                ty
            }
            E::Increment(lhs, ..) | E::ByRef(lhs, _) => {
                self.check_write(lhs)?;
                self.expr(lhs, None)?
            }
            E::OutVar(t, id) => {
                ensure!(
                    !self.captures.get(&at, id).captured,
                    "{at}: error CSXX2025: declare and initialize '{id}' before passing it as out to capture it"
                );
                self.vars
                    .insert(id.clone(), Binding::plain(&at, id, t.clone()));
                t.clone()
            }
            E::Position(value, index, arity, _) => self.expr(value, None)?.and_then(|owner| {
                self.catalog
                    .methods(&owner, "Deconstruct")
                    .into_iter()
                    .find_map(|m| {
                        if m.params.len() == *arity
                            && let Type::ByRef(t, true) = &m.params[*index]
                        {
                            Some(*t.clone())
                        } else {
                            None
                        }
                    })
            }),
            E::Capture(target_ty, id, value) => {
                let mut ty = self.expr(value, None)?;
                if let Some(expected_ty) = target_ty.as_ref()
                    && matches!(
                        ty.as_ref().and_then(parts),
                        Some((stdlib::NULLABLE, [inner])) if inner == expected_ty
                    )
                {
                    let unwrapped = std::mem::replace(value.as_mut(), expr(&at, E::Null));
                    **value = expr(&at, E::Member(Box::new(unwrapped), "Value".into()));
                    ty = Some(expected_ty.clone());
                    *target_ty = None;
                }
                let mut binding = Binding::plain(&at, id, ty);
                // Allocate the usual shared or local cell on the successful
                // edge only. Each iteration then owns its own capture.
                if self.should_box(&at, id, &mut binding)? {
                    let inner=binding.ty.clone().ok_or_else(||anyhow!("{at}: error CSXX2025: cannot infer the type of captured pattern variable '{id}'"))?;
                    let init = std::mem::replace(value.as_mut(), expr(&at, E::Null));
                    **value = self.cell(&at, inner, init, binding.shared).1;
                    binding.cell = true;
                }
                self.vars.insert(id.clone(), binding);
                Some(Bool)
            }
            E::Present(_, value) => {
                self.expr(value, None)?;
                Some(Bool)
            }
            E::Property(path, body, _) => {
                for (id, member) in path {
                    let ty = self.expr(member, None)?;
                    self.vars
                        .insert(id.clone(), Binding::plain(&member.loc, id, ty));
                }
                self.expr(body, Some(&Bool))?;
                Some(Bool)
            }
            E::Bind(id, init, body, _) | E::Guard(id, init, body) => {
                let mut ty = self.expr(init, None)?;
                if is_guard && let Some((stdlib::NULLABLE, [inner])) = ty.as_ref().and_then(parts) {
                    ty = Some(inner.clone());
                }
                self.vars.insert(id.clone(), Binding::plain(&at, id, ty));
                let result = self.expr(body, expected)?;
                self.vars.remove(id);
                // A capture can depend on a path after the last member
                // test. Keep those bindings until the entire match ends.
                if id.starts_with("#input.") {
                    let prefix = format!("{id}.");
                    self.vars.retain(|key, _| !key.starts_with(&prefix));
                }
                if is_guard
                    && let Some(ref t) = result
                    && *t != Type::Void
                    && !self.catalog.reference(t)
                    && !matches!(parts(t), Some((stdlib::NULLABLE, _)))
                {
                    Some(named(stdlib::NULLABLE, vec![t.clone()]))
                } else {
                    result
                }
            }
            E::Unary(op, x) if matches!(op.as_str(), "checked" | "unchecked") => {
                let saved = self.overflow.replace(op == "checked");
                let t = self.expr(x, expected)?;
                self.overflow = saved;
                t
            }
            E::Unary(op, x) => {
                if op == "-"
                    && let E::Integer(s) = &x.kind
                {
                    return Ok(Some(crate::sema::numbers::literal(&at, s, true)?.ty));
                }
                let inner = self.expr(x, None)?;
                match (op.as_str(), inner) {
                    ("await", Some(Type::Task(t))) => Some(*t),
                    ("!", _) => Some(Bool),
                    ("-", Some(Type::UInt)) => Some(Long),
                    ("+" | "-" | "~", Some(t)) if t.narrow_promoted() => Some(Int),
                    (_, other) => other,
                }
            }
            E::Index(owner, i) => {
                let t = self.expr(owner, None)?;
                self.expr(i, None)?;
                match &t {
                    Some(view) if view.span_view() => view.view_element(),
                    Some(Type::Generic(n, args)) if n == stdlib::LOOKUP => args
                        .get(1)
                        .map(|t| named(stdlib::SEQUENCE, vec![t.clone()])),
                    Some(Type::Generic(n, args)) if n == stdlib::DICTIONARY => args.get(1).cloned(),
                    _ => t.as_ref().and_then(element),
                }
            }
            E::Cell(owner, i, j) => {
                let t = self.expr(owner, None)?;
                self.expr(i, None)?;
                self.expr(j, None)?;
                t.as_ref().and_then(element)
            }
            E::Choice(test, a, b) => {
                self.expr(test, None)?;
                let left = self.expr(a, expected)?;
                let right = self.expr(b, expected)?;
                let constant_target = |value: &Expr, target: Option<&Type>| {
                    let ty = target.filter(|t| matches!(t, Type::UInt | Type::ULong))?;
                    let value = crate::sema::enums::constant_operand(value)?;
                    crate::sema::numbers::implicit_constant(&value, ty).then(|| ty.clone())
                };
                common(left.clone(), right.clone())
                    .or_else(|| constant_target(a, right.as_ref()))
                    .or_else(|| constant_target(b, left.as_ref()))
            }
            E::Switch(arms, other) => {
                let mut ty = None;
                for (guard, value) in arms {
                    let saved = self.vars.clone();
                    self.expr(guard, None)?;
                    ty = common(ty, self.expr(value, expected)?);
                    self.vars = saved;
                }
                common(ty, self.expr(other, expected)?)
            }
            E::Pattern(_, a, b) => {
                self.expr(a, None)?;
                self.expr(b, None)?;
                Some(Bool)
            }
            E::Binary(op, a, b) => {
                let lhs = self.expr(a, None)?;
                let delegate = lhs
                    .as_ref()
                    .filter(|ty| self.catalog.signature(ty).is_some());
                let rhs = self.expr(b, delegate)?;
                // Bind open operands before specialization. Remember when
                // both operands are parameters so an intermediate closed
                // receiver cannot narrow the declaration's class bounds.
                if matches!(op.as_str(), "==" | "!=") && !self.type_params.is_empty() {
                    let parameter = |ty: &Type| {
                        let ty = match ty {
                            Type::ByRef(inner, _) => inner.as_ref(),
                            _ => ty,
                        };
                        matches!(plain(ty), Type::Struct(name) if self.type_params.contains(name))
                    };
                    let left = lhs.as_ref().is_some_and(parameter);
                    let right = rhs.as_ref().is_some_and(parameter);
                    if left || right {
                        op.insert_str(0, if left && right { "refpair" } else { "ref" });
                        return Ok(Some(Bool));
                    }
                }
                if let Some(ty) = delegate
                    && matches!(op.as_str(), "+" | "-" | "==" | "!=")
                    && (!matches!(op.as_str(), "==" | "!=") || rhs != Some(Type::Null))
                {
                    let result = if matches!(op.as_str(), "==" | "!=") {
                        Bool
                    } else {
                        ty.clone()
                    };
                    *e = self.delegate_op(&at, ty, op, *a.clone(), *b.clone())?;
                    return Ok(Some(result));
                }
                // A predicate such as x => x > 1 only fits numeric inputs.
                // An unknown operand cannot establish the other overload's
                // return type merely because the operator returns bool.
                if let (Some(left), Some(right)) = (&lhs, &rhs) {
                    if let Some(result) =
                        crate::sema::primitive_binary(&at, op, (plain(left), a), (plain(right), b))
                    {
                        return Ok(result.ok());
                    }
                } else if self.probe_budget < PROBE_BUDGET {
                    return Ok(None);
                }
                match (op.as_str(), &lhs, &rhs) {
                    ("??", Some(left), Some(right))
                        if matches!(parts(left), Some((stdlib::NULLABLE, _))) =>
                    {
                        let Some((_, [inner])) = parts(left) else {
                            unreachable!()
                        };
                        if *right == Type::Null
                            || matches!(parts(right), Some((stdlib::NULLABLE, _)))
                        {
                            common(lhs, rhs)
                        } else {
                            common(Some(inner.clone()), Some(right.clone()))
                        }
                    }
                    ("==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||", _, _) => Some(Bool),
                    ("+", Some(Type::String), _) | ("+", _, Some(Type::String)) => {
                        Some(Type::String)
                    }
                    ("-" | "+", Some(Type::Enum(def)), _) if op == "-" && lhs == rhs => {
                        Some(def.underlying())
                    }
                    ("+" | "-", Some(Type::Enum(_)), _) => lhs,
                    ("+", _, Some(Type::Enum(_))) => rhs,
                    ("-", Some(Type::Struct(left)), Some(Type::Struct(right)))
                        if left == right
                            && matches!(
                                left.as_str(),
                                stdlib::DATE_TIME | stdlib::DATE_TIME_OFFSET
                            ) =>
                    {
                        Some(Type::Struct(stdlib::TIME_SPAN.into()))
                    }
                    ("+" | "-", Some(Type::Struct(left)), Some(right))
                        if matches!(left.as_str(), stdlib::INT_PTR | stdlib::UINT_PTR)
                            && (right.integral() || right.is_native_int()) =>
                    {
                        lhs
                    }
                    ("+" | "-", Some(Type::Pointer(_)), Some(right)) if right.integral() => lhs,
                    ("+" | "-", Some(Type::Struct(left)), Some(Type::Struct(right)))
                        if right == stdlib::TIME_SPAN
                            && matches!(
                                left.as_str(),
                                stdlib::TIME_SPAN | stdlib::DATE_TIME | stdlib::DATE_TIME_OFFSET
                            ) =>
                    {
                        lhs
                    }
                    (_, Some(l), Some(r)) if l.narrow_promoted() && r.narrow_promoted() => {
                        Some(Int)
                    }
                    _ => common(lhs, rhs),
                }
            }
            E::Call(..) | E::GenericCall(..) | E::Invoke(..) | E::GenericInvoke(..) => {
                self.call(e)?
            }
            E::Base => self
                .vars
                .get(RECEIVER)
                .and_then(|b| b.ty.as_ref())
                .and_then(|ty| self.catalog.base(ty)),
            E::Lambda(_) => unreachable!(),
        };
        if let (Some(Type::Generic(id, args)), Some(actual)) =
            (expected.map(plain), result.as_ref())
            && id == stdlib::SEQUENCE
            && args.len() == 1
            && element(actual).is_some()
            && parts(actual).is_none_or(|(id, _)| id != stdlib::SEQUENCE)
        {
            let old = std::mem::replace(e, expr(&at, E::Null));
            // Adapt the concrete element type first. The binder may then
            // widen the resulting sequence through a covariant conversion.
            let item = adapted_item(actual).unwrap_or(&args[0]);
            *e = super::linq::source(&at, old, actual, item)?;
            return Ok(expected.cloned());
        }
        Ok(result)
    }

    fn check_write(&self, e: &Expr) -> Result<()> {
        if let E::Group(inner) = &e.kind {
            return self.check_write(inner);
        }
        if let E::Name(id) = &e.kind
            && self.vars.get(id).is_some_and(|b| b.shared && !b.cell)
        {
            bail!(
                "{}: error CSXX2027: cannot reassign a captured array, cancellation token, concurrent queue or channel",
                e.loc
            )
        }
        if self.in_lambda
            && let E::Name(id) = &e.kind
            && self.vars.get(id).is_some_and(|b| b.readonly)
        {
            bail!(
                "{}: error CSXX2010: cannot modify read-only variable '{id}' in a lambda",
                e.loc
            )
        }
        Ok(())
    }

    fn known_method_group(&self, arg: &Expr) -> bool {
        let (owner, id) = match &arg.kind {
            E::Name(id) if !self.vars.contains_key(id) => (Type::Struct(self.owner.into()), id),
            E::Member(base, id) => {
                let ty = match &base.kind {
                    E::Name(owner) => self
                        .variable(owner, &base.loc)
                        .and_then(|(_, t)| t)
                        .unwrap_or_else(|| Type::Struct(owner.clone())),
                    E::TypeName(ty) | E::NewInstance(ty, ..) => ty.clone(),
                    _ => return false,
                };
                (ty, id)
            }
            _ => return false,
        };
        !self.catalog.methods(&owner, id).is_empty()
    }

    fn arguments(
        &mut self,
        args: &mut [Expr],
        sigs: Vec<Signature>,
        explicit: &[Type],
    ) -> Result<Option<Type>> {
        fn ungroup(e: &Expr) -> &E {
            match &e.kind {
                E::Group(inner) => ungroup(inner),
                kind => kind,
            }
        }
        // Only contextual conversion needs a source signature. The ordinary
        // overload resolver makes the final decision after lambda lowering.
        let mut candidates = vec![];
        'candidate: for s in sigs {
            if s.params.len() != args.len()
                || !explicit.is_empty() && s.generics.len() != explicit.len()
            {
                continue;
            }
            let mut map = SourceBounds::new(&s.generics, explicit);
            for (arg, formal) in args.iter().zip(&s.params) {
                if !matches!(ungroup(arg), E::Lambda(_)) && !self.known_method_group(arg) {
                    continue;
                }
                let context = substitute(formal, &map);
                let signature = self.catalog.signature(&context);
                if signature.is_none() && !unresolved(formal, &s.generics, &map) {
                    continue 'candidate;
                }
                if let E::Lambda(lambda) = ungroup(arg) {
                    let Some((inputs, _)) = signature else {
                        continue;
                    };
                    if inputs.len() != lambda.params.len() {
                        continue 'candidate;
                    }
                    for ((_, declared, _), input) in lambda.params.iter().zip(inputs) {
                        if let Some(ty) = declared {
                            if explicit.is_empty() {
                                self.catalog.bind(
                                    &input,
                                    ty,
                                    &s.generics,
                                    &mut map,
                                    Variance::Invariant,
                                );
                            }
                            if plain(ty) != plain(&substitute(&input, &map)) {
                                continue 'candidate;
                            }
                        }
                    }
                }
            }
            candidates.push((s, map));
        }
        // Bind ordinary values first, including values after a lambda in
        // source order. This pass never changes the order of evaluation.
        let mut deferred = Vec::new();
        let mut values = vec![Evidence::None; args.len()];
        for (i, arg) in args.iter_mut().enumerate() {
            let kind = ungroup(arg);
            let group = match kind {
                E::Name(id) => !self.vars.contains_key(id),
                E::Member(..) => true,
                _ => false,
            };
            if matches!(kind, E::Lambda(_))
                || group
                    && candidates.iter().any(|(s, map)| {
                        self.catalog
                            .signature(&substitute(&s.params[i], map))
                            .is_some()
                    })
            {
                deferred.push(i);
                continue;
            }
            let target = match &candidates[..] {
                [(s, map)] if !unresolved(&s.params[i], &s.generics, map) => {
                    Some(substitute(&s.params[i], map))
                }
                _ => None,
            };
            if matches!(arg.qualifier, Some(Qualifier::Collection))
                && let E::NewArray(None, None, items) = &mut arg.kind
            {
                let expected = target.as_ref().and_then(collection_item);
                let mut elements = vec![];
                let check_byte = candidates.len() > 1
                    && candidates.iter().any(|(sig, map)| {
                        collection_item(&sig.params[i])
                            .is_some_and(|t| substitute(t, map) == Type::Byte)
                    });
                let mut fits_byte = true;
                for item in items {
                    if matches!(item.kind, E::Default(None)) {
                        continue;
                    }
                    if let Some(actual) = self.expr(item, expected)? {
                        if check_byte && actual == Type::Int && !crate::sema::enums::fits_byte(item)
                        {
                            fits_byte = false;
                        }
                        if !elements.contains(&actual) {
                            elements.push(actual);
                        }
                    }
                }
                if !fits_byte {
                    let other_target = |(sig, map): &(Signature, SourceBounds)| {
                        collection_item(&sig.params[i])
                            .is_none_or(|t| substitute(t, map) != Type::Byte)
                    };
                    if candidates.iter().any(other_target) {
                        candidates.retain(other_target);
                    }
                }
                if explicit.is_empty() {
                    for (s, map) in &mut candidates {
                        if let Some(t) = collection_item(&s.params[i]) {
                            for actual in &elements {
                                self.catalog
                                    .bind(t, actual, &s.generics, map, Variance::Out);
                            }
                        }
                    }
                }
                values[i] = Evidence::Elements(elements);
                continue;
            }
            let actual = self.expr(arg, target.as_ref())?;
            if explicit.is_empty()
                && let Some(actual) = &actual
            {
                for (s, map) in &mut candidates {
                    self.catalog
                        .bind_value(&s.params[i], actual, &s.generics, map);
                }
            }
            values[i] = actual.map_or(Evidence::None, Evidence::Value);
        }
        self.select_context(
            args,
            &values,
            &deferred,
            explicit.is_empty(),
            &mut candidates,
        )?;
        // A generated method group call may use numeric widening to select
        // an overload, but the chosen signature must fit the delegate directly.
        if self.forwarding
            && let [(sig, map)] = candidates.as_slice()
        {
            for (i, param) in sig.params.iter().enumerate() {
                if let Evidence::Value(actual) = &values[i] {
                    check_group_conversion(&args[i].loc, actual, &substitute(param, map))?;
                }
            }
        }
        while !deferred.is_empty() {
            // A ready lambda's output may supply the input type of another
            // lambda, even when that second lambda appears first in source.
            let ready = deferred.iter().enumerate().find_map(|(pos, &i)| {
                let targets = candidates
                    .iter()
                    .map(|(s, map)| self.catalog.contextual(&s.params[i], &s.generics, map))
                    .collect::<Option<Vec<_>>>()?;
                let first = targets.first()?;
                if targets.iter().all(|t| t == first) {
                    return Some((pos, first.clone()));
                }
                // Overloaded Func targets can agree on all lambda inputs
                // while differing in their result. Lower the body once and
                // let its actual output participate in overload selection.
                let (inputs, _) = builtin_signature(first)?;
                targets
                    .iter()
                    .all(|t| {
                        parts(t).is_some_and(|(n, _)| n.starts_with("System.Func#"))
                            && builtin_signature(t).is_some_and(|(p, _)| p == inputs)
                    })
                    .then(|| (pos, delegate(inputs, Type::Null)))
            });
            let (pos, target) = ready.map_or((0, None), |(p, t)| (p, Some(t)));
            let i = deferred.remove(pos);
            if let Some(actual) = self.expr(&mut args[i], target.as_ref())? {
                if explicit.is_empty() {
                    for (s, map) in &mut candidates {
                        self.catalog
                            .bind(&s.params[i], &actual, &s.generics, map, Variance::Out);
                    }
                }
                if candidates.len() > 1 {
                    let exact = |(s, map): &(Signature, SourceBounds)| {
                        substitute(&s.params[i], map) == actual
                    };
                    if candidates.iter().any(exact) {
                        candidates.retain(exact);
                    }
                }
            }
        }
        // Feed an inferred out variable into later lambdas. The binder
        // still owns its declaration and definite-assignment checks.
        for (i, arg) in args.iter_mut().enumerate() {
            if matches!(values[i], Evidence::Elements(_))
                || matches!(&values[i], Evidence::Value(t) if adapted_item(t).is_some())
            {
                finish_collection(arg, i, &values[i], &candidates)?;
            }
            if let E::OutVar(None, id) = &arg.kind {
                let mut targets = candidates
                    .iter()
                    .map(|(s, map)| self.catalog.contextual(&s.params[i], &s.generics, map));
                if let Some(Some(Type::ByRef(ty, true))) = targets.next()
                    && targets.all(|other| matches!(other, Some(Type::ByRef(t, true)) if t == ty))
                    && let Some(var) = self.vars.get_mut(id)
                {
                    var.ty = Some(*ty);
                }
            }
        }
        let mut results = candidates.into_iter().map(|(s, map)| {
            (!unresolved(&s.result, &s.generics, &map)).then(|| substitute(&s.result, &map))
        });
        let result = results.next().flatten();
        Ok(if results.all(|other| other == result) {
            result
        } else {
            None
        })
    }

    fn call(&mut self, e: &mut Expr) -> Result<Option<Type>> {
        let at = e.loc.clone();
        let (mut obj, mut id, explicit, mut args) = match std::mem::replace(&mut e.kind, E::Null) {
            E::Invoke(obj, id, args) => (Some(obj), id, vec![], args),
            E::GenericInvoke(obj, id, types, args) => (Some(obj), id, types, args),
            E::Call(id, args) => (None, id, vec![], args),
            E::GenericCall(id, types, args) => (None, id, types, args),
            _ => unreachable!(),
        };
        let mut owner = Type::Struct(self.owner.into());
        let mut method = id.clone();
        let mut receiver = None;
        if let Some(base) = &mut obj {
            receiver = self.expr(base, None)?;
        } else if let Some((path, last)) = call_parts(&id) {
            method = last.into();
            let mut segments = path.split('.');
            let first = segments.next().unwrap();
            if let Some((mut value, mut ty)) = self.variable(first, &at) {
                for field in segments {
                    value = member(value, field);
                    ty = ty.as_ref().and_then(|t| self.catalog.field(t, field));
                }
                if self.vars.get(first).is_some_and(|b| b.cell)
                    || self.in_lambda
                    || ty
                        .as_ref()
                        .is_some_and(|t| self.catalog.signature(t).is_some())
                    || ty
                        .as_ref()
                        .is_some_and(|t| element(t).is_some() && super::linq::extension(t, last))
                    || ty
                        .as_ref()
                        .and_then(|t| self.catalog.field(t, last))
                        .as_ref()
                        .and_then(|t| self.catalog.signature(t))
                        .is_some()
                {
                    obj = Some(Box::new(value));
                    id = method.clone();
                    e.qualifier = None;
                }
                receiver = ty;
            } else {
                owner = Type::Struct(path.into());
            }
        } else if let Some((value, ty)) = self.variable(&id, &at)
            && ty
                .as_ref()
                .and_then(|t| self.catalog.signature(t))
                .is_some()
        {
            obj = Some(Box::new(value));
            receiver = ty;
            method = "Invoke".into();
            id = method.clone();
            e.qualifier = None;
        } else if self.in_lambda && !self.owner.is_empty() {
            let methods = self.catalog.methods(&owner, &method);
            if methods.iter().any(|m| m.instance)
                && let Some(this) = self.vars.get(RECEIVER)
            {
                obj = Some(Box::new(this.value(&at)));
                receiver = this.ty.clone();
            } else if !methods.is_empty() {
                id = format!("{}.{}", self.owner, method);
                e.qualifier = Some(Qualifier::Type(self.owner.into()));
            }
        }
        if let Some(r) = &receiver {
            owner = r.clone();
        }
        if let Some(base) = &mut obj
            && let Some(field) = self.catalog.field(&owner, &method)
            && self.catalog.signature(&field).is_some()
        {
            **base = member(*base.clone(), &method);
            method = "Invoke".into();
            id = method.clone();
            owner = field;
        }
        if parts(&owner).is_some_and(|(id, _)| id == stdlib::MARSHAL)
            && obj.is_none()
            && method == "GetFunctionPointer"
            && explicit.is_empty()
        {
            e.kind = E::Call(format!("{}.{method}", stdlib::MARSHAL), args);
            return Ok(Some(Type::Struct(stdlib::INT_PTR.into())));
        }
        if parts(&owner).is_some_and(|(id, _)| id == stdlib::LINQ)
            && obj.is_none()
            && let Some((value, ty)) = self.static_query(&at, &method, &mut args, &explicit)?
        {
            *e = value;
            return Ok(Some(ty));
        }
        if let Some(base) = obj.as_ref()
            && element(&owner).is_some()
            && super::linq::extension(&owner, &method)
        {
            ensure!(
                self.linq,
                "{at}: error CSXX2026: import System.Linq to use {method}"
            );
            let (value, ty) =
                self.query_call(&at, *base.clone(), &owner, &explicit, &method, args)?;
            *e = value;
            return Ok(Some(ty));
        }
        if self.catalog.signature(&owner).is_some()
            && explicit.is_empty()
            && let Some(base) = &obj
        {
            if method == "GetInvocationList" && args.is_empty() {
                self.enable_delegates()?;
                e.kind = E::Invoke(base.clone(), method, args);
                return Ok(Some(Type::Array(Box::new(owner))));
            }
            if method == "Equals" && args.len() == 1 {
                self.expr(&mut args[0], Some(&owner))?;
                *e = self.delegate_op(&at, &owner, "==", *base.clone(), args.remove(0))?;
                return Ok(Some(Type::Bool));
            }
        }
        let mut methods = self.catalog.overloads(&owner, &method, Some(self.owner));
        if method == "Deconstruct"
            && let Some((stdlib::PAIR, params)) = parts(&owner)
            && params.len() == 2
        {
            // This inline library type has no class declaration to supply a
            // signature. Preserve both types for downstream closure inference.
            methods = vec![Signature {
                params: params
                    .iter()
                    .map(|ty| Type::ByRef(Box::new(ty.clone()), true))
                    .collect(),
                result: Type::Void,
                generics: vec![],
                rules: vec![],
                instance: true,
                depth: 0,
                access: Access::Public,
            }];
        }
        if method == "Invoke"
            && let Some((inputs, ret)) = self.catalog.signature(&owner)
        {
            methods = vec![Signature {
                params: inputs,
                result: ret,
                generics: vec![],
                rules: vec![],
                instance: true,
                depth: 0,
                access: Access::Public,
            }];
        }
        // These compiler-recognized calls have no generic declaration in
        // the source library. Keep their result shape for downstream lambdas.
        // The normal binder still validates the JSON contract and task ABI.
        let result = match (
            parts(&owner),
            method.as_str(),
            explicit.as_slice(),
            args.as_mut_slice(),
        ) {
            (Some((stdlib::INTERLOCKED, _)), _, [], [first, rest @ ..]) if obj.is_none() => {
                let t = self.expr(first, None)?;
                for e in rest {
                    self.expr(e, None)?;
                }
                t
            }
            (Some((stdlib::TASK, _)), "Run", [], [body]) if obj.is_none() => {
                self.expr(body, None)?.map(|t| {
                    if matches!(t, Type::Task(_)) {
                        t
                    } else {
                        Type::Task(Box::new(t))
                    }
                })
            }
            (Some((stdlib::TASK, _)), "WhenAll" | "WhenAny", types, values)
                if obj.is_none() && matches!(e.qualifier, Some(Qualifier::Type(_))) =>
            {
                self.task_group(&at, &method, types, values)?
            }
            (Some((stdlib::JSON_SERIALIZER, _)), "Deserialize", [ty], [input]) if obj.is_none() => {
                self.expr(input, Some(&Type::String))?;
                Some(ty.clone())
            }
            _ => self
                .arguments(&mut args, methods, &explicit)?
                .or_else(|| builtin_result(&owner, &method)),
        };
        e.kind = match (obj, explicit.is_empty()) {
            (Some(receiver), true) => E::Invoke(receiver, id, args),
            (Some(receiver), false) => E::GenericInvoke(receiver, id, explicit, args),
            (None, true) => E::Call(id, args),
            (None, false) => E::GenericCall(id, explicit, args),
        };
        Ok(result)
    }
}

fn builtin_result(owner: &Type, name: &str) -> Option<Type> {
    use Type::*;
    match (plain(owner), name) {
        (Array(element), "AsMemory") if **element == Byte => {
            Some(Struct(stdlib::WRITABLE_MEMORY.into()))
        }
        (ty, "Slice") if ty.byte_memory() => Some(ty.clone()),
        (ty, "TryCopyTo") if ty.byte_memory() => Some(Bool),
        (ty, "CopyTo") if ty.byte_memory() => Some(Void),
        (ty, "ToArray") if ty.byte_memory() => Some(Array(Box::new(Byte))),
        (Array(element), "AsSpan") => Some(named(stdlib::SPAN, vec![*element.clone()])),
        (ty, "Slice") if ty.span_view() => Some(ty.clone()),
        (ty, "IndexOf" | "IndexOfAnyInRange") if ty.view_element() == Some(Byte) => Some(Int),
        (ty, "SequenceEqual") if ty.view_element() == Some(Byte) => Some(Bool),
        (ty, "TryCopyTo") if ty.span_view() => Some(Type::Bool),
        (ty, "CopyTo" | "Fill" | "Clear") if ty.span_view() => Some(Type::Void),
        (String, "StartsWith" | "EndsWith" | "Contains" | "Equals") => Some(Bool),
        (String, "IndexOf") => Some(Int),
        (
            String,
            "ToUpper" | "ToLower" | "Trim" | "Substring" | "Replace" | "TrimStart" | "TrimEnd",
        ) => Some(String),
        (String, "Split") => Some(Array(Box::new(String))),
        (Struct(n), "ReadAllBytes") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(Array(Box::new(Byte)))
        }
        (Struct(n), "ReadAllBytesAsync") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(Task(Box::new(Array(Box::new(Byte)))))
        }
        (Struct(n), "ReadAllTextAsync") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(Task(Box::new(String)))
        }
        (Struct(n), "ReadAllLinesAsync") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(Task(Box::new(Array(Box::new(String)))))
        }
        (
            Struct(n),
            "WriteAllTextAsync"
            | "WriteAllBytesAsync"
            | "AppendAllTextAsync"
            | "WriteAllLinesAsync"
            | "AppendAllLinesAsync",
        ) if matches!(n.as_str(), "File" | "System.IO.File") => Some(Task(Box::new(Void))),
        (Struct(n), "Sleep") if n == stdlib::THREAD => Some(Void),
        (Struct(n), "Write" | "WriteLine") if n.ends_with("Console") => Some(Void),
        (Type::String, "ToCharArray") => Some(Array(Box::new(Type::Char))),
        (
            Struct(n),
            "IsDigit" | "IsLetter" | "IsLetterOrDigit" | "IsWhiteSpace" | "IsUpper" | "IsLower",
        ) if matches!(n.as_str(), "char" | "Char" | "System.Char") => Some(Bool),
        (Struct(n), "ToUpper" | "ToLower" | "ToUpperInvariant" | "ToLowerInvariant")
            if matches!(n.as_str(), "char" | "Char" | "System.Char") =>
        {
            Some(Type::Char)
        }
        (Struct(n), "Parse") => match n.as_str() {
            "bool" | "System.Boolean" => Some(Bool),
            "char" | "System.Char" => Some(Type::Char),
            "sbyte" | "System.SByte" => Some(Type::SByte),
            "byte" | "System.Byte" => Some(Byte),
            "short" | "System.Int16" => Some(Type::Short),
            "ushort" | "System.UInt16" => Some(Type::UShort),
            "int" | "System.Int32" => Some(Int),
            "long" | "System.Int64" => Some(Long),
            "uint" | "System.UInt32" => Some(UInt),
            "ulong" | "System.UInt64" => Some(ULong),
            "float" | "System.Single" => Some(Float),
            "double" | "System.Double" => Some(Double),
            "decimal" | "System.Decimal" => Some(Type::Decimal),
            _ => None,
        },
        (Struct(n), "TryParse")
            if Type::scalar_alias(n).is_some()
                || matches!(
                    n.as_str(),
                    "Boolean"
                        | "Char"
                        | "SByte"
                        | "Byte"
                        | "Int16"
                        | "UInt16"
                        | "Int32"
                        | "UInt32"
                        | "Int64"
                        | "UInt64"
                        | "Single"
                        | "Double"
                        | "Decimal"
                ) =>
        {
            Some(Bool)
        }
        (Enum(_), "HasFlag") => Some(Bool),
        (_, "ToString") => Some(String),
        (_, "GetLength") => Some(Int),
        _ => None,
    }
}
