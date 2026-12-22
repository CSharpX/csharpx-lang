//! Bind calls before lowering so overloaded functions keep unique numeric IDs.
use super::*;
use crate::generics::Evidence;

pub(super) enum Receiver {
    Static,
    Base,
    Instance,
    // An unqualified call inside an instance method can also select a static method.
    Either,
}

impl Receiver {
    fn accepts(&self, method: &Method) -> bool {
        match self {
            Self::Static => !method.instance,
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
        _ if class == crate::stdlib::CHANNEL_FACTORY => {
            format!("{}.{name}", crate::stdlib::CHANNEL)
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
    format!(
        "{}({})",
        method_label(class, &method.name),
        types(method.params.iter().map(|p| &p.1))
    )
}

#[derive(Clone, Copy)]
struct Applicable<'a> {
    depth: usize,
    index: usize,
    method: &'a Method,
    template: Option<&'a Method>,
}

// Bind argument expressions once, in source order. Keep the values of
// collection elements until the selected overload supplies the target
// type. A missing value is a target-typed default or an out declaration.
enum Argument {
    Scalar(Option<Expr>),
    Items(Vec<Option<Expr>>),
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
                let mut types = vec![];
                for value in items.iter().flatten() {
                    if !types.contains(&value.ty) {
                        types.push(value.ty.clone());
                    }
                }
                Evidence::Elements(types)
            }
        }
    }
}

impl<'a> Checker<'a> {
    pub(super) fn implicit(&self, source: &Type, target: &Type) -> bool {
        source == target
            || target.view_of(source)
            || target.memory_of(source)
            || widens(source, target)
            || (*source == Null && (target.reference() || self.nullable_inner(target).is_some()))
            || self.nullable_inner(target).is_some_and(|inner| {
                if let Some(src_inner) = self.nullable_inner(source) {
                    widens(&src_inner, &inner)
                } else {
                    *source == inner || widens(source, &inner)
                }
            })
            || self.contracts.accepts(target, source)
    }

    fn call_argument(&mut self, arg: &ast::Expr) -> Result<Argument> {
        if matches!(arg.qualifier, Some(ast::Qualifier::Collection))
            && let A::NewArray(None, None, items) = &arg.kind
        {
            return items
                .iter()
                .map(|v| self.argument(v))
                .collect::<Result<_>>()
                .map(Argument::Items);
        }
        self.argument(arg).map(Argument::Scalar)
    }

    fn accepts_argument(&self, value: &Argument, arg: &ast::Expr, target: &Type) -> bool {
        let accepts = |v: &Expr, ty: &Type| {
            self.implicit(&v.ty, ty)
                || enums::zero(v, ty)
                || numbers::implicit_constant(v, ty)
                || self.nullable_inner(ty).is_some_and(|inner| {
                    enums::zero(v, &inner) || numbers::implicit_constant(v, &inner)
                })
        };
        match (value, &arg.kind, target) {
            (Argument::Items(items), _, Type::Array(ty)) => {
                items.iter().flatten().all(|v| accepts(v, ty))
            }
            (Argument::Scalar(Some(v)), _, ty) => accepts(v, ty),
            (Argument::Scalar(None), A::OutVar(t, _), Type::ByRef(element, true)) => {
                t.as_ref().is_none_or(|ty| ty == element.as_ref())
            }
            (Argument::Scalar(None), A::ByRef(_, true), Type::ByRef(_, true)) => true,
            (Argument::Scalar(None), A::Default(None), ty) => !matches!(ty, Type::ByRef(..)),
            _ => false,
        }
    }

