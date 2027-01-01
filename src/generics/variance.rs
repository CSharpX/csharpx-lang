//! Variance affects both inference bounds and conversions between closed
//! interfaces. Only reference arguments can vary, preserving the native ABI.
use super::*;
use crate::ast::Variance::{self, In, Invariant, Out};

impl Variance {
    pub(crate) fn compose(self, position: Self) -> Self {
        match (self, position) {
            (Invariant, _) | (_, Invariant) => Invariant,
            (In, In) | (Out, Out) => Out,
            (In, Out) | (Out, In) => In,
        }
    }
}

impl Class {
    pub(crate) fn declared_variance(&self) -> Vec<Variance> {
        self.type_params
            .iter()
            .enumerate()
            .map(|(i, param)| {
                if self.delegate && self.name.starts_with("System.") && self.name.contains('#') {
                    if self.name.starts_with("System.Func#") && i + 1 == self.type_params.len() {
                        Out
                    } else {
                        In
                    }
                } else {
                    self.rules
                        .iter()
                        .find(|r| &r.name == param)
                        .map_or(Invariant, |r| r.variance)
                }
            })
            .collect()
    }
}

impl Expansion {
    pub(super) fn position(&self, name: &str, index: usize) -> Variance {
        self.facts
            .get(name)
            .and_then(|f| f.variance.get(index))
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn check_variance(&self, c: &Class) -> Result<()> {
        if !c.interface || self.facts[&c.name].variance.iter().all(|&v| v == Invariant) {
            return Ok(());
        }
        for method in &c.methods {
            if c.delegate && method.name != "Invoke" {
                continue;
            }
            ensure!(
                method.type_params.is_empty(),
                "{}: error CSXX2014: generic methods on variant interfaces are unsupported",
                method.loc
            );
            self.check_position(c, &method.loc, &method.ret, Out)?;
            for (loc, ty, _) in &method.params {
                self.check_position(c, loc, ty, In)?;
            }
        }
        Ok(())
    }

    fn check_position(&self, c: &Class, loc: &Loc, ty: &Type, position: Variance) -> Result<()> {
        match ty {
            Type::Annotated(t) => self.check_position(c, loc, t, position)?,
            Type::Struct(n) => {
                if let Some(index) = c.type_params.iter().position(|p| p == n) {
                    let variance = self.position(&c.name, index);
                    ensure!(
                        variance == Invariant || variance == position,
                        "{loc}: error CSXX2014: invalid variance for type parameter '{n}' in '{}'",
                        c.name
                    );
                }
            }
            Type::Generic(name, args) => {
                for (i, t) in args.iter().enumerate() {
                    self.check_position(c, loc, t, position.compose(self.position(name, i)))?;
                }
            }
            Type::ByRef(t, _)
            | Type::Array(t)
            | Type::Matrix(t, _)
            | Type::Pointer(t)
            | Type::Task(t) => self.check_position(c, loc, t, Invariant)?,
            _ => {}
        }
        Ok(())
    }

    // Group closed types by declaration. In particular, do not introduce
    // every possible variant instantiation, only the ones the program uses.
    pub(crate) fn variant_pairs(&self) -> Vec<(&str, &str)> {
        let mut groups = HashMap::<usize, Vec<(&str, &[Type])>>::new();
        for (name, (id, args)) in &self.closed {
            let template = &self.templates[*id];
            if let Declaration::Class(c) = &template.declaration
                && c.interface
                && args
                    .iter()
                    .enumerate()
                    .any(|(i, t)| t.reference() && self.position(&c.name, i) != Invariant)
            {
                groups.entry(*id).or_default().push((name, args));
            }
        }
        let mut result = vec![];
        for (id, group) in groups {
            let name = self.templates[id].signature().1;
            for &(source, args) in &group {
                for &(target, params) in &group {
                    if source != target
                        && args.iter().zip(params).enumerate().all(|(i, (a, b))| {
                            a == b
                                || (a.reference()
                                    && b.reference()
                                    && match self.position(name, i) {
                                        Out => self.derives_shape(&self.shape(a), &self.shape(b)),
                                        In => self.derives_shape(&self.shape(b), &self.shape(a)),
                                        Invariant => false,
                                    })
                        })
                    {
                        result.push((source, target));
                    }
                }
            }
        }
        result.sort_unstable();
        result
    }
}
