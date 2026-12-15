//! Bind calls before lowering so overloaded functions keep unique numeric IDs.
use super::*;

pub(super) enum Receiver {
    Static,
    Instance,
    // An unqualified call inside an instance method can also select a static method.
    Either,
}

impl Receiver {
    fn accepts(&self, method: &Method) -> bool {
        match self {
            Self::Static => !method.instance,
            Self::Instance => method.instance,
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
        &self,
        loc: &Loc,
        (class, name): (&str, &str),
        receiver: Receiver,
        args: &[ast::Expr],
    ) -> Result<(usize, &'a Method, Vec<Expr>)> {
        let label = || method_label(class, name);
        let group = self
            .symbols
            .get(&(class, name))
            .ok_or_else(|| anyhow!("{loc}: error CSXX2008: unknown method '{}'", label()))?;
        let local = self.same_declaration(class);
        let mut candidates: Vec<_> = group
            .iter()
            .copied()
            .filter(|(_, m)| local || m.access.visible())
            .collect();
        ensure!(
            !candidates.is_empty(),
            "{loc}: error CSXX2008: '{}' is private",
            label()
        );
        if let [(_, m)] = candidates.as_slice() {
            ensure!(
                m.params.len() == args.len(),
                "{loc}: error CSXX2008: '{}' expects {} arguments",
                label(),
                m.params.len()
            );
        }
        candidates.retain(|(_, m)| m.params.len() == args.len());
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
            .map(|arg| self.expr(arg))
            .collect::<Result<Vec<_>>>()?;
        if candidates.len() > 1 {
            candidates.retain(|(_, m)| {
                values
                    .iter()
                    .zip(&m.params)
                    .all(|(value, p)| self.implicit(&value.ty, &p.1))
            });
            ensure!(
                !candidates.is_empty(),
                "{loc}: error CSXX2003: no overload of '{}' accepts ({})",
                label(),
                types(values.iter().map(|v| &v.ty))
            );
        }
        candidates.retain(|(_, m)| receiver.accepts(m));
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

        // A unique winner must beat every other applicable method. A first
        // pass finds the only possible winner, then a second verifies it in
        // linear time, even when several candidates are incomparable.
        let mut best = first;
        for &other in rest {
            if self.better(other.1, best.1) {
                best = other;
            }
        }
        for &(id, other) in &candidates {
            ensure!(
                id == best.0 || self.better(best.1, other),
                "{loc}: error CSXX2008: ambiguous call between '{}' and '{}'",
                signature(class, best.1),
                signature(class, other)
            );
        }
        let (index, method) = best;
        let converted = values
            .into_iter()
            .zip(args)
            .zip(&method.params)
            .map(|((value, arg), (_, ty, _))| self.convert(&arg.loc, value, ty.clone()))
            .collect::<Result<_>>()?;
        Ok((index, method, converted))
    }
}
