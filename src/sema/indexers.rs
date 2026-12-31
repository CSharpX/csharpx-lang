//! Bind user indexers as ordinary instance calls. Assignment captures the
//! receiver and converted indices, then invokes the matching setter.
use super::*;

impl Checker<'_> {
    pub(super) fn has_indexer(&self, ty: &Type) -> bool {
        matches!(ty, Type::Class(name) if self.contracts.chain(name)
            .any(|owner| self.symbols.contains_key(&(owner, ast::INDEX_GET))))
    }

    pub(super) fn is_index_read(&self, expr: &Expr) -> bool {
        matches!(expr.kind, E::InstanceCall(id, _, _)
            if self.definitions[id].method.name == ast::INDEX_GET)
    }

    pub(super) fn store_index(
        &mut self,
        loc: &Loc,
        target: Expr,
        op: &str,
        rhs: Option<&ast::Expr>,
        postfix: bool,
    ) -> Result<Expr> {
        let E::InstanceCall(get, object, indices) = target.kind else {
            unreachable!("checked indexer getter")
        };
        let decl = &self.definitions[get];
        let owner = decl.class.as_str();
        let Type::Class(through) = &object.ty else {
            unreachable!("user indexers are class members")
        };
        // The setter must match the chosen getter's complete index list.
        // There may be multiple overloads with identical result types.
        let Some(&(set, method)) = self
            .symbols
            .get(&(owner, ast::INDEX_SET))
            .and_then(|group| {
                group.iter().find(|(_, m)| {
                    m.params.len() == indices.len() + 1
                        && m.params.last().is_some_and(|p| p.1 == target.ty)
                        && m.params.iter().zip(&indices).all(|(p, i)| p.1 == i.ty)
                })
            })
        else {
            bail!("{loc}: error CSXX2017: indexer on '{owner}' is read-only")
        };
        ensure!(
            self.accessible(method.access, owner, through, false),
            "{loc}: error CSXX2017: indexer setter on '{owner}' is inaccessible"
        );
        let mut steps = Vec::new();
        let object = self.hoist_value(loc, *object, &mut steps);
        let mut keys: Vec<_> = indices
            .into_iter()
            .map(|v| self.hoist_value(loc, v, &mut steps))
            .collect();
        let mut lazy = None;
        let mut previous = None;
        let mut store_steps = vec![];
        let value = if op == "=" {
            self.value_as(rhs.unwrap(), target.ty.clone())?
        } else {
            let read = Expr {
                ty: target.ty.clone(),
                kind: E::InstanceCall(get, Box::new(object.clone()), keys.clone()),
            };
            let old = self.hoist_value(loc, read, &mut steps);
            if op == "??=" {
                ensure!(
                    old.ty.reference(),
                    "{loc}: error CSXX2007: indexer ??= requires a reference result"
                );
                lazy = Some(old);
                self.value_as(rhs.unwrap(), target.ty.clone())?
            } else {
                let arg = match rhs {
                    Some(e) => self.expr(e)?,
                    None => constant(if old.ty == Char { Char } else { Int }, 1),
                };
                if postfix {
                    previous = Some(self.hoist_value(loc, old.clone(), &mut steps));
                }
                let binary = op.trim_end_matches('=');
                if let Some(candidate) = self.arithmetic_candidate(loc, binary, &[&old, &arg])? {
                    let computed = self.arithmetic_call(loc, candidate, vec![old, arg])?;
                    self.convert(loc, computed, target.ty.clone())?
                } else {
                    update(loc, old, binary, arg, false, self.overflow)?
                }
            }
        };
        let new = self.hoist_value(loc, value, &mut store_steps);
        keys.push(new.clone());
        store_steps.push(Expr {
            ty: Void,
            kind: E::InstanceCall(set, Box::new(object), keys),
        });
        let mut result = Self::with_prefix(Self::chain_steps(store_steps), previous.unwrap_or(new));
        if let Some(old) = lazy {
            let test = self.binary(
                loc,
                "==",
                old.clone(),
                Expr {
                    ty: Null,
                    kind: E::Null,
                },
            )?;
            result = Expr {
                ty: target.ty,
                kind: E::Choice(Box::new(test), Box::new(result), Some(Box::new(old))),
            };
        }
        Ok(Self::with_prefix(Self::chain_steps(steps), result))
    }
}
