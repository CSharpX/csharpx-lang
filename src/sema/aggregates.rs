//! Value layouts, reference arrays and storage locations.
use super::*;
use crate::stdlib;
use ast::Struct;

pub(super) type Layouts<'a> = HashMap<&'a str, &'a Struct>;

pub(super) fn validate_field_type(loc: &Loc, ty: &Type, layouts: &Layouts) -> Result<()> {
    validate(loc, ty, layouts)
}

fn validate(loc: &Loc, ty: &Type, layouts: &Layouts) -> Result<()> {
    ensure!(
        spans::is_ref_like_type(ty, layouts) || !spans::contains_ref_like_type(ty, layouts),
        "{loc}: error CSXX2028: '{ty}' cannot be stored in arrays, tasks or indirect storage"
    );
    match ty {
        Void | Null | Type::Annotated(_) | Type::Generic(..) => {
            bail!("{loc}: error CSXX2003: invalid value type '{ty}'")
        }
        Type::Struct(name) | Type::Class(name) if !layouts.contains_key(name.as_str()) => {
            bail!("{loc}: error CSXX2003: unknown type '{name}'")
        }
        Type::Task(result) if **result != Void => {
            // A WhenAny handle returns another handle on the same heap.
            // Only async methods and launches cross the worker ABI.
            if !matches!(**result, Type::Task(_)) {
                tasks::validate_result(layouts, loc, result)?;
            }
            validate(loc, result, layouts)?;
        }
        Type::ByRef(element, _) => validate(loc, element, layouts)?,
        Type::Pointer(element) => {
            if **element != Void {
                validate(loc, element, layouts)?;
                ensure!(
                    crate::native_abi::is_unmanaged_value(element, layouts, &mut HashSet::new()),
                    "{loc}: error CSXX2015: pointer target '{element}' must be an unmanaged value type"
                );
            }
        }
        Type::Array(element) | Type::Matrix(element, _) => {
            ensure!(
                !matches!(**element, Type::Pointer(_)),
                "{loc}: error CSXX2015: pointers cannot escape into arrays"
            );
            validate(loc, element, layouts)?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn validate_layouts(structs: &[Struct]) -> Result<Layouts<'_>> {
    let layouts: Layouts = structs.iter().map(|s| (s.name.as_str(), s)).collect();
    // Directly embedded struct fields need finite sizes. Array references
    // break the cycle because the array contents live outside the struct.
    // Bound inline expansion before constructing LLVM layouts and GC maps.
    // A short chain of types containing two copies of the previous type can
    // otherwise grow exponentially even though no source type is recursive.
    let mut done: HashMap<&str, (usize, usize)> = HashMap::new();
    for s in structs {
        if let Some(count) = s.inline_array {
            ensure!(
                count > 0 && s.fields.len() == 1 && !s.is_ref && s.layout.is_none(),
                "{}: error CSXX2038: [InlineArray] struct '{}' must declare positive length and exactly one instance field",
                s.loc,
                s.name
            );
        }
        let mut names = HashSet::new();
        let base = s
            .name
            .split('<')
            .next()
            .unwrap()
            .rsplit('.')
            .next()
            .unwrap();
        for (loc, ty, name) in &s.fields {
            ensure!(
                name != base && names.insert(name),
                "{loc}: error CSXX2002: conflicting field '{name}'"
            );
            ensure!(
                s.is_ref || !spans::is_ref_like_type(ty, &layouts),
                "{loc}: error CSXX2028: a field cannot store or capture '{ty}'"
            );
            validate(loc, ty, &layouts)?;
        }
    }
    loop {
        let previous = done.len();
        'layout: for s in structs {
            if done.contains_key(s.name.as_str()) {
                continue;
            }
            let mut depth = 1;
            let mut width = 0;
            for (loc, ty, _) in &s.fields {
                if let Type::Struct(n) = ty {
                    let Some(&(child_depth, child_width)) = done.get(n.as_str()) else {
                        continue 'layout;
                    };
                    width += child_width;
                    depth = depth.max(child_depth + 1);
                } else {
                    width += 1;
                }
                ensure!(
                    depth <= 64 && width <= 4096,
                    "{loc}: error CSXX2010: '{}' exceeds the inline value layout limit",
                    s.name
                );
            }
            done.insert(&s.name, (depth, width.max(1)));
        }
        if previous == done.len() {
            break;
        }
    }
    if let Some(s) = structs.iter().find(|s| !done.contains_key(s.name.as_str())) {
        bail!(
            "{}: error CSXX2010: recursive value layout for '{}'",
            s.loc,
            s.name
        );
    }
    fn field_byte_extent(ty: &Type, layouts: &Layouts) -> (usize, bool) {
        let unmanaged = crate::native_abi::is_unmanaged_value(ty, layouts, &mut HashSet::new());
        let size = match ty {
            Bool | Byte | SByte => 1,
            Short | UShort | Char | Type::Half | Type::BFloat16 => 2,
            Int | UInt | Float => 4,
            Long | ULong | Double => 8,
            Decimal => 16,
            Type::Enum(def) => def.repr.bytes() as usize,
            Type::Pointer(_)
            | Type::ByRef(..)
            | Type::Class(_)
            | Type::String
            | Type::Array(_)
            | Type::Matrix(_, _)
            | Type::ArrayBase
            | Type::Task(_) => 8,
            Type::Struct(name) if stdlib::is_vector128(name) => 16,
            Type::Struct(name) if stdlib::is_vector256(name) => 32,
            Type::Struct(name) => {
                let Some(s) = layouts.get(name.as_str()) else {
                    return (8, unmanaged);
                };
                if let Some(count) = s.inline_array {
                    let (sub_sz, _) = field_byte_extent(&s.fields[0].1, layouts);
                    return (sub_sz.saturating_mul(count as usize).max(1), unmanaged);
                }
                if s.layout
                    .is_some_and(|l| l.kind == ast::StructLayoutKind::Explicit)
                {
                    let mut max_end = s.layout.and_then(|l| l.size).unwrap_or(0) as usize;
                    for (idx, (_, ft, _)) in s.fields.iter().enumerate() {
                        let off = s.field_offsets.get(idx).and_then(|o| *o).unwrap_or(0) as usize;
                        let (sz, _) = field_byte_extent(ft, layouts);
                        max_end = max_end.max(off.saturating_add(sz));
                    }
                    return (max_end.max(1), unmanaged);
                }
                let sum = s
                    .fields
                    .iter()
                    .map(|(_, ft, _)| field_byte_extent(ft, layouts).0)
                    .fold(0usize, usize::saturating_add);
                sum.max(s.layout.and_then(|l| l.size).unwrap_or(0) as usize)
                    .max(1)
            }
            _ => 8,
        };
        (size, unmanaged)
    }
    for s in structs {
        let (total_sz, _) = field_byte_extent(&Type::Struct(s.name.clone()), &layouts);
        ensure!(
            total_sz <= 64 * 1024 * 1024,
            "{}: error CSXX2010: '{}' exceeds the 64 MiB value layout limit",
            s.loc,
            s.name
        );
        if s.layout
            .is_some_and(|l| l.kind == ast::StructLayoutKind::Explicit)
        {
            ensure!(
                s.field_offsets.len() == s.fields.len()
                    && s.field_offsets.iter().all(Option::is_some),
                "{}: error CSXX1003: every instance field in Explicit layout struct '{}' must carry [FieldOffset]",
                s.loc,
                s.name
            );
            let extents: Vec<(usize, usize, bool)> = s
                .fields
                .iter()
                .enumerate()
                .map(|(idx, (_, ft, _))| {
                    let off = s.field_offsets[idx].unwrap() as usize;
                    let (sz, unm) = field_byte_extent(ft, &layouts);
                    (off, off.saturating_add(sz.max(1)), unm)
                })
                .collect();
            for i in 0..extents.len() {
                for j in (i + 1)..extents.len() {
                    let (lo_a, hi_a, unm_a) = extents[i];
                    let (lo_b, hi_b, unm_b) = extents[j];
                    if lo_a < hi_b && lo_b < hi_a && (!unm_a || !unm_b) {
                        bail!(
                            "{}: error CSXX2037: overlapping fields '{}' and '{}' in Explicit layout struct '{}' cannot contain managed references",
                            s.fields[j].0,
                            s.fields[i].2,
                            s.fields[j].2,
                            s.name
                        );
                    }
                }
            }
        }
    }
    Ok(layouts)
}

impl Checker<'_> {
    // Field projections and embedded arrays preserve their owner's storage.
    // Movable objects, managed array cells, properties, temporaries and
    // byrefs require a different lifetime contract (e.g. a fixed statement).
    pub(super) fn check_unmanaged_address(
        &self,
        loc: &Loc,
        value: &Expr,
        fixed_buffer_decay: bool,
    ) -> Result<()> {
        let mut base = value;
        loop {
            match &base.kind {
                E::Field(owner, index) => {
                    let Type::Struct(key) = &owner.ty else { break };
                    let Some(layout) = self.layouts.get(key.as_str()) else {
                        break;
                    };
                    let field = &layout.fields[*index].2;
                    ensure!(
                        !layout.readonly
                            && !layout.auto_properties.contains(field)
                            && !(layout.record.is_some() && layout.stored_field(*index).is_none())
                            && !matches!(
                                layout.stored_field(*index),
                                Some((_, ast::Setter::Constructor | ast::Setter::Init))
                            ),
                        "{loc}: error CSXX2015: '{key}.{field}' must be a mutable field, not a property"
                    );
                    base = owner;
                }
                E::Index(owner, _) if self.inline_array_info(&owner.ty).is_some() => {
                    base = owner;
                }
                E::Load(slot) if !self.readonly.contains_key(slot) => {
                    if crate::native_abi::is_unmanaged_value(
                        &base.ty,
                        self.layouts,
                        &mut HashSet::new(),
                    ) {
                        return Ok(());
                    }
                    break;
                }
                // Kernel mode uses static fixed buffers as allocator arenas.
                // Preserve their existing decay, without making &Class.Field
                // generally valid or allowing readonly/thread-local escapes.
                E::Static(id) if fixed_buffer_decay => {
                    let entry = &self.static_entries[*id];
                    if !entry.readonly
                        && !entry.thread_local
                        && crate::native_abi::is_unmanaged_value(
                            &base.ty,
                            self.layouts,
                            &mut HashSet::new(),
                        )
                    {
                        return Ok(());
                    }
                    break;
                }
                E::Deref(pointer) if matches!(pointer.ty, Type::Pointer(_)) => return Ok(()),
                _ => break,
            }
        }
        bail!(
            "{loc}: error CSXX2015: field address requires a mutable unmanaged local or raw pointer"
        );
    }

    pub(super) fn inline_array_info(&self, ty: &Type) -> Option<(Type, u32, bool)> {
        let Type::Struct(name) = ty else {
            return None;
        };
        let s = self.layouts.get(name.as_str())?;
        let count = s.inline_array?;
        let elem = s.fields.first()?.1.clone();
        Some((elem, count, s.fixed_buffer.is_some()))
    }

    pub(super) fn nullable_inner(&self, ty: &Type) -> Option<Type> {
        self.expansion.nullable_inner(ty)
    }

    pub(super) fn record_struct(&self, ty: &Type) -> Option<ast::RecordStruct> {
        if let Type::Struct(name) = ty {
            self.layouts.get(name.as_str())?.record
        } else {
            None
        }
    }

    pub(super) fn validate_type(&self, loc: &Loc, ty: &Type) -> Result<()> {
        validate(loc, ty, self.layouts)
    }

    pub(super) fn field(&self, loc: &Loc, ty: &Type, name: &str) -> Result<(usize, Type)> {
        if let Type::Struct(key) = ty
            && let Some(s) = self.layouts.get(key.as_str())
            && let Some((i, (_, field, _))) =
                s.fields.iter().enumerate().find(|(_, (_, _, f))| f == name)
        {
            if let Some((access, _)) = s.stored_field(i) {
                ensure!(
                    access.visible() || self.same_declaration(&ast::struct_members(key)),
                    "{loc}: error CSXX2017: '{key}.{name}' is private"
                );
            }
            return Ok((i, field.clone()));
        }
        bail!("{loc}: error CSXX2010: '{ty}' has no field '{name}'")
    }

    pub(super) fn member(&mut self, loc: &Loc, base: Expr, name: &str) -> Result<Expr> {
        self.member_access(loc, base, name, false)
    }

    pub(super) fn member_access(
        &mut self,
        loc: &Loc,
        base: Expr,
        name: &str,
        is_base: bool,
    ) -> Result<Expr> {
        if let Some(simd_prop) = self.simd_instance_property(loc, base.clone(), name)? {
            return Ok(simd_prop);
        }
        if base.ty.byte_memory()
            && !matches!(
                self.definition.class.as_str(),
                stdlib::MEMORY_OPS | stdlib::STREAM
            )
        {
            return self.memory_property(loc, base, name);
        }
        if name == "Memory" && matches!(&base.ty, Type::Class(n) if n == stdlib::BYTE_MEMORY_OWNER)
        {
            return self.owner_memory(loc, base);
        }
        if base.ty.span_view() && self.definition.class != stdlib::BYTE_VIEW_OPS {
            return self.view_property(loc, base, name);
        }
        if let Type::Class(class) = &base.ty
            && let Some((mut property, ty)) = stdlib::queue_property(class, name)
        {
            if name == "CanPeek"
                && let [item] = self.expansion.closed_args(class)
                && (item.native_arena() || item.native_buffer())
            {
                property = crate::hir::QueueProperty::Unsupported;
            }
            return Ok(Expr {
                ty,
                kind: E::Builtin(crate::hir::Builtin::QueueQuery(property), vec![base]),
            });
        }
        if name == "StackTrace"
            && let Type::Class(class) = &base.ty
            && self.contracts.chain(class).any(|c| c == stdlib::EXCEPTION)
        {
            return Ok(Expr {
                ty: Type::String,
                kind: E::Builtin(crate::hir::Builtin::ExceptionStackTrace, vec![base]),
            });
        }
        if name == "IsCancellationRequested"
            && let Type::Class(class) = &base.ty
        {
            if class == stdlib::TOKEN_SOURCE {
                let token = self.member(loc, base, "Token")?;
                return self.member(loc, token, name);
            }
            if class == stdlib::TOKEN {
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Builtin(crate::hir::Builtin::Cancelled, vec![base]),
                });
            }
        }
        if let Type::Task(result) = &base.ty {
            return match name {
                "IsCompleted" => Ok(Expr {
                    ty: Bool,
                    kind: E::Builtin(crate::hir::Builtin::Ready, vec![base]),
                }),
                "Result" if **result != Void => tasks::wait(loc, base, false),
                _ => bail!(
                    "{loc}: error CSXX2024: '{}' has no property '{name}'",
                    base.ty
                ),
            };
        }
        let prop_owner = match &base.ty {
            Type::Class(class) => Some(class.clone()),
            Type::Struct(owner) => {
                if self.contracts.witness_interfaces.contains_key(owner) {
                    Some(owner.clone())
                } else {
                    let table = ast::struct_members(owner);
                    self.objects.contains_key(&table).then_some(table)
                }
            }
            _ => None,
        };
        if let Some(prop_owner) = prop_owner {
            let getter_id = ast::getter_name(name);
            if let Some(parent) = self.inherited_member(loc, &prop_owner, &getter_id)? {
                let receiver = self.convert(loc, base, Type::Class(parent))?;
                return self.member_access(loc, receiver, name, is_base);
            }
            if name == "Current"
                && self.contracts.chain(&prop_owner).find_map(|decl| {
                    if self.symbols.contains_key(&(decl, getter_id.as_str())) {
                        return Some(false);
                    }
                    self.symbols
                        .contains_key(&(decl, "Current"))
                        .then_some(true)
                }) == Some(true)
            {
                return self.invoke(loc, base, "Current", &[], false, None);
            }
            let found = self
                .contracts
                .chain(&prop_owner)
                .find_map(|cand| {
                    let group = self.symbols.get(&(cand, getter_id.as_str()))?;
                    let &(index, getter) = group.iter().find(|(_, m)| m.instance)?;
                    Some((cand, index, getter))
                })
                .or_else(|| {
                    let ifaces = self.contracts.witness_interfaces.get(&prop_owner)?;
                    ifaces.iter().find_map(|iface| {
                        self.contracts.chain(iface).find_map(|cand| {
                            let group = self.symbols.get(&(cand, getter_id.as_str()))?;
                            let &(index, getter) = group.iter().find(|(_, m)| m.instance)?;
                            Some((cand, index, getter))
                        })
                    })
                });
            if let Some((decl_owner, index, getter)) = found {
                ensure!(
                    self.accessible(getter.access, decl_owner, &prop_owner, is_base),
                    "{loc}: error CSXX2017: '{}.{name}' is private",
                    base.ty
                );
                let index = self.accessor_dispatch(loc, index, getter, is_base)?;
                return Ok(self.instance_call(base, index, getter, vec![]));
            }
        }
        if let Type::Class(class) = &base.ty {
            if !self
                .objects
                .get(class)
                .is_some_and(|fs| fs.iter().any(|f| f.name == name))
                && self.contracts.chain(class).any(|cand| {
                    self.statics
                        .get(cand)
                        .is_some_and(|es| es.iter().any(|e| e.name == name))
                        || self
                            .symbols
                            .get(&(cand, ast::getter_name(name).as_str()))
                            .is_some_and(|g| g.iter().any(|(_, m)| !m.instance))
                })
            {
                bail!(
                    "{loc}: error CSXX2017: static member '{class}.{name}' cannot be accessed with an instance reference; qualify it with a type name"
                );
            }
            let (index, field) = self.object_field(loc, class, name, is_base)?;
            return Ok(Expr {
                ty: field.ty.clone(),
                kind: E::ObjectField(Box::new(base), index),
            });
        }
        if name == "Rank"
            && matches!(
                base.ty,
                Type::Matrix(_, _) | Type::ArrayBase | Type::Array(_)
            )
        {
            return Ok(Expr {
                ty: Int,
                kind: E::Builtin(crate::hir::Builtin::Rank, vec![base]),
            });
        }
        if (name == "Length" && base.ty == Type::String)
            || (matches!(name, "Length" | "LongLength")
                && matches!(
                    base.ty,
                    Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase
                ))
        {
            let length = Expr {
                ty: Int,
                kind: E::Length(Box::new(base)),
            };
            return if name == "LongLength" {
                convert(loc, length, Long)
            } else {
                Ok(length)
            };
        }
        if let Type::Struct(s) = &base.ty
            && !self
                .layouts
                .get(s.as_str())
                .is_some_and(|l| l.fields.iter().any(|(_, _, f)| f == name))
        {
            let table = ast::struct_members(s);
            if self
                .statics
                .get(&table)
                .is_some_and(|es| es.iter().any(|e| e.name == name))
                || self
                    .symbols
                    .get(&(table.as_str(), ast::getter_name(name).as_str()))
                    .is_some_and(|g| g.iter().any(|(_, m)| !m.instance))
            {
                bail!(
                    "{loc}: error CSXX2017: static member '{s}.{name}' cannot be accessed with an instance reference; qualify it with a type name"
                );
            }
        }
        let (i, ty) = self.field(loc, &base.ty, name)?;
        Ok(Expr {
            ty,
            kind: E::Field(Box::new(base), i),
        })
    }

    pub(super) fn construct(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
        fields: &[(String, ast::Expr)],
    ) -> Result<Expr> {
        let ty = Type::Struct(name.into());
        self.validate_type(loc, &ty)?;
        if ty.byte_memory() && self.definition.class != stdlib::MEMORY_OPS {
            ensure!(
                fields.is_empty(),
                "{loc}: error CSXX2030: '{ty}' has no writable fields"
            );
            return self.construct_memory(loc, ty, args);
        }
        if ty.span_view() && self.definition.class != stdlib::BYTE_VIEW_OPS {
            ensure!(
                fields.is_empty(),
                "{loc}: error CSXX2028: '{ty}' has no writable fields"
            );
            return self.construct_view(loc, ty, args);
        }
        let layout = self.layouts[name];
        let table = ast::struct_members(name);
        let key = (table.as_str(), "<ctor>");
        // Without an explicit parameterless constructor, new S()
        // produces zero storage without running any field initializer.
        if let Some(group) = self.symbols.get(&key)
            && (!args.is_empty() || group.iter().any(|(_, m)| m.params.is_empty()))
        {
            let (id, method, arguments, prefix) =
                self.resolve_call_ordered(loc, key, Receiver::Instance, args)?;
            let slot = self.locals.len();
            self.locals.push(ty.clone());
            if layout.is_ref {
                for (p_idx, arg_expr) in arguments.iter().enumerate() {
                    if !method.is_scoped_param(p_idx)
                        && let Some((orig_loc, kind)) =
                            self.stack_budget
                                .expr_origin(arg_expr, self.definitions, self.layouts)
                    {
                        let at = if orig_loc.line == 0 {
                            loc.clone()
                        } else {
                            orig_loc
                        };
                        self.stack_budget.set_origin(slot, (at, kind));
                        break;
                    }
                }
            }
            let init = Expr {
                ty: ty.clone(),
                kind: E::Struct(None, vec![]),
            };
            let call = Self::with_prefix(
                prefix,
                self.instance_call(local(slot, ty.clone()), id, method, arguments),
            );
            let result = Expr {
                ty: ty.clone(),
                kind: E::Struct(
                    Some(Box::new(local(slot, ty.clone()))),
                    self.struct_fields(&ty, fields)?,
                ),
            };
            return Ok(choices::sequence(
                slot,
                init,
                Expr {
                    ty,
                    kind: E::Sequence(Box::new(call), Box::new(result)),
                },
            ));
        }
        let tuple = crate::tuples::is_tuple(name);
        if layout.record.is_some() || stdlib::is_pair(name) || tuple {
            ensure!(
                tuple || layout.record.is_some() || fields.is_empty(),
                "{loc}: error CSXX2017: KeyValuePair members are read-only"
            );
            let pos_fields = if tuple {
                &layout.fields[..]
            } else {
                layout.positional_fields()
            };
            ensure!(
                args.is_empty() || args.len() == pos_fields.len(),
                "{loc}: error CSXX2008: '{name}' expects zero or {} positional arguments",
                pos_fields.len()
            );
            overloads::validate_named_call_site(args)?;
            let is_pair = stdlib::is_pair(name);
            let mut values = if args.is_empty() {
                Vec::new()
            } else {
                let order = overloads::match_names(
                    name,
                    args,
                    |p| {
                        if is_pair {
                            Some(if p == 0 { "key" } else { "value" })
                        } else {
                            Some(pos_fields[p].2.as_str())
                        }
                    },
                    pos_fields.len(),
                )
                .map_err(|msg| anyhow!("{msg}"))?;
                args.iter()
                    .zip(&order)
                    .map(|(arg, &p)| Ok((p, self.value_as(arg, pos_fields[p].1.clone())?)))
                    .collect::<Result<Vec<_>>>()?
            };
            // Positional arguments run before initializer expressions, even
            // if an initializer then replaces the corresponding property.
            values.extend(self.struct_fields(&ty, fields)?);
            return Ok(Expr {
                ty,
                kind: E::Struct(None, values),
            });
        }
        ensure!(
            args.is_empty(),
            "{loc}: error CSXX2017: structure constructors do not take arguments"
        );
        let values = self.struct_fields(&ty, fields)?;
        Ok(Expr {
            ty,
            kind: E::Struct(None, values),
        })
    }

    pub(super) fn struct_fields(
        &mut self,
        ty: &Type,
        fields: &[(String, ast::Expr)],
    ) -> Result<Vec<(usize, Expr)>> {
        let mut values = vec![];
        let mut seen = HashSet::new();
        for (field, e) in fields {
            let (i, t) = self.field(&e.loc, ty, field)?;
            if let Type::Struct(name) = ty {
                let stored = self.layouts[name.as_str()].stored_field(i);
                ensure!(
                    !matches!(stored, Some((_, ast::Setter::Constructor))),
                    "{}: error CSXX2017: '{name}.{field}' is a readonly field",
                    e.loc
                );
                if let Some((_, ast::Setter::Private)) = stored {
                    ensure!(
                        self.same_declaration(&ast::struct_members(name)),
                        "{}: error CSXX2017: '{name}.{field}' setter is private",
                        e.loc
                    );
                }
            }
            ensure!(
                seen.insert(i),
                "{}: error CSXX2002: duplicate initialization of '{field}'",
                e.loc
            );
            values.push((i, self.value_as(e, t)?));
        }
        Ok(values)
    }

    // C# prints arrays using the element type's metadata name, even when
    // that type is itself a closed generic. Keep compiler markers private.
    // Generated printers are also checked for unused generic records. A
    // validation-only witness cannot be formatted and never reaches LLVM.
    pub(super) fn record_value(&mut self, loc: &Loc, field: Expr) -> Result<Expr> {
        let text = |s: String| Expr {
            ty: Type::String,
            kind: E::String(s),
        };
        if field.ty.validation_witness() {
            return Ok(text(String::new()));
        }
        if self.record_struct(&field.ty).is_some()
            || matches!(&field.ty, Type::Struct(n) if self.objects.contains_key(&ast::struct_members(n)))
        {
            return self.invoke(loc, field, "ToString", &[], false, None);
        }
        // A tuple inside Nullable<T> is formatted even when user code never
        // calls ToString. A plain reference must not reach string + object.
        if let Type::Class(owner) = &field.ty
            && !self.contracts.records.contains(owner)
        {
            let slot = self.locals.len();
            self.locals.push(field.ty.clone());
            let get = || local(slot, field.ty.clone());
            let mut value = match self.format_to_string(loc, get())? {
                Ok(custom) => custom,
                Err(_) => text(self.expansion.runtime_type_name(&field.ty)),
            };
            // The tag check guards the type refinement. Interfaces and
            // references to a base class print the concrete type.
            for (_, name) in &self.contracts.concrete {
                if name == owner || name.starts_with('<') {
                    continue;
                }
                let actual = Type::Class(name.clone());
                if !self.contracts.accepts(&field.ty, &actual) {
                    continue;
                }
                let test = Expr {
                    ty: Bool,
                    kind: E::IsInstance(Box::new(get()), name.clone()),
                };
                let cast = Expr {
                    ty: actual.clone(),
                    kind: E::AsInterface(Box::new(get())),
                };
                let desc = match self.format_to_string(loc, cast)? {
                    Ok(custom) => custom,
                    Err(_) => text(self.expansion.runtime_type_name(&actual)),
                };
                value = self.choice(loc, test, desc, value)?;
            }
            let result = self.choice(loc, null_test(get(), false), value, text(String::new()))?;
            return Ok(choices::sequence(slot, field, result));
        }
        // Record references and arrays render null as an empty member.
        // Capture getters once, including when only an array name is printed.
        let slot = self.locals.len();
        let array = match &field.ty {
            Type::Class(owner) if self.contracts.records.contains(owner) => None,
            Type::Array(_) => Some(text(self.expansion.runtime_type_name(&field.ty))),
            _ => return Ok(field),
        };
        self.locals.push(field.ty.clone());
        let get = || local(slot, field.ty.clone());
        let test = null_test(get(), false);
        let value = match array {
            Some(description) => description,
            None => self.invoke(loc, get(), "ToString", &[], false, None)?,
        };
        let result = self.choice(loc, test, value, text(String::new()))?;
        Ok(choices::sequence(slot, field, result))
    }

    pub(super) fn record_text(
        &mut self,
        loc: &Loc,
        layout: &Struct,
        receiver: Expr,
    ) -> Result<Expr> {
        // A method call, index or other receiver must run just once. A typed
        // local keeps the complete snapshot rooted while formatting allocates.
        let slot = self.locals.len();
        self.locals.push(receiver.ty.clone());
        let text = |s: String| Expr {
            ty: Type::String,
            kind: E::String(s),
        };
        let base = layout.name.split('<').next().unwrap();
        let name = base.rsplit('.').next().unwrap();
        let tuple = crate::tuples::is_tuple(base);
        let mut parts = vec![text(if tuple {
            "(".into()
        } else {
            format!("{name} {{ ")
        })];
        for (index, (_, ty, name)) in layout.fields.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            let field = Expr {
                ty: ty.clone(),
                kind: E::Field(Box::new(local(slot, receiver.ty.clone())), index),
            };
            let value = if tuple {
                match self.format_to_string(loc, field)? {
                    Ok(text) => text,
                    Err(field) => self.record_value(loc, field)?,
                }
            } else {
                self.record_value(loc, field)?
            };
            parts.push(binary(
                loc,
                "+",
                text(if tuple {
                    separator.to_owned()
                } else {
                    format!("{separator}{name} = ")
                }),
                value,
            )?);
        }
        parts.push(text(
            if tuple {
                ")"
            } else if layout.fields.is_empty() {
                "}"
            } else {
                " }"
            }
            .into(),
        ));
        // Avoid a deep expression tree for wide records.
        while parts.len() > 1 {
            let mut next = Vec::with_capacity(parts.len().div_ceil(2));
            let mut input = parts.into_iter();
            while let Some(left) = input.next() {
                next.push(if let Some(right) = input.next() {
                    binary(loc, "+", left, right)?
                } else {
                    left
                });
            }
            parts = next;
        }
        Ok(choices::sequence(slot, receiver, parts.pop().unwrap()))
    }

    // C# array dimensions and indices accept four integral targets, in
    // order. Do not widen the rules for spans, strings or indexer methods.
    // Keep the runtime's i32 ABI: a negative sentinel lets the array access
    // check bounds only after the receiver and *all* indices were evaluated.
    pub(super) fn array_operand(&mut self, node: &ast::Expr, length: bool) -> Result<Expr> {
        use crate::hir::Builtin::{CheckedNumericCast, NumericCast};
        let loc = &node.loc;
        let mut value = match &node.kind {
            A::Default(None) | A::TargetNew(..) => self.value_as(node, Int)?,
            A::Choice(_, a, b)
                if matches!(a.kind, A::Throw(_)) && matches!(b.kind, A::Throw(_)) =>
            {
                self.value_as(node, Int)?
            }
            _ => self.expr(node)?,
        };
        if !matches!(value.ty, Int | UInt | Long | ULong) {
            let ty = [Int, UInt, Long, ULong]
                .into_iter()
                .find(|t| {
                    self.standard_value(&value, t)
                        || self.has_user_conversion(&value.ty, t, Some(&value))
                })
                .unwrap_or(Int);
            value = self.convert(loc, value, ty)?;
        }
        if let E::Const(bits) = value.kind {
            let n = numbers::decode(&value.ty, bits);
            ensure!(
                !length || n >= 0,
                "{loc}: error CSXX2010: negative array length"
            );
            if let Ok(i) = i32::try_from(n) {
                return Ok(constant(Int, i.into()));
            }
            if n <= i64::MAX.into() {
                return Ok(constant(Int, -1));
            }
        }
        let narrow = |v| Expr {
            ty: Int,
            kind: E::Builtin(NumericCast, vec![v]),
        };
        match value.ty {
            Int => return Ok(value),
            // A high bit already becomes a negative bound, never a valid index.
            UInt => return Ok(narrow(value)),
            // An unsigned index must first fit the native signed address
            // width, including inside unchecked source expressions.
            ULong => {
                value = Expr {
                    ty: Long,
                    kind: E::Builtin(CheckedNumericCast, vec![value]),
                }
            }
            Long => {}
            _ => unreachable!(),
        }
        let slot = self.locals.len();
        self.locals.push(Long);
        let unsigned = Expr {
            ty: ULong,
            kind: E::Builtin(NumericCast, vec![local(slot, Long)]),
        };
        let fits = binary(loc, "<=", unsigned, constant(ULong, i32::MAX.into()))?;
        let offset = self.choice(loc, fits, narrow(local(slot, Long)), constant(Int, -1))?;
        Ok(choices::sequence(slot, value, offset))
    }

    pub(super) fn array(
        &mut self,
        loc: &Loc,
        element: Option<&Type>,
        length: Option<&ast::Expr>,
        values: &[ast::Expr],
    ) -> Result<Expr> {
        let length = match length {
            Some(n) => self.array_operand(n, true)?,
            None => constant(Int, values.len() as i64),
        };
        let values = values
            .iter()
            .map(|v| match (element, &v.kind) {
                (Some(t), _) if matches!(v.qualifier, Some(ast::Qualifier::Collection)) => {
                    self.value_as(v, t.clone())
                }
                (Some(t), A::Default(None) | A::TargetNew(..)) => self.value_as(v, t.clone()),
                _ => self.expr(v),
            })
            .collect::<Result<Vec<_>>>()?;
        let element = match element {
            Some(t) => t.clone(),
            None => self.infer_element(loc, &values)?,
        };
        ensure!(
            !matches!(element, Type::Pointer(_)),
            "{loc}: error CSXX2015: pointers cannot escape into arrays"
        );
        ensure!(
            !spans::is_ref_like_type(&element, self.layouts),
            "{loc}: error CSXX2028: arrays cannot contain '{element}'"
        );
        self.validate_type(loc, &element)?;
        let values = values
            .into_iter()
            .map(|v| self.convert(loc, v, element.clone()))
            .collect::<Result<_>>()?;
        Ok(Expr {
            ty: Type::Array(Box::new(element)),
            kind: E::Array(Box::new(length), values),
        })
    }

    pub(super) fn class_candidate<'a>(
        &self,
        values: impl Iterator<Item = &'a Expr>,
    ) -> Option<&'a Type> {
        // A common base or interface must itself occur among the elements.
        // Keep the widest candidate, even if siblings precede their parent.
        // The conversion pass checks all elements against the chosen type.
        let mut candidate = None;
        for value in values {
            if (matches!(value.ty, Type::Class(_))
                || matches!(&value.ty, Type::Task(t) if **t == Void))
                && candidate.is_none_or(|ty| self.contracts.accepts(&value.ty, ty))
            {
                candidate = Some(&value.ty);
            }
        }
        candidate
    }

    fn infer_element(&self, loc: &Loc, values: &[Expr]) -> Result<Type> {
        if let Some(ty) = self.class_candidate(values.iter()) {
            return Ok(ty.clone());
        }
        let (first, rest) = values
            .split_first()
            .ok_or_else(|| anyhow!("{loc}: error CSXX2003: cannot infer an empty array type"))?;
        rest.iter().try_fold(first.ty.clone(), |t, v| {
            // Only select a memory type present in the source. In
            // particular, a read-only element prevents a writable result.
            if t.memory_of(&v.ty) {
                return Ok(t);
            }
            if v.ty.memory_of(&t) {
                return Ok(v.ty.clone());
            }
            common_type(&t, &v.ty).ok_or_else(|| {
                anyhow!(
                    "{loc}: error CSXX2003: incompatible array elements '{t}' and '{}'",
                    v.ty
                )
            })
        })
    }

    pub(super) fn index(&mut self, loc: &Loc, base: &ast::Expr, index: &ast::Expr) -> Result<Expr> {
        let base = self.expr(base)?;
        if self.has_indexer(&base.ty) {
            return self.invoke(
                loc,
                base,
                ast::INDEX_GET,
                std::slice::from_ref(index),
                false,
                None,
            );
        }
        if let Some(simd_elem) = self.simd_index(loc, base.clone(), index)? {
            return Ok(simd_elem);
        }
        if let Some((elem, _, _)) = self.inline_array_info(&base.ty) {
            let ix = self.value_as(index, Int)?;
            return Ok(Expr {
                ty: elem,
                kind: E::Index(Box::new(base), Box::new(ix)),
            });
        }
        if base.ty.span_view() {
            let elem = self.span_element(&base.ty).expect("span index");
            let index = self.value_as(index, Int)?;
            return Ok(spans::index(base, index, elem));
        }
        if base.ty == Type::String {
            let ix = self.value_as(index, Int)?;
            return Ok(Expr {
                ty: Char,
                kind: E::Builtin(crate::hir::Builtin::StringChar, vec![base, ix]),
            });
        }
        if let Type::Pointer(elem) = &base.ty {
            ensure!(
                self.unsafe_depth > 0,
                "{loc}: error CSXX2015: pointer indexing requires an unsafe block"
            );
            ensure!(
                **elem != Void,
                "{loc}: error CSXX2015: cannot index a 'void*' pointer"
            );
            let ix = promote_narrow(loc, self.expr(index)?)?;
            ensure!(
                ix.ty.integral(),
                "{loc}: error CSXX2003: pointer index must be an integer, found '{}'",
                ix.ty
            );
            let offset = enums::cast(loc, ix, Long, Overflow::Unchecked)?;
            let elem_ty = (**elem).clone();
            let ptr_ty = base.ty.clone();
            return Ok(Expr {
                ty: elem_ty,
                kind: E::Deref(Box::new(Expr {
                    ty: ptr_ty,
                    kind: E::Binary("ptr+".into(), Box::new(base), Box::new(offset)),
                })),
            });
        }
        if let Some(elem) = base.ty.native_buffer_element() {
            let ix = self.value_as(index, Int)?;
            return Ok(Expr {
                ty: elem,
                kind: E::Index(Box::new(base), Box::new(ix)),
            });
        }
        if let Type::Struct(s_name) = &base.ty
            && stdlib::is_immutable_array(s_name)
        {
            return self.invoke(
                loc,
                base,
                "GetItem",
                std::slice::from_ref(index),
                false,
                None,
            );
        }
        let Type::Array(elem) = &base.ty else {
            let index = self.expr(index)?;
            if let Type::Class(class) = &base.ty
                && class.split('<').next() == Some(stdlib::LOOKUP)
            {
                let Some([(id, method)]) = self
                    .symbols
                    .get(&(class.as_str(), "GetItem"))
                    .map(Vec::as_slice)
                else {
                    bail!("{loc}: missing lookup indexer");
                };
                let index = self.convert(loc, index, method.params[0].1.clone())?;
                return Ok(Expr {
                    ty: method.ret.clone(),
                    kind: E::InstanceCall(*id, Box::new(base), vec![index]),
                });
            }
            if matches!(&base.ty, Type::Class(class) if class == stdlib::JSON_ELEMENT) {
                let index = promote_narrow(loc, index)?;
                let method = match index.ty {
                    Int => "GetElement",
                    Type::String => "GetProperty",
                    _ => bail!("{loc}: error CSXX2023: a JSON index must be int or string"),
                };
                let Some([(id, method)]) = self
                    .symbols
                    .get(&(stdlib::JSON_ELEMENT, method))
                    .map(Vec::as_slice)
                else {
                    bail!("{loc}: missing JSON indexer");
                };
                return Ok(Expr {
                    ty: method.ret.clone(),
                    kind: E::InstanceCall(*id, Box::new(base), vec![index]),
                });
            }
            return self.item(loc, base, index);
        };
        let ix = self.array_operand(index, false)?;
        Ok(Expr {
            ty: *elem.clone(),
            kind: E::Index(Box::new(base), Box::new(ix)),
        })
    }

    pub(super) fn target(&mut self, expr: &ast::Expr) -> Result<Expr> {
        self.assignment_target(expr, false)
    }

    pub(super) fn assignment_target(&mut self, expr: &ast::Expr, indexers: bool) -> Result<Expr> {
        let target = match &expr.kind {
            A::Name(name) => self.named_binding(&expr.loc, name, true)?,
            _ => self.expr(expr)?,
        };
        self.checked_storage(expr, target, indexers)
    }

    pub(super) fn checked_storage(
        &mut self,
        expr: &ast::Expr,
        target: Expr,
        indexers: bool,
    ) -> Result<Expr> {
        if indexers && self.is_index_read(&target) {
            if let E::Call(_, args) = &target.kind
                && let Some(Expr {
                    kind: E::Borrow(place),
                    ..
                }) = args.first()
            {
                self.checked_storage(expr, (**place).clone(), false)?;
            }
            return Ok(target);
        }
        if let E::Deref(reference) = &target.kind
            && matches!(reference.kind, E::Load(0))
            && self.definition.method.instance
            && (self.record_struct(&target.ty) == Some(ast::RecordStruct::ReadOnly)
                || matches!(&target.ty, Type::Struct(k) if self.layouts.get(k.as_str()).is_some_and(|s| s.readonly)))
        {
            bail!(
                "{}: error CSXX2017: cannot replace a readonly struct receiver",
                expr.loc
            );
        }
        if let E::Index(base, _) = &target.kind
            && base.ty.span_view()
            && !base.ty.writable_view()
        {
            bail!(
                "{}: error CSXX2028: a ReadOnlySpan<{}> index is read-only",
                expr.loc,
                target.ty
            );
        }
        // A collection indexer returns its value by copy. A direct write
        // uses SetItem, but a nested struct field is not an assignable slot.
        if matches!(target.kind, E::Item { .. }) {
            return Ok(target);
        }
        let mut base = &target;
        loop {
            if let E::Index(arr, _) = &base.kind
                && self.inline_array_info(&arr.ty).is_some()
            {
                base = arr;
                continue;
            }
            let E::Field(object, index) = &base.kind else {
                break;
            };
            ensure!(
                !object.ty.byte_memory(),
                "{}: error CSXX2030: memory properties are read-only",
                expr.loc
            );
            ensure!(
                !object.ty.span_view(),
                "{}: error CSXX2028: span properties are read-only",
                expr.loc
            );
            ensure!(
                !matches!(&object.ty, Type::Struct(name) if stdlib::is_pair(name)),
                "{}: error CSXX2017: KeyValuePair members are read-only",
                expr.loc
            );
            if let Type::Struct(key) = &object.ty
                && let Some(layout) = self.layouts.get(key.as_str())
            {
                let own_ctor = self.definition.method.name == "<ctor>"
                    && matches!(&object.kind, E::Deref(r) if matches!(r.kind, E::Load(0)));
                if let Some(record) = layout.record {
                    let stored = layout.stored_field(*index);
                    ensure!(
                        stored.is_some() || std::ptr::eq(base, &target),
                        "{}: error CSXX2017: cannot mutate a field of a record struct property",
                        expr.loc
                    );
                    ensure!(
                        own_ctor
                            || (record != ast::RecordStruct::ReadOnly
                                && !matches!(stored, Some((_, ast::Setter::Constructor)))),
                        "{}: error CSXX2017: cannot assign a readonly record struct member",
                        expr.loc
                    );
                } else if let Some((_, setter)) = layout.stored_field(*index) {
                    ensure!(
                        own_ctor
                            || (!layout.readonly
                                && !matches!(setter, ast::Setter::Constructor | ast::Setter::Init)),
                        "{}: error CSXX2017: '{key}.{}' is read-only",
                        expr.loc,
                        layout.fields[*index].2
                    );
                    if setter == ast::Setter::Private {
                        ensure!(
                            self.same_declaration(&ast::struct_members(key)),
                            "{}: error CSXX2017: '{key}.{}' setter is private",
                            expr.loc,
                            layout.fields[*index].2
                        );
                    }
                }
            }
            base = object;
        }
        if let E::ObjectField(owner, index) = &base.kind {
            self.check_write(
                &expr.loc,
                owner,
                *index,
                matches!(target.kind, E::Field(..)),
            )?;
            return Ok(target);
        }
        match &base.kind {
            E::Load(slot) if self.readonly.contains_key(slot) => bail!(
                "{}: error CSXX2010: {} is read-only",
                expr.loc,
                self.readonly[slot]
            ),
            E::Deref(ptr)
                if matches!(
                    ptr.kind,
                    E::Load(slot)
                        if (!self.definition.method.instance || slot > 0)
                            && self.readonly.contains_key(&slot)
                ) =>
            {
                let E::Load(slot) = ptr.kind else {
                    unreachable!()
                };
                bail!(
                    "{}: error CSXX2010: {} is read-only",
                    expr.loc,
                    self.readonly[&slot]
                )
            }
            E::Load(_)
                if matches!(target.ty, Type::Pointer(_))
                    && (!indexers || self.unsafe_depth == 0) =>
            {
                bail!(
                    "{}: error CSXX2015: pointer variables can only be assigned directly in unsafe code",
                    expr.loc
                )
            }
            E::Static(id) => {
                self.check_static_write(&expr.loc, *id)?;
                Ok(target)
            }
            E::Load(_) | E::Index(..) | E::Cell(..) | E::Deref(_) => Ok(target),
            _ => bail!(
                "{}: error CSXX2010: expression cannot be assigned to",
                expr.loc
            ),
        }
    }

    pub(super) fn for_each(
        &mut self,
        loc: &Loc,
        ty: Option<&Type>,
        name: &str,
        source: &ast::Expr,
        body: &ast::Stmt,
    ) -> Result<Stmt> {
        let collection = self.expr(source)?;
        let ty_source = collection.ty.clone();
        let source_slot = self.locals.len();
        let ix = source_slot + 1;
        self.locals.extend([ty_source.clone(), Int]);
        let receiver = || local(source_slot, ty_source.clone());
        let index = || local(ix, Int);
        let indexed = |item, length| -> Result<_> {
            let cond = binary(loc, "<", index(), length)?;
            let step = update(
                loc,
                index(),
                "+",
                constant(Int, 1),
                false,
                Overflow::Default,
            )?;
            Ok((item, 0, cond, Some(step)))
        };
        let mut statements = vec![Stmt::Expr(store(source_slot, collection))];
        let mut iter_disposable_slot: Option<(usize, Type)> = None;
        let (item, first, cond, step) = match &ty_source {
            Type::Struct(s_name) if stdlib::is_immutable_array(s_name) => {
                let Some(layout) = self.layouts.get(s_name.as_str()) else {
                    unreachable!()
                };
                let Some((_, Type::Array(elem), _)) = layout.fields.first() else {
                    unreachable!()
                };
                let elem_ty = (**elem).clone();
                let arr_ty = Type::Array(Box::new(elem_ty.clone()));
                let arr = || Expr {
                    ty: arr_ty.clone(),
                    kind: E::Field(Box::new(receiver()), 0),
                };
                let is_null = Expr {
                    ty: Bool,
                    kind: E::Binary(
                        "==".into(),
                        Box::new(arr()),
                        Box::new(Expr {
                            ty: Null,
                            kind: E::Null,
                        }),
                    ),
                };
                let length = Expr {
                    ty: Int,
                    kind: E::Choice(
                        Box::new(is_null),
                        Box::new(constant(Int, 0)),
                        Some(Box::new(Expr {
                            ty: Int,
                            kind: E::Length(Box::new(arr())),
                        })),
                    ),
                };
                let item = Expr {
                    ty: elem_ty,
                    kind: E::Index(Box::new(arr()), Box::new(index())),
                };
                indexed(item, length)?
            }
            ty if ty.span_view() => {
                let elem = self.span_element(ty).expect("span foreach");
                let item = spans::index(receiver(), index(), elem);
                let length = self.view_property(loc, receiver(), "Length")?;
                indexed(item, length)?
            }
            ty if self.inline_array_info(ty).is_some() => {
                let (elem, count, _) = self.inline_array_info(ty).unwrap();
                let item = Expr {
                    ty: elem,
                    kind: E::Index(Box::new(receiver()), Box::new(index())),
                };
                indexed(item, constant(Int, i64::from(count)))?
            }
            Type::String => {
                let item = Expr {
                    ty: Char,
                    kind: E::Builtin(crate::hir::Builtin::StringChar, vec![receiver(), index()]),
                };
                let length = Expr {
                    ty: Int,
                    kind: E::Length(Box::new(receiver())),
                };
                indexed(item, length)?
            }
            Type::Array(elem) | Type::Matrix(elem, _) => {
                let item = Expr {
                    ty: *elem.clone(),
                    kind: E::Index(Box::new(receiver()), Box::new(index())),
                };
                let length = Expr {
                    ty: Int,
                    kind: E::Length(Box::new(receiver())),
                };
                indexed(item, length)?
            }
            Type::Class(name) | Type::Struct(name)
                if matches!(
                    name.split('<').next(),
                    Some(stdlib::SEQUENCE | stdlib::GROUPING | stdlib::ORDERED | stdlib::LOOKUP)
                ) || self.has_member(name, "GetEnumerator")
                    || matches!(ty_source, Type::Struct(_))
                        && self.symbols.contains_key(&(
                            ast::struct_members(name).as_str(),
                            "GetEnumerator",
                        )) =>
            {
                let iter = self.invoke(loc, receiver(), "GetEnumerator", &[], false, None)?;
                let slot = self.locals.len();
                let iter_type = iter.ty.clone();
                self.locals.push(iter_type.clone());
                statements.push(Stmt::Expr(store(slot, iter)));
                iter_disposable_slot = Some((slot, iter_type.clone()));
                let iter = || local(slot, iter_type.clone());
                let cond = self.invoke(loc, iter(), "MoveNext", &[], false, None)?;
                ensure!(
                    cond.ty == Bool,
                    "{loc}: error CSXX2010: MoveNext must return bool"
                );
                ensure!(
                    matches!(iter_type, Type::Class(_) | Type::Struct(_)),
                    "{loc}: error CSXX2010: invalid enumerator '{iter_type}'"
                );
                let item = self.member(loc, iter(), "Current")?;
                (item, 0, cond, None)
            }
            Type::Class(name) if stdlib::collection(name) => {
                let version_slot = self.locals.len();
                self.locals.push(Int);
                let version = self.collection_call(loc, receiver(), "GetVersion", vec![])?;
                statements.push(Stmt::Expr(store(version_slot, version)));
                let next = self.collection_call(
                    loc,
                    receiver(),
                    "NextIndex",
                    vec![index(), local(version_slot, Int)],
                )?;
                let cond = binary(loc, ">=", store(ix, next), constant(Int, 0))?;
                let item = self.collection_call(loc, receiver(), "GetEntry", vec![index()])?;
                (item, -1, cond, None)
            }
            _ => bail!(
                "{loc}: error CSXX2010: foreach requires an array, span or iterable collection"
            ),
        };
        self.scopes.push(Scope::default());
        let ty = ty.unwrap_or(&item.ty).clone();
        let slot = self.declare(loc, name, ty.clone())?;
        self.readonly.insert(slot, "foreach iteration variable");
        let init = Stmt::Expr(store(slot, self.convert(loc, item, ty)?));
        let block = Stmt::Block(vec![init, *self.loop_body(body)?]);
        self.scopes.pop();
        let for_stmt = Stmt::For(
            Some(Box::new(Stmt::Expr(store(ix, constant(Int, first))))),
            Some(cond),
            step,
            Box::new(block),
        );
        // A value-type enumerator occupies one mutable slot. MoveNext,
        // Current and Dispose must all see that slot rather than copies.
        if let Some((slot, Type::Struct(name))) = &iter_disposable_slot
            && self
                .contracts
                .struct_interfaces
                .get(name)
                .is_some_and(|set| set.contains(stdlib::DISPOSABLE))
        {
            let iterator = local(*slot, Type::Struct(name.clone()));
            let cleanup = self.invoke(loc, iterator, "Dispose", &[], false, None)?;
            statements.push(Stmt::Try {
                body: Box::new(for_stmt),
                catches: vec![],
                finally: Some(Box::new(Stmt::Expr(cleanup))),
            });
        } else if let Some((iter_slot, Type::Class(src_cls))) = iter_disposable_slot
            && let Some(&[(disp_idx, _)]) = self
                .symbols
                .get(&(stdlib::DISPOSABLE, "Dispose"))
                .map(Vec::as_slice)
        {
            let iter_ty = Type::Class(src_cls.clone());
            let disp_ty = Type::Class(stdlib::DISPOSABLE.into());
            if iter_ty == disp_ty || self.contracts.accepts(&disp_ty, &iter_ty) {
                // IEnumerator<T> inherits IDisposable. The static contract
                // eliminates the per-loop chain of concrete type tests.
                let present = null_test(local(iter_slot, iter_ty.clone()), false);
                let dispose =
                    self.invoke(loc, local(iter_slot, iter_ty), "Dispose", &[], false, None)?;
                let cleanup = Stmt::If(present, Box::new(Stmt::Expr(dispose)), None);
                statements.push(Stmt::Try {
                    body: Box::new(for_stmt),
                    catches: vec![],
                    finally: Some(Box::new(cleanup)),
                });
                return Ok(Stmt::Block(statements));
            }
            let mut matching = Vec::new();
            for (_, concrete) in &self.contracts.concrete {
                let concrete_ty = Type::Class(concrete.clone());
                let fits_src =
                    *concrete == src_cls || self.contracts.accepts(&iter_ty, &concrete_ty);
                let fits_disp = concrete == stdlib::DISPOSABLE
                    || self.contracts.accepts(&disp_ty, &concrete_ty);
                if fits_src && fits_disp {
                    matching.push(concrete.clone());
                }
            }
            if !matching.is_empty() {
                let mut iter_m = matching.into_iter();
                let first_c = iter_m.next().unwrap();
                let mut is_disp = Expr {
                    ty: Bool,
                    kind: E::IsInstance(Box::new(local(iter_slot, iter_ty.clone())), first_c),
                };
                for next_c in iter_m {
                    let rhs = Expr {
                        ty: Bool,
                        kind: E::IsInstance(Box::new(local(iter_slot, iter_ty.clone())), next_c),
                    };
                    is_disp = Expr {
                        ty: Bool,
                        kind: E::Binary("||".into(), Box::new(is_disp), Box::new(rhs)),
                    };
                }
                let cast_disp = Expr {
                    ty: disp_ty,
                    kind: E::AsInterface(Box::new(local(iter_slot, iter_ty))),
                };
                let call_disp = Stmt::Expr(Expr {
                    ty: Void,
                    kind: E::InstanceCall(disp_idx, Box::new(cast_disp), vec![]),
                });
                let cleanup = Stmt::If(is_disp, Box::new(call_disp), None);
                statements.push(Stmt::Try {
                    body: Box::new(for_stmt),
                    catches: vec![],
                    finally: Some(Box::new(cleanup)),
                });
            } else {
                statements.push(for_stmt);
            }
        } else {
            statements.push(for_stmt);
        }
        Ok(Stmt::Block(statements))
    }
}

