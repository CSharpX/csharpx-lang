//! Contextual source typing for calls containing anonymous functions.
//! Resolve only enough to type a lambda or a subsequent call. The ordinary
//! binder validates the closed signatures, conversions and generated bodies.
use super::*;

use crate::generics::Evidence;

pub(super) type Candidate = (Signature, SourceBounds, Vec<usize>);

fn ready(ty: &Type, (sig, bounds, _): &Candidate) -> Option<Type> {
    (!unresolved(ty, &sig.generics, bounds)).then(|| substitute(ty, bounds))
}

fn mentions(ty: &Type, param: &String) -> bool {
    unresolved(ty, std::slice::from_ref(param), &HashMap::new())
}

pub(super) fn collection_item(target: &Type) -> Option<&Type> {
    match plain(target) {
        Type::Array(item) => Some(item),
        Type::Generic(name, args)
            if matches!(
                name.as_str(),
                stdlib::LIST
                    | stdlib::ILIST
                    | stdlib::ICOLLECTION
                    | stdlib::READONLY_LIST
                    | stdlib::READONLY_COLLECTION
                    | stdlib::HASH_SET
                    | stdlib::GENERIC_QUEUE
                    | stdlib::STACK
                    | stdlib::SEQUENCE
            ) =>
        {
            args.first()
        }
        _ => None,
    }
}

pub(super) fn adapted_item(source: &Type) -> Option<&Type> {
    match plain(source) {
        Type::Array(item) => Some(item),
        Type::Generic(name, items)
            if matches!(
                name.as_str(),
                stdlib::LIST | stdlib::HASH_SET | stdlib::GENERIC_QUEUE | stdlib::STACK
            ) =>
        {
            items.first()
        }
        _ => None,
    }
}

// A collection expression targeting IList<T> creates a growable List<T>.
// An actual vector must instead keep the original fixed-size storage.
pub(super) fn list_argument(arg: &mut Expr, target: &str, item: &Type) {
    let at = arg.loc.clone();
    let mut value = std::mem::replace(arg, expr(&at, E::Null));
    let label = value.label.take();
    let literal = matches!(value.qualifier, Some(Qualifier::Collection));
    if literal && let E::NewArray(ty, _, _) = &mut value.kind {
        *ty = Some(item.clone());
        value.qualifier = None;
    }
    let kind = if literal && matches!(target, stdlib::ILIST | stdlib::ICOLLECTION) {
        E::NewInstance(named(stdlib::LIST, vec![item.clone()]), vec![value], vec![])
    } else {
        let view = named(stdlib::ARRAY_LIST_VIEW, vec![item.clone()]);
        E::Invoke(
            Box::new(expr(&at, E::TypeName(view))),
            "Wrap".into(),
            vec![value],
        )
    };
    *arg = expr(&at, kind);
    arg.label = label;
}

// Delay materializing a list or sequence until the contextual pass selects
// its target. In particular, a vector can be both a T[] and an IEnumerable<T>.
pub(super) fn finish_collection(
    arg: &mut Expr,
    i: usize,
    evidence: &Evidence,
    candidates: &[Candidate],
) -> Result<()> {
    let mut targets = candidates
        .iter()
        .map(|c| ready(c.0.value_formal(c.2[i]), c));
    let Some(Some(target)) = targets.next() else {
        return Ok(());
    };
    if targets.any(|other| other.as_ref() != Some(&target)) {
        return Ok(());
    }
    let Some((name, [item])) = parts(&target) else {
        return Ok(());
    };
    let at = arg.loc.clone();
    if stdlib::list_interface(name) {
        match evidence {
            Evidence::Elements(_) => list_argument(arg, name, item),
            Evidence::Value(Type::Array(actual)) => list_argument(arg, name, actual),
            _ => {}
        }
    } else if name == stdlib::SEQUENCE {
        let vector;
        let (ty, item) = match evidence {
            Evidence::Elements(_) => {
                vector = Type::Array(Box::new(item.clone()));
                (&vector, item)
            }
            Evidence::Value(ty) => {
                let Some(element) = adapted_item(ty) else {
                    return Ok(());
                };
                (ty, element)
            }
            _ => return Ok(()),
        };
        let source = std::mem::replace(arg, expr(&at, E::Null));
        *arg = super::linq::source(&at, source, ty, item)?;
    } else if matches!(
        name,
        stdlib::LIST | stdlib::HASH_SET | stdlib::GENERIC_QUEUE | stdlib::STACK
    ) && matches!(evidence, Evidence::Elements(_))
        && let E::NewArray(_, _, items) = &mut arg.kind
    {
        let count = expr(&at, E::Integer(items.len().to_string()));
        let saved_label = arg.label.take();
        let new = expr(&at, E::NewInstance(target, vec![count], vec![]));
        let entries = std::mem::take(items)
            .into_iter()
            .map(|value| vec![value])
            .collect();
        *arg = expr(
            &at,
            E::CollectionInit(
                Box::new(new),
                Initializers {
                    by_index: false,
                    entries,
                },
            ),
        );
        arg.label = saved_label;
    }
    Ok(())
}

