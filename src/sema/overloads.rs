//! Bind calls before lowering so overloaded functions keep unique numeric IDs.
use super::*;
use crate::generics::Evidence;

pub(super) enum Receiver<'a> {
    Static,
    Imported(&'a [String]),
    Extension(&'a [String], &'a Expr),
    Base,
    Instance,
    // An unqualified call inside an instance method can also select a static method.
    Either,
}

impl Receiver<'_> {
    fn accepts(&self, method: &Method) -> bool {
        match self {
            Self::Static => !method.instance,
            Self::Imported(_) => !method.instance && !method.extension,
            Self::Extension(..) => !method.instance && method.extension,
            Self::Base | Self::Instance => method.instance,
            Self::Either => true,
        }
    }
}

fn method_label(class: &str, name: &str) -> String {
    let owner = ast::struct_owner(class);
    let class = owner.as_deref().unwrap_or(class);
    match name {
        "<ctor>" => class.to_owned(),
        _ if class.is_empty() || class == ast::TOP_LEVEL_CLASS => name.to_owned(),
        _ if class.ends_with("#factory") => {
            format!("{}.{name}", class.trim_end_matches("#factory"))
        }
        _ if class == crate::stdlib::VALUE_TASK_VOID => {
            format!("{}.{name}", crate::stdlib::VALUE_TASK)
        }
        _ => format!("{class}.{name}"),
    }
}

fn types<'a>(values: impl Iterator<Item = &'a Type>) -> String {
    values
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn signature(class: &str, method: &Method) -> String {
    let params = method
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if method.is_in_param(i)
                && let Type::ByRef(inner, false) = &p.1
            {
                format!("in {inner}")
            } else if method.is_params && i + 1 == method.params.len() {
                format!("params {}", p.1)
            } else {
                p.1.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if ast::conversion_operator(&method.name) {
        let owner = ast::struct_owner(class);
        let class = owner.as_deref().unwrap_or(class);
        let kind = if method.name == ast::IMPLICIT_CONVERSION {
            "implicit"
        } else {
            "explicit"
        };
        return format!("{class}.{kind} operator {}({params})", method.ret);
    }
    format!("{}({params})", method_label(class, &method.name))
}

#[derive(Clone)]
struct Applicable<'a> {
    depth: usize,
    index: usize,
    method: &'a Method,
    template: Option<&'a Method>,
    order: Vec<usize>,
    expanded: bool,
    omitted_defaults: usize,
}

impl Applicable<'_> {
    fn formal(&self, p: usize) -> &Type {
        if self.expanded
            && p + 1 == self.method.params.len()
            && let Type::Array(item) = &self.method.params[p].1
        {
            return item;
        }
        &self.method.params[p].1
    }

    fn is_in(&self, p: usize) -> bool {
        self.method.is_in_param(p)
    }
}

pub(crate) fn effective_param_name(method: &Method, index: usize) -> Option<&str> {
    let raw = method.params[index].2.as_str();
    if raw == "#other" {
        Some("other")
    } else if let Some(rest) = raw.strip_prefix("#out") {
        (!rest.is_empty()).then_some(rest)
    } else if raw.starts_with('#') {
        None
    } else {
        Some(raw)
    }
}

// Use the two already-bound candidates, not a second binding pass. This
// matters for overloaded factories whose callers can supply a literal zero
// for either an enum option or a user-defined numeric conversion.
fn ambiguity_hint(
    args: &[ast::Expr],
    reduced: bool,
    left: (&Applicable<'_>, &Method),
    right: (&Applicable<'_>, &Method),
) -> String {
    let ((a, visible_a), (b, visible_b)) = (left, right);
    if a.expanded || b.expanded {
        return String::new();
    }
    let receiver = usize::from(reduced);
    for (i, ((&p, &q), arg)) in a
        .order
        .iter()
        .zip(&b.order)
        .zip(args)
        .enumerate()
        .skip(receiver)
    {
        if arg.label.is_some() || a.formal(p) == b.formal(q) {
            continue;
        }
        if let (Some(x), Some(y)) = (
            effective_param_name(visible_a, p),
            effective_param_name(visible_b, q),
        ) && x != y
        {
            // A positional argument always fills its own slot here. Naming
            // it after a different slot leaves that required slot empty,
            // even when the other candidate also has the specified name.
            let excludes = |m: &Method, slot: usize, name: &str| {
                (m.param_default(slot).is_none() && !(m.is_params && slot + 1 == m.params.len()))
                    || (receiver..m.params.len()).all(|j| effective_param_name(m, j) != Some(name))
            };
            if excludes(visible_a, p, y) && excludes(visible_b, q, x) {
                return format!(
                    ". Argument {} can bind to '{x}' or '{y}'. Specify the intended parameter name",
                    i + 1 - receiver
                );
            }
        }
    }
    String::new()
}

pub(super) fn validate_named_call_site(args: &[ast::Expr]) -> Result<()> {
    let mut seen = HashSet::new();
    for arg in args {
        if let Some(label) = arg.label.as_deref() {
            ensure!(
                seen.insert(label),
                "{}: error CSXX2008: duplicate named argument '{label}'",
                arg.loc
            );
        }
    }
    Ok(())
}

pub(super) fn match_names<'n>(
    callee: &str,
    args: &[ast::Expr],
    param_name: impl FnMut(usize) -> Option<&'n str>,
    arity: usize,
) -> std::result::Result<Vec<usize>, String> {
    match_names_ext(callee, args, param_name, |_| false, false, false, arity).map(|(o, _)| o)
}

pub(super) fn match_names_ext<'n>(
    callee: &str,
    args: &[ast::Expr],
    mut param_name: impl FnMut(usize) -> Option<&'n str>,
    mut has_default: impl FnMut(usize) -> bool,
    is_params: bool,
    expanded: bool,
    arity: usize,
) -> std::result::Result<(Vec<usize>, usize), String> {
    if expanded && (!is_params || arity == 0) {
        return Err(format!("'{callee}' expects {arity} arguments"));
    }
    let last = arity.saturating_sub(1);
    if !expanded && args.len() > arity {
        return Err(format!("'{callee}' expects at most {arity} arguments"));
    }
    let mut order = Vec::with_capacity(args.len());
    let mut covered = vec![false; arity];
    let mut out_of_position: Option<(&Loc, &str)> = None;
    for (i, arg) in args.iter().enumerate() {
        if let Some(label) = arg.label.as_deref() {
            let Some(p_idx) = (0..arity).find(|&p| param_name(p) == Some(label)) else {
                return Err(format!(
                    "{}: error CSXX2008: '{}' has no parameter named '{label}'",
                    arg.loc, callee
                ));
            };
            if expanded && p_idx == last {
                return Err(format!(
                    "{}: error CSXX2008: named argument '{label}' cannot specify expanded params elements",
                    arg.loc
                ));
            }
            if covered[p_idx] {
                return Err(format!(
                    "{}: error CSXX2008: named argument '{label}' specifies a parameter for which a positional argument has already been given",
                    arg.loc
                ));
            }
            if p_idx != i && out_of_position.is_none() {
                out_of_position = Some((&arg.loc, label));
            }
            covered[p_idx] = true;
            order.push(p_idx);
        } else {
            if let Some((named_loc, label)) = out_of_position {
                return Err(format!(
                    "{named_loc}: error CSXX2008: named argument '{label}' is used out-of-position but is followed by an unnamed argument"
                ));
            }
            let p_idx = if expanded && i >= last { last } else { i };
            if p_idx >= arity {
                return Err(format!("'{callee}' expects {arity} arguments"));
            }
            if (!expanded || p_idx != last) && covered[p_idx] {
                return Err(format!(
                    "{}: error CSXX2008: parameter at position {} was already specified",
                    arg.loc, p_idx
                ));
            }
            covered[p_idx] = true;
            order.push(p_idx);
        }
    }
    let mut omitted_defaults = 0;
    for (p, &cov) in covered.iter().enumerate() {
        if !cov {
            if has_default(p) {
                omitted_defaults += 1;
            } else if expanded && p == last {
                // Only the expanded form supplies an empty T[0]. Treating this
                // as a normal call would tie with a parameterless overload.
            } else {
                let missing = param_name(p).unwrap_or("?");
                return Err(format!(
                    "'{callee}' is missing required argument for parameter '{missing}'"
                ));
            }
        }
    }
    Ok((order, omitted_defaults))
}

