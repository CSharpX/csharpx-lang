//! Resolve reference objects separately from inline struct values.
use super::*;
use ast::{Class, ClassField, Setter, Struct};

#[derive(Clone, Debug)]
pub(super) struct StaticEntry {
    pub id: usize,
    pub owner: String,
    pub name: String,
    pub ty: Type,
    pub access: ast::Access,
    pub readonly: bool,
    pub thread_local: bool,
    pub linker_section: Option<String>,
    pub loc: Loc,
}

pub(super) type Members = HashMap<String, Vec<ClassField>>;
pub(super) type StaticTable = HashMap<String, Vec<StaticEntry>>;

pub(super) fn register(
    class: &Class,
    members: &mut Members,
    statics: &mut StaticTable,
    static_entries: &mut Vec<StaticEntry>,
    layouts: &mut Vec<Struct>,
) -> Result<()> {
    let name = &class.name;
    let struct_owner = ast::struct_owner(name);
    let display_name = struct_owner.as_deref().unwrap_or(name);
    if class.static_class {
        ensure!(
            class.fields.iter().all(|f| f.is_static) && class.methods.iter().all(|m| !m.instance),
            "{}: error CSXX2017: static class '{name}' cannot contain instance members",
            class.loc
        );
    }
    let base_simple = display_name
        .split('<')
        .next()
        .unwrap()
        .rsplit('.')
        .next()
        .unwrap();
    let methods: HashSet<_> = class
        .methods
        .iter()
        .filter(|m| m.name != "<ctor>" && m.name != "#init" && m.name != "#cctor")
        .filter_map(|m| {
            m.computed_property()
                .or_else(|| m.computed_setter())
                .or_else(|| m.name.split('<').next())
        })
        .collect();
    let mut own_static_names = HashSet::new();
    for field in &class.fields {
        ensure!(
            !methods.contains(field.name.as_str()),
            "{}: error CSXX2002: conflicting member '{}.{}'",
            field.loc,
            display_name,
            field.name
        );
        if field.is_static {
            ensure!(
                (display_name.is_empty() || field.name != base_simple)
                    && own_static_names.insert(field.name.as_str())
                    && !class
                        .fields
                        .iter()
                        .any(|other| !other.is_static && other.name == field.name),
                "{}: error CSXX2002: conflicting field '{}'",
                field.loc,
                field.name
            );
            if field.is_const {
                continue;
            }
            let id = static_entries.len();
            let entry = StaticEntry {
                id,
                owner: name.clone(),
                name: field.name.clone(),
                ty: field.ty.clone(),
                access: field.access,
                readonly: field.setter == Setter::Constructor,
                thread_local: field.storage == ast::StaticStorage::Thread,
                linker_section: field.linker_section.clone(),
                loc: field.loc.clone(),
            };
            static_entries.push(entry.clone());
            statics.entry(name.clone()).or_default().push(entry);
        }
    }
    if class.static_class {
        return Ok(());
    }
    let instance_fields: Vec<ClassField> = class
        .fields
        .iter()
        .filter(|f| !f.is_static)
        .cloned()
        .collect();
    // The LLVM payload and the corresponding GC map follow field order.
    // Source references to this class always use Type::Class, even recursively.
    layouts.push(Struct {
        loc: class.loc.clone(),
        name: name.clone(),
        readonly: false,
        record: None,
        stored_fields: vec![],
        type_params: vec![],
        rules: vec![],
        fields: instance_fields
            .iter()
            .map(|f| (f.loc.clone(), f.ty.clone(), f.name.clone()))
            .collect(),
        ..Default::default()
    });
    members.insert(name.clone(), instance_fields);
    Ok(())
}

