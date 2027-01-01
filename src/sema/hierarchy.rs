//! Bind single inheritance before lowering the object payloads. All ancestors
//! share the same prefix, so an upcast preserves both identity and field offsets.
use super::*;
use ast::{Access, Class, Dispatch};
use interfaces::Contracts;

fn same_params(a: &Method, b: &Method) -> bool {
    a.params.len() == b.params.len()
        && (0..a.params.len())
            .all(|i| a.params[i].1 == b.params[i].1 && a.is_in_param(i) == b.is_in_param(i))
}

fn implicit_ctor(class: &Class) -> Method {
    Method {
        hides_base: false,
        overload_priority: 0,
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
        this_init: false,
        access: if class.abstract_class {
            Access::Protected
        } else {
            Access::Public
        },
        ret: Void,
        params: vec![],
        param_defaults: vec![],
        param_in: vec![],
        is_params: false,
        body: ast::Stmt {
            loc: class.loc.clone(),
            kind: S::Empty,
        },
        ..Default::default()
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
            if let Some(com) = &c.com_import {
                let Some(guid) = com.guid else {
                    bail!(
                        "{}: error CSXX2032: [ComImport] type '{}' requires a valid [Guid(\"...\")] attribute",
                        c.loc,
                        c.name
                    );
                };
                if c.interface {
                    ensure!(
                        com.interface_kind != ast::ComInterfaceKind::IDispatch,
                        "{}: error CSXX2032: pure dispinterface (ComInterfaceType.InterfaceIsIDispatch) on '{}' is unsupported in Native AOT mode; use InterfaceIsIUnknown or InterfaceIsDual",
                        c.loc,
                        c.name
                    );
                    let coclass = if let Some(co_ty) = &com.coclass {
                        let Type::Class(co_name) = co_ty else {
                            bail!(
                                "{}: error CSXX2032: [CoClass(typeof({co_ty}))] on '{}' must reference a [ComImport] class",
                                c.loc,
                                c.name
                            );
                        };
                        let Some(co_decl) = classes.get(co_name.as_str()) else {
                            bail!(
                                "{}: error CSXX2032: unknown CoClass '{co_name}' on '{}'",
                                c.loc,
                                c.name
                            );
                        };
                        ensure!(
                            !co_decl.interface
                                && co_decl
                                    .com_import
                                    .as_ref()
                                    .is_some_and(|a| a.guid.is_some()),
                            "{}: error CSXX2032: CoClass '{co_name}' on '{}' must be a [ComImport] class with a [Guid]",
                            c.loc,
                            c.name
                        );
                        Some(co_name.clone())
                    } else {
                        None
                    };
                    contracts.com_interfaces.insert(
                        c.name.clone(),
                        super::com::ComInterfaceInfo {
                            guid,
                            kind: com.interface_kind,
                            coclass,
                        },
                    );
                } else {
                    ensure!(
                        com.coclass.is_none(),
                        "{}: error CSXX2032: [CoClass] attribute is only valid on a [ComImport] interface",
                        c.loc
                    );
                    contracts.com_coclasses.insert(c.name.clone(), guid);
                }
            }
            if c.interface {
                if c.delegate {
                    contracts.delegates.insert(c.name.clone());
                }
                contracts.implementors.insert(c.name.clone(), vec![]);
                contracts.struct_implementors.insert(c.name.clone(), vec![]);
            } else if c.abstract_class {
                contracts.abstracts.insert(c.name.clone());
            } else if !c.static_class && c.com_import.is_none() {
                contracts.concrete.push((c.loc.clone(), c.name.clone()));
            }
            if c.sealed {
                contracts.sealed_classes.insert(c.name.clone());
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
                    parent.com_import.is_none(),
                    "{loc}: error CSXX2032: managed type '{}' cannot inherit from or implement [ComImport] type '{name}'",
                    c.name
                );
                ensure!(
                    seen.insert(name),
                    "{loc}: error CSXX2018: duplicate base type '{name}'"
                );
                if c.interface {
                    ensure!(
                        parent.interface,
                        "{loc}: error CSXX2018: an interface cannot inherit from non-interface '{name}'"
                    );
                } else if !parent.interface {
                    ensure!(
                        index == 0
                            && !parent.sealed
                            && !parent.static_class
                            && !crate::stdlib::collection(name),
                        "{loc}: error CSXX2020: '{name}' cannot be used as this base class"
                    );
                    contracts.parents.insert(c.name.clone(), name.clone());
                } else {
                    contracts
                        .declared_interfaces
                        .entry(c.name.clone())
                        .or_default()
                        .push(name.clone());
                }
            }
            // Only install the common root in programs that request
            // System.Object. It has no layout fields or constructor work.
            if classes.contains_key(crate::stdlib::OBJECT)
                && c.name != crate::stdlib::OBJECT
                && !c.interface
                && !c.static_class
                && c.com_import.is_none()
                && !c.name.starts_with('<')
            {
                contracts
                    .parents
                    .entry(c.name.clone())
                    .or_insert_with(|| crate::stdlib::OBJECT.into());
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
                    let mut queue = vec![name.as_str()];
                    while let Some(iface) = queue.pop() {
                        if bases.insert(iface.to_owned())
                            && let Some(iface_decl) = classes.get(iface)
                        {
                            ensure!(
                                bases.len() <= 128 && iface != class.name,
                                "{}: error CSXX2020: cyclic or excessively deep interface inheritance at '{iface}'",
                                class.loc
                            );
                            for (_, super_ty) in &iface_decl.interfaces {
                                if let Type::Class(super_name) = super_ty {
                                    queue.push(super_name.as_str());
                                }
                            }
                        }
                    }
                }
                let instance_fields = current
                    .fields
                    .iter()
                    .filter(|f| !f.is_static)
                    .cloned()
                    .collect::<Vec<_>>();
                owners.extend(std::iter::repeat_n(
                    current.name.clone(),
                    instance_fields.len(),
                ));
                fields.extend(instance_fields);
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
            if !class.interface {
                for name in &bases {
                    if let Some(implementations) = contracts.implementors.get_mut(name) {
                        implementations.push((class.loc.clone(), class.name.clone()));
                    }
                }
            }
            contracts.bases.insert(class.name.clone(), bases);
            contracts.field_owners.insert(class.name.clone(), owners);
            layouts.insert(class.name.clone(), fields);
        }
        for s in files.iter().flat_map(|f| &f.structs) {
            if s.interfaces.is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            let mut ifaces = HashSet::new();
            for (loc, ty) in &s.interfaces {
                let Type::Class(name) = ty else {
                    bail!("{loc}: error CSXX2018: expected an interface, found '{ty}'");
                };
                let Some(parent) = classes.get(name.as_str()) else {
                    bail!("{loc}: error CSXX2018: unknown interface '{name}'");
                };
                ensure!(
                    parent.interface,
                    "{loc}: error CSXX2018: struct '{}' cannot inherit from class '{name}'",
                    s.name
                );
                ensure!(
                    parent.com_import.is_none(),
                    "{loc}: error CSXX2032: struct '{}' cannot implement [ComImport] interface '{name}'",
                    s.name
                );
                ensure!(
                    seen.insert(name),
                    "{loc}: error CSXX2018: duplicate interface '{name}'"
                );
                ifaces.insert(name.clone());
            }
            if s.name.starts_with('<') {
                let mut sorted: Vec<_> = ifaces.iter().cloned().collect();
                sorted.sort();
                contracts.witness_interfaces.insert(s.name.clone(), sorted);
            } else {
                for iname in &ifaces {
                    if let Some(list) = contracts.struct_implementors.get_mut(iname) {
                        list.push((s.loc.clone(), s.name.clone()));
                    }
                }
            }
            contracts
                .struct_interfaces
                .insert(s.name.clone(), ifaces.clone());
            contracts
                .bases
                .entry(ast::struct_members(&s.name))
                .or_default()
                .extend(ifaces);
        }
        // Visit each declaration's own fields before inheritance merges
        // payloads. The generated methods then follow ordinary virtual binding.
        field_visitor::synthesize(files, &contracts)?;
        for class in files.iter_mut().flat_map(|f| &mut f.classes) {
            let own_statics: Vec<_> = class
                .fields
                .iter()
                .filter(|f| f.is_static)
                .cloned()
                .collect();
            let mut merged = layouts.remove(&class.name).unwrap_or_default();
            merged.extend(own_statics);
            class.fields = merged;
            if !class.name.starts_with('<')
                && !class.interface
                && !class.static_class
                && class.com_import.is_none()
                && (contracts
                    .parents
                    .get(&class.name)
                    .is_some_and(|p| p != crate::stdlib::OBJECT)
                    || class.methods.iter().any(|m| m.name == "#init"))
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

    // The most derived override wins only inside the selected slot. A new
    // declaration starts a separate slot, including any overrides below it.
    pub(super) fn slot_implementation<'a>(
        &self,
        symbols: &Symbols<'a>,
        concrete: &str,
        owner: &str,
        method: &Method,
    ) -> Option<Candidate<'a>> {
        let mut candidate = None;
        for class in self.chain(concrete) {
            if class == owner {
                return candidate.or_else(|| self.implementation(symbols, owner, method));
            }
            if let Some(&entry) = symbols
                .get(&(class, method.name.as_str()))
                .and_then(|group| group.iter().find(|(_, m)| same_params(method, m)))
            {
                if matches!(
                    entry.1.dispatch,
                    Dispatch::Override | Dispatch::SealedOverride
                ) {
                    candidate.get_or_insert(entry);
                } else {
                    candidate = None;
                }
            }
        }
        None
    }

    pub(super) fn bind(
        &mut self,
        definitions: &[Definition],
        symbols: &Symbols,
        statics: &objects::StaticTable,
        consts: &consts::ConstTable,
        const_entries: &[consts::ConstEntry],
    ) -> Result<Vec<Function>> {
        self.validate_struct_and_static_interfaces(
            definitions,
            symbols,
            statics,
            consts,
            const_entries,
        )?;
        let mut wrappers = vec![];
        for (id, def) in definitions.iter().enumerate() {
            let m = &def.method;
            if self.is_interface(&def.class)
                || matches!(m.name.as_str(), "<ctor>" | "#init" | "#cctor")
            {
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
            } else if let Some((base_id, base)) = parent {
                ensure!(
                    definitions[base_id].class == crate::stdlib::OBJECT
                        || base.access == Access::Private
                        || (m.hides_base && base.dispatch != Dispatch::Abstract),
                    "{}: error CSXX2020: '{}' hides an inherited method, use override for its slot or new for a separate non-abstract member",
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
                        .slot_implementation(symbols, concrete, &def.class, m)
                        .expect("inherited slot");
                    ensure!(
                        method.dispatch != Dispatch::Abstract,
                        "{loc}: error CSXX2020: '{concrete}' does not implement '{}.{}'",
                        def.class,
                        m.name
                    );
                    targets.push((concrete.as_str(), target, method.is_async));
                }
            }
            self.virtuals.insert(id, definitions.len() + wrappers.len());
            wrappers.push(interfaces::dispatch(&def.class, m, targets));
        }
        Ok(wrappers)
    }

    fn has_static_member_impl(
        &self,
        owner: &str,
        im: &Method,
        symbols: &Symbols,
        statics: &objects::StaticTable,
        consts: &consts::ConstTable,
        const_entries: &[consts::ConstEntry],
    ) -> bool {
        for cand in self.chain(owner) {
            if let Some(group) = symbols.get(&(cand, im.name.as_str()))
                && group.iter().any(|(_, m)| {
                    !m.instance
                        && m.access == Access::Public
                        && m.ret == im.ret
                        && same_params(im, m)
                })
            {
                return true;
            }
            if let Some(prop) = im.computed_property() {
                if statics.get(cand).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|e| e.name == prop && e.access == Access::Public && e.ty == im.ret)
                }) {
                    return true;
                }
                if consts.get(cand).is_some_and(|ids| {
                    ids.iter().any(|&cid| {
                        let ce = &const_entries[cid];
                        ce.name == prop && ce.access == Access::Public && ce.ty == im.ret
                    })
                }) {
                    return true;
                }
            }
            if let Some(prop) = im.computed_setter()
                && im.params.len() == 1
                && statics.get(cand).is_some_and(|entries| {
                    entries.iter().any(|e| {
                        e.name == prop
                            && e.access == Access::Public
                            && !e.readonly
                            && e.ty == im.params[0].1
                    })
                })
            {
                return true;
            }
        }
        false
    }

    fn validate_struct_and_static_interfaces(
        &self,
        definitions: &[Definition],
        symbols: &Symbols,
        statics: &objects::StaticTable,
        consts: &consts::ConstTable,
        const_entries: &[consts::ConstEntry],
    ) -> Result<()> {
        let mut iface_methods: HashMap<&str, Vec<&Method>> = HashMap::new();
        for def in definitions {
            if self.is_interface(&def.class) {
                iface_methods
                    .entry(def.class.as_str())
                    .or_default()
                    .push(&def.method);
            }
        }
        for (interface, struct_list) in &self.struct_implementors {
            let Some(methods) = iface_methods.get(interface.as_str()) else {
                continue;
            };
            for (loc, s_name) in struct_list {
                let table = ast::struct_members(s_name);
                let self_ty = Type::Struct(s_name.clone());
                for &im in methods {
                    if im.instance {
                        let implemented = symbols
                            .get(&(table.as_str(), im.name.as_str()))
                            .is_some_and(|group| {
                                group.iter().any(|(_, m)| {
                                    m.instance
                                        && m.access == Access::Public
                                        && m.ret == im.ret
                                        && same_params(im, m)
                                })
                            })
                            || (im.name == "Equals"
                                && im.ret == Bool
                                && matches!(im.params.as_slice(), [(_, ty, _)] if *ty == self_ty))
                            || (im.name == "GetHashCode" && im.ret == Int && im.params.is_empty())
                            || (im.name == "ToString"
                                && im.ret == Type::String
                                && im.params.is_empty());
                        ensure!(
                            implemented,
                            "{loc}: error CSXX2018: '{s_name}' does not implement '{}'",
                            overloads::signature(interface, im)
                        );
                    } else if im.dispatch == Dispatch::Abstract {
                        ensure!(
                            self.has_static_member_impl(
                                &table,
                                im,
                                symbols,
                                statics,
                                consts,
                                const_entries
                            ),
                            "{loc}: error CSXX2018: '{s_name}' does not implement static abstract member '{}'",
                            overloads::signature(interface, im)
                        );
                    }
                }
            }
        }
        for (interface, class_list) in &self.implementors {
            let Some(methods) = iface_methods.get(interface.as_str()) else {
                continue;
            };
            for (loc, c_name) in class_list {
                if c_name.starts_with('<') || self.abstracts.contains(c_name) {
                    continue;
                }
                for &im in methods {
                    if !im.instance && im.dispatch == Dispatch::Abstract {
                        ensure!(
                            self.has_static_member_impl(
                                c_name,
                                im,
                                symbols,
                                statics,
                                consts,
                                const_entries
                            ),
                            "{loc}: error CSXX2018: '{c_name}' does not implement static abstract member '{}'",
                            overloads::signature(interface, im)
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

impl Checker<'_> {
    // Accessor lookup starts at the static receiver type. A selected
    // override shares its caller-facing slot with the first declaration.
    // Only a syntactic base.P may bypass the virtual wrapper.
    pub(super) fn accessor_dispatch(
        &self,
        loc: &Loc,
        id: usize,
        method: &Method,
        is_base: bool,
    ) -> Result<usize> {
        if is_base {
            ensure!(
                method.dispatch != Dispatch::Abstract,
                "{loc}: error CSXX2020: cannot access an abstract base property"
            );
            return Ok(id);
        }
        if method.dispatch == Dispatch::Normal {
            return Ok(id);
        }
        let owner = &self.definitions[id].class;
        let slot = self.contracts.chain(owner).find_map(|class| {
            self.symbols
                .get(&(class, method.name.as_str()))?
                .iter()
                .find_map(|(i, m)| {
                    same_params(method, m)
                        .then(|| self.contracts.virtuals.get(i).copied())
                        .flatten()
                })
        });
        Ok(slot.unwrap_or(id))
    }

    pub(super) fn base(&self, loc: &Loc) -> Result<Expr> {
        let parent = self
            .contracts
            .parents
            .get(&self.definition.class)
            .ok_or_else(|| anyhow!("{loc}: error CSXX2020: no base class"))?;
        self.convert_scalar(loc, self.this(loc)?, Type::Class(parent.clone()))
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
        if method.this_init || (self.record_ctor() && method.base_args.is_some()) {
            let receiver = self.this(loc)?;
            let key = (self.definition.class.as_str(), "<ctor>");
            self.in_initializer = true;
            let (index, target, arguments, prefix) =
                self.resolve_call_ordered(loc, key, Receiver::Instance, args)?;
            self.in_initializer = false;
            let call = self.instance_call(receiver, index, target, arguments);
            return Ok(Some(Stmt::Expr(Self::with_prefix(prefix, call))));
        }
        let mut steps = vec![];
        if let Some(group) = self.symbols.get(&(self.definition.class.as_str(), "#init"))
            && let Some(&(init_id, init_method)) = group.first()
        {
            let receiver = self.this(loc)?;
            steps.push(Stmt::Expr(self.instance_call(
                receiver,
                init_id,
                init_method,
                vec![],
            )));
        }
        if let Some(parent) = self.contracts.parents.get(&self.definition.class) {
            let key = (parent.as_str(), "<ctor>");
            if self.symbols.contains_key(&key) {
                let receiver = self.base(loc)?;
                self.in_initializer = true;
                let (index, _, arguments, prefix) =
                    self.resolve_call_ordered(loc, key, Receiver::Base, args)?;
                self.in_initializer = false;
                let call = Expr {
                    ty: Void,
                    kind: E::InstanceCall(index, Box::new(receiver), arguments),
                };
                steps.push(Stmt::Expr(Self::with_prefix(prefix, call)));
            } else {
                ensure!(
                    args.is_empty(),
                    "{loc}: error CSXX2008: '{parent}' has only a parameterless constructor"
                );
            }
        } else {
            ensure!(
                args.is_empty(),
                "{loc}: error CSXX2020: no base constructor accepting arguments"
            );
        }
        Ok(match steps.len() {
            0 => None,
            1 => steps.pop(),
            _ => Some(Stmt::Block(steps)),
        })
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
            match &prefix.kind {
                E::Sequence(_, inner) => match &inner.kind {
                    E::Call(id, _) | E::InstanceCall(id, _, _)
                        if definitions[*id].class == def.class =>
                    {
                        index = *id
                    }
                    _ => break,
                },
                E::Call(id, _) | E::InstanceCall(id, _, _)
                    if definitions[*id].class == def.class =>
                {
                    index = *id
                }
                _ => break,
            }
        }
        checked.extend(path);
    }
    Ok(())
}
