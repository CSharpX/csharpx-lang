//! Propagate source types only where an anonymous function or an extension
//! method needs a target before generic specialization.
use super::arguments::{Candidate, adapted_item, collection_item, finish_collection};
use super::*;
use crate::generics::Evidence;

impl Context<'_> {
    // Retain generic provenance until type substitution. A concrete
    // illegal pattern must still be diagnosed.
    fn open_pattern(&self, source: Option<&Type>, target: Option<&Type>) -> Option<Qualifier> {
        let source = source?;
        let target = target?;
        if self.type_params.is_empty() {
            return None;
        }
        let empty = HashMap::new();
        let open = |ty: &Type| unresolved(ty, self.type_params, &empty);
        match (source, target) {
            (Type::Array(a), Type::Array(b)) if open(a) || open(b) => {
                Some(Qualifier::ArrayTypePattern)
            }
            _ if open(source) || open(target) => Some(Qualifier::OpenTypePattern),
            _ => None,
        }
    }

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

    // Nameof never evaluates its target. Resolve only the identifiers needed
    // to validate a tuple alias, leaving the original display name in place.
    fn tuple_nameof(&self, e: &mut Expr) -> Option<Type> {
        match &mut e.kind {
            E::Name(id) => self.variable(id, &e.loc)?.1,
            E::TypeName(ty) => Some(ty.clone()),
            E::This => self.vars.get(RECEIVER)?.ty.clone(),
            E::Member(base, id) => {
                let owner = self.tuple_nameof(base)?;
                if let Type::Generic(name, _) = plain(&owner)
                    && let Some(field) = crate::tuples::field(name, id)
                {
                    *id = field;
                }
                self.catalog.field(&owner, id)
            }
            _ => None,
        }
    }

    pub(super) fn expr(&mut self, e: &mut Expr, expected: Option<&Type>) -> Result<Option<Type>> {
        if let E::Call(id, args) = &e.kind
            && id == "System.Threading.Tasks.Task.RunScoped"
            && matches!(e.qualifier, Some(Qualifier::Type(_)))
            && !args.is_empty()
        {
            return self.run_scoped(e).map(Some);
        }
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
                if (self.in_lambda || self.in_iterator)
                    && let Some(b) = self.vars.get(id)
                    && let Some(ce) = &b.const_expr
                {
                    let mut inlined = ce.clone();
                    inlined.loc = at;
                    *e = inlined;
                    return Ok(b.ty.clone());
                }
                if let Some((value, ty)) = self.variable(id, &at) {
                    if self.vars.contains_key(id) || self.in_lambda || self.in_iterator {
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
            E::NameOf(target, _) => {
                self.tuple_nameof(target);
                Some(Type::String)
            }
            E::TypeEqual(..) => Some(Bool),
            E::SizeOf(_) => Some(Int),
            E::Sequence(items) => {
                for item in items {
                    self.expr(item, None)?;
                }
                Some(Type::Void)
            }
            E::As(x, t) => {
                let src = self.expr(x, None)?;
                if let Some(Qualifier::ArrayTypePattern) = self.open_pattern(src.as_ref(), Some(t))
                {
                    e.qualifier = Some(Qualifier::ArrayTypePattern);
                }
                Some(t.clone())
            }
            E::Cast(t, x) => {
                self.expr(x, None)?;
                Some(t.clone())
            }
            E::Group(x) => self.expr(x, expected)?,
            E::StackAlloc(element, count) => {
                self.expr(count, Some(&Int))?;
                match expected {
                    Some(Type::Pointer(_)) => Some(Type::Pointer(Box::new(element.clone()))),
                    _ => Some(named(stdlib::SPAN, vec![element.clone()])),
                }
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
            E::NewMatrix(t, extents, items) | E::SizedInit(t, extents, items, _) => {
                for arg in extents.iter_mut() {
                    self.expr(arg, None)?;
                }
                for v in items {
                    self.expr(v, Some(t))?;
                }
                if extents.len() == 1 {
                    Some(Type::Array(Box::new(t.clone())))
                } else {
                    Some(Type::Matrix(Box::new(t.clone()), extents.len()))
                }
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
            E::TargetNew(args, fields, inits) => {
                if let Some(target) = expected {
                    let construct_ty = match parts(target) {
                        Some((stdlib::NULLABLE, [inner])) => inner.clone(),
                        _ => plain(target).clone(),
                    };
                    if matches!(
                        construct_ty,
                        Type::Struct(_)
                            | Type::Class(_)
                            | Type::Generic(..)
                            | Type::Enum(_)
                            | Type::String
                    ) {
                        let taken_args = std::mem::take(args);
                        let taken_fields = std::mem::take(fields);
                        let taken_inits = inits.take();
                        let new_expr = Expr {
                            loc: at.clone(),
                            label: e.label.clone(),
                            qualifier: None,
                            kind: E::NewInstance(construct_ty, taken_args, taken_fields),
                        };
                        *e = match taken_inits {
                            None => new_expr,
                            Some(elements) => Expr {
                                loc: at,
                                label: new_expr.label.clone(),
                                qualifier: None,
                                kind: E::CollectionInit(Box::new(new_expr), elements),
                            },
                        };
                        return self.expr(e, expected);
                    }
                }
                for a in args {
                    self.expr(a, None)?;
                }
                for (_, v) in fields {
                    self.expr(v, None)?;
                }
                if let Some(items) = inits {
                    for row in &mut items.entries {
                        for item in row {
                            self.expr(item, None)?;
                        }
                    }
                }
                expected.cloned()
            }
            E::Throw(inner) => {
                self.expr(inner, Some(&Type::Struct(stdlib::EXCEPTION.into())))?;
                expected.cloned()
            }
            E::InRef(lhs) => {
                let inner = self.expr(lhs, None)?;
                inner.map(|t| Type::ByRef(Box::new(t), false))
            }
            E::NewInstance(Type::Generic(owner, types), args, _)
                if crate::tuples::is_tuple(owner) && types.is_empty() =>
            {
                let target = expected
                    .and_then(parts)
                    .filter(|(n, _)| crate::tuples::is_tuple(n));
                if let Some((_, elements)) = target {
                    ensure!(
                        elements.len() == args.len(),
                        "{at}: error CSXX2007: tuple arity mismatch"
                    );
                }
                for (i, arg) in args.iter_mut().enumerate() {
                    let expected = target.map(|(_, t)| &t[i]);
                    let actual = self.expr(arg, expected)?;
                    let element = expected.cloned().or(actual).filter(|t| !matches!(t, Type::Null | Type::Void))
                        .ok_or_else(|| anyhow!("{}: error CSXX2007: cannot infer tuple element {}. Specify its type", arg.loc, i + 1))?;
                    types.push(element);
                }
                Some(Type::Generic(owner.clone(), types.clone()))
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
                if !is_type
                    && let Some(Type::Generic(name, _)) = owner.as_ref().map(plain)
                    && let Some(field) = crate::tuples::field(name, id)
                {
                    *id = field;
                }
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
                self.out_binding(&at, id, t.clone(), &mut e.qualifier)?;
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
                if let Some(q) = self.open_pattern(ty.as_ref(), target_ty.as_ref()) {
                    e.qualifier = Some(q);
                    ty.clone_from(target_ty);
                }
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
                // Lambda inference needs the declared pattern type, even when
                // its subject has an interface or base class as static type.
                let narrowing = target_ty.as_ref().is_some_and(|target| {
                    ty.as_ref() != Some(target) && self.catalog.reference(target)
                });
                if narrowing {
                    ty.clone_from(target_ty);
                }
                let mut binding = Binding::plain(&at, id, ty);
                // Allocate the usual shared or local cell on the successful
                // edge only. Each iteration then owns its own capture.
                if self.should_box(&at, id, &mut binding)? {
                    let inner=binding.ty.clone().ok_or_else(||anyhow!("{at}: error CSXX2025: cannot infer the type of captured pattern variable '{id}'"))?;
                    let mut init = std::mem::replace(value.as_mut(), expr(&at, E::Null));
                    if narrowing {
                        init = expr(&at, E::Cast(inner.clone(), Box::new(init)));
                    }
                    **value = self.cell(&at, inner, init, binding.shared).1;
                    // The capture now binds the cell. Present already tests T.
                    *target_ty = None;
                    binding.cell = true;
                }
                self.vars.insert(id.clone(), binding);
                Some(Bool)
            }
            E::Present(target, value) => {
                let ty = self.expr(value, None)?;
                if let Some(q) = self.open_pattern(ty.as_ref(), target.as_ref()) {
                    e.qualifier = Some(q);
                }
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
                    ("await", Some(Type::Struct(n))) if n == stdlib::VALUE_TASK_VOID => {
                        Some(Type::Void)
                    }
                    ("await", Some(Type::Generic(n, mut p)))
                        if n == stdlib::VALUE_TASK && p.len() == 1 =>
                    {
                        Some(p.pop().unwrap())
                    }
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
                    Some(buf) if buf.native_buffer() => buf.native_buffer_element(),
                    Some(Type::Generic(n, args)) if n == stdlib::LOOKUP => args
                        .get(1)
                        .map(|t| named(stdlib::SEQUENCE, vec![t.clone()])),
                    Some(Type::Generic(n, args)) if n == stdlib::DICTIONARY => args.get(1).cloned(),
                    _ => t.as_ref().and_then(element),
                }
            }
            E::Cell(owner, indices) => {
                let t = self.expr(owner, None)?;
                for index in indices {
                    self.expr(index, None)?;
                }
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
                if let Some(other) = other {
                    common(ty, self.expr(other, expected)?)
                } else {
                    ty
                }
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
        if let Some((id, [item])) = expected.and_then(parts)
            && stdlib::list_interface(id)
        {
            if matches!(e.qualifier, Some(Qualifier::Collection)) {
                super::arguments::list_argument(e, id, item);
                return Ok(expected.cloned());
            }
            if let Some(Type::Array(actual)) = &result {
                super::arguments::list_argument(e, id, actual);
                return Ok(expected.cloned());
            }
        }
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

    // Keep the source argument as an out declaration. Overload resolution
    // and definite assignment must still see T, even when the storage is a
    // field of a fresh cell. Inferred declarations are finalized once all
    // viable overloads agree on T.
    fn out_binding(
        &mut self,
        at: &Loc,
        id: &str,
        ty: Option<Type>,
        qualifier: &mut Option<Qualifier>,
    ) -> Result<()> {
        if matches!(qualifier, Some(Qualifier::OutDiscard)) {
            return Ok(());
        }
        let mut b = Binding::plain(at, id, ty);
        if b.ty.is_some() && self.should_box(at, id, &mut b)? {
            let t = b.ty.clone().unwrap();
            ensure!(
                !matches!(
                    t,
                    Type::ByRef(..) | Type::Pointer(_) | Type::Void | Type::Null
                ),
                "{at}: error CSXX2025: cannot capture '{id}' of type '{t}'"
            );
            *qualifier = Some(Qualifier::OutCell(Box::new(
                self.cell_type(at, t, b.shared),
            )));
            b.cell = true;
        }
        self.vars.insert(id.into(), b);
        Ok(())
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
        if matches!(arg.qualifier, Some(Qualifier::ImportedIntrinsic)) {
            return true;
        }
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
        fn match_order(s: &Signature, args: &[Expr], expanded: bool) -> Option<Vec<usize>> {
            let arity = s.params.len();
            if expanded && (!s.is_params || arity == 0) {
                return None;
            }
            let last = arity.saturating_sub(1);
            if !expanded && args.len() > arity {
                return None;
            }
            let mut order = Vec::with_capacity(args.len());
            let mut covered = vec![false; arity];
            let mut out_of_pos = false;
            for (i, arg) in args.iter().enumerate() {
                if let Some(label) = arg.label.as_deref() {
                    let p = s
                        .param_names
                        .iter()
                        .position(|n| !n.is_empty() && n == label)?;
                    if expanded && p == last {
                        return None;
                    }
                    if covered[p] {
                        return None;
                    }
                    if p != i {
                        out_of_pos = true;
                    }
                    covered[p] = true;
                    order.push(p);
                } else {
                    if out_of_pos {
                        return None;
                    }
                    let p = if expanded && i >= last { last } else { i };
                    if p >= arity || (!expanded || p != last) && covered[p] {
                        return None;
                    }
                    covered[p] = true;
                    order.push(p);
                }
            }
            for (p, &cov) in covered.iter().enumerate() {
                if !cov && s.has_default.get(p) != Some(&true) && !(s.is_params && p == last) {
                    return None;
                }
            }
            Some(order)
        }
        // Only contextual conversion needs a source signature. The ordinary
        // overload resolver makes the final decision after lambda lowering.
        let mut candidates: Vec<Candidate> = vec![];
        for base_sig in sigs {
            if !explicit.is_empty() && base_sig.generics.len() != explicit.len() {
                continue;
            }
            for expanded in [false, true] {
                if expanded && !base_sig.is_params {
                    continue;
                }
                let mut s = base_sig.clone();
                s.expanded = expanded;
                let Some(order) = match_order(&s, args, expanded) else {
                    continue;
                };
                let mut map = SourceBounds::new(&s.generics, explicit);
                let mut ok = true;
                for (arg, &p) in args.iter().zip(&order) {
                    let formal = s.value_formal(p);
                    if !matches!(ungroup(arg), E::Lambda(_)) && !self.known_method_group(arg) {
                        continue;
                    }
                    let context = substitute(formal, &map);
                    let signature = self.catalog.signature(&context);
                    if signature.is_none() && !unresolved(formal, &s.generics, &map) {
                        ok = false;
                        break;
                    }
                    if let E::Lambda(lambda) = ungroup(arg) {
                        let Some((inputs, _)) = signature else {
                            continue;
                        };
                        if inputs.len() != lambda.params.len() {
                            ok = false;
                            break;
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
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if !ok {
                            break;
                        }
                    }
                }
                if ok {
                    candidates.push((s, map, order));
                }
            }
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
                    && candidates.iter().any(|(s, map, order)| {
                        self.catalog
                            .signature(&substitute(s.value_formal(order[i]), map))
                            .is_some()
                    })
            {
                deferred.push(i);
                continue;
            }
            let target = match &candidates[..] {
                [(s, map, order)] if !unresolved(s.value_formal(order[i]), &s.generics, map) => {
                    Some(substitute(s.value_formal(order[i]), map))
                }
                _ => None,
            };
            if matches!(arg.qualifier, Some(Qualifier::Collection))
                && let E::NewArray(None, None, items) = &mut arg.kind
            {
                let expected = target.as_ref().and_then(collection_item);
                let mut elements = vec![];
                let check_byte = candidates.len() > 1
                    && candidates.iter().any(|(sig, map, order)| {
                        collection_item(sig.value_formal(order[i]))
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
                    let other_target = |(sig, map, order): &Candidate| {
                        collection_item(sig.value_formal(order[i]))
                            .is_none_or(|t| substitute(t, map) != Type::Byte)
                    };
                    if candidates.iter().any(other_target) {
                        candidates.retain(other_target);
                    }
                }
                if explicit.is_empty() {
                    for (s, map, order) in &mut candidates {
                        if let Some(t) = collection_item(s.value_formal(order[i])) {
                            for actual in &elements {
                                self.catalog
                                    .bind(t, actual, &s.generics, map, Variance::Out);
                            }
                        }
                    }
                }
                values[i] = Evidence::Elements(elements.into_iter().map(Evidence::Value).collect());
                continue;
            }
            let saved_label = arg.label.take();
            let actual = self.expr(arg, target.as_ref())?;
            arg.label = saved_label;
            if explicit.is_empty()
                && let Some(actual) = &actual
            {
                for (s, map, order) in &mut candidates {
                    let p = order[i];
                    let formal =
                        if s.in_flags.get(p) == Some(&true) && !matches!(actual, Type::ByRef(..)) {
                            s.value_formal(p)
                        } else {
                            s.formal(p)
                        };
                    self.catalog.bind_value(formal, actual, &s.generics, map);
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
            && let [(sig, map, order)] = candidates.as_slice()
        {
            for (i, &p) in order.iter().enumerate() {
                let param = sig.value_formal(p);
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
                    .map(|(s, map, order)| {
                        self.catalog
                            .contextual(s.value_formal(order[i]), &s.generics, map)
                    })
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
            let saved_label = args[i].label.take();
            let lowered = self.expr(&mut args[i], target.as_ref())?;
            args[i].label = saved_label;
            if let Some(actual) = lowered {
                if explicit.is_empty() {
                    for (s, map, order) in &mut candidates {
                        self.catalog.bind(
                            s.value_formal(order[i]),
                            &actual,
                            &s.generics,
                            map,
                            Variance::Out,
                        );
                    }
                }
                if candidates.len() > 1 {
                    let exact = |(s, map, order): &Candidate| {
                        substitute(s.value_formal(order[i]), map) == actual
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
                let mut targets = candidates.iter().map(|(s, map, order)| {
                    self.catalog
                        .contextual(&s.params[order[i]], &s.generics, map)
                });
                if let Some(Some(Type::ByRef(ty, true))) = targets.next()
                    && targets.all(|other| matches!(other, Some(Type::ByRef(t, true)) if t == ty))
                {
                    self.out_binding(&arg.loc, id, Some(*ty), &mut arg.qualifier)?;
                }
            }
        }
        let mut results = candidates.into_iter().map(|(s, map, _)| {
            (!unresolved(&s.result, &s.generics, &map)).then(|| substitute(&s.result, &map))
        });
        let result = results.next().flatten();
        Ok(if results.all(|other| other == result) {
            result
        } else {
            None
        })
    }

    // User extensions can shadow a built-in query, including a receiver-
    // specific First, Sum or Select. An unrelated overload must still leave
    // imported LINQ available. Without that import the binder alone decides.
    fn source_query(
        &self,
        e: &Expr,
        owner: &Type,
        method: &str,
        args: &[Expr],
        explicit: &[Type],
    ) -> bool {
        let user_sequence = element(owner).is_none();
        if !matches!(e.qualifier, Some(Qualifier::Extension(_)))
            && (!user_sequence || self.catalog.methods(owner, method).is_empty())
        {
            return false;
        }
        if !self.catalog.imports_linq(&e.loc) {
            return true;
        }
        self.probe_budget > 0
            && self.speculate(self.probe_budget / 2, |probe| {
                let methods = self.catalog.overloads(owner, method, Some(self.owner));
                probe
                    .receiver_arguments(
                        e,
                        Some(owner),
                        method,
                        &mut args.to_vec(),
                        methods,
                        explicit,
                    )
                    .is_ok_and(|ty| ty.is_some())
            })
    }

    fn receiver_arguments(
        &mut self,
        e: &Expr,
        receiver: Option<&Type>,
        method: &str,
        args: &mut Vec<Expr>,
        mut methods: Vec<Signature>,
        explicit: &[Type],
    ) -> Result<Option<Type>> {
        let mut reduced = false;
        if let (Some(Qualifier::Extension(groups)), Some(ty)) = (&e.qualifier, receiver) {
            // Provide evidence for generic/lambda inference without
            // lowering or capturing the receiver a second time. The
            // semantic binder resolves the original invocation.
            methods.retain(|m| m.instance);
            for sig in &mut methods {
                sig.params.insert(0, ty.clone());
                sig.param_names.insert(0, String::new());
                sig.has_default.insert(0, false);
                sig.in_flags.insert(0, false);
            }
            let depth = methods.last().map_or(0, |m| m.depth + 1);
            for (index, group) in groups.iter().enumerate() {
                for class in group {
                    for mut sig in self.catalog.overloads(
                        &Type::Struct(class.clone()),
                        method,
                        Some(self.owner),
                    ) {
                        if sig.extension && sig.depth == 0 {
                            // The synthetic argument below represents a
                            // value. Ref storage is validated later by sema.
                            if let Type::ByRef(inner, false) = &sig.params[0] {
                                sig.params[0] = *inner.clone();
                            }
                            sig.depth = depth + index;
                            methods.push(sig);
                        }
                    }
                }
            }
            args.insert(
                0,
                Expr {
                    loc: e.loc.clone(),
                    label: None,
                    qualifier: None,
                    kind: E::Default(Some(ty.clone())),
                },
            );
            reduced = true;
        }
        let resolved = self.arguments(args, methods, explicit)?;
        if reduced {
            args.remove(0);
        }
        Ok(resolved)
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
                // Dotted invocation receivers can be flattened into the call
                // name by the parser, bypassing the E::Member branch.
                let mut projected = false;
                for field in segments {
                    let alias = ty.as_ref().and_then(|t| match plain(t) {
                        Type::Generic(name, _) => crate::tuples::field(name, field),
                        _ => None,
                    });
                    projected |= alias.is_some();
                    let field = alias.as_deref().unwrap_or(field);
                    value = member(value, field);
                    ty = ty.as_ref().and_then(|t| self.catalog.field(t, field));
                }
                if projected
                    || self.vars.get(first).is_some_and(|b| b.cell)
                    || self.in_lambda
                    // MoveNext rewrites local/parameter receivers to fields.
                    // Leave a receiver expression for that pass to visit.
                    || self.in_iterator
                    || ty
                        .as_ref()
                        .is_some_and(|t| self.catalog.signature(t).is_some())
                    || ty.as_ref().is_some_and(|t| {
                        super::linq::extension(t, last)
                            && self.catalog.sequence_element(t).is_some()
                    })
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
        } else if (self.in_lambda || self.in_iterator) && !self.owner.is_empty() {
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
        if parts(&owner).is_some_and(|(id, _)| id == stdlib::MARSHAL) && obj.is_none() {
            if method == "GetFunctionPointer" && explicit.is_empty() {
                e.kind = E::Call(format!("{}.{method}", stdlib::MARSHAL), args);
                return Ok(Some(Type::Struct(stdlib::INT_PTR.into())));
            }
            if method == "GetFunctionPointerForDelegate" {
                for arg in &mut args {
                    self.expr(arg, explicit.first())?;
                }
                let full = format!("{}.{method}", stdlib::MARSHAL);
                e.kind = if explicit.is_empty() {
                    E::Call(full, args)
                } else {
                    E::GenericCall(full, explicit, args)
                };
                return Ok(Some(Type::Struct(stdlib::INT_PTR.into())));
            }
            if matches!(
                method.as_str(),
                "ReleaseComObject"
                    | "FinalReleaseComObject"
                    | "IsComObject"
                    | "GetIUnknownForObject"
                    | "GetObjectForIUnknown"
            ) {
                for arg in &mut args {
                    self.expr(arg, None)?;
                }
                let full = format!("{}.{method}", stdlib::MARSHAL);
                let ret_ty = match method.as_str() {
                    "ReleaseComObject" | "FinalReleaseComObject" => Some(Type::Int),
                    "IsComObject" => Some(Type::Bool),
                    "GetIUnknownForObject" => Some(Type::Struct(stdlib::INT_PTR.into())),
                    "GetObjectForIUnknown" => explicit.first().cloned(),
                    _ => None,
                };
                e.kind = if explicit.is_empty() {
                    E::Call(full, args)
                } else {
                    E::GenericCall(full, explicit, args)
                };
                return Ok(ret_ty);
            }
        }
        if parts(&owner).is_some_and(|(id, _)| id == stdlib::LINQ)
            && obj.is_none()
            && let Some((value, ty)) = self.static_query(&at, &method, &mut args, &explicit)?
        {
            *e = value;
            return Ok(Some(ty));
        }
        if let Some(base) = obj.as_ref()
            && super::linq::extension(&owner, &method)
            && self.catalog.sequence_element(&owner).is_some()
            && !self.source_query(e, &owner, &method, &args, &explicit)
        {
            ensure!(
                self.catalog.imports_linq(&at),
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
        if methods.is_empty()
            && let Some(Qualifier::StaticImport(owners)) = &e.qualifier
        {
            for ty in owners {
                methods.extend(
                    self.catalog
                        .overloads(&Type::Struct(ty.clone()), &method, Some(self.owner))
                        .into_iter()
                        .filter(|m| !m.instance && !m.extension && m.depth == 0),
                );
            }
        }
        if (obj.is_some() || receiver.is_some())
            && matches!(method.as_str(), "AddRange" | "InsertRange")
            && let Some((stdlib::LIST, [elem])) = parts(&owner)
            && let Some(last_arg) = args.last_mut()
            && matches!(last_arg.qualifier, Some(Qualifier::Collection))
            && let E::NewArray(None, None, items) = &mut last_arg.kind
        {
            let taken = std::mem::take(items);
            last_arg.qualifier = None;
            last_arg.kind = E::NewArray(Some(elem.clone()), None, taken);
            methods.retain(|m| matches!(m.params.last(), Some(Type::Array(_))));
        }
        // Primitive TryParse is an intrinsic without a source Signature.
        // Supply the missing contextual type only for a captured out var.
        if methods.is_empty()
            && method == "TryParse"
            && let Type::Struct(name) = &owner
            && let Some(t) =
                Type::scalar_alias(name).or_else(|| Type::scalar_alias(&format!("System.{name}")))
            && let Some(arg) = args.last_mut()
            && let E::OutVar(slot @ None, id) = &mut arg.kind
            && self.captures.get(&arg.loc, id).captured
        {
            *slot = Some(t);
        }
        if method == "Deconstruct"
            && let Some((record, params)) = parts(&owner)
            && ((record == stdlib::PAIR && params.len() == 2) || crate::tuples::is_tuple(record))
        {
            // This inline library type has no class declaration to supply a
            // signature. Preserve both types for downstream closure inference.
            methods = vec![Signature {
                declaration_group: 0,
                is_override: false,
                overload_priority: 0,
                params: params
                    .iter()
                    .map(|ty| Type::ByRef(Box::new(ty.clone()), true))
                    .collect(),
                param_names: if record == stdlib::PAIR {
                    vec!["key".to_owned(), "value".to_owned()]
                } else {
                    (1..=params.len()).map(|i| format!("Item{i}")).collect()
                },
                has_default: vec![],
                in_flags: vec![],
                is_params: false,
                expanded: false,
                result: Type::Void,
                generics: vec![],
                rules: vec![],
                instance: true,
                extension: false,
                depth: 0,
                access: Access::Public,
            }];
        }
        if method == "Invoke"
            && let Some((inputs, ret)) = self.catalog.signature(&owner)
            && methods.is_empty()
        {
            let arity = inputs.len();
            let family = parts(&owner)
                .and_then(|(n, _)| n.split_once('#').map(|(f, _)| f))
                .unwrap_or("");
            let param_names = (0..arity)
                .map(|i| match (family, arity, i) {
                    ("System.Predicate", _, _) => "obj".to_owned(),
                    ("System.Comparison", _, 0) => "x".to_owned(),
                    ("System.Comparison", _, _) => "y".to_owned(),
                    (_, 1, _) => "arg".to_owned(),
                    _ => format!("arg{}", i + 1),
                })
                .collect();
            methods = vec![Signature {
                declaration_group: 0,
                is_override: false,
                overload_priority: 0,
                params: inputs,
                param_names,
                has_default: vec![],
                in_flags: vec![],
                is_params: false,
                expanded: false,
                result: ret,
                generics: vec![],
                rules: vec![],
                instance: true,
                extension: false,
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
            (Some((stdlib::JSON_SERIALIZER, _)), "Deserialize", [], [input, type_info])
                if obj.is_none() =>
            {
                self.expr(input, Some(&Type::String))?;
                let info_ty = self.expr(type_info, None)?;
                match info_ty.as_ref().map(plain) {
                    Some(Type::Generic(n, args))
                        if n == stdlib::JSON_TYPE_INFO && args.len() == 1 =>
                    {
                        Some(args[0].clone())
                    }
                    _ => None,
                }
            }
            (Some((stdlib::IMMUTABLE_ARRAY, args)), "AsSpan", [], slice_args)
                if obj.is_some() && args.len() == 1 =>
            {
                for a in slice_args {
                    self.expr(a, Some(&Type::Int))?;
                }
                Some(named(stdlib::READONLY_SPAN, vec![args[0].clone()]))
            }
            (Some((stdlib::IMMUTABLE_ARRAY, args)), "AsMemory", [], slice_args)
                if obj.is_some() && args.len() == 1 && args[0] == Type::Byte =>
            {
                for a in slice_args {
                    self.expr(a, Some(&Type::Int))?;
                }
                Some(Type::Struct(stdlib::BYTE_MEMORY.into()))
            }
            _ => {
                let resolved = self.receiver_arguments(
                    e,
                    receiver.as_ref(),
                    &method,
                    &mut args,
                    methods,
                    &explicit,
                )?;
                resolved.or_else(|| builtin_result(&owner, &method))
            }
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
        (String, "IndexOf" | "LastIndexOf") => Some(Int),
        (
            String,
            "ToUpper" | "ToUpperInvariant" | "ToLower" | "ToLowerInvariant" | "Trim" | "Substring"
            | "Replace" | "Insert" | "Remove" | "PadLeft" | "PadRight" | "TrimStart" | "TrimEnd",
        ) => Some(String),
        (String, "Split") => Some(Array(Box::new(String))),
        (Struct(n), "IsNullOrEmpty" | "IsNullOrWhiteSpace" | "Equals")
            if matches!(n.as_str(), "string" | "String" | "System.String") =>
        {
            Some(Bool)
        }
        (Struct(n), "Concat" | "Join")
            if matches!(n.as_str(), "string" | "String" | "System.String") =>
        {
            Some(String)
        }
        (Struct(n), "Compare" | "CompareOrdinal")
            if matches!(n.as_str(), "string" | "String" | "System.String") =>
        {
            Some(Int)
        }
        (
            Struct(n),
            "IsNaN" | "IsInfinity" | "IsPositiveInfinity" | "IsNegativeInfinity" | "IsFinite"
            | "IsNormal" | "IsSubnormal",
        ) if matches!(
            n.as_str(),
            "float" | "Single" | "System.Single" | "double" | "Double" | "System.Double"
        ) =>
        {
            Some(Bool)
        }
        (
            Struct(n),
            "Sin" | "Cos" | "Tan" | "Asin" | "Acos" | "Atan" | "Atan2" | "Sinh" | "Cosh" | "Tanh"
            | "Asinh" | "Acosh" | "Atanh" | "Pow" | "Exp" | "Log" | "Log2" | "Log10" | "Sqrt"
            | "Cbrt" | "IEEERemainder" | "CopySign" | "MaxMagnitude" | "MinMagnitude"
            | "FusedMultiplyAdd",
        ) if matches!(n.as_str(), "Math" | "System.Math") => Some(Double),
        (Struct(n), "Sign") if matches!(n.as_str(), "Math" | "System.Math") => Some(Int),
        (Struct(n), "ReadAllBytes") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(Array(Box::new(Byte)))
        }
        (Struct(n), "ReadAllLines") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(Array(Box::new(String)))
        }
        (Struct(n), "ReadAllText") if matches!(n.as_str(), "File" | "System.IO.File") => {
            Some(String)
        }
        (Struct(n), "Exists") if matches!(n.as_str(), "File" | "System.IO.File") => Some(Bool),
        (
            Struct(n),
            "WriteAllText" | "AppendAllText" | "WriteAllBytes" | "WriteAllLines" | "AppendAllLines"
            | "Delete" | "Copy" | "Move",
        ) if matches!(n.as_str(), "File" | "System.IO.File") => Some(Void),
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