impl Checker<'_> {
    // Access applies to a generic declaration across all of its closed types.
    pub(super) fn same_declaration(&self, class: &str) -> bool {
        super::inside_declaration(&self.definition.class, class)
    }

    pub(super) fn accessible(
        &self,
        access: ast::Access,
        owner: &str,
        through: &str,
        base: bool,
    ) -> bool {
        let current = &self.definition.class;
        access.visible()
            || self.same_declaration(owner)
            || (access == ast::Access::Protected
                && self
                    .contracts
                    .chain(current)
                    .any(|c| c.split('<').next() == owner.split('<').next())
                && (base
                    || self
                        .contracts
                        .chain(through)
                        .any(|c| self.same_declaration(c))))
    }

    pub(super) fn this(&self, loc: &Loc) -> Result<Expr> {
        ensure!(
            self.definition.method.instance && !self.in_initializer,
            "{loc}: error CSXX2017: an instance member requires an object in a static context"
        );
        let receiver = local(0, self.locals[0].clone());
        if let Type::ByRef(inner, _) = &receiver.ty {
            return Ok(Expr {
                ty: *inner.clone(),
                kind: E::Deref(Box::new(receiver)),
            });
        }
        Ok(receiver)
    }

    // Only accessible inherited members can shadow a type qualifier.
    pub(super) fn has_field(&self, name: &str) -> bool {
        let class = &self.definition.class;
        if self.has_static_field(name) {
            return true;
        }
        if let Some(owner) = ast::struct_owner(class) {
            return self
                .layouts
                .get(owner.as_str())
                .is_some_and(|s| s.fields.iter().any(|(_, _, id)| id == name))
                || self.has_method(&ast::getter_name(name));
        }
        if self.has_method(&ast::getter_name(name)) {
            return true;
        }
        self.objects.get(class).is_some_and(|fields| {
            fields.iter().enumerate().any(|(index, f)| {
                f.name == name
                    && self.accessible(
                        f.access,
                        &self.contracts.field_owners[class][index],
                        class,
                        false,
                    )
            })
        })
    }

    pub(super) fn has_static_field(&self, name: &str) -> bool {
        let class = &self.definition.class;
        self.contracts.chain(class).any(|owner| {
            self.statics.get(owner).is_some_and(|entries| {
                entries
                    .iter()
                    .any(|e| e.name == name && self.accessible(e.access, &e.owner, class, false))
            }) || self.consts.get(owner).is_some_and(|ids| {
                ids.iter().any(|&id| {
                    let e = &self.const_entries[id];
                    e.name == name && self.accessible(e.access, &e.owner, class, false)
                })
            })
        })
    }

    pub(super) fn const_field(&self, loc: &Loc, owner: &str, name: &str) -> Result<Option<Expr>> {
        for decl in self.contracts.chain(owner) {
            if let Some(ids) = self.consts.get(decl)
                && let Some(&id) = ids.iter().find(|&&i| self.const_entries[i].name == name)
            {
                let entry = &self.const_entries[id];
                let shown = ast::struct_owner(owner);
                let shown = shown.as_deref().unwrap_or(owner);
                ensure!(
                    self.accessible(entry.access, &entry.owner, owner, false),
                    "{loc}: error CSXX2017: '{shown}.{name}' is private or protected"
                );
                return Ok(Some(self.const_values[id].clone()));
            }
        }
        Ok(None)
    }

    pub(super) fn static_field(
        &self,
        loc: &Loc,
        owner: &str,
        name: &str,
    ) -> Result<Option<&StaticEntry>> {
        for decl in self.contracts.chain(owner) {
            if let Some(entries) = self.statics.get(decl)
                && let Some(entry) = entries.iter().find(|e| e.name == name)
            {
                let shown = ast::struct_owner(owner);
                let shown = shown.as_deref().unwrap_or(owner);
                ensure!(
                    self.accessible(entry.access, &entry.owner, owner, false),
                    "{loc}: error CSXX2017: '{shown}.{name}' is private or protected"
                );
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }

    pub(super) fn check_static_write(&self, loc: &Loc, id: usize) -> Result<()> {
        let entry = &self.static_entries[id];
        if entry.readonly
            && !(self.definition.method.name == "#cctor" && self.definition.class == entry.owner)
        {
            let shown = ast::struct_owner(&entry.owner);
            let shown = shown.as_deref().unwrap_or(&entry.owner);
            bail!(
                "{loc}: error CSXX2017: '{shown}.{}' is a static readonly field",
                entry.name
            );
        }
        Ok(())
    }

    pub(super) fn has_method(&self, name: &str) -> bool {
        let class = &self.definition.class;
        self.contracts.chain(class).any(|owner| {
            self.symbols.get(&(owner, name)).is_some_and(|group| {
                group
                    .iter()
                    .any(|(_, m)| self.accessible(m.access, owner, class, false))
            })
        })
    }

    pub(super) fn variable(&mut self, loc: &Loc, name: &str) -> Result<Expr> {
        self.named_binding(loc, name, false)
    }

    pub(super) fn named_binding(
        &mut self,
        loc: &Loc,
        name: &str,
        require_storage: bool,
    ) -> Result<Expr> {
        if let Some(val) = self.find_const(name) {
            return Ok(val);
        }
        if let Some(slot) = self.find(name) {
            let value = local(slot, self.locals[slot].clone());
            if let Type::ByRef(inner, _) = &value.ty {
                return Ok(Expr {
                    ty: *inner.clone(),
                    kind: E::Deref(Box::new(value)),
                });
            }
            return Ok(value);
        }
        if !self.scopes.iter().any(|s| s.declared.contains(name)) {
            let getter = ast::getter_name(name);
            let static_owner = self.contracts.chain(&self.definition.class).find(|owner| {
                self.symbols
                    .get(&(*owner, getter.as_str()))
                    .is_some_and(|group| group.iter().any(|(_, m)| !m.instance))
            });
            if let Some(owner) = static_owner {
                return self.method_call(loc, (owner, &getter), super::Receiver::Static, &[], None);
            }
            if !self.definition.class.is_empty() {
                if let Some(val) = self.const_field(loc, &self.definition.class, name)? {
                    return Ok(val);
                }
                if let Some(entry) = self.static_field(loc, &self.definition.class, name)? {
                    return Ok(Expr {
                        ty: entry.ty.clone(),
                        kind: E::Static(entry.id),
                    });
                }
            }
            if self.has_field(name)
                || self
                    .objects
                    .get(&self.definition.class)
                    .is_some_and(|fields| fields.iter().any(|f| f.name == name))
            {
                return self.member(loc, self.this(loc)?, name);
            }
            // Normal method-group conversions have already been tried in
            // contexts with a delegate target. A visible method also hides
            // an outer constant of the same name in an ordinary expression.
            if self.has_method(name) {
                // A method blocks discard lookup but provides no storage.
                // Preserve the unbound assignment diagnostic for this case.
                if require_storage {
                    bail!(
                        "{loc}: error CSXX2005: cannot assign to '{name}' because it is a method group"
                    );
                }
                bail!(
                    "{loc}: error CSXX2025: '{name}' is a method group and cannot be used as a value here. Call the method, supply a delegate type, or qualify the intended member"
                );
            }
        }
        bail!("{loc}: error CSXX2005: unknown local '{name}'")
    }

    pub(super) fn object_field(
        &self,
        loc: &Loc,
        class: &str,
        name: &str,
        base: bool,
    ) -> Result<(usize, &ClassField)> {
        let (index, field) = self
            .objects
            .get(class)
            .and_then(|fields| fields.iter().enumerate().find(|(_, f)| f.name == name))
            .ok_or_else(|| {
                anyhow!("{loc}: error CSXX2017: '{class}' has no field or property '{name}'")
            })?;
        ensure!(
            self.accessible(
                field.access,
                &self.contracts.field_owners[class][index],
                class,
                base
            ),
            "{loc}: error CSXX2017: '{class}.{name}' is private or protected"
        );
        Ok((index, field))
    }

    fn writable(
        &self,
        loc: &Loc,
        class: &str,
        index: usize,
        own_receiver: bool,
        base: bool,
    ) -> Result<()> {
        let field = &self.objects[class][index];
        let owner = &self.contracts.field_owners[class][index];
        let allowed = match field.setter {
            Setter::Public => true,
            Setter::Internal => self.accessible(ast::Access::Internal, owner, class, base),
            Setter::Private => self.same_declaration(owner),
            Setter::Protected => self.accessible(ast::Access::Protected, owner, class, base),
            Setter::Init => {
                (own_receiver || base)
                    && matches!(self.definition.method.name.as_str(), "<ctor>" | "#init")
            }
            Setter::Constructor => {
                own_receiver
                    && &self.definition.class == owner
                    && matches!(self.definition.method.name.as_str(), "<ctor>" | "#init")
            }
        };
        ensure!(
            allowed,
            "{loc}: error CSXX2017: '{}.{}' is read-only or its setter is private",
            class,
            field.name
        );
        Ok(())
    }

    pub(super) fn check_write(
        &self,
        loc: &Loc,
        owner: &Expr,
        index: usize,
        through_value: bool,
    ) -> Result<()> {
        let Type::Class(class) = &owner.ty else {
            unreachable!("object field requires a class")
        };
        let field = &self.objects[class][index];
        // Reading a value-type property produces a copy, not assignable storage.
        ensure!(
            !through_value || !field.property,
            "{loc}: error CSXX2017: cannot mutate a field of the value returned by property '{}'",
            field.name
        );
        self.writable(
            loc,
            class,
            index,
            self.definition.method.instance && matches!(owner.kind, E::Load(0)),
            matches!(&owner.kind,E::AsInterface(inner) if matches!(inner.kind,E::Load(0)) && self.definition.method.instance),
        )
    }

    // A struct instance method captures a variable's address before argument
    // evaluation, then reads the value after the last argument. Properties,
    // indexers and other rvalues instead return a snapshot of the receiver.
    fn record_receiver(&self, value: Expr) -> Expr {
        let mut root = &value;
        while let E::Field(parent, index) = &root.kind {
            if let Type::Struct(name) = &parent.ty
                && let Some(layout) = self.layouts.get(name.as_str())
                && ((layout.record.is_some()
                    && matches!(
                        layout.stored_field(*index),
                        None | Some((_, Setter::Constructor))
                    ))
                    || layout.readonly
                    || matches!(
                        layout.stored_field(*index),
                        Some((_, Setter::Constructor | Setter::Init))
                    ))
            {
                return value;
            }
            if matches!(&parent.ty, Type::Struct(name) if crate::stdlib::is_pair(name)) {
                return value;
            }
            root = parent;
        }
        let is_readonly_val = matches!(
            &value.ty,
            Type::Struct(s)
                if self.layouts.get(s.as_str()).is_some_and(|l| {
                    l.readonly || l.record == Some(ast::RecordStruct::ReadOnly)
                })
        );
        let addressable = match &root.kind {
            E::Load(index) => {
                !self.readonly.contains_key(index)
                    || self.readonly.get(index) == Some(&"using resource")
                    || is_readonly_val
            }
            E::Static(id) => {
                is_readonly_val
                    || !self.static_entries[*id].readonly
                    || (self.definition.method.name == "#cctor"
                        && self.definition.class == self.static_entries[*id].owner)
            }
            E::Deref(ptr) => match ptr.kind {
                E::Load(slot)
                    if (!self.definition.method.instance || slot > 0)
                        && self.readonly.contains_key(&slot) =>
                {
                    is_readonly_val
                }
                _ => true,
            },
            E::Index(..) | E::Cell(..) => true,
            E::ObjectField(owner, index) => matches!(
                &owner.ty, Type::Class(class) if !self.objects[class][*index].property
                    && (is_readonly_val || self.objects[class][*index].setter != Setter::Constructor)
            ),
            _ => false,
        };
        if addressable {
            Expr {
                ty: Type::ByRef(Box::new(value.ty.clone()), false),
                kind: E::Borrow(Box::new(value)),
            }
        } else {
            value
        }
    }

    pub(super) fn instance_call_ordered(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        index: usize,
        method: &Method,
        mut args: Vec<Expr>,
        prefix: Option<Expr>,
    ) -> Expr {
        let Some(arg_steps) = prefix else {
            return self.instance_call(receiver, index, method, args);
        };
        let mut steps = Vec::new();
        if !matches!(receiver.ty, Type::Struct(_)) {
            let receiver = if matches!(receiver.kind, E::Load(0)) {
                receiver
            } else {
                self.hoist_value(loc, receiver, &mut steps)
            };
            steps.push(arg_steps);
            let call = Expr {
                ty: method.ret.clone(),
                kind: E::InstanceCall(index, Box::new(receiver), args),
            };
            return Self::with_prefix(Self::chain_steps(steps), call);
        }
        let value = self.record_receiver(receiver);
        if matches!(value.ty, Type::ByRef(..)) {
            let address = self.hoist_value(loc, value, &mut steps);
            steps.push(arg_steps);
            args.insert(0, address);
            let call = Expr {
                ty: method.ret.clone(),
                kind: E::Call(index, args),
            };
            return Self::with_prefix(Self::chain_steps(steps), call);
        }
        let slot = self.locals.len();
        let val_ty = value.ty.clone();
        self.locals.push(val_ty.clone());
        steps.push(store(slot, value));
        steps.push(arg_steps);
        let address = self.record_receiver(local(slot, val_ty));
        args.insert(0, address);
        let call = Expr {
            ty: method.ret.clone(),
            kind: E::Call(index, args),
        };
        Self::with_prefix(Self::chain_steps(steps), call)
    }

    pub(super) fn instance_call(
        &mut self,
        receiver: Expr,
        index: usize,
        method: &Method,
        mut args: Vec<Expr>,
    ) -> Expr {
        if !matches!(receiver.ty, Type::Struct(_)) {
            return Expr {
                ty: method.ret.clone(),
                kind: E::InstanceCall(index, Box::new(receiver), args),
            };
        }
        // Keep the original storage for mutable variables, including a rooted
        // array element. A temporary or read-only receiver gets its own slot.
        let value = self.record_receiver(receiver);
        let call = |address| {
            args.insert(0, address);
            Expr {
                ty: method.ret.clone(),
                kind: E::Call(index, args),
            }
        };
        if matches!(value.ty, Type::ByRef(..)) {
            return call(value);
        }
        let slot = self.locals.len();
        self.locals.push(value.ty.clone());
        let address = self.record_receiver(local(slot, value.ty.clone()));
        choices::sequence(slot, value, call(address))
    }

    pub(super) fn invoke(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
        base: bool,
        explicit: Option<&[Type]>,
    ) -> Result<Expr> {
        if matches!(name, "TryPeek" | "ToArray")
            && let Type::Class(owner) = &receiver.ty
            && crate::stdlib::is_queue(owner)
            && let [item] = self.expansion.closed_args(owner)
            && (item.native_arena() || item.native_buffer())
        {
            bail!(
                "{loc}: error CSXX2035: {name} would copy a native owner. Remove the item to transfer ownership"
            );
        }
        if let Some(simd_res) =
            self.simd_instance_call(loc, receiver.clone(), name, explicit, args)?
        {
            return Ok(simd_res);
        }
        ensure!(
            explicit.is_none()
                || matches!(receiver.ty, Type::Class(_))
                || matches!(&receiver.ty, Type::Struct(n) if self.objects.contains_key(&ast::struct_members(n)) || self.contracts.witness_interfaces.contains_key(n)),
            "{loc}: error CSXX2008: '{}' has no generic method '{name}'",
            receiver.ty
        );
        if receiver.ty.byte_memory() {
            return self.memory_method(loc, receiver, name, args);
        }
        if name == "AsMemory"
            && let Type::Struct(s_name) = &receiver.ty
            && s_name == "System.Collections.Immutable.ImmutableArray<byte>"
        {
            let arr = Expr {
                ty: Type::Array(Box::new(Byte)),
                kind: E::Field(Box::new(receiver), 0),
            };
            let value =
                self.convert_memory(loc, arr, Type::Struct(crate::stdlib::BYTE_MEMORY.into()))?;
            return match args.len() {
                0 => Ok(value),
                1 | 2 => self.memory_method(loc, value, "Slice", args),
                _ => bail!(
                    "{loc}: error CSXX2030: ImmutableArray<byte>.AsMemory expects zero, one or two arguments"
                ),
            };
        }
        if name == "AsSpan"
            && let Type::Struct(s_name) = &receiver.ty
            && crate::stdlib::is_immutable_array(s_name)
        {
            let Some(layout) = self.layouts.get(s_name.as_str()) else {
                unreachable!()
            };
            let Some((_, Type::Array(item), _)) = layout.fields.first() else {
                unreachable!()
            };
            let item = (**item).clone();
            ensure!(
                self.expansion.is_valid_span_element(&item),
                "{loc}: error CSXX2028: ImmutableArray<{item}>.AsSpan requires an unmanaged value type"
            );
            let ty = self.expansion.readonly_span(loc, &item)?;
            let arr = Expr {
                ty: Type::Array(Box::new(item)),
                kind: E::Field(Box::new(receiver), 0),
            };
            let view = spans::array_view(arr, ty);
            return match args.len() {
                0 => Ok(view),
                1 | 2 => self.slice_view(loc, view, "Slice", args),
                _ => {
                    bail!("{loc}: error CSXX2028: AsSpan expects zero, one or two arguments")
                }
            };
        }
        if !receiver.ty.span_view()
            && let Type::Struct(owner) = &receiver.ty
            && let Some(layout) = self.layouts.get(owner.as_str())
        {
            let is_witness = self.contracts.witness_interfaces.contains_key(owner);
            let table = if is_witness {
                owner.clone()
            } else {
                ast::struct_members(owner)
            };
            if (is_witness || self.objects.contains_key(&table))
                && (!matches!(name, "Equals" | "GetHashCode" | "ToString" | "Deconstruct")
                    || self.symbols.contains_key(&(table.as_str(), name))
                    || is_witness)
            {
                let call_result = self.resolve_generic_call_ordered(
                    loc,
                    (&table, name),
                    Receiver::Instance,
                    args,
                    explicit,
                );
                if !(is_witness
                    && matches!(name, "Equals" | "GetHashCode" | "ToString")
                    && call_result.is_err())
                {
                    let (index, method, mut args, prefix) = call_result?;
                    if layout.is_ref {
                        for (p_idx, arg_expr) in args.iter().enumerate() {
                            if !method.is_scoped_param(p_idx)
                                && spans::is_ref_like_type(&arg_expr.ty, self.layouts)
                            {
                                self.stack_budget.check_store(
                                    loc,
                                    &receiver,
                                    arg_expr,
                                    self.definitions,
                                    self.layouts,
                                )?;
                            }
                        }
                    }
                    if method.is_async {
                        let mut steps = Vec::new();
                        let receiver = if prefix.is_some() {
                            self.hoist_value(loc, receiver, &mut steps)
                        } else {
                            receiver
                        };
                        if let Some(arg_steps) = prefix {
                            steps.push(arg_steps);
                        }
                        args.insert(0, receiver);
                        let call = tasks::spawn(
                            &self.task_env(),
                            loc,
                            index,
                            true,
                            method.result().clone(),
                            args,
                            (&table, &method.name),
                        )?;
                        return Ok(Self::with_prefix(Self::chain_steps(steps), call));
                    }
                    return Ok(
                        self.instance_call_ordered(loc, receiver, index, method, args, prefix)
                    );
                }
            }
            if name != "Deconstruct" {
                ensure!(
                    explicit.is_none(),
                    "{loc}: error CSXX2008: '{owner}' has no generic method '{name}'"
                );
                overloads::validate_named_call_site(args)?;
                match (name, args) {
                    ("Equals", [other]) => {
                        if let Some(lbl) = other.label.as_deref() {
                            ensure!(
                                matches!(lbl, "other" | "obj"),
                                "{}: error CSXX2008: '{owner}.Equals' has no parameter named '{lbl}'",
                                other.loc
                            );
                        }
                        let other = self.value_as(other, receiver.ty.clone())?;
                        return Ok(Expr {
                            ty: Bool,
                            kind: E::Builtin(
                                crate::hir::Builtin::Equal,
                                vec![
                                    if layout.record.is_some() {
                                        self.record_receiver(receiver)
                                    } else {
                                        receiver
                                    },
                                    other,
                                ],
                            ),
                        });
                    }
                    ("GetHashCode", []) => {
                        return Ok(Expr {
                            ty: Int,
                            kind: E::Builtin(crate::hir::Builtin::Hash, vec![receiver]),
                        });
                    }
                    ("ToString", [])
                        if layout.record.is_some() || crate::tuples::is_tuple(owner) =>
                    {
                        return self.record_text(loc, layout, receiver);
                    }
                    ("ToString", []) => {
                        let label = if receiver.ty.validation_witness() {
                            String::new()
                        } else {
                            owner.clone()
                        };
                        return Ok(Expr {
                            ty: Type::String,
                            kind: E::Sequence(
                                Box::new(receiver),
                                Box::new(Expr {
                                    ty: Type::String,
                                    kind: E::String(label),
                                }),
                            ),
                        });
                    }
                    _ => bail!(
                        "{loc}: error CSXX2008: no matching method '{owner}.{name}' with {} arguments",
                        args.len()
                    ),
                }
            }
        }
        if name == "Deconstruct"
            && let Type::Struct(owner) = &receiver.ty
            && let Some(layout) = self.layouts.get(owner.as_str())
            && (crate::stdlib::is_pair(owner)
                || layout.record.is_some()
                || crate::tuples::is_tuple(owner))
        {
            let fields = if crate::tuples::is_tuple(owner) {
                &layout.fields[..]
            } else {
                layout.positional_fields()
            };
            ensure!(
                !fields.is_empty(),
                "{loc}: error CSXX2008: no matching method '{owner}.Deconstruct' with {} arguments",
                args.len()
            );
            ensure!(
                args.len() == fields.len(),
                "{loc}: error CSXX2008: '{owner}.Deconstruct' expects {} out arguments",
                fields.len()
            );
            overloads::validate_named_call_site(args)?;
            let is_pair = crate::stdlib::is_pair(owner);
            let callee = format!("{owner}.Deconstruct");
            let order = overloads::match_names(
                &callee,
                args,
                |p| {
                    if is_pair {
                        Some(if p == 0 { "key" } else { "value" })
                    } else {
                        Some(fields[p].2.as_str())
                    }
                },
                fields.len(),
            )
            .map_err(|msg| anyhow!("{msg}"))?;
            let mut evaluated = Vec::with_capacity(args.len());
            for (arg, &p) in args.iter().zip(&order) {
                let (_, ty, _) = &fields[p];
                ensure!(
                    matches!(arg.kind, A::OutVar(..) | A::ByRef(_, true)),
                    "{}: error CSXX2021: expected an out argument of type '{ty}'",
                    arg.loc
                );
                let value = self.argument(arg)?;
                let parameter = Type::ByRef(Box::new(ty.clone()), true);
                evaluated.push((&arg.loc, p, self.finish_argument(arg, value, &parameter)?));
            }
            let (ordered_outs, arg_prefix) =
                self.order_evaluated_arguments(fields.len(), evaluated);
            let mut steps = Vec::new();
            let recv_val = if layout.record.is_some() {
                self.record_receiver(receiver)
            } else {
                receiver
            };
            let recv_val = if arg_prefix.is_some() {
                self.hoist_value(loc, recv_val, &mut steps)
            } else {
                recv_val
            };
            if let Some(p) = arg_prefix {
                steps.push(p);
            }
            let mut values = Vec::with_capacity(1 + ordered_outs.len());
            values.push(recv_val);
            values.extend(ordered_outs);
            let call = Expr {
                ty: Void,
                kind: E::Builtin(crate::hir::Builtin::DeconstructValue, values),
            };
            return Ok(Self::with_prefix(Self::chain_steps(steps), call));
        }
        if name == "AsMemory" && matches!(&receiver.ty, Type::Array(t) if **t == Byte) {
            let value = self.convert_memory(
                loc,
                receiver,
                Type::Struct(crate::stdlib::WRITABLE_MEMORY.into()),
            )?;
            return match args.len() {
                0 => Ok(value),
                1 | 2 => self.memory_method(loc, value, "Slice", args),
                _ => bail!(
                    "{loc}: error CSXX2030: byte[].AsMemory expects zero, one or two arguments"
                ),
            };
        }
        if name == "AsSpan"
            && let Type::Array(item) = &receiver.ty
        {
            let ty = self.expansion.writable_span(loc, item)?;
            let view = spans::array_view(receiver, ty);
            return match args.len() {
                0 => Ok(view),
                1 | 2 => self.slice_view(loc, view, "Slice", args),
                _ => {
                    bail!("{loc}: error CSXX2028: AsSpan expects zero, one or two arguments")
                }
            };
        }
        if receiver.ty.span_view() {
            return self.slice_view(loc, receiver, name, args);
        }
        if matches!(receiver.ty, Type::Task(_)) && name == "Wait" && args.is_empty() {
            return tasks::wait(loc, receiver, true);
        }
        if matches!(
            receiver.ty,
            Type::Matrix(_, _) | Type::ArrayBase | Type::Array(_)
        ) && matches!(
            name,
            "GetLength" | "GetLongLength" | "GetLowerBound" | "GetUpperBound"
        ) && let [axis] = args
        {
            if let Some(lbl) = axis.label.as_deref() {
                ensure!(
                    lbl == "dimension",
                    "{}: error CSXX2008: 'Array.{name}' has no parameter named '{lbl}'",
                    axis.loc
                );
            }
            let length = Expr {
                ty: Int,
                kind: E::Builtin(
                    crate::hir::Builtin::Dimension,
                    vec![receiver, self.value_as(axis, Int)?],
                ),
            };
            return match name {
                "GetLongLength" => convert(loc, length, Long),
                "GetUpperBound" => Ok(Expr {
                    ty: Int,
                    kind: E::Binary("-".into(), Box::new(length), Box::new(constant(Int, 1))),
                }),
                // Lower bounds are zero, but null and axis checks still run.
                "GetLowerBound" => Ok(Expr {
                    ty: Int,
                    kind: E::Sequence(Box::new(length), Box::new(constant(Int, 0))),
                }),
                _ => Ok(length),
            };
        }
        let number = receiver.ty.numeric() || receiver.ty.reduced_float();
        if (number || matches!(receiver.ty, Bool | Char))
            && name == "ToString"
            && (args.is_empty() || (number && args.len() == 1))
        {
            let mut values = vec![receiver];
            if let [format] = args {
                if let Some(lbl) = format.label.as_deref() {
                    ensure!(
                        lbl == "format",
                        "{}: error CSXX2008: 'ToString' has no parameter named '{lbl}'",
                        format.loc
                    );
                }
                values.push(self.value_as(format, Type::String)?);
            }
            return Ok(Expr {
                ty: Type::String,
                kind: E::Builtin(crate::hir::Builtin::ScalarText, values),
            });
        }
        if (number || matches!(receiver.ty, Bool | Char | Type::Enum(_)))
            && name == "GetHashCode"
            && args.is_empty()
        {
            return Ok(Expr {
                ty: Int,
                kind: E::Builtin(crate::hir::Builtin::Hash, vec![receiver]),
            });
        }
        if (number || matches!(receiver.ty, Bool | Char | Type::Enum(_)))
            && name == "Equals"
            && let [other] = args
        {
            if let Some(lbl) = other.label.as_deref() {
                ensure!(
                    matches!(lbl, "obj" | "other" | "value"),
                    "{}: error CSXX2008: 'Equals' has no parameter named '{lbl}'",
                    other.loc
                );
            }
            let other = self.value_as(other, receiver.ty.clone())?;
            return Ok(Expr {
                ty: Bool,
                kind: E::Builtin(crate::hir::Builtin::Equal, vec![receiver, other]),
            });
        }
        if matches!(receiver.ty, Type::Enum(_)) {
            return self.enum_method(loc, receiver, name, args);
        }
        if receiver.ty == Type::String {
            return self.string_method(loc, receiver, name, args);
        }
        let Type::Class(mut class) = receiver.ty.clone() else {
            bail!(
                "{loc}: error CSXX2017: '{}' has no instance method '{name}'",
                receiver.ty
            )
        };
        if self.contracts.is_com_type(&class) {
            return self.invoke_com(loc, receiver, &class, name, args, explicit);
        }
        let mut receiver = receiver;
        if let Some(super_iface) = self.inherited_member(loc, &class, name)? {
            class = super_iface;
            receiver = self.convert(loc, receiver, Type::Class(class.clone()))?;
        }
        let (index, method, mut args, prefix) = self.resolve_generic_call_ordered(
            loc,
            (&class, name),
            if base {
                Receiver::Base
            } else {
                Receiver::Instance
            },
            args,
            explicit,
        )?;
        if method.is_async {
            let mut steps = Vec::new();
            let receiver = if prefix.is_some() && !matches!(receiver.kind, E::Load(0)) {
                self.hoist_value(loc, receiver, &mut steps)
            } else {
                receiver
            };
            if let Some(arg_steps) = prefix {
                steps.push(arg_steps);
            }
            args.insert(0, receiver);
            let call = tasks::spawn(
                &self.task_env(),
                loc,
                index,
                true,
                method.result().clone(),
                args,
                (&class, &method.name),
            )?;
            return Ok(Self::with_prefix(Self::chain_steps(steps), call));
        }
        Ok(self.instance_call_ordered(loc, receiver, index, method, args, prefix))
    }

    pub(super) fn new_object(
        &mut self,
        loc: &Loc,
        class: &str,
        args: &[ast::Expr],
        fields: &[(String, ast::Expr)],
    ) -> Result<Expr> {
        ensure!(
            self.objects.contains_key(class)
                && !self.contracts.is_interface(class)
                && !self.contracts.abstracts.contains(class),
            "{loc}: error CSXX2017: cannot instantiate '{class}'"
        );
        // The built-in File factories alone can pass the runtime's mode numbers.
        ensure!(
            class != crate::stdlib::FILE_STREAM || self.definition.class == "System.IO.File",
            "{loc}: error CSXX2017: use File.OpenRead, File.OpenWrite or File.Create to construct a FileStream"
        );
        ensure!(
            !crate::stdlib::is_channel(class)
                || self.definition.class == crate::stdlib::CHANNEL_FACTORY
                || self.definition.class.split('<').next() == Some(crate::stdlib::CHANNEL),
            "{loc}: error CSXX2017: use Channel.CreateBounded<T>(capacity) or Channel.CreateUnbounded<T>()"
        );
        let key = (class, "<ctor>");
        let (constructor, args, prefix) = if self.symbols.contains_key(&key) {
            let (id, _, args, prefix) =
                self.resolve_call_ordered(loc, key, Receiver::Instance, args)?;
            (Some(id), args, prefix)
        } else {
            ensure!(
                args.is_empty(),
                "{loc}: error CSXX2017: '{class}' has only a parameterless constructor"
            );
            (None, vec![], None)
        };
        let fields = self.initializers(class, fields)?;
        for (index, field) in self.objects[class].iter().enumerate() {
            if field.required && !fields.iter().any(|(i, _)| *i == index) {
                let owner = &self.contracts.field_owners[class][index];
                bail!(
                    "{loc}: error CSXX2017: required member '{owner}.{}' must be set in the object initializer",
                    field.name
                );
            }
        }
        let created = Expr {
            ty: Type::Class(class.into()),
            kind: E::NewObject {
                constructor,
                args,
                fields,
            },
        };
        Ok(Self::with_prefix(prefix, created))
    }

    pub(super) fn copy_with(
        &mut self,
        loc: &Loc,
        base: &ast::Expr,
        fields: &[(String, ast::Expr)],
    ) -> Result<Expr> {
        let receiver = self.expr(base)?;
        let ty = receiver.ty.clone();
        let kind = match &ty {
            Type::Class(class) if self.contracts.records.contains(class) => {
                E::RecordCopy(Box::new(receiver), self.initializers(class, fields)?)
            }
            // Never allow direct updates to library storage. In particular a
            // forged span length or offset would bypass array bounds checks.
            Type::Struct(name)
                if !ty.span_view() && !ty.byte_memory() && !crate::stdlib::is_pair(name) =>
            {
                E::Struct(Some(Box::new(receiver)), self.struct_fields(&ty, fields)?)
            }
            _ => bail!(
                "{loc}: error CSXX2017: 'with' requires a user-defined struct or a positional record class, found '{ty}'"
            ),
        };
        Ok(Expr { ty, kind })
    }

    fn initializers(
        &mut self,
        class: &str,
        fields: &[(String, ast::Expr)],
    ) -> Result<Vec<(usize, Expr)>> {
        let mut seen = HashSet::new();
        let mut values = vec![];
        for (name, value) in fields {
            let (index, field) = self.object_field(&value.loc, class, name, false)?;
            let field_ty = field.ty.clone();
            if field.setter != Setter::Init {
                self.writable(&value.loc, class, index, false, false)?;
            }
            ensure!(
                seen.insert(index),
                "{}: error CSXX2002: duplicate initialization of '{name}'",
                value.loc
            );
            values.push((index, self.value_as(value, field_ty)?));
        }
        Ok(values)
    }
}
