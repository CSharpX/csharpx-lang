//! Bind single inheritance before lowering the object payloads. All ancestors
//! share the same prefix, so an upcast preserves both identity and field offsets.
use super::*;
use ast::{Access, Class, Dispatch};
use interfaces::Contracts;

fn same_params(a: &Method, b: &Method) -> bool {
    a.params
        .iter()
        .map(|p| &p.1)
        .eq(b.params.iter().map(|p| &p.1))
}

fn implicit_ctor(class: &Class) -> Method {
    Method {
        contracts: vec![],
        is_async: false,
        loc: class.loc.clone(),
        name: "<ctor>".into(),
        type_params: vec![],
        rules: vec![],
        instance: true,
        external: false,
        ffi: None,
        dispatch: Dispatch::Normal,
        base_args: None,
        access: if class.abstract_class {
            Access::Protected
        } else {
            Access::Public
        },
        ret: Void,
        params: vec![],
        body: ast::Stmt {
            loc: class.loc.clone(),
            kind: S::Empty,
        },
    }
}

impl Contracts {
    pub(super) fn collect(files: &mut [ast::File]) -> Result<Self> {
        let mut contracts = Self::default();
        let classes: HashMap<_, _> = files
            .iter()
            .flat_map(|f| &f.classes)
            .map(|c| (c.name.as_str(), c))
            .collect();
        for c in files.iter().flat_map(|f| &f.classes) {
            if c.interface {
                contracts.implementors.insert(c.name.clone(), vec![]);
            } else if c.abstract_class {
                contracts.abstracts.insert(c.name.clone());
            } else if !c.static_class {
                contracts.concrete.push((c.loc.clone(), c.name.clone()));
            }
            if c.sealed {
                for method in &c.methods {
                    ensure!(
                        method.dispatch != Dispatch::Virtual,
                        "{}: error CSXX2020: a sealed class cannot declare a new virtual method",
                        method.loc
                    );
                }
            }
            let mut seen = HashSet::new();
            for (index, (loc, ty)) in c.interfaces.iter().enumerate() {
                let Type::Class(name) = ty else {
                    bail!("{loc}: error CSXX2018: expected an interface or class, found '{ty}'");
                };
                let Some(parent) = classes.get(name.as_str()) else {
                    bail!("{loc}: error CSXX2018: unknown base type '{name}'");
                };
                ensure!(
                    seen.insert(name),
                    "{loc}: error CSXX2018: duplicate base type '{name}'"
                );
                if !parent.interface {
                    ensure!(
                        index == 0
                            && !parent.sealed
                            && !parent.static_class
                            && !crate::stdlib::collection(name),
                        "{loc}: error CSXX2020: '{name}' cannot be used as this base class"
                    );
                    contracts.parents.insert(c.name.clone(), name.clone());
                }
            }
        }
        let mut layouts = HashMap::new();
        for class in files.iter().flat_map(|f| &f.classes) {
            let mut hierarchy = vec![class];
            while let Some(parent) = contracts.parents.get(&hierarchy.last().unwrap().name) {
                ensure!(
                    hierarchy.len() < 128 && !hierarchy.iter().any(|c| &c.name == parent),
                    "{}: error CSXX2020: cyclic or excessively deep inheritance at '{}'",
                    class.loc,
                    parent
                );
                hierarchy.push(classes[parent.as_str()]);
            }
            let mut bases = HashSet::new();
            let mut fields = vec![];
            let mut owners = vec![];
            for current in hierarchy.into_iter().rev() {
                if class.name != current.name {
                    bases.insert(current.name.clone());
                }
                for (_, ty) in &current.interfaces {
                    let Type::Class(name) = ty else {
                        unreachable!()
                    };
                    bases.insert(name.clone());
                }
                fields.extend_from_slice(&current.fields);
                owners.extend(std::iter::repeat_n(
                    current.name.clone(),
                    current.fields.len(),
                ));
            }
            if class.name.starts_with('<') {
                let mut interfaces: Vec<_> = bases
                    .iter()
                    .filter(|n| contracts.is_interface(n))
                    .cloned()
                    .collect();
                interfaces.sort();
                contracts
                    .witness_interfaces
                    .insert(class.name.clone(), interfaces);
            }
            for name in &bases {
                if let Some(implementations) = contracts.implementors.get_mut(name) {
                    implementations.push((class.loc.clone(), class.name.clone()));
                }
            }
            contracts.bases.insert(class.name.clone(), bases);
            contracts.field_owners.insert(class.name.clone(), owners);
            layouts.insert(class.name.clone(), fields);
        }
        for class in files.iter_mut().flat_map(|f| &mut f.classes) {
            class.fields = layouts.remove(&class.name).unwrap_or_default();
            if !class.name.starts_with('<')
                && contracts.parents.contains_key(&class.name)
                && !class.methods.iter().any(|m| m.name == "<ctor>")
            {
                class.methods.push(implicit_ctor(class));
            }
        }
        Ok(contracts)
    }

