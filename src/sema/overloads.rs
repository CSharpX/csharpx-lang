//! Bind calls before lowering so overloaded functions keep unique numeric IDs.
use super::*;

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
    match name {
        "<ctor>" => class.to_owned(),
        _ if class.is_empty() => name.to_owned(),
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

// If all closed parameter types tie, a non-generic method wins. Otherwise
// compare the original parameter shapes, e.g. T[] is more specific than T.
fn more_specific(left: &Method, right: &Method) -> bool {
    fn compare(a: &Type, b: &Type, left: &[String], right: &[String], seen: &mut [bool; 2]) {
        match (a, b) {
            (Type::Annotated(inner), other) => compare(inner, other, left, right, seen),
            (other, Type::Annotated(inner)) => compare(other, inner, left, right, seen),
            (Type::Array(a), Type::Array(b))
            | (Type::Matrix(a), Type::Matrix(b))
            | (Type::ByRef(a, _), Type::ByRef(b, _))
            | (Type::Task(a), Type::Task(b)) => compare(a, b, left, right, seen),
            (Type::Generic(_, a), Type::Generic(_, b)) => {
                for (a, b) in a.iter().zip(b) {
                    compare(a, b, left, right, seen);
                }
            }
            _ => {
                let ap = matches!(a,Type::Struct(name) if left.contains(name));
                let bp = matches!(b,Type::Struct(name) if right.contains(name));
                seen[0] |= !ap && bp;
                seen[1] |= ap && !bp;
            }
        }
    }
    let mut seen = [false, false];
    for ((_, a, _), (_, b, _)) in left.params.iter().zip(&right.params) {
        compare(a, b, &left.type_params, &right.type_params, &mut seen);
    }
    seen == [true, false]
}

impl<'a> Checker<'a> {
    fn implicit(&self, source: &Type, target: &Type) -> bool {
        source == target
            || widens(source, target)
            || (*source == Null && target.reference())
            || self.contracts.accepts(target, source)
    }

    // Compare already applicable targets. An exact type converts to every
    // other applicable target, and narrower numeric types convert to wider ones.
    fn better(&self, left: Applicable, right: Applicable, args: &[Option<Expr>]) -> bool {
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
            if let Some(value) = arg {
                if &value.ty == b {
                    return false;
                }
                if &value.ty == a {
                    better = true;
                    continue;
                }
            }
            if self.implicit(b, a) {
                return false;
            }
            better |= self.implicit(a, b);
        }
        if !equal {
            return better;
        }
        match (left.template, right.template) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => more_specific(a, b),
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
        if crate::stdlib::is_blocking_collection(class)
            && (matches!(name, "Add" | "Take" | "GetConsumingEnumerable")
                || matches!(name, "TryAdd" | "TryTake") && args.len() > 1)
        {
            bail!(
                "{loc}: error CSXX2008: blocking or timed BlockingCollection<T>.{name} is unsupported. Use TryAdd(item) or TryTake(out item) without a timeout to avoid blocking a worker"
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
            .enumerate()
            .map(|(i, arg)| {
                // A scalar overload (e.g. MemoryStream(int)) cannot receive
                // a collection. All remaining targets must agree on byte[]
                // without using the literal contents to choose an overload.
                let mut targets = candidates
                    .iter()
                    .filter(|c| receiver.accepts(c.method))
                    .map(|c| &c.method.params[i].1)
                    .filter(|ty| !ty.numeric() && !matches!(ty, Bool | Type::Enum(_)));
                if matches!(arg.qualifier, Some(ast::Qualifier::Collection))
                    && templates.is_empty()
                    && let Some(ty @ Type::Array(item)) = targets.next()
                    && **item == Byte
                    && targets.all(|other| other == ty)
                {
                    self.value_as(arg, ty.clone()).map(Some)
                } else {
                    self.argument(arg)
                }
            })
            .collect::<Result<Vec<_>>>()?;
        if !templates.is_empty() {
            let actual: Vec<_> = values
                .iter()
                .zip(args)
                .map(|(v, arg)| match (&arg.kind, v) {
                    (_, Some(v)) => Some(v.ty.clone()),
                    (A::OutVar(Some(ty), _), None) => Some(Type::ByRef(Box::new(ty.clone()), true)),
                    _ => None,
                })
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
                            .all(|(v, (_, ty, _))| v.as_ref().is_some_and(|value| &value.ty == ty))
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
                    .all(|((value, arg), p)| match (value, &arg.kind, &p.1) {
                        (Some(v), _, ty) => {
                            self.implicit(&v.ty, ty)
                                || enums::zero(v, ty)
                                || (*ty == Byte && byte_constant(v))
                        }
                        (None, A::OutVar(t, _), Type::ByRef(element, true)) => {
                            t.as_ref().is_none_or(|ty| ty == element.as_ref())
                        }
                        (None, A::Default(None), ty) => !matches!(ty, Type::ByRef(..)),
                        _ => false,
                    })
            });
            ensure!(
                !candidates.is_empty(),
                "{loc}: error CSXX2003: no overload of '{}' accepts ({})",
                label(),
                types(values.iter().map(|v| v.as_ref().map_or(&Null, |v| &v.ty)))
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
            .map(|((value, arg), (_, ty, _))| self.finish_argument(arg, value, ty))
            .collect::<Result<_>>()?;
        Ok((index, method, converted))
    }
}