impl crate::generics::Expansion {
    pub(super) fn runtime_type_name(&self, ty: &Type) -> String {
        match ty {
            Char => "System.Char".into(),
            SByte => "System.SByte".into(),
            Byte => "System.Byte".into(),
            Short => "System.Int16".into(),
            UShort => "System.UInt16".into(),
            Type::Half => "System.Half".into(),
            Type::BFloat16 => "CSharpX.BFloat16".into(),
            Int => "System.Int32".into(),
            UInt => "System.UInt32".into(),
            Long => "System.Int64".into(),
            ULong => "System.UInt64".into(),
            Float => "System.Single".into(),
            Double => "System.Double".into(),
            Decimal => "System.Decimal".into(),
            Bool => "System.Boolean".into(),
            Type::String => "System.String".into(),
            Type::Array(inner) => format!("{}[]", self.runtime_type_name(inner)),
            Type::Matrix(inner, rank) => format!(
                "{}[{}]",
                self.runtime_type_name(inner),
                ",".repeat(rank - 1)
            ),
            Type::Class(name) | Type::Struct(name) if !self.closed_args(name).is_empty() => {
                let args = self.closed_args(name);
                let base = name.split('<').next().unwrap();
                let arguments = args
                    .iter()
                    .map(|ty| self.runtime_type_name(ty))
                    .collect::<Vec<_>>()
                    .join(",");
                format!("{base}`{}[{arguments}]", args.len())
            }
            _ => ty.to_string(),
        }
    }
}
