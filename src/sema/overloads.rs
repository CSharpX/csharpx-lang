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

impl<'a> Checker<'a> {
    fn implicit(&self, source: &Type, target: &Type) -> bool {
        source == target
            || widens(source, target)
            || (*source == Null && target.reference())
            || self.contracts.accepts(target, source)
    }

    // Compare already applicable targets. An exact type converts to every
    // other applicable target, and narrower numeric types convert to wider ones.
    fn better(&self, left: &Method, right: &Method) -> bool {
        let mut better = false;
        for ((_, a, _), (_, b, _)) in left.params.iter().zip(&right.params) {
            if a == b {
                continue;
            }
            if self.implicit(b, a) {
                return false;
            }
            better |= self.implicit(a, b);
        }
        better
    }

    pub(super) fn resolve_call(
        &mut self,
        loc: &Loc,
        (class, name): (&str, &str),
        receiver: Receiver,
        args: &[ast::Expr],
    ) -> Result<(usize, &'a Method, Vec<Expr>)> {
        let label = || method_label(class, name);
        let mut candidates = vec![];
        let mut found = false;
        for (depth, owner) in self.contracts.chain(class).enumerate() {
            if owner != class && name == "<ctor>" {
                break;
            }
            if let Some(group) = self.symbols.get(&(owner, name)) {
                found = true;
                for &(id, method) in group {
                    // Overload lookup considers a virtual slot at its declaring
                    // type. Overrides are selected only after overload resolution.
                    if !matches!(
                        method.dispatch,
                        ast::Dispatch::Override | ast::Dispatch::SealedOverride
                    ) && self.accessible(
                        method.access,
                        owner,
                        class,
                        !method.instance || matches!(receiver, Receiver::Base),
                    ) {
                        candidates.push((depth, id, method));
                    }
                }
            }
        }
        ensure!(found, "{loc}: error CSXX2008: unknown method '{}'", label());
        ensure!(
            !candidates.is_empty(),
            "{loc}: error CSXX2008: '{}' is private or protected",
            label()
        );
        if let [(_, _, m)] = candidates.as_slice() {
            ensure!(
                m.params.len() == args.len(),
                "{loc}: error CSXX2008: '{}' expects {} arguments",
                label(),
                m.params.len()
            );
        }
        candidates.retain(|(_, _, m)| m.params.len() == args.len());
        ensure!(
            !candidates.is_empty(),
            "{loc}: error CSXX2008: no overload of '{}' takes {} arguments",
            label(),
            args.len()
        );

        // Check subexpressions once, even for nested overloaded calls. Apply
        // conversions only after the selected method and its parameter types are known.
        let values = args
            .iter()
            .map(|arg| self.argument(arg))
            .collect::<Result<Vec<_>>>()?;
        if candidates.len() > 1 {
            candidates.retain(|(_, _, m)| {
                values
                    .iter()
                    .zip(args)
                    .zip(&m.params)
                    .all(|((value, arg), p)| match (value, &arg.kind, &p.1) {
                        (Some(v), _, ty) => self.implicit(&v.ty, ty),
                        (None, A::OutVar(t, _), Type::ByRef(element, true)) => {
                            t.as_ref().is_none_or(|ty| ty == element.as_ref())
                        }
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
        candidates.retain(|(_, _, m)| receiver.accepts(m));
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

        // An applicable method declared closer to the receiver takes
        // precedence over even an exact match declared in a base class.
        let rest = rest.iter().take_while(|c| c.0 == first.0);
        // A unique winner must beat every other applicable method. A first
        // pass finds the only possible winner, then a second verifies it in
        // linear time, even when several candidates are incomparable.
        let mut best = first;
        for &other in rest.clone() {
            if self.better(other.2, best.2) {
                best = other;
            }
        }
        for &(_, id, other) in std::iter::once(&first).chain(rest) {
            ensure!(
                id == best.1 || self.better(best.2, other),
                "{loc}: error CSXX2008: ambiguous call between '{}' and '{}'",
                signature(class, best.2),
                signature(class, other)
            );
        }
        let (_, index, method) = best;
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