// Bind argument expressions once, in source order. Keep the values of
// collection elements until the selected overload supplies the target
// type. A missing value is a target-typed default or an out declaration.
enum Argument {
    Scalar(Option<Expr>),
    Items(Vec<Argument>),
}

impl Argument {
    fn scalar(&self) -> Option<&Expr> {
        match self {
            Self::Scalar(v) => v.as_ref(),
            Self::Items(_) => None,
        }
    }

    fn evidence(&self, arg: &ast::Expr) -> Evidence {
        match self {
            Self::Scalar(Some(v)) => Evidence::Value(v.ty.clone()),
            Self::Scalar(None) => match &arg.kind {
                A::OutVar(Some(ty), _) => Evidence::Value(Type::ByRef(Box::new(ty.clone()), true)),
                _ => Evidence::None,
            },
            Self::Items(items) => {
                let A::NewArray(_, _, nodes) = &arg.kind else {
                    unreachable!()
                };
                let mut types = vec![];
                for (item, node) in items.iter().zip(nodes) {
                    let evidence = item.evidence(node);
                    if evidence != Evidence::None && !types.contains(&evidence) {
                        types.push(evidence);
                    }
                }
                Evidence::Elements(types)
            }
        }
    }
}

impl<'a> Checker<'a> {
    pub(super) fn implicit(&self, source: &Type, target: &Type) -> bool {
        self.implicit_kind(source, target, true)
    }

    pub(super) fn standard_implicit(&self, source: &Type, target: &Type) -> bool {
        self.implicit_kind(source, target, false)
    }

    fn implicit_kind(&self, source: &Type, target: &Type, user: bool) -> bool {
        if let (Type::Struct(a), Type::Struct(b)) = (source, target)
            && a != b
            && crate::tuples::is_tuple(a)
            && crate::tuples::is_tuple(b)
            && let (Some(a), Some(b)) = (self.layouts.get(a.as_str()), self.layouts.get(b.as_str()))
        {
            return a.fields.len() == b.fields.len()
                && a.fields
                    .iter()
                    .zip(&b.fields)
                    .all(|((_, a, _), (_, b, _))| self.implicit_kind(a, b, user));
        }
        source == target
            || self.view_of(target, source)
            || target.memory_of(source)
            || widens(source, target)
            || (matches!(target, Type::Struct(n) if n == crate::stdlib::INT_PTR)
                && matches!(source, SByte | Byte | Short | UShort | Int))
            || (matches!(target, Type::Struct(n) if n == crate::stdlib::UINT_PTR)
                && matches!(source, Byte | UShort | UInt | Char))
            || (self.unsafe_depth > 0
                && ((*source == Null && matches!(target, Type::Pointer(_)))
                    || (matches!(source, Type::Pointer(_))
                        && matches!(target, Type::Pointer(inner) if **inner == Void))))
            || (*source == Null && (target.reference() || self.nullable_inner(target).is_some()))
            || self.nullable_inner(target).is_some_and(|inner| {
                let input = self.nullable_inner(source);
                let src = input.as_ref().unwrap_or(source);
                src == &inner
                    || widens(src, &inner)
                    || (crate::tuples::value(src)
                        && crate::tuples::value(&inner)
                        && self.implicit_kind(src, &inner, user))
            })
            || (target.object_root() && self.boxable(source))
            || self.contracts.accepts(target, source)
            || (user && self.has_user_conversion(source, target, None))
    }

    fn call_argument(&mut self, arg: &ast::Expr) -> Result<Argument> {
        if matches!(arg.qualifier, Some(ast::Qualifier::Collection))
            && let A::NewArray(None, None, items) = &arg.kind
        {
            return items
                .iter()
                .map(|v| self.call_argument(v))
                .collect::<Result<_>>()
                .map(Argument::Items);
        }
        self.argument(arg).map(Argument::Scalar)
    }

    fn accepts_value(&self, v: &Expr, ty: &Type) -> bool {
        self.standard_value(v, ty)
            || self.has_user_conversion(&v.ty, ty, Some(v))
            || (self.tuple_operand(ty) && self.implicit(&v.ty, ty))
    }

    pub(super) fn standard_value(&self, v: &Expr, ty: &Type) -> bool {
        self.standard_implicit(&v.ty, ty)
            || enums::zero(v, ty)
            || numbers::implicit_constant(v, ty)
            || self.nullable_inner(ty).is_some_and(|inner| {
                enums::zero(v, &inner) || numbers::implicit_constant(v, &inner)
            })
    }