    fn convert_argument(
        &mut self,
        arg: &ast::Expr,
        value: Argument,
        target: &Type,
    ) -> Result<Expr> {
        let items = match value {
            Argument::Scalar(v) => return self.finish_argument(arg, v, target),
            Argument::Items(items) => items,
        };
        self.validate_type(&arg.loc, target)?;
        let Type::Array(item) = target else {
            bail!(
                "{}: error CSXX2003: a collection expression requires an array parameter, found '{target}'",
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
            .map(|(node, v)| self.finish_argument(node, v, item))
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
        if let Some(prefer) = a.prefers_view(b, value.map(|v| &v.ty)) {
            return prefer;
        }
        // Signed targets win ties against an unsigned target of equal or greater width.
        matches!((a, b), (Int, UInt | ULong) | (Long, ULong))
            || self.implicit(a, b) && !self.implicit(b, a)
    }

    fn better(&self, left: Applicable, right: Applicable, args: &[Argument]) -> bool {
        let mut equal = true;
        let mut better = false;
        for (((_, a, _), (_, b, _)), arg) in left
            .method
            .params
            .iter()
            .zip(&right.method.params)
            .zip(args)
        {
            if a == b {
                continue;
            }
            equal = false;
            if let (Argument::Items(items), Type::Array(a), Type::Array(b)) = (arg, a, b) {
                // [] cannot favor either element type.
                for value in items {
                    if self.prefers(value.as_ref(), b, a) {
                        return false;
                    }
                    better |= self.prefers(value.as_ref(), a, b);
                }
            } else {
                if self.prefers(arg.scalar(), b, a) {
                    return false;
                }
                better |= self.prefers(arg.scalar(), a, b);
            }
        }
        if !equal {
            return better;
        }
        match (left.template, right.template) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => crate::generics::more_specific(
                &a.type_params,
                &b.type_params,
                a.params.iter().zip(&b.params).map(|(a, b)| (&a.1, &b.1)),
            ),
            _ => false,
        }
    }

    pub(super) fn resolve_call(
        &mut self,
        loc: &Loc,
        (class, name): (&str, &str),
        receiver: Receiver,
        args: &[ast::Expr],
    ) -> Result<(usize, &'a Method, Vec<Expr>)> {
        self.resolve_generic_call(loc, (class, name), receiver, args, None)
    }

    pub(super) fn resolve_generic_call(
        &mut self,
        loc: &Loc,
        (class, name): (&str, &str),
        receiver: Receiver,
        args: &[ast::Expr],
        explicit: Option<&[Type]>,
    ) -> Result<(usize, &'a Method, Vec<Expr>)> {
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
        let mut candidates = vec![];
        let mut templates = vec![];
        let mut found = false;
        for (depth, owner) in self.contracts.chain(class).enumerate() {
            if owner != class && name == "<ctor>" {
                break;
            }
            if explicit.is_none()
                && let Some(group) = self.symbols.get(&(owner, name))
            {
                found = true;
                for &(index, method) in group {
                    if !matches!(
                        method.dispatch,
                        ast::Dispatch::Override | ast::Dispatch::SealedOverride
                    ) && self.accessible(
                        method.access,
                        owner,
                        class,
                        !method.instance || matches!(receiver, Receiver::Base),
                    ) {
                        candidates.push(Applicable {
                            depth,
                            index,
                            method,
                            template: None,
                        });
                    }
                }
            }
            for (id, open) in self.expansion.methods(owner, name) {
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
                    templates.push((depth, owner, id, open));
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
            !candidates.is_empty() || !templates.is_empty(),
            "{loc}: error CSXX2008: '{}' is private or protected",
            label()
        );
        if candidates.len() + templates.len() == 1 {
            let method = candidates
                .first()
                .map_or_else(|| templates[0].3, |c| c.method);
            ensure!(
                method.params.len() == args.len(),
                "{loc}: error CSXX2008: '{}' expects {} arguments",
                label(),
                method.params.len()
            );
        }
        candidates.retain(|c| c.method.params.len() == args.len());
        templates.retain(|(_, _, _, open)| open.params.len() == args.len());
        ensure!(
            !candidates.is_empty() || !templates.is_empty(),
            "{loc}: error CSXX2008: no overload of '{}' takes {} arguments",
            label(),
            args.len()
        );

        // The regular argument binder supplies types for inferred locals,
        // nested calls, indexers, ref/out and every other supported expression.
        let values = args
            .iter()
            .map(|arg| self.call_argument(arg))
            .collect::<Result<Vec<_>>>()?;
        if !templates.is_empty() {
            let actual: Vec<_> = values
                .iter()
                .zip(args)
                .map(|(v, arg)| v.evidence(arg))
                .collect();
            let mut instances = vec![];
            let mut violation = None;
            for (depth, owner, id, open) in templates {
                // No inferred specialization can beat an exact, non-generic
                // match on a receiver at least as derived as this template.
                if candidates.iter().any(|c| {
                    c.template.is_none()
                        && c.depth <= depth
                        && receiver.accepts(c.method)
                        && values
                            .iter()
                            .zip(&c.method.params)
                            .all(|(v, (_, ty, _))| v.scalar().is_some_and(|value| &value.ty == ty))
                }) {
                    continue;
                }
                let parameters = if let Some(explicit) = explicit {
                    explicit.to_vec()
                } else if let Some(types) =
                    self.expansion
                        .infer(open, &actual, &self.contracts.bases, |a, b| {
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

        if candidates.len() > 1 {
            candidates.retain(|c| {
                values
                    .iter()
                    .zip(args)
                    .zip(&c.method.params)
                    .all(|((value, arg), p)| self.accepts_argument(value, arg, &p.1))
            });
            ensure!(
                !candidates.is_empty(),
                "{loc}: error CSXX2003: no overload of '{}' accepts ({})",
                label(),
                values
                    .iter()
                    .map(|v| match v {
                        Argument::Items(_) => "collection expression".to_owned(),
                        Argument::Scalar(v) => v.as_ref().map_or(&Null, |v| &v.ty).to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        candidates.retain(|c| receiver.accepts(c.method));
        let Some((&first, rest)) = candidates.split_first() else {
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
        for &other in rest.clone() {
            if self.better(other, best, &values) {
                best = other;
            }
        }
        for &other in std::iter::once(&first).chain(rest) {
            ensure!(
                other.index == best.index || self.better(best, other, &values),
                "{loc}: error CSXX2008: ambiguous call between '{}' and '{}'",
                signature(class, best.method),
                signature(class, other.method)
            );
        }
        let Applicable { index, method, .. } = best;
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
        let converted = values
            .into_iter()
            .zip(args)
            .zip(&method.params)
            .map(|((value, arg), (_, ty, _))| self.convert_argument(arg, value, ty))
            .collect::<Result<_>>()?;
        Ok((index, method, converted))
    }
}
