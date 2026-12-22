//! Resolve reference objects separately from inline struct values.
use super::*;
use ast::{Class, ClassField, Setter, Struct};

pub(super) type Members = HashMap<String, Vec<ClassField>>;

pub(super) fn register(
    class: &Class,
    members: &mut Members,
    layouts: &mut Vec<Struct>,
) -> Result<()> {
    let name = &class.name;
    if class.static_class {
        ensure!(
            class.fields.is_empty() && class.methods.iter().all(|m| !m.instance),
            "{}: error CSXX2017: static class '{name}' cannot contain instance members",
            class.loc
        );
        return Ok(());
    }
    let methods: HashSet<_> = class
        .methods
        .iter()
        .filter_map(|m| m.name.split('<').next())
        .collect();
    for field in &class.fields {
        ensure!(
            !methods.contains(field.name.as_str()),
            "{}: error CSXX2002: conflicting member '{}.{}'",
            field.loc,
            name,
            field.name
        );
    }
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
        fields: class
            .fields
            .iter()
            .map(|f| (f.loc.clone(), f.ty.clone(), f.name.clone()))
            .collect(),
    });
    members.insert(name.clone(), class.fields.clone());
    Ok(())
}

impl Checker<'_> {
    // Access applies to a generic declaration across all of its closed types.
    pub(super) fn same_declaration(&self, class: &str) -> bool {
        let current = self.definition.class.split('<').next().unwrap();
        let owner = class.split('<').next().unwrap();
        current == owner
            || current
                .split_once("#lambda")
                .is_some_and(|(context, _)| context == owner)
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
        if (self.has_field(name)
            || self
                .objects
                .get(&self.definition.class)
                .is_some_and(|fields| fields.iter().any(|f| f.name == name)))
            && !self.scopes.iter().any(|s| s.declared.contains(name))
        {
            let getter = ast::getter_name(name);
            let static_owner = self.contracts.chain(&self.definition.class).find(|owner| {
                self.symbols
                    .get(&(*owner, getter.as_str()))
                    .is_some_and(|group| group.iter().any(|(_, m)| !m.instance))
            });
            if let Some(owner) = static_owner {
                return self.method_call(loc, (owner, &getter), super::Receiver::Static, &[], None);
            }
            return self.member(loc, self.this(loc)?, name);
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
            Setter::Private => self.same_declaration(owner),
            Setter::Protected => self.accessible(ast::Access::Protected, owner, class, base),
            Setter::Init => (own_receiver || base) && self.definition.method.name == "<ctor>",
            Setter::Constructor => {
                own_receiver
                    && &self.definition.class == owner
                    && self.definition.method.name == "<ctor>"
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
        let addressable = match &root.kind {
            E::Load(index) => !self.readonly.contains_key(index),
            E::Deref(_) | E::Index(..) | E::Cell(..) => true,
            E::ObjectField(owner, index) => matches!(
                &owner.ty, Type::Class(class) if !self.objects[class][*index].property
                    && self.objects[class][*index].setter != Setter::Constructor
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
        ensure!(
            explicit.is_none()
                || matches!(receiver.ty, Type::Class(_))
                || matches!(&receiver.ty, Type::Struct(n) if self.objects.contains_key(&ast::struct_members(n))),
            "{loc}: error CSXX2008: '{}' has no generic method '{name}'",
            receiver.ty
        );
        if receiver.ty.byte_memory() {
            return self.memory_method(loc, receiver, name, args);
        }
        if !receiver.ty.span_view()
            && let Type::Struct(owner) = &receiver.ty
            && let Some(layout) = self.layouts.get(owner.as_str())
        {
            let table = ast::struct_members(owner);
            if self.objects.contains_key(&table)
                && (!matches!(name, "Equals" | "GetHashCode" | "ToString" | "Deconstruct")
                    || self.symbols.contains_key(&(table.as_str(), name)))
            {
                let (index, method, mut args) = self.resolve_generic_call(
                    loc,
                    (&table, name),
                    Receiver::Instance,
                    args,
                    explicit,
                )?;
                if method.is_async {
                    args.insert(0, receiver);
                    return tasks::spawn(
                        &self.task_env(),
                        loc,
                        index,
                        true,
                        method.result().clone(),
                        args,
                        (&table, &method.name),
                    );
                }
                return Ok(self.instance_call(receiver, index, method, args));
            }
            if name != "Deconstruct" {
                ensure!(
                    explicit.is_none(),
                    "{loc}: error CSXX2008: '{owner}' has no generic method '{name}'"
                );
                match (name, args) {
                    ("Equals", [other]) => {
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
                    ("ToString", []) if layout.record.is_some() => {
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
            && (crate::stdlib::is_pair(owner) || layout.record.is_some())
        {
            let fields = layout.positional_fields();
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
            let mut values = vec![if layout.record.is_some() {
                self.record_receiver(receiver)
            } else {
                receiver
            }];
            for (arg, (_, ty, _)) in args.iter().zip(fields) {
                ensure!(
                    matches!(arg.kind, A::OutVar(..) | A::ByRef(_, true)),
                    "{}: error CSXX2021: expected an out argument of type '{ty}'",
                    arg.loc
                );
                let value = self.argument(arg)?;
                let parameter = Type::ByRef(Box::new(ty.clone()), true);
                values.push(self.finish_argument(arg, value, &parameter)?);
            }
            return Ok(Expr {
                ty: Void,
                kind: E::Builtin(crate::hir::Builtin::DeconstructValue, values),
            });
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
        if matches!(receiver.ty, Type::Matrix(_) | Type::Array(_))
            && name == "GetLength"
            && let [axis] = args
        {
            return Ok(Expr {
                ty: Int,
                kind: E::Builtin(
                    crate::hir::Builtin::Dimension,
                    vec![receiver, self.value_as(axis, Int)?],
                ),
            });
        }
        if (receiver.ty.numeric() || matches!(receiver.ty, Bool | Char))
            && name == "ToString"
            && (args.is_empty() || (receiver.ty.numeric() && args.len() == 1))
        {
            let mut values = vec![receiver];
            if let [format] = args {
                values.push(self.value_as(format, Type::String)?);
            }
            return Ok(Expr {
                ty: Type::String,
                kind: E::Builtin(crate::hir::Builtin::ScalarText, values),
            });
        }
        if (receiver.ty.numeric() || matches!(receiver.ty, Bool | Char))
            && name == "GetHashCode"
            && args.is_empty()
        {
            return Ok(Expr {
                ty: Int,
                kind: E::Builtin(crate::hir::Builtin::Hash, vec![receiver]),
            });
        }
        if (receiver.ty.numeric() || matches!(receiver.ty, Bool | Char))
            && name == "Equals"
            && let [other] = args
        {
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
        let Type::Class(class) = receiver.ty.clone() else {
            bail!(
                "{loc}: error CSXX2017: '{}' has no instance method '{name}'",
                receiver.ty
            )
        };
        let (index, method, mut args) = self.resolve_generic_call(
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
            args.insert(0, receiver);
            return tasks::spawn(
                &self.task_env(),
                loc,
                index,
                true,
                method.result().clone(),
                args,
                (&class, &method.name),
            );
        }
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::InstanceCall(index, Box::new(receiver), args),
        })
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
        let (constructor, args) = if self.symbols.contains_key(&key) {
            let (id, _, args) = self.resolve_call(loc, key, Receiver::Instance, args)?;
            (Some(id), args)
        } else {
            ensure!(
                args.is_empty(),
                "{loc}: error CSXX2017: '{class}' has only a parameterless constructor"
            );
            (None, vec![])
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
        Ok(Expr {
            ty: Type::Class(class.into()),
            kind: E::NewObject {
                constructor,
                args,
                fields,
            },
        })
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