    // Operands already have HIR. Preserve those nodes so selection cannot
    // bind side effects twice, or expand an expression tree for every overload.
    pub(super) fn operator_candidate(
        &self,
        loc: &Loc,
        op: &str,
        values: &[&Expr],
    ) -> Result<Option<Candidate<'a>>> {
        let Some(name) = ast::user_operator(op, values.len()) else {
            return Ok(None);
        };
        let mut candidates: Vec<Candidate<'a>> = Vec::new();
        for value in values {
            let table;
            let owner = match &value.ty {
                Type::Class(n) => n.as_str(),
                Type::Struct(n) => {
                    table = ast::struct_members(n);
                    table.as_str()
                }
                _ => continue,
            };
            // Each operand contributes the first level of its hierarchy
            // containing an applicable declaration. A shared base can be
            // reached twice. Even a duplicate still stops this lookup.
            for level in self.contracts.chain(owner) {
                let Some(group) = self.symbols.get(&(level, name)) else {
                    continue;
                };
                let mut found = false;
                for &(id, method) in group {
                    if method.params.len() == values.len()
                        && values
                            .iter()
                            .zip(&method.params)
                            .all(|(arg, (_, ty, _))| self.accepts_value(arg, ty))
                    {
                        found = true;
                        if !candidates.iter().any(|(i, _)| *i == id) {
                            candidates.push((id, method));
                        }
                    }
                }
                if found {
                    break;
                }
            }
        }
        let Some(mut best) = candidates.first().copied() else {
            return Ok(None);
        };
        let better = |a: &Method, b: &Method| {
            let mut preferred = false;
            for ((value, (_, x, _)), (_, y, _)) in values.iter().zip(&a.params).zip(&b.params) {
                if x != y {
                    if self.prefers(Some(value), y, x) {
                        return false;
                    }
                    preferred |= self.prefers(Some(value), x, y);
                }
            }
            preferred
        };
        for &candidate in &candidates[1..] {
            if better(candidate.1, best.1) {
                best = candidate;
            }
        }
        for (id, method) in candidates {
            ensure!(
                id == best.0 || better(best.1, method),
                "{loc}: error CSXX2007: ambiguous operator '{op}' on ({}) declared at {} and {}",
                types(values.iter().map(|v| &v.ty)),
                best.1.loc,
                method.loc
            );
        }
        Ok(Some(best))
    }

    pub(super) fn operator_call(
        &mut self,
        loc: &Loc,
        (id, method): Candidate,
        operands: Vec<Expr>,
    ) -> Result<Expr> {
        let args = operands
            .into_iter()
            .zip(&method.params)
            .map(|(arg, (_, ty, _))| self.convert(loc, arg, ty.clone()))
            .collect::<Result<_>>()?;
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::Call(id, args),
        })
    }

    fn accepts_argument(
        &self,
        value: &Argument,
        arg: &ast::Expr,
        target: &Type,
        is_in_param: bool,
    ) -> bool {
        let accepts_items = |items: &[Argument], ty: &Type| {
            let A::NewArray(_, _, nodes) = &arg.kind else {
                unreachable!()
            };
            items
                .iter()
                .zip(nodes)
                .all(|(item, node)| self.accepts_argument(item, node, ty, false))
        };
        if matches!(arg.kind, A::InRef(_)) {
            if !is_in_param {
                return false;
            }
            let (Argument::Scalar(Some(v)), Type::ByRef(inner, false)) = (value, target) else {
                return false;
            };
            let Type::ByRef(src_inner, false) = &v.ty else {
                return false;
            };
            return src_inner.as_ref() == inner.as_ref();
        }
        if is_in_param {
            if matches!(arg.kind, A::ByRef(..) | A::OutVar(..)) {
                return false;
            }
            let Type::ByRef(inner, false) = target else {
                return false;
            };
            return self.accepts_argument(value, arg, inner, false);
        }
        match (value, &arg.kind, target) {
            (Argument::Items(items), _, Type::Array(ty)) => accepts_items(items, ty),
            (Argument::Items(items), _, ty) if ty.span_view() => self
                .span_element(ty)
                .is_some_and(|elem| accepts_items(items, &elem)),
            (Argument::Items(items), _, Type::Class(name))
                if matches!(
                    name.split('<').next(),
                    Some(
                        crate::stdlib::LIST
                            | crate::stdlib::HASH_SET
                            | crate::stdlib::GENERIC_QUEUE
                            | crate::stdlib::STACK,
                    )
                ) =>
            {
                self.objects
                    .get(name.as_str())
                    .and_then(|fs| fs.first())
                    .and_then(|f| match &f.ty {
                        Type::Array(elem) => Some(elem.as_ref()),
                        _ => None,
                    })
                    .is_some_and(|elem| accepts_items(items, elem))
            }
            (Argument::Scalar(Some(v)), _, ty) => self.accepts_value(v, ty),
            (Argument::Scalar(None), A::OutVar(t, _), Type::ByRef(element, true)) => {
                t.as_ref().is_none_or(|ty| ty == element.as_ref())
            }
            (Argument::Scalar(None), A::ByRef(_, true), Type::ByRef(_, true)) => true,
            (Argument::Scalar(None), A::Default(None), ty) => !matches!(ty, Type::ByRef(..)),
            (Argument::Scalar(None), A::TargetNew(..), ty) => {
                let construct_ty = self.nullable_inner(ty).unwrap_or_else(|| ty.clone());
                matches!(
                    construct_ty,
                    Type::Struct(_) | Type::Class(_) | Type::Enum(_)
                )
            }
            _ => false,
        }
    }

    pub(super) fn in_argument(&mut self, val: Expr) -> Expr {
        let ty = val.ty.clone();
        let target = Type::ByRef(Box::new(ty.clone()), false);
        if self.is_addressable_for_in(&val) {
            return Expr {
                ty: target,
                kind: E::Borrow(Box::new(val)),
            };
        }
        let slot = self.locals.len();
        self.locals.push(ty.clone());
        let init = store(slot, val);
        let borrow = Expr {
            ty: target.clone(),
            kind: E::Borrow(Box::new(local(slot, ty))),
        };
        Expr {
            ty: target,
            kind: E::Sequence(Box::new(init), Box::new(borrow)),
        }
    }

    fn convert_argument(
        &mut self,
        arg: &ast::Expr,
        value: Argument,
        target: &Type,
        is_in_param: bool,
    ) -> Result<Expr> {
        if is_in_param {
            let Type::ByRef(inner, false) = target else {
                unreachable!("in parameter must be ByRef(_, false)");
            };
            if matches!(arg.kind, A::InRef(_)) {
                let Argument::Scalar(Some(borrowed)) = value else {
                    bail!("{}: error CSXX2021: invalid 'in' argument", arg.loc);
                };
                ensure!(
                    borrowed.ty == *target,
                    "{}: error CSXX2021: 'in' argument type '{}' must match 'in {inner}'",
                    arg.loc,
                    borrowed.ty
                );
                return Ok(borrowed);
            }
            ensure!(
                !matches!(arg.kind, A::ByRef(..) | A::OutVar(..)),
                "{}: error CSXX2021: cannot pass ref or out to an 'in' parameter",
                arg.loc
            );
            let val = self.convert_argument(arg, value, inner, false)?;
            return Ok(self.in_argument(val));
        }
        ensure!(
            !matches!(arg.kind, A::InRef(_)),
            "{}: error CSXX2021: argument has 'in' modifier, which requires an 'in' parameter",
            arg.loc
        );
        let items = match value {
            Argument::Scalar(v) => return self.finish_argument(arg, v, target),
            Argument::Items(items) => items,
        };
        self.validate_type(&arg.loc, target)?;
        if matches!(target, Type::Class(_)) || target.span_view() {
            return self.value_as(arg, target.clone());
        }
        let Type::Array(item) = target else {
            bail!(
                "{}: error CSXX2003: a collection expression requires an array, span or list parameter, found '{target}'",
                arg.loc
            )
        };
        let A::NewArray(_, _, nodes) = &arg.kind else {
            unreachable!()
        };
        let length = constant(Int, items.len() as i64);
        let values = nodes
            .iter()
            .zip(items)
            .map(|(node, v)| self.convert_argument(node, v, item, false))
            .collect::<Result<_>>()?;
        Ok(Expr {
            ty: target.clone(),
            kind: E::Array(Box::new(length), values),
        })
    }

    // A conversion is better when it is exact, or when its target can
    // implicitly convert to the other target but not vice versa.
    fn prefers(&self, value: Option<&Expr>, a: &Type, b: &Type) -> bool {
        if let Some(v) = value {
            if &v.ty == a {
                return true;
            }
            if &v.ty == b {
                return false;
            }
        }
        if let Some(prefer) = self.prefers_view(a, b, value.map(|v| &v.ty)) {
            return prefer;
        }
        // Signed targets win ties against an unsigned target of equal or greater width.
        matches!((a, b), (Int, UInt | ULong) | (Long, ULong))
            || self.implicit(a, b) && !self.implicit(b, a)
    }

    // Keep comparisons at the same nesting depth as the target. An
    // empty row supplies no preference, and a mixed row can favor both.
    fn prefers_element(&self, arg: &Argument, a: &Type, b: &Type) -> bool {
        if let (Argument::Items(values), Type::Array(x), Type::Array(y)) = (arg, a, b) {
            return values.iter().any(|v| self.prefers_element(v, x, y));
        }
        a != b && self.prefers(arg.scalar(), a, b)
    }

    fn better(
        &self,
        left: &Applicable,
        right: &Applicable,
        raw_args: &[ast::Expr],
        args: &[Argument],
        reduced: bool,
    ) -> bool {
        let mut equal = true;
        let mut better = false;
        let mut in_tie_favor_left = false;
        let mut in_tie_favor_right = false;
        for (((&lp, &rp), arg), raw) in left.order.iter().zip(&right.order).zip(args).zip(raw_args)
        {
            let a_raw = left.formal(lp);
            let b_raw = right.formal(rp);
            let a = match (left.is_in(lp) || (reduced && lp == 0), a_raw) {
                (true, Type::ByRef(inner, false)) if !matches!(raw.kind, A::InRef(_)) => {
                    inner.as_ref()
                }
                _ => a_raw,
            };
            let b = match (right.is_in(rp) || (reduced && rp == 0), b_raw) {
                (true, Type::ByRef(inner, false)) if !matches!(raw.kind, A::InRef(_)) => {
                    inner.as_ref()
                }
                _ => b_raw,
            };
            if a == b {
                if !matches!(raw.kind, A::InRef(_)) && left.is_in(lp) != right.is_in(rp) {
                    if !left.is_in(lp) {
                        in_tie_favor_left = true;
                    } else {
                        in_tie_favor_right = true;
                    }
                }
                continue;
            }
            equal = false;
            if let Argument::Items(items) = arg {
                if let (Type::Array(ea), Type::Array(eb)) = (a, b) {
                    // [] cannot favor either element type.
                    for value in items {
                        if self.prefers_element(value, eb, ea) {
                            return false;
                        }
                        better |= self.prefers_element(value, ea, eb);
                    }
                    continue;
                }
                if let Some(pref) = self.prefers_view(a, b, None) {
                    if !pref {
                        return false;
                    }
                    better = true;
                    continue;
                }
            }
            if self.prefers(arg.scalar(), b, a) {
                return false;
            }
            better |= self.prefers(arg.scalar(), a, b);
        }
        // Roslyn also breaks an otherwise undecided conversion tie for
        // unrelated parameter types this way (e.g. 0 to E? versus long).
        // This never overrides a better conversion in either direction.
        let no_defaults = left.omitted_defaults == 0 && right.omitted_defaults != 0;
        if !equal {
            return better || (!left.expanded && !right.expanded && no_defaults);
        }
        if in_tie_favor_left != in_tie_favor_right {
            return in_tie_favor_left;
        }
        let template_cmp = match (left.template, right.template) {
            (None, Some(_)) => Some(true),
            (Some(_), None) => Some(false),
            (Some(a), Some(b)) => {
                let left_more = crate::generics::more_specific(
                    &a.type_params,
                    &b.type_params,
                    left.order
                        .iter()
                        .zip(&right.order)
                        .map(|(&lp, &rp)| (&a.params[lp].1, &b.params[rp].1)),
                );
                let right_more = crate::generics::more_specific(
                    &b.type_params,
                    &a.type_params,
                    right
                        .order
                        .iter()
                        .zip(&left.order)
                        .map(|(&rp, &lp)| (&b.params[rp].1, &a.params[lp].1)),
                );
                if left_more != right_more {
                    Some(left_more)
                } else {
                    None
                }
            }
            (None, None) => None,
        };
        if let Some(win) = template_cmp {
            return win;
        }
        if left.expanded != right.expanded {
            return !left.expanded;
        }
        if left.expanded && left.method.params.len() != right.method.params.len() {
            // For identical expanded parameter lists, prefer the candidate
            // with more declared parameters (fewer elements to pack).
            return left.method.params.len() > right.method.params.len();
        }
        // One candidate must consume every declared parameter. Two calls
        // both requiring substitution remain tied, regardless of count.
        no_defaults
    }

    pub(super) fn with_prefix(prefix: Option<Expr>, call: Expr) -> Expr {
        match prefix {
            None => call,
            Some(init) => Expr {
                ty: call.ty.clone(),
                kind: E::Sequence(Box::new(init), Box::new(call)),
            },
        }
    }

    pub(super) fn chain_steps(steps: Vec<Expr>) -> Option<Expr> {
        let mut iter = steps.into_iter();
        let mut acc = iter.next()?;
        for step in iter {
            acc = Expr {
                ty: step.ty.clone(),
                kind: E::Sequence(Box::new(acc), Box::new(step)),
            };
        }
        Some(acc)
    }

    pub(super) fn hoist_lvalue(&mut self, loc: &Loc, target: Expr, steps: &mut Vec<Expr>) -> Expr {
        let ty = target.ty.clone();
        match target.kind {
            E::Load(_) | E::Static(_) => target,
            E::Deref(ptr) if matches!(ptr.ty, Type::ByRef(..)) => Expr {
                ty,
                kind: E::Deref(ptr),
            },
            E::Deref(ptr) => {
                let ptr = self.hoist_value(loc, *ptr, steps);
                Expr {
                    ty,
                    kind: E::Deref(Box::new(ptr)),
                }
            }
            E::Field(base, index) => {
                let base = self.hoist_lvalue(loc, *base, steps);
                Expr {
                    ty,
                    kind: E::Field(Box::new(base), index),
                }
            }
            E::ObjectField(obj, index) => {
                let obj = self.hoist_value(loc, *obj, steps);
                Expr {
                    ty,
                    kind: E::ObjectField(Box::new(obj), index),
                }
            }
            E::Index(arr, idx) => {
                let arr = self.hoist_value(loc, *arr, steps);
                let idx = self.hoist_value(loc, *idx, steps);
                Expr {
                    ty,
                    kind: E::Index(Box::new(arr), Box::new(idx)),
                }
            }
            E::Item {
                receiver,
                index,
                get,
                set,
            } => {
                let receiver = self.hoist_value(loc, *receiver, steps);
                let index = self.hoist_value(loc, *index, steps);
                Expr {
                    ty,
                    kind: E::Item {
                        receiver: Box::new(receiver),
                        index: Box::new(index),
                        get,
                        set,
                    },
                }
            }
            E::Cell(mat, indices) => {
                let mat = self.hoist_value(loc, *mat, steps);
                let indices = indices
                    .into_iter()
                    .map(|arg| self.hoist_value(loc, arg, steps))
                    .collect();
                Expr {
                    ty,
                    kind: E::Cell(Box::new(mat), indices),
                }
            }
            _ => self.hoist_value(loc, target, steps),
        }
    }

    pub(super) fn hoist_value(&mut self, loc: &Loc, expr: Expr, steps: &mut Vec<Expr>) -> Expr {
        if matches!(
            expr.kind,
            E::Const(_) | E::Float(_) | E::Decimal(_) | E::Null | E::String(_)
        ) {
            return expr;
        }
        if let E::Borrow(target) = expr.kind {
            let target = self.hoist_lvalue(loc, *target, steps);
            return Expr {
                ty: expr.ty,
                kind: E::Borrow(Box::new(target)),
            };
        }
        let ty = expr.ty.clone();
        let slot = self.locals.len();
        self.locals.push(ty.clone());
        if spans::is_ref_like_type(&ty, self.layouts) {
            self.stack_budget
                .initialize(slot, loc, &expr, self.definitions, self.layouts);
        }
        steps.push(store(slot, expr));
        local(slot, ty)
    }

    pub(super) fn order_evaluated_arguments(
        &mut self,
        arity: usize,
        call_site_exprs: Vec<(&Loc, usize, Expr)>,
    ) -> (Vec<Expr>, Option<Expr>) {
        if call_site_exprs
            .iter()
            .enumerate()
            .all(|(i, &(_, p, _))| i == p)
        {
            return (
                call_site_exprs.into_iter().map(|(_, _, e)| e).collect(),
                None,
            );
        }
        let mut steps = Vec::new();
        let mut ordered: Vec<Option<Expr>> = (0..arity).map(|_| None).collect();
        for (loc, p, expr) in call_site_exprs {
            let value = self.hoist_value(loc, expr, &mut steps);
            ordered[p] = Some(value);
        }
        (
            ordered.into_iter().map(|e| e.unwrap()).collect(),
            Self::chain_steps(steps),
        )
    }

    pub(super) fn eval_default_param(
        &mut self,
        declaring_class: &str,
        method: &Method,
        p: usize,
    ) -> Result<Expr> {
        let def_expr = method
            .param_default(p)
            .expect("missing default parameter expression");
        let formal = &method.params[p].1;
        let is_in = method.is_in_param(p);
        let value_ty = if is_in && let Type::ByRef(inner, false) = formal {
            inner.as_ref()
        } else {
            formal
        };
        let val = {
            let mut env = consts::ConstEnv {
                current_class: declaring_class.to_owned(),
                entries: self.const_entries,
                table: self.consts,
                evaluated: Some(self.const_values),
                cache: None,
                visiting: None,
                local_consts: None,
                fn_locals: Vec::new(),
                fuel: 10_000,
                contracts: self.contracts,
                layouts: self.layouts,
                objects: self.objects,
                statics: self.statics,
                symbols: self.symbols,
                expansion: self.expansion,
            };
            env.parameter_default(def_expr, value_ty)?
        };
        if is_in {
            let slot = self.locals.len();
            self.locals.push(value_ty.clone());
            let init = store(slot, val);
            let borrow = Expr {
                ty: formal.clone(),
                kind: E::Borrow(Box::new(local(slot, value_ty.clone()))),
            };
            Ok(Expr {
                ty: formal.clone(),
                kind: E::Sequence(Box::new(init), Box::new(borrow)),
            })
        } else {
            Ok(val)
        }
    }

    pub(super) fn finalize_method_arguments(
        &mut self,
        declaring_class: &str,
        method: &Method,
        defaults: &Method,
        expanded: bool,
        call_site_exprs: Vec<(&Loc, usize, Expr)>,
    ) -> Result<(Vec<Expr>, Option<Expr>)> {
        let arity = method.params.len();
        let last = arity.saturating_sub(1);
        if !expanded
            && call_site_exprs.len() == arity
            && call_site_exprs
                .iter()
                .enumerate()
                .all(|(i, &(_, p, _))| i == p)
        {
            return Ok((
                call_site_exprs.into_iter().map(|(_, _, e)| e).collect(),
                None,
            ));
        }
        let needs_hoisting = call_site_exprs
            .iter()
            .enumerate()
            .any(|(i, &(_, p, _))| p < i)
            || call_site_exprs.windows(2).any(|w| w[0].1 > w[1].1);
        let mut steps = Vec::new();
        let mut ordered: Vec<Option<Expr>> = (0..arity).map(|_| None).collect();
        let mut expanded_items: Vec<Expr> = Vec::new();
        for (loc, p, expr) in call_site_exprs {
            let value = if needs_hoisting {
                self.hoist_value(loc, expr, &mut steps)
            } else {
                expr
            };
            if expanded && p == last {
                expanded_items.push(value);
            } else {
                ordered[p] = Some(value);
            }
        }
        if method.is_params && ordered[last].is_none() {
            let arr_ty = method.params[last].1.clone();
            let count = constant(Int, expanded_items.len() as i64);
            ordered[last] = Some(Expr {
                ty: arr_ty,
                kind: E::Array(Box::new(count), expanded_items),
            });
        }
        for (p, slot) in ordered.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(self.eval_default_param(declaring_class, defaults, p)?);
            }
        }
        Ok((
            ordered.into_iter().map(|e| e.unwrap()).collect(),
            Self::chain_steps(steps),
        ))
    }

    pub(super) fn evaluate_fixed_args(
        &mut self,
        callee: &str,
        args: &[ast::Expr],
        params: &[(&str, Type)],
    ) -> Result<(Vec<Expr>, Option<Expr>)> {
        validate_named_call_site(args)?;
        let order = match_names(callee, args, |i| Some(params[i].0), params.len())
            .map_err(|msg| anyhow!("{msg}"))?;
        let mut evaluated = Vec::with_capacity(args.len());
        for (arg, &p) in args.iter().zip(&order) {
            let expected = &params[p].1;
            let expr = if matches!(expected, Type::ByRef(..)) {
                let v = self.argument(arg)?;
                self.finish_argument(arg, v, expected)?
            } else {
                self.value_as(arg, expected.clone())?
            };
            evaluated.push((&arg.loc, p, expr));
        }
        if evaluated.iter().enumerate().all(|(i, &(_, p, _))| i == p) {
            return Ok((evaluated.into_iter().map(|(_, _, e)| e).collect(), None));
        }
        let mut steps = Vec::new();
        let mut ordered: Vec<Option<Expr>> = (0..params.len()).map(|_| None).collect();
        for (loc, p, expr) in evaluated {
            let value = self.hoist_value(loc, expr, &mut steps);
            ordered[p] = Some(value);
        }
        Ok((
            ordered.into_iter().map(|e| e.unwrap()).collect(),
            Self::chain_steps(steps),
        ))
    }

    pub(super) fn resolve_call_ordered(
        &mut self,
        loc: &Loc,
        (class, name): (&str, &str),
        receiver: Receiver<'_>,
        args: &[ast::Expr],
    ) -> Result<(usize, &'a Method, Vec<Expr>, Option<Expr>)> {
        self.resolve_generic_call_ordered(loc, (class, name), receiver, args, None)
    }

    pub(super) fn resolve_generic_call_ordered(
        &mut self,
        loc: &Loc,
        (class, name): (&str, &str),
        receiver: Receiver<'_>,
        args: &[ast::Expr],
        explicit: Option<&[Type]>,
    ) -> Result<(usize, &'a Method, Vec<Expr>, Option<Expr>)> {
        if crate::stdlib::is_blocking_collection(class) && name == "GetConsumingEnumerable" {
            bail!(
                "{loc}: error CSXX2008: BlockingCollection<T>.GetConsumingEnumerable is unsupported. Use TryTake(out item, -1) to drain until completion"
            );
        }
        let label = || {
            let mut text = method_label(class, name);
            if let Some(parameters) = explicit {
                text.push_str(&format!("<{}>", types(parameters.iter())));
            }
            text
        };
        validate_named_call_site(args)?;
        let mut raw_candidates = vec![];
        // Retain the declaring slot's depth, params and priority. Names and
        // optional values belong to the override visible on the static type.
        let mut overrides = HashMap::new();
        let mut raw_templates = vec![];
        let mut found = false;
        // A using-static method group spans unrelated types at equal priority.
        // Only declared static members participate, never inherited methods.
        let imports: &[String] = match receiver {
            Receiver::Imported(owners) | Receiver::Extension(owners, _) => owners,
            _ => &[],
        };
        let reduced = matches!(receiver, Receiver::Extension(..));
        let hierarchy = self
            .contracts
            .chain(class)
            .enumerate()
            .take_while(|_| imports.is_empty());
        let imported = imports.iter().map(|owner| (0, owner.as_str()));
        for (depth, owner) in hierarchy.chain(imported) {
            let class = if imports.is_empty() { class } else { owner };
            if owner != class && name == "<ctor>" {
                break;
            }
            if explicit.is_none()
                && let Some(group) = self.symbols.get(&(owner, name))
            {
                found = true;
                for &(index, method) in group {
                    if !imports.is_empty()
                        && (!receiver.accepts(method)
                            || (matches!(receiver, Receiver::Imported(_))
                                && !method.access.visible()))
                    {
                        continue;
                    }
                    ensure!(
                        !self.contracts.is_interface(class)
                            || method.instance
                            || method.dispatch != ast::Dispatch::Abstract,
                        "{loc}: error CSXX2018: cannot call static abstract interface member '{}.{}' directly on an interface",
                        class,
                        name
                    );
                    if !matches!(
                        method.dispatch,
                        ast::Dispatch::Override | ast::Dispatch::SealedOverride
                    ) && self.accessible(
                        method.access,
                        owner,
                        class,
                        !method.instance || matches!(receiver, Receiver::Base),
                    ) {
                        if owner != class
                            && self.contracts.virtuals.contains_key(&index)
                            && let Some((visible, _)) = self.contracts.slot_implementation(
                                self.symbols,
                                class,
                                owner,
                                method,
                            )
                            && visible != index
                        {
                            overrides.insert(index, visible);
                        }
                        raw_candidates.push((depth, index, method));
                    }
                }
            }
            for (id, open) in self.expansion.methods(owner, name) {
                if !imports.is_empty()
                    && (!receiver.accepts(open)
                        || (matches!(receiver, Receiver::Imported(_)) && !open.access.visible()))
                {
                    continue;
                }
                if matches!(
                    open.dispatch,
                    ast::Dispatch::Override | ast::Dispatch::SealedOverride
                ) {
                    continue;
                }
                if explicit.is_some_and(|args| args.len() != open.type_params.len()) {
                    continue;
                }
                found = true;
                if self.accessible(
                    open.access,
                    owner,
                    class,
                    !open.instance || matches!(receiver, Receiver::Base),
                ) {
                    raw_templates.push((depth, owner, id, open));
                }
            }
        }
        if !found {
            let is_witness = class.starts_with('<');
            let struct_ifaces = ast::struct_owner(class)
                .and_then(|s| self.contracts.struct_interfaces.get(&s))
                .or_else(|| self.contracts.struct_interfaces.get(class));
            let iface_set = self.contracts.bases.get(class).or(struct_ifaces);
            if (is_witness || matches!(receiver, Receiver::Static))
                && let Some(bases) = iface_set
            {
                let mut sorted_ifaces: Vec<&str> = bases
                    .iter()
                    .map(String::as_str)
                    .filter(|b| self.contracts.is_interface(b))
                    .collect();
                sorted_ifaces.sort_unstable();
                for owner in sorted_ifaces {
                    if explicit.is_none()
                        && let Some(group) = self.symbols.get(&(owner, name))
                    {
                        for &(index, method) in group {
                            let ok = if is_witness {
                                match receiver {
                                    Receiver::Static => !method.instance,
                                    _ => method.instance,
                                }
                            } else {
                                !method.instance && method.dispatch == ast::Dispatch::Virtual
                            };
                            if ok {
                                found = true;
                                raw_candidates.push((128, index, method));
                            }
                        }
                    }
                    for (id, open) in self.expansion.methods(owner, name) {
                        let ok = if is_witness {
                            match receiver {
                                Receiver::Static => !open.instance,
                                _ => open.instance,
                            }
                        } else {
                            !open.instance && open.dispatch == ast::Dispatch::Virtual
                        };
                        if ok && !explicit.is_some_and(|args| args.len() != open.type_params.len())
                        {
                            found = true;
                            raw_templates.push((128, owner, id, open));
                        }
                    }
                }
            }
        }
        ensure!(
            found || explicit.is_none(),
            "{loc}: error CSXX2014: unknown generic method or incorrect type argument count for '{}'",
            label()
        );
        ensure!(found, "{loc}: error CSXX2008: unknown method '{}'", label());
        ensure!(
            !raw_candidates.is_empty() || !raw_templates.is_empty(),
            "{loc}: error CSXX2008: '{}' is private or protected",
            label()
        );
        let arity_ok = |m: &Method, visible: Option<&usize>| {
            let required = if let Some(&id) = visible {
                let names = &self.definitions[id].method;
                (0..m.params.len())
                    .filter(|&i| {
                        names.param_default(i).is_none()
                            && !(m.is_params && i + 1 == m.params.len())
                    })
                    .count()
            } else {
                m.min_arity()
            };
            args.len() >= required && (m.is_params || args.len() <= m.params.len())
        };
        if raw_candidates.len() + raw_templates.len() == 1 {
            let method = raw_candidates
                .first()
                .map_or_else(|| raw_templates[0].3, |c| c.2);
            ensure!(
                arity_ok(
                    method,
                    raw_candidates.first().and_then(|c| overrides.get(&c.1))
                ),
                "{loc}: error CSXX2008: '{}' expects {} arguments",
                label(),
                method.params.len()
            );
        }
        raw_candidates.retain(|c| arity_ok(c.2, overrides.get(&c.1)));
        raw_templates.retain(|(_, _, _, open)| arity_ok(open, None));
        ensure!(
            !raw_candidates.is_empty() || !raw_templates.is_empty(),
            "{loc}: error CSXX2008: no overload of '{}' takes {} arguments",
            label(),
            args.len()
        );
        let callee_name = label();
        let mut first_name_error: Option<String> = None;
        let mut candidates = Vec::with_capacity(raw_candidates.len());
        for (depth, index, method) in raw_candidates {
            let visible = overrides
                .get(&index)
                .map_or(method, |&id| &self.definitions[id].method);
            for expanded in [false, true] {
                if expanded && !method.is_params {
                    continue;
                }
                match match_names_ext(
                    &callee_name,
                    args,
                    |p| effective_param_name(visible, p),
                    |p| visible.param_default(p).is_some(),
                    method.is_params,
                    expanded,
                    method.params.len(),
                ) {
                    Ok((order, omitted_defaults)) => candidates.push(Applicable {
                        depth,
                        index,
                        method,
                        template: None,
                        order,
                        expanded,
                        omitted_defaults,
                    }),
                    Err(err) => {
                        first_name_error.get_or_insert(err);
                    }
                }
            }
        }
        let mut templates = Vec::with_capacity(raw_templates.len());
        for (depth, owner, id, open) in raw_templates {
            for expanded in [false, true] {
                if expanded && !open.is_params {
                    continue;
                }
                match match_names_ext(
                    &callee_name,
                    args,
                    |p| effective_param_name(open, p),
                    |p| open.param_default(p).is_some(),
                    open.is_params,
                    expanded,
                    open.params.len(),
                ) {
                    Ok((order, omitted_defaults)) => {
                        templates.push((depth, owner, id, open, order, expanded, omitted_defaults))
                    }
                    Err(err) => {
                        first_name_error.get_or_insert(err);
                    }
                }
            }
        }
        if candidates.is_empty() && templates.is_empty() {
            let err = first_name_error.unwrap();
            if err.contains("error CSXX") {
                bail!("{err}");
            } else {
                bail!("{loc}: error CSXX2008: {err}");
            }
        }

        // The regular argument binder supplies types for inferred locals,
        // nested calls, indexers, ref/out and every other supported expression.
        let values = args
            .iter()
            .enumerate()
            .map(|(i, arg)| match receiver {
                Receiver::Extension(_, value) if i == 0 => {
                    Ok(Argument::Scalar(Some(value.clone())))
                }
                _ => self.call_argument(arg),
            })
            .collect::<Result<Vec<_>>>()?;
        if !templates.is_empty() {
            let actual: Vec<_> = values
                .iter()
                .zip(args)
                .map(|(v, arg)| v.evidence(arg))
                .collect();
            let mut instances = vec![];
            let mut violation = None;
            // A more highly ranked template can win even over an exact
            // non-generic conversion. Delay that shortcut until we know
            // none of the applicable families has a priority annotation.
            let ranked = candidates.iter().any(|c| c.method.overload_priority != 0)
                || templates.iter().any(|t| t.3.overload_priority != 0);
            for (depth, owner, id, open, order, expanded, omitted_defaults) in templates {
                // No inferred specialization can beat an exact, non-generic
                // match on a receiver at least as derived as this template.
                if !ranked
                    && !expanded
                    && omitted_defaults == 0
                    && candidates.iter().any(|c| {
                        c.template.is_none()
                            && !c.expanded
                            && c.omitted_defaults == 0
                            && c.depth <= depth
                            && receiver.accepts(c.method)
                            && values.iter().zip(&c.order).all(|(v, &p)| {
                                !c.is_in(p)
                                    && v.scalar()
                                        .is_some_and(|value| value.ty == c.method.params[p].1)
                            })
                    })
                {
                    continue;
                }
                let mut ordered_actual = vec![Evidence::None; open.params.len()];
                let last = open.params.len().saturating_sub(1);
                let mut expanded_elems = Vec::new();
                for (i, &p) in order.iter().enumerate() {
                    if expanded && p == last {
                        if actual[i] != Evidence::None && !expanded_elems.contains(&actual[i]) {
                            expanded_elems.push(actual[i].clone());
                        }
                    } else if reduced
                        && p == 0
                        && matches!(open.params[0].1, Type::ByRef(_, false))
                        && let Evidence::Value(ty) = &actual[i]
                    {
                        // Ref type arguments use exact inference. Other
                        // overloads must still see a plain value receiver.
                        ordered_actual[p] =
                            Evidence::Value(Type::ByRef(Box::new(ty.clone()), false));
                    } else {
                        ordered_actual[p] = actual[i].clone();
                    }
                }
                if expanded && !expanded_elems.is_empty() {
                    ordered_actual[last] = Evidence::Elements(expanded_elems);
                }
                let parameters = if let Some(explicit) = explicit {
                    explicit.to_vec()
                } else if let Some(types) =
                    self.expansion
                        .infer(open, &ordered_actual, &self.contracts.bases, |a, b| {
                            self.implicit(a, b)
                        })
                {
                    types
                } else {
                    continue;
                };
                if let Some(reason) = self.expansion.violation(id, &parameters) {
                    violation = Some(reason);
                    continue;
                }
                let key = (id, parameters);
                if let Some(concrete) = self.expansion.method_name(&key) {
                    let &(index, method) = self
                        .symbols
                        .get(&(owner, concrete))
                        .and_then(|group| group.first())
                        .expect("emitted method specialization");
                    candidates.push(Applicable {
                        depth,
                        index,
                        method,
                        template: Some(open),
                        order,
                        expanded,
                        omitted_defaults,
                    });
                } else {
                    instances.push((loc.clone(), key.0, key.1));
                }
            }
            if !instances.is_empty() {
                return Err(crate::generics::Required(instances).into());
            }
            if candidates.is_empty()
                && let Some(reason) = violation
            {
                bail!("{loc}: error CSXX2014: {reason}");
            }
            ensure!(
                !candidates.is_empty(),
                "{loc}: error CSXX2014: cannot infer the type arguments of '{}'. Supply explicit type arguments",
                label()
            );
            candidates.sort_by_key(|c| c.depth);
        }

        if let Receiver::Extension(_, value) = receiver {
            // Unlike ordinary arguments, an extension receiver cannot use
            // numeric widening or an implicit constant conversion.
            candidates.retain(|c| match c.formal(0) {
                Type::ByRef(inner, false) => **inner == value.ty,
                first => *first == value.ty || self.contracts.accepts(first, &value.ty),
            });
            ensure!(
                !candidates.is_empty(),
                "{loc}: error CSXX2003: no extension method '{name}' accepts receiver '{}'",
                value.ty
            );
        }
        if candidates.len() > 1 {
            candidates.retain(|c| {
                values
                    .iter()
                    .zip(args)
                    .zip(&c.order)
                    .all(|((value, arg), &p)| {
                        (reduced && p == 0)
                            || self.accepts_argument(value, arg, c.formal(p), c.is_in(p))
                    })
            });
            ensure!(
                !candidates.is_empty(),
                "{loc}: error CSXX2003: no overload of '{}' accepts ({})",
                label(),
                values
                    .iter()
                    .zip(args)
                    .map(|(v, raw)| match v {
                        Argument::Items(_) => "collection expression".to_owned(),
                        Argument::Scalar(None) if matches!(raw.kind, A::TargetNew(..)) => {
                            "target-typed new".to_owned()
                        }
                        Argument::Scalar(v) => v.as_ref().map_or(&Null, |v| &v.ty).to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        candidates.retain(|c| receiver.accepts(c.method));
        // C# 13 removes lower priority *applicable* members within
        // each declaring type before comparing argument conversions.
        if candidates.len() > 1 && candidates.iter().any(|c| c.method.overload_priority != 0) {
            let mut highest = HashMap::new();
            for c in &candidates {
                let owner = self.definitions[c.index].class.as_str();
                let current = highest.entry(owner).or_insert(i32::MIN);
                *current = (*current).max(c.method.overload_priority);
            }
            candidates.retain(|c| {
                c.method.overload_priority == highest[self.definitions[c.index].class.as_str()]
            });
        }
        let Some((first, rest)) = candidates.split_first() else {
            if matches!(receiver, Receiver::Static) {
                bail!(
                    "{loc}: error CSXX2017: instance method '{}' requires an object",
                    label()
                );
            }
            bail!(
                "{loc}: error CSXX2017: static method '{}' requires a type name",
                label()
            );
        };
        let rest = rest.iter().take_while(|c| c.depth == first.depth);
        let mut best = first;
        for other in rest.clone() {
            if self.better(other, best, args, &values, reduced) {
                best = other;
            }
        }
        let declaring_type = |index: usize| {
            if imports.is_empty() {
                class
            } else {
                self.definitions[index].class.as_str()
            }
        };
        for other in std::iter::once(first).chain(rest) {
            let same_entry = other.index == best.index && other.expanded == best.expanded;
            if !same_entry && !self.better(best, other, args, &values, reduced) {
                let visible =
                    |id: usize| &self.definitions[overrides.get(&id).copied().unwrap_or(id)].method;
                let hint = ambiguity_hint(
                    args,
                    reduced,
                    (best, visible(best.index)),
                    (other, visible(other.index)),
                );
                return Err(extensions::ResolvedGroupError(format!(
                    "{loc}: error CSXX2008: ambiguous call between '{}' and '{}'{hint}",
                    signature(declaring_type(best.index), best.method),
                    signature(declaring_type(other.index), other.method)
                ))
                .into());
            }
        }
        let index = best.index;
        let method = best.method;
        let visible = &self.definitions[overrides.get(&index).copied().unwrap_or(index)];
        let order = best.order.clone();
        let expanded = best.expanded;
        let best_app = best.clone();
        let index = if matches!(receiver, Receiver::Base) {
            let (index, implementation) = self
                .contracts
                .implementation(self.symbols, class, method)
                .expect("base method selected from the same hierarchy");
            ensure!(
                implementation.dispatch != ast::Dispatch::Abstract,
                "{loc}: error CSXX2020: cannot call an abstract base method"
            );
            index
        } else {
            self.contracts
                .virtuals
                .get(&index)
                .copied()
                .unwrap_or(index)
        };
        let class = declaring_type(index);
        if matches!(method.ret, Type::Pointer(_))
            || method
                .params
                .iter()
                .any(|(_, ty, _)| matches!(ty, Type::Pointer(_)))
        {
            ensure!(
                self.unsafe_depth > 0,
                "{loc}: error CSXX2015: calling '{}' with pointer types requires an unsafe context",
                signature(class, method)
            );
        }
        let mut evaluated = Vec::with_capacity(args.len());
        for ((value, arg), &p) in values.into_iter().zip(args).zip(&order) {
            let converted = if reduced
                && p == 0
                && !best_app.is_in(p)
                && matches!(best_app.formal(0), Type::ByRef(_, false))
            {
                // Reuse the bound receiver. Rebinding a[i++] would allocate
                // a second set of temporaries and could repeat side effects.
                let Argument::Scalar(Some(target)) = value else {
                    unreachable!()
                };
                self.checked_storage(arg, target, false)
                    .and_then(|storage| self.borrow(&arg.loc, storage, false))
                    .map_err(|error| extensions::ResolvedGroupError(error.to_string()))?
            } else {
                self.convert_argument(arg, value, best_app.formal(p), best_app.is_in(p))?
            };
            evaluated.push((&arg.loc, p, converted));
        }
        let owner = ast::struct_owner(&visible.class);
        let declaring = owner.as_deref().unwrap_or(&visible.class);
        let (param_args, prefix) = self.finalize_method_arguments(
            declaring,
            method,
            &visible.method,
            expanded,
            evaluated,
        )?;
        Ok((index, method, param_args, prefix))
    }
}
