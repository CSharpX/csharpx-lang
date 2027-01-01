//! Bind user indexers as ordinary instance calls. Assignment captures the
//! receiver and converted indices, then invokes the matching setter.
use super::*;

impl Checker<'_> {
    // A class does not inherit the members of its interfaces. A receiver
    // typed as an interface, however, may use a member of a base interface.
    pub(super) fn has_member(&self, class: &str, name: &str) -> bool {
        self.contracts
            .chain(class)
            .any(|owner| self.symbols.contains_key(&(owner, name)))
            || self.contracts.is_interface(class)
                && self.contracts.bases.get(class).is_some_and(|bases| {
                    bases
                        .iter()
                        .any(|b| self.symbols.contains_key(&(b.as_str(), name)))
                })
    }

    pub(super) fn inherited_member(
        &self,
        loc: &Loc,
        class: &str,
        name: &str,
    ) -> Result<Option<String>> {
        if !self.contracts.is_interface(class) || self.symbols.contains_key(&(class, name)) {
            return Ok(None);
        }
        let inherited: Vec<_> = self
            .contracts
            .bases
            .get(class)
            .into_iter()
            .flatten()
            .filter(|b| self.symbols.contains_key(&(b.as_str(), name)))
            .collect();
        let mut nearest = inherited.iter().copied().filter(|b| {
            !inherited
                .iter()
                .any(|other| other != b && self.contracts.derives(other, b))
        });
        let owner = nearest.next().cloned();
        ensure!(
            nearest.next().is_none(),
            "{loc}: error CSXX2008: ambiguous inherited interface member '{class}.{name}'"
        );
        Ok(owner)
    }

    pub(super) fn has_indexer(&self, ty: &Type) -> bool {
        match ty {
            Type::Struct(name) => self
                .symbols
                .contains_key(&(ast::struct_members(name).as_str(), ast::INDEX_GET)),
            Type::Class(name) => self.has_member(name, ast::INDEX_GET),
            _ => false,
        }
    }

    pub(super) fn is_index_read(&self, expr: &Expr) -> bool {
        // Struct instance methods are static HIR calls with an explicit
        // managed receiver address. A copied temporary has a Sequence
        // wrapper and is deliberately excluded from assignment targets.
        matches!(expr.kind, E::InstanceCall(id, _, _) | E::Call(id, _)
            if self.definitions.get(id).is_some_and(|d| d.method.name == ast::INDEX_GET))
    }

    pub(super) fn store_index(
        &mut self,
        loc: &Loc,
        target: Expr,
        op: &str,
        rhs: Option<&ast::Expr>,
        postfix: bool,
    ) -> Result<Expr> {
        let (get, through, indices) = match &target.kind {
            E::InstanceCall(get, object, args) => {
                let Type::Class(name) = &object.ty else {
                    bail!("{loc}: error CSXX2017: invalid indexer receiver")
                };
                (get, name.as_str(), args.as_slice())
            }
            E::Call(get, args) => {
                let Some((receiver, indices)) = args.split_first() else {
                    bail!("{loc}: error CSXX2017: indexer requires a receiver")
                };
                ensure!(
                    matches!(receiver.ty, Type::ByRef(_, false)),
                    "{loc}: error CSXX2017: indexer requires a writable receiver"
                );
                (get, self.definitions[*get].class.as_str(), indices)
            }
            _ => unreachable!("checked indexer getter"),
        };
        let decl = &self.definitions[*get];
        let owner = decl.class.as_str();
        let receiver = ast::struct_owner(owner);
        let display = receiver.as_deref().unwrap_or(owner);
        // The setter must match the chosen getter's complete index list.
        // There may be multiple overloads with identical result types.
        let Some(&(set, method)) = self
            .symbols
            .get(&(owner, ast::INDEX_SET))
            .and_then(|group| {
                group.iter().find(|(_, m)| {
                    m.params.len() == indices.len() + 1
                        && m.params.last().is_some_and(|p| p.1 == target.ty)
                        && m.params.iter().zip(indices).all(|(p, i)| p.1 == i.ty)
                })
            })
        else {
            bail!("{loc}: error CSXX2017: indexer on '{display}' is read-only")
        };
        ensure!(
            self.accessible(method.access, owner, through, false),
            "{loc}: error CSXX2017: indexer setter on '{display}' is inaccessible"
        );
        self.store_accessor(loc, target, set, op, rhs, postfix)
    }

    // Computed properties and user indexers share the read/modify/write
    // sequence. Save the receiver before any getter, index or RHS can change
    // it. Value-type receivers pass a rooted address as the first argument.
    pub(super) fn store_accessor(
        &mut self,
        loc: &Loc,
        target: Expr,
        set: usize,
        op: &str,
        rhs: Option<&ast::Expr>,
        postfix: bool,
    ) -> Result<Expr> {
        let mut steps = Vec::new();
        let (get, object, indices) = match target.kind {
            E::InstanceCall(get, object, indices) => (
                get,
                Some(self.hoist_value(loc, *object, &mut steps)),
                indices,
            ),
            E::Call(get, args) => (get, None, args),
            _ => bail!("{loc}: error CSXX2017: property requires a writable receiver"),
        };
        let call = |id, args| match &object {
            Some(receiver) => E::InstanceCall(id, Box::new(receiver.clone()), args),
            None => E::Call(id, args),
        };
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
                kind: call(get, keys.clone()),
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
                    None => increment_step(&old.ty),
                };
                if postfix {
                    previous = Some(self.hoist_value(loc, old.clone(), &mut steps));
                }
                let binary = op.trim_end_matches('=');
                if let Some(candidate) = self.operator_candidate(loc, binary, &[&old, &arg])? {
                    let computed = self.operator_call(loc, candidate, vec![old, arg])?;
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
            kind: call(set, keys),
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