impl Context<'_> {
    // Ask the existing expression typer for a natural delegate output using
    // only its input types. Generated classes and rewritten captures remain
    // private. Nested overloads can use a share of the parent's budget.
    fn probe_output(&self, arg: &Expr, inputs: Vec<Type>, probe_budget: usize) -> Option<Type> {
        let target = delegate(inputs, Type::Null);
        let ty = self.speculate(probe_budget, |probe| {
            probe.expr(&mut arg.clone(), Some(&target)).ok().flatten()
        })?;
        self.catalog.signature(&ty).map(|(_, result)| result)
    }

    // Keep speculative closures, captured names and out variables private.
    pub(super) fn speculate<R>(
        &self,
        probe_budget: usize,
        bind: impl FnOnce(&mut Context<'_>) -> R,
    ) -> R {
        let mut serial = *self.serial;
        let mut probe = Context {
            catalog: self.catalog,
            generated: &mut vec![],
            serial: &mut serial,
            owner: self.owner,
            type_params: self.type_params,
            in_lambda: self.in_lambda,
            in_iterator: self.in_iterator,
            iterator_item: self.iterator_item.clone(),
            forwarding: false,
            overflow: self.overflow,
            probe_budget,
            result: None,
            observed: None,
            vars: self.vars.clone(),
            captures: Captures::default(),
        };
        bind(&mut probe)
    }

    // A return expression supplies a lower bound, including for value types.
    // Binding a preconstructed Func<..., int> here instead would incorrectly
    // impose an invariant bound and prevent a later long result from widening it.
    fn outputs(
        &self,
        args: &[Expr],
        deferred: &[usize],
        infer: bool,
        budget: usize,
        (sig, map, order): &mut Candidate,
    ) -> Vec<Option<Type>> {
        let mut observed = vec![None; args.len()];
        let mut pending: Vec<_> = deferred
            .iter()
            .filter_map(|&i| {
                let (inputs, result) = self.catalog.signature(sig.value_formal(order[i]))?;
                Some((i, inputs, result))
            })
            .collect();
        // Visit a producer before a selector that depends on its output,
        // even if the selector appears first or already has a lower bound.
        while !pending.is_empty() {
            let known = |inputs: &[Type]| inputs.iter().all(|p| !unresolved(p, &sig.generics, map));
            let contributed: Vec<_> = sig
                .generics
                .iter()
                .filter(|param| pending.iter().any(|(_, _, output)| mentions(output, param)))
                .collect();
            let first_ready = pending.iter().position(|(_, inputs, _)| known(inputs));
            let index = pending
                .iter()
                .position(|(_, inputs, _)| {
                    known(inputs)
                        && !inputs
                            .iter()
                            .any(|t| contributed.iter().any(|p| mentions(t, p)))
                })
                .or(first_ready);
            let Some(index) = index else { break };
            let (i, inputs, output) = pending.remove(index);
            let fixed_inputs = inputs.iter().map(|p| substitute(p, map)).collect();
            let Some(actual) = self.probe_output(&args[i], fixed_inputs, budget) else {
                continue;
            };
            if infer && actual != Type::Void {
                // Type parameters already used to establish this lambda's
                // inputs are fixed for this output inference.
                let params: Vec<_> = sig
                    .generics
                    .iter()
                    .filter(|p| !inputs.iter().any(|t| mentions(t, p)))
                    .cloned()
                    .collect();
                self.catalog.bind_value(&output, &actual, &params, map);
            }
            observed[i] = Some(actual);
        }
        observed
    }

    pub(super) fn select_context(
        &self,
        args: &[Expr],
        values: &[Evidence],
        deferred: &[usize],
        infer: bool,
        candidates: &mut Vec<Candidate>,
    ) -> Result<()> {
        if candidates.is_empty() {
            return Ok(());
        }
        // A simple unbound result is supplied by normal lambda lowering.
        // Probe only when inputs compete or several sources can affect
        // the chosen delegate type.
        if self.probe_budget < PROBE_BUDGET {
            // A call inside a probe must accept its arguments. In particular,
            // the generated call for a method group cannot use a declared
            // return type as evidence when its only overload rejects the input.
            candidates.retain(|c| {
                if deferred.is_empty() {
                    return self.catalog.possible(c, args, values, &[]);
                }
                // A lambda is insufficient evidence for a user-defined
                // extension when its receiver already rules it out.
                if c.0.extension
                    && let Some(Evidence::Value(receiver)) = values.first()
                    && let Some(ty) = ready(c.0.value_formal(0), c)
                {
                    return self.catalog.implicit(plain(receiver), plain(&ty), 0);
                }
                true
            });
        }
        if candidates.len() == 1
            && (deferred.is_empty()
                || self.probe_budget == 0
                || !infer
                || candidates[0].0.generics.is_empty()
                || (deferred.len() == 1 && {
                    let (s, map, order) = &candidates[0];
                    let formal = s.value_formal(order[deferred[0]]);
                    unresolved(formal, &s.generics, map)
                        && self.catalog.contextual(formal, &s.generics, map).is_some()
                        // A sequence output needs its element type before
                        // lowering the body can insert FromArray or FromList.
                        && !self.catalog.signature(formal).is_some_and(|(_, result)| {
                            matches!(parts(&result), Some((stdlib::SEQUENCE, _)))
                        })
                }))
        {
            return Ok(());
        }
        let mut outputs = Vec::with_capacity(candidates.len());
        let child_budget = self.probe_budget / candidates.len().max(2);
        for candidate in &mut *candidates {
            outputs.push(if deferred.is_empty() || self.probe_budget == 0 {
                vec![]
            } else {
                self.outputs(args, deferred, infer, child_budget, candidate)
            });
        }
        if candidates.len() == 1 {
            return Ok(());
        }

        let mut viable: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter_map(|(i, candidate)| {
                self.catalog
                    .possible(candidate, args, values, &outputs[i])
                    .then_some(i)
            })
            .collect();
        if viable.is_empty() {
            return Ok(());
        }

        let complete = |&i: &usize| {
            let (sig, map, _) = &candidates[i];
            sig.generics.iter().all(|p| map.contains_key(p))
        };
        if viable.iter().any(complete) {
            viable.retain(complete);
        }
        // C# searches each declaration level in turn. Conversion quality
        // only breaks ties within the closest level with applicable methods.
        let depth = candidates[viable[0]].0.depth;
        viable.retain(|&index| candidates[index].0.depth == depth);
        // Agree with sema before adapting a lambda or method group to
        // the winning delegate type. Imported classes compete separately.
        if viable.len() > 1
            && viable
                .iter()
                .any(|&i| candidates[i].0.overload_priority != 0)
        {
            let mut highest = std::collections::HashMap::new();
            for &i in &viable {
                let sig = &candidates[i].0;
                let current = highest.entry(sig.declaration_group).or_insert(i32::MIN);
                *current = (*current).max(sig.overload_priority);
            }
            viable.retain(|&i| {
                let sig = &candidates[i].0;
                sig.overload_priority == highest[&sig.declaration_group]
            });
        }
        let best = viable.iter().copied().find(|&a| {
            viable.iter().all(|&b| {
                a == b
                    || self.catalog.better_context(
                        &candidates[a],
                        &candidates[b],
                        values,
                        &outputs[a],
                        &outputs[b],
                    )
            })
        });
        if let Some(index) = best {
            let winner = candidates.swap_remove(index);
            candidates.clear();
            candidates.push(winner);
        } else {
            let mut indices = 0..;
            candidates.retain(|_| viable.contains(&indices.next().unwrap()));
            for (i, value) in values.iter().enumerate() {
                if !matches!(value, Evidence::Elements(_))
                    && !matches!(value, Evidence::Value(t) if adapted_item(t).is_some())
                {
                    continue;
                }
                let mut targets = candidates
                    .iter()
                    .filter_map(|c| ready(c.0.value_formal(c.2[i]), c));
                if let Some(first) = targets.next()
                    && targets.any(|t| {
                        first != t
                            && (matches!(parts(&first), Some((stdlib::LIST | stdlib::SEQUENCE, _)))
                                || matches!(parts(&t), Some((stdlib::LIST | stdlib::SEQUENCE, _))))
                    })
                {
                    bail!(
                        "{}: error CSXX2008: ambiguous collection targets. Supply an explicitly typed array, list or sequence",
                        args[i].loc
                    );
                }
            }
            if self.probe_budget > 0 {
                for &i in deferred {
                    let mut targets = candidates
                        .iter()
                        .map(|c| ready(c.0.value_formal(c.2[i]), c));
                    if let Some(Some(first)) = targets.next()
                        && targets.any(|t| t.is_some_and(|other| other != first))
                    {
                        bail!(
                            "{}: error CSXX2008: ambiguous call with different delegate targets. Specify the lambda parameter or delegate type",
                            args[i].loc
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

impl Catalog {
    // Expressions can adapt arrays and lists to sequence parameters or
    // delegate results. Only project the evidence for the current candidate.
    // Preserve the original type for competing overloads and do not apply
    // this conversion recursively to arbitrary nested type arguments.
    pub(super) fn bind_value(
        &self,
        formal: &Type,
        actual: &Type,
        params: &[String],
        map: &mut SourceBounds,
    ) {
        let sequence;
        let actual = if let Some((target, _)) = parts(formal)
            && (target == stdlib::SEQUENCE || stdlib::list_interface(target))
            && let Some(item) = adapted_item(actual)
        {
            sequence = named(target, vec![item.clone()]);
            &sequence
        } else {
            actual
        };
        self.bind(formal, actual, params, map, Variance::Out);
    }

    fn possible(
        &self,
        candidate: &Candidate,
        args: &[Expr],
        values: &[Evidence],
        outputs: &[Option<Type>],
    ) -> bool {
        if !self.satisfies(&candidate.0, &candidate.1) {
            return false;
        }
        let accepts = |a: &Type, b: &Type| {
            self.implicit(plain(a), plain(b), 0)
                || matches!(
                    (a, b),
                    (
                        Type::Int,
                        Type::SByte
                            | Type::Byte
                            | Type::Short
                            | Type::UShort
                            | Type::UInt
                            | Type::ULong
                            | Type::Enum(_),
                    ) | (Type::Long, Type::ULong)
                )
        };
        for (i, &p) in candidate.2.iter().enumerate() {
            let formal = candidate.0.formal(p);
            let is_in = candidate.0.in_flags.get(p) == Some(&true);
            let is_explicit_in = matches!(args[i].kind, E::InRef(_));
            let is_reference = matches!(args[i].kind, E::OutVar(..) | E::ByRef(..));
            if is_explicit_in && !is_in {
                return false;
            }
            if is_reference && (is_in || !matches!(formal, Type::ByRef(..))) {
                return false;
            }
            if !is_in && !is_reference && matches!(formal, Type::ByRef(..)) {
                return false;
            }
            let effective_formal = if is_in && !is_explicit_in {
                candidate.0.value_formal(p)
            } else {
                formal
            };
            let Some(target) = ready(effective_formal, candidate) else {
                continue;
            };
            match (&values[i], plain(&target)) {
                (Evidence::Elements(items), target)
                    if collection_item(target).is_some_and(|item| {
                        items.iter().all(|v| match v {
                            Evidence::Value(t) => accepts(t, item),
                            _ => true,
                        })
                    }) => {}
                (Evidence::Elements(_), _) => return false,
                (Evidence::Value(ty), Type::ByRef(inner, _)) if ty != inner.as_ref() => {
                    return false;
                }
                (Evidence::Value(_), Type::ByRef(..)) => {}
                (Evidence::Value(ty), param) if !accepts(ty, param) => return false,
                (Evidence::None, param) => {
                    if let Some(Some(output)) = outputs.get(i)
                        && let Some((_, ret)) = self.signature(param)
                        && ret != Type::Void
                        && !accepts(output, &ret)
                    {
                        return false;
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn better_context(
        &self,
        a: &Candidate,
        b: &Candidate,
        values: &[Evidence],
        left: &[Option<Type>],
        right: &[Option<Type>],
    ) -> bool {
        let mut better = false;
        let mut identical = true;
        let prefers = |value: &Type, x: &Type, y: &Type| {
            value == x
                || (value != y
                    && x.prefers_view(y, Some(value))
                        .unwrap_or_else(|| self.implicit(x, y, 0) && !self.implicit(y, x, 0)))
        };
        for (i, (&pa, &pb)) in a.2.iter().zip(&b.2).enumerate() {
            let (x, y) = (a.0.value_formal(pa), b.0.value_formal(pb));
            let (Some(x), Some(y)) = (ready(x, a), ready(y, b)) else {
                identical = false;
                continue;
            };
            if x == y {
                continue;
            }
            identical = false;
            match (&values[i], plain(&x), plain(&y)) {
                (Evidence::Elements(items), x, y) => {
                    if self.implicit(y, x, 0) {
                        return false;
                    }
                    if self.implicit(x, y, 0) {
                        better = true;
                        continue;
                    }
                    let (Some(x), Some(y)) = (collection_item(x), collection_item(y)) else {
                        continue;
                    };
                    if x == y {
                        continue;
                    }
                    for item in items {
                        let Evidence::Value(item) = item else {
                            continue;
                        };
                        if prefers(item, y, x) {
                            return false;
                        }
                        better |= prefers(item, x, y);
                    }
                }
                (Evidence::Value(value), x, y) => {
                    if prefers(value, y, x) {
                        return false;
                    }
                    better |= prefers(value, x, y);
                }
                _ => {
                    if let (Some(Some(r)), Some(Some(s))) = (left.get(i), right.get(i))
                        && let (Some((_, x)), Some((_, y))) =
                            (self.signature(&x), self.signature(&y))
                    {
                        // The body can have a different type for each input
                        // signature. Prefer an exact result, breaking ties
                        // with the implicit conversion between result types.
                        if (r == &x) != (s == &y) {
                            if s == &y {
                                return false;
                            }
                            better = true;
                        } else if x != y {
                            if self.implicit(&y, &x, 0) {
                                return false;
                            }
                            better |= self.implicit(&x, &y, 0);
                        }
                    }
                }
            }
        }
        let no_defaults = !a.0.expanded
            && !b.0.expanded
            && a.0.params.len() == a.2.len()
            && b.0.params.len() > b.2.len()
            && (!identical || a.0.generics.len() == b.0.generics.len());
        better
            || no_defaults
            || (identical && !a.0.expanded && b.0.expanded)
            || (identical
                && !b.0.generics.is_empty()
                && (a.0.generics.is_empty()
                    || crate::generics::more_specific(
                        &a.0.generics,
                        &b.0.generics,
                        a.2.iter()
                            .zip(&b.2)
                            .map(|(&pa, &pb)| (a.0.value_formal(pa), b.0.value_formal(pb))),
                    )))
    }
}
