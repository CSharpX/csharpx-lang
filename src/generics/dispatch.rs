//! A generic virtual slot is keyed by the open parameter shape and arity.
//! When one member is specialized, all linked declarations need that same
//! argument tuple. The normal hierarchy checker then builds its dispatcher.
use super::*;
use crate::{
    ast::{Dispatch, ParameterRule},
    functional::substitute,
};

impl Expansion {
    // Reopen a constructed type for comparison with a source declaration,
    // e.g. the T in C<T>.Map<U>(T x) on the receiver C<Box<int>>.
    pub(super) fn shape(&self, ty: &Type) -> Type {
        match ty {
            Type::Class(n) | Type::Struct(n) => {
                if let Some((id, args)) = self.closed.get(n) {
                    Type::Generic(
                        self.templates[*id].signature().1.into(),
                        args.iter().map(|t| self.shape(t)).collect(),
                    )
                } else {
                    Type::Struct(n.clone())
                }
            }
            Type::Annotated(t) => self.shape(t),
            Type::Array(t) => Type::Array(Box::new(self.shape(t))),
            Type::Pointer(t) => Type::Pointer(Box::new(self.shape(t))),
            Type::Matrix(t, rank) => Type::Matrix(Box::new(self.shape(t)), *rank),
            Type::ByRef(t, b) => Type::ByRef(Box::new(self.shape(t)), *b),
            Type::Task(t) => Type::Task(Box::new(self.shape(t))),
            _ => ty.clone(),
        }
    }

    // A declaration and its implementation can rename both the enclosing
    // class parameters and the method parameters. Compare constraints after
    // substitution into the implementation's parameter space.
    fn slot_rules(&self, source: usize, target: usize) -> Vec<ParameterRule> {
        let t = &self.templates[source];
        let Declaration::Method {
            method, context, ..
        } = &t.declaration
        else {
            unreachable!()
        };
        let names = &self.templates[target].method().type_params;
        let mut map: HashMap<_, _> = context
            .iter()
            .map(|(k, v)| (k.clone(), self.shape(v)))
            .collect();
        map.extend(
            method
                .type_params
                .iter()
                .cloned()
                .zip(names.iter().cloned().map(Type::Struct)),
        );
        let mut result = method.rules.clone();
        for r in &mut result {
            let Type::Struct(n) = &map[&r.name] else {
                unreachable!()
            };
            r.name = n.clone();
            for bound in &mut r.bounds {
                *bound = substitute(bound, &map);
            }
            r.bounds.sort_by_key(Type::to_string);
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    }

    pub(super) fn complete_slots(&mut self, files: &[File]) -> Result<()> {
        if !self.dispatch {
            return Ok(());
        }
        let classes: HashMap<_, _> = files
            .iter()
            .flat_map(|f| &f.classes)
            .map(|c| (c.name.as_str(), c))
            .collect();
        let struct_interfaces: HashMap<_, _> = files
            .iter()
            .flat_map(|f| &f.structs)
            .filter(|s| !s.interfaces.is_empty())
            .map(|s| (s.name.as_str(), s.interfaces.as_slice()))
            .collect();
        let mut links = vec![];
        for class in files
            .iter()
            .flat_map(|f| &f.classes)
            .filter(|c| !c.interface)
        {
            let mut chain = vec![class];
            let mut interfaces = vec![];
            if let Some(owner) = crate::ast::struct_owner(&class.name)
                && let Some(&ifaces) = struct_interfaces.get(owner.as_str())
            {
                for (_, t) in ifaces {
                    if let Type::Class(name) = t
                        && let Some(&base) = classes.get(name.as_str())
                        && base.interface
                    {
                        interfaces.push(base);
                    }
                }
            }
            let mut current = class;
            for _ in 0..128 {
                let mut parent = None;
                for (_, t) in &current.interfaces {
                    if let Type::Class(name) = t
                        && let Some(&base) = classes.get(name.as_str())
                    {
                        if base.interface {
                            interfaces.push(base);
                        } else {
                            parent = Some(base);
                        }
                    }
                }
                let Some(base) = parent else { break };
                ensure!(
                    !chain.iter().any(|c| c.name == base.name),
                    "{}: error CSXX2020: cyclic inheritance at '{}'",
                    class.loc,
                    class.name
                );
                current = base;
                chain.push(base);
            }
            for base in chain.iter().skip(1).copied().chain(interfaces) {
                let Some(scope) = self.scopes.get(&base.name) else {
                    continue;
                };
                for (name, methods) in &scope.generic {
                    for &method in methods {
                        let ancestor = self.templates[method].method();
                        if (!ancestor.instance && ancestor.dispatch == Dispatch::Normal)
                            || ancestor.access == Access::Private
                        {
                            continue;
                        }
                        let found = chain
                            .iter()
                            .take_while(|c| c.name != base.name)
                            .flat_map(|c| self.methods(&c.name, name))
                            .find(|(id, _)| self.slot[id] == self.slot[&method]);
                        if let Some((id, _)) = found {
                            links.push((base.interface, method, id));
                        }
                    }
                }
            }
        }
        if links.is_empty() {
            return Ok(());
        }
        links.sort_unstable();
        links.dedup();
        // First install inherited constraints, then check that a method
        // implementing an interface has the same type parameter contract.
        let mut neighbors = HashMap::<usize, Vec<usize>>::new();
        for (interface, a, b) in links {
            neighbors.entry(a).or_default().push(b);
            neighbors.entry(b).or_default().push(a);
            let inherited = self.slot_rules(a, b);
            let implementation = self.templates[b].method();
            if interface {
                ensure!(
                    inherited == self.slot_rules(b, b),
                    "{}: error CSXX2014: constraints on '{}' must match the interface declaration",
                    implementation.loc,
                    implementation.name
                );
            } else if matches!(
                implementation.dispatch,
                Dispatch::Override | Dispatch::SealedOverride
            ) && matches!(
                self.templates[a].method().dispatch,
                Dispatch::Virtual | Dispatch::Abstract
            ) {
                ensure!(
                    implementation.rules.is_empty() || inherited == self.slot_rules(b, b),
                    "{}: error CSXX2014: constraints on '{}' are inherited from the base declaration",
                    implementation.loc,
                    implementation.name
                );
                let Declaration::Method { method, .. } = &mut self.templates[b].declaration else {
                    unreachable!()
                };
                method.rules = inherited;
            }
        }
        let mut requested = vec![];
        for (key, name) in &self.instances {
            for &other in neighbors.get(&key.0).into_iter().flatten() {
                let new = (other, key.1.clone());
                if !self.instances.contains_key(&new) {
                    requested.push((new, name.clone()));
                }
            }
        }
        requested.sort_by(|a, b| a.0.0.cmp(&b.0.0).then(a.1.cmp(&b.1)));
        for ((id, types), _) in requested {
            let loc = self.templates[id].signature().0.clone();
            self.request(id, types, &loc)?;
        }
        Ok(())
    }
}

impl Template {
    pub(super) fn method(&self) -> &Method {
        let Declaration::Method { method, .. } = &self.declaration else {
            unreachable!()
        };
        method
    }
}