    pub(super) fn derives(&self, class: &str, base: &str) -> bool {
        class == base
            || self
                .bases
                .get(class)
                .is_some_and(|bases| bases.contains(base))
    }

    pub(super) fn chain<'a>(&'a self, class: &'a str) -> impl Iterator<Item = &'a str> {
        std::iter::successors(Some(class), |name| {
            self.parents.get(*name).map(String::as_str)
        })
        .chain(
            self.witness_interfaces
                .get(class)
                .into_iter()
                .flatten()
                .map(String::as_str),
        )
    }

    pub(super) fn implementation<'a>(
        &self,
        symbols: &Symbols<'a>,
        class: &str,
        method: &Method,
    ) -> Option<Candidate<'a>> {
        self.chain(class).find_map(|owner| {
            symbols
                .get(&(owner, method.name.as_str()))?
                .iter()
                .find(|(_, m)| same_params(method, m))
                .copied()
        })
    }

    pub(super) fn bind(
        &mut self,
        definitions: &[Definition],
        symbols: &Symbols,
    ) -> Result<Vec<Function>> {
        let mut wrappers = vec![];
        for (id, def) in definitions.iter().enumerate() {
            let m = &def.method;
            if self.is_interface(&def.class) || m.name == "<ctor>" {
                continue;
            }
            let parent = self
                .parents
                .get(&def.class)
                .and_then(|base| self.implementation(symbols, base, m));
            let overrides = matches!(m.dispatch, Dispatch::Override | Dispatch::SealedOverride);
            if overrides {
                let Some((_, base)) = parent else {
                    bail!(
                        "{}: error CSXX2020: no base method to override for '{}'",
                        m.loc,
                        m.name
                    )
                };
                ensure!(
                    matches!(
                        base.dispatch,
                        Dispatch::Abstract | Dispatch::Virtual | Dispatch::Override
                    ) && m.access == base.access
                        && m.ret == base.ret
                        && m.instance,
                    "{}: error CSXX2020: invalid override of '{}'",
                    m.loc,
                    m.name
                );
            } else if let Some((_, base)) = parent {
                ensure!(
                    base.access == Access::Private,
                    "{}: error CSXX2020: '{}' hides an inherited method, use override on a virtual method",
                    m.loc,
                    m.name
                );
            }
            // An override shares the virtual slot declared by its ancestor.
            if overrides || m.dispatch == Dispatch::Normal {
                continue;
            }
            ensure!(
                m.instance && m.access != Access::Private && !m.external,
                "{}: error CSXX2020: virtual members must be accessible instance methods",
                m.loc
            );
            ensure!(
                m.dispatch != Dispatch::Abstract || self.abstracts.contains(&def.class),
                "{}: error CSXX2020: abstract member requires an abstract class",
                m.loc
            );
            let mut targets = vec![];
            for (loc, concrete) in &self.concrete {
                if self.derives(concrete, &def.class) {
                    let (target, method) = self
                        .implementation(symbols, concrete, m)
                        .expect("inherited slot");
                    ensure!(
                        method.dispatch != Dispatch::Abstract,
                        "{loc}: error CSXX2020: '{concrete}' does not implement '{}.{}'",
                        def.class,
                        m.name
                    );
                    targets.push((concrete.as_str(), target));
                }
            }
            self.virtuals.insert(id, definitions.len() + wrappers.len());
            wrappers.push(interfaces::dispatch(&def.class, m, targets));
        }
        Ok(wrappers)
    }
}

impl Checker<'_> {
    pub(super) fn base(&self, loc: &Loc) -> Result<Expr> {
        let parent = self
            .contracts
            .parents
            .get(&self.definition.class)
            .ok_or_else(|| anyhow!("{loc}: error CSXX2020: no base class"))?;
        self.convert(loc, self.this(loc)?, Type::Class(parent.clone()))
    }

    pub(super) fn record_ctor(&self) -> bool {
        self.definition.method.name == "<ctor>"
            && (self.contracts.records.contains(&self.definition.class)
                || ast::struct_owner(&self.definition.class).is_some())
    }

    pub(super) fn ctor_prefix(&mut self) -> Result<Option<Stmt>> {
        let method = &self.definition.method;
        if method.name != "<ctor>" {
            return Ok(None);
        }
        let args = method.base_args.as_deref().unwrap_or_default();
        let loc = &method.loc;
        if self.record_ctor() && method.base_args.is_some() {
            let receiver = self.this(loc)?;
            let key = (self.definition.class.as_str(), "<ctor>");
            self.in_initializer = true;
            let (index, target, arguments) =
                self.resolve_call(loc, key, Receiver::Instance, args)?;
            self.in_initializer = false;
            return Ok(Some(Stmt::Expr(
                self.instance_call(receiver, index, target, arguments),
            )));
        }
        let Some(parent) = self.contracts.parents.get(&self.definition.class) else {
            ensure!(
                args.is_empty(),
                "{loc}: error CSXX2020: no base constructor accepting arguments"
            );
            return Ok(None);
        };
        let key = (parent.as_str(), "<ctor>");
        if !self.symbols.contains_key(&key) {
            ensure!(
                args.is_empty(),
                "{loc}: error CSXX2008: '{parent}' has only a parameterless constructor"
            );
            return Ok(None);
        }
        let receiver = self.base(loc)?;
        self.in_initializer = true;
        let (index, _, arguments) = self.resolve_call(loc, key, Receiver::Base, args)?;
        self.in_initializer = false;
        Ok(Some(Stmt::Expr(Expr {
            ty: Void,
            kind: E::InstanceCall(index, Box::new(receiver), arguments),
        })))
    }
}

// Each delegating constructor has exactly one resolved prefix call. Inspect
// the bound bodies (including cache hits) so conversions and overloads select
// the same edge as code generation, even across incremental builds.
pub(super) fn check_delegations(definitions: &[Definition], functions: &[Function]) -> Result<()> {
    let mut checked = HashSet::new();
    for (start, def) in definitions.iter().enumerate() {
        if def.method.base_args.is_none() || checked.contains(&start) {
            continue;
        }
        let mut index = start;
        let mut path = HashSet::new();
        while definitions[index].method.base_args.is_some() && !checked.contains(&index) {
            ensure!(
                path.insert(index),
                "{}: error CSXX2020: circular constructor delegation",
                definitions[index].method.loc
            );
            let Stmt::Block(body) = &functions[index].body else {
                break;
            };
            let Some(Stmt::Located(_, first)) = body.first() else {
                break;
            };
            let Stmt::Expr(prefix) = first.as_ref() else {
                break;
            };
            match prefix.kind {
                E::Call(id, _) | E::InstanceCall(id, _, _)
                    if definitions[id].class == def.class =>
                {
                    index = id
                }
                _ => break,
            }
        }
        checked.extend(path);
    }
    Ok(())
}
