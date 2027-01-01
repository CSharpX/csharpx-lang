//! Nominal, method-only interfaces. Dispatchers are ordinary typed functions,
//! so their calls participate in the same GC analysis as source calls.
use super::*;
use crate::stdlib;

#[derive(Default)]
pub(super) struct Contracts {
    pub(super) delegates: HashSet<String>,
    pub(super) conversions: HashMap<String, Vec<usize>>,
    pub(super) records: HashSet<String>,
    // A variant interface reuses the source implementation for the same
    // declaration slot. Do not add these edges to the nominal inference graph.
    variants: HashMap<String, HashSet<String>>,
    witness_bounds: HashMap<String, HashSet<Type>>,
    adapted: HashMap<String, HashMap<String, String>>,
    pub(super) witness_interfaces: HashMap<String, Vec<String>>,
    pub(super) implementors: HashMap<String, Vec<(Loc, String)>>,
    pub(super) struct_implementors: HashMap<String, Vec<(Loc, String)>>,
    pub(super) struct_interfaces: HashMap<String, HashSet<String>>,
    pub(super) concrete: Vec<(Loc, String)>,
    pub(super) parents: HashMap<String, String>,
    pub(super) declared_interfaces: HashMap<String, Vec<String>>,
    pub(super) bases: HashMap<String, HashSet<String>>,
    pub(super) abstracts: HashSet<String>,
    pub(super) sealed_classes: HashSet<String>,
    pub(super) com_interfaces: HashMap<String, super::com::ComInterfaceInfo>,
    pub(super) com_coclasses: HashMap<String, [u8; 16]>,
    pub(super) com_method_specs: HashMap<usize, u32>,
    pub(super) com_calls: Vec<crate::hir::ComCallSpec>,
    pub(super) field_owners: HashMap<String, Vec<String>>,
    pub(super) virtuals: HashMap<usize, usize>,
}

impl Contracts {
    pub(super) fn variance(&mut self, expansion: &crate::generics::Expansion) -> Result<()> {
        self.witness_bounds.clone_from(&expansion.witness_bounds);
        let pairs = expansion.variant_pairs();
        if pairs.is_empty() {
            return Ok(());
        }
        let direct = self.implementors.clone();
        for (source, target) in pairs {
            self.variants
                .entry(source.into())
                .or_default()
                .insert(target.into());
            for (loc, class) in &direct[source] {
                if self.bases[class].contains(target) {
                    continue;
                }
                self.variants
                    .entry(class.clone())
                    .or_default()
                    .insert(target.into());
                ensure!(
                    self.adapted
                        .entry(target.into())
                        .or_default()
                        .insert(class.clone(), source.into())
                        .is_none(),
                    "{loc}: error CSXX2014: multiple variant implementations of '{target}' on '{class}'"
                );
                self.implementors
                    .get_mut(target)
                    .unwrap()
                    .push((loc.clone(), class.clone()));
            }
        }
        Ok(())
    }

    // Verify the closed slot as well as the open declaration. A direct call
    // in a variant dispatcher can adapt reference pointers only. Parameter
    // conversions run in the opposite direction to the return conversion.
    fn variant_slot(&self, source: &Method, target: &Method) -> bool {
        let compatible = |from: &Type, to: &Type| {
            from == to
                || (matches!((from, to), (Type::Class(_), Type::Class(_)))
                    && self.accepts(to, from))
        };
        let inputs = source.params.len() == target.params.len()
            && source
                .params
                .iter()
                .zip(&target.params)
                .all(|(a, b)| compatible(&b.1, &a.1));
        // The compiler-owned delegate helper always creates a fresh copy.
        // This exception is private to its result, never a general array cast.
        let fresh_list = target.name == "GetInvocationList"
            && matches!((&source.ret,&target.ret),(Type::Array(a),Type::Array(b)) if compatible(a,b));
        inputs && (compatible(&source.ret, &target.ret) || fresh_list)
    }

    pub(super) fn is_interface(&self, name: &str) -> bool {
        self.implementors.contains_key(name)
    }

    pub(super) fn accepts(&self, target: &Type, source: &Type) -> bool {
        if target.object_root() {
            return match source {
                Type::String | Type::Array(_) | Type::Matrix(..) | Type::ArrayBase => true,
                Type::Class(name) => !self.is_com_type(name) && !name.starts_with('<'),
                _ => false,
            };
        }
        if *target == Type::ArrayBase && matches!(source, Type::Array(_) | Type::Matrix(..)) {
            return true;
        }
        // Task<T> carries the same handle as Task. Dropping its result
        // preserves identity and faults. Arrays and type arguments remain
        // invariant so a typed array can never receive a different task.
        if let (Type::Task(to), Type::Task(from)) = (target, source) {
            return **to == Void && **from != Void;
        }
        let Type::Class(source) = source else {
            return false;
        };
        let Type::Class(target) = target else {
            return self
                .witness_bounds
                .get(source)
                .is_some_and(|bounds| bounds.contains(target));
        };
        self.bases
            .get(source)
            .is_some_and(|interfaces| interfaces.contains(target))
            || self
                .variants
                .get(source)
                .is_some_and(|s| s.contains(target))
    }
}

impl Checker<'_> {
    pub(super) fn convert(&mut self, loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
        if let Some(plan) = self.user_conversion(loc, &value, &ty, false)? {
            return self.apply_conversion(loc, value, ty, plan);
        }
        if let (Type::Struct(from), Type::Struct(to)) = (&value.ty, &ty)
            && from != to
            && crate::tuples::is_tuple(from)
            && crate::tuples::is_tuple(to)
        {
            let src = &self.layouts[from.as_str()].fields;
            let dst = &self.layouts[to.as_str()].fields;
            ensure!(
                src.len() == dst.len(),
                "{loc}: error CSXX2003: tuple arity mismatch"
            );
            let slot = self.locals.len();
            self.locals.push(value.ty.clone());
            let mut fields = Vec::with_capacity(src.len());
            for (i, ((_, a, _), (_, b, _))) in src.iter().zip(dst).enumerate() {
                let item = Expr {
                    ty: a.clone(),
                    kind: E::Field(Box::new(local(slot, value.ty.clone())), i),
                };
                fields.push((i, self.convert(loc, item, b.clone())?));
            }
            return Ok(choices::sequence(
                slot,
                value,
                Expr {
                    ty,
                    kind: E::Struct(None, fields),
                },
            ));
        }
        if value.ty != ty
            && value.ty != Null
            && let Some(inner) = self.nullable_inner(&ty)
            && crate::tuples::value(&inner)
        {
            // Nullable tuple conversions are fieldwise conversions, not a
            // numeric widen of the aggregate. Evaluate the source once and
            // never project its payload when HasValue is false.
            let wrap = |v: Expr| Expr {
                ty: ty.clone(),
                kind: E::Struct(None, vec![(0, v), (1, constant(Bool, 1))]),
            };
            if let Some(src) = self.nullable_inner(&value.ty) {
                let input = value.ty.clone();
                let slot = self.locals.len();
                self.locals.push(input.clone());
                let field = |index, kind| Expr {
                    ty: kind,
                    kind: E::Field(Box::new(local(slot, input.clone())), index),
                };
                let present = field(1, Bool);
                let converted = self.convert(loc, field(0, src), inner)?;
                let empty = Expr {
                    ty: ty.clone(),
                    kind: E::Struct(None, vec![]),
                };
                let choice = Expr {
                    ty: ty.clone(),
                    kind: E::Choice(
                        Box::new(present),
                        Box::new(wrap(converted)),
                        Some(Box::new(empty)),
                    ),
                };
                return Ok(choices::sequence(slot, value, choice));
            }
            return Ok(wrap(self.convert(loc, value, inner)?));
        }
        self.convert_scalar(loc, value, ty)
    }

    pub(super) fn convert_scalar(&self, loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
        if ty.memory_of(&value.ty) {
            return self.convert_memory(loc, value, ty);
        }
        if self.view_of(&ty, &value.ty) {
            if value.ty.span_view() {
                return Ok(spans::cast_view(value, ty));
            }
            if let Some((_, count, _)) = self.inline_array_info(&value.ty) {
                return self.convert_inline_array_to_span(loc, value, ty, count);
            }
            let item = self.span_element(&ty).expect("array to span conversion");
            let array = convert(loc, value, Type::Array(Box::new(item)))?;
            return Ok(spans::array_view(array, ty));
        }
        if let Type::Pointer(target_elem) = &ty
            && let Some((buf_elem, _, true)) = self.inline_array_info(&value.ty)
            && buf_elem == **target_elem
        {
            ensure!(
                self.unsafe_depth > 0,
                "{loc}: error CSXX2015: fixed size buffer pointer conversion requires an unsafe block"
            );
            self.check_unmanaged_address(loc, &value, true)?;
            return Ok(Expr {
                ty,
                kind: E::Borrow(Box::new(value)),
            });
        }
        if ty.object_root() && self.boxable(&value.ty) {
            return Ok(Expr {
                ty,
                kind: E::Builtin(crate::hir::Builtin::BoxValue, vec![value]),
            });
        }
        if (ty == Type::ArrayBase || ty.object_root())
            && matches!(value.ty, Type::Array(_) | Type::Matrix(..))
        {
            return Ok(Expr {
                ty,
                kind: E::Builtin(crate::hir::Builtin::EraseArray, vec![value]),
            });
        }
        if self.contracts.accepts(&ty, &value.ty) {
            return Ok(Expr {
                ty,
                kind: E::AsInterface(Box::new(value)),
            });
        }
        if value.ty != ty
            && let Some(inner) = self.nullable_inner(&ty)
        {
            if value.ty == Null {
                return Ok(Expr {
                    ty,
                    kind: E::Struct(None, vec![]),
                });
            }
            if let Some(src_inner) = self.nullable_inner(&value.ty) {
                ensure!(
                    widens(&src_inner, &inner),
                    "{loc}: error CSXX2003: cannot convert '{}' to '{ty}'",
                    value.ty
                );
                return Ok(Expr {
                    ty,
                    kind: E::Widen(Box::new(value)),
                });
            }
            let wrapped = convert(loc, value, inner)?;
            return Ok(Expr {
                ty,
                kind: E::Struct(None, vec![(0, wrapped), (1, constant(Bool, 1))]),
            });
        }
        if value.ty != ty && ty.is_native_int() {
            let is_uint = matches!(&ty, Type::Struct(n) if n == stdlib::UINT_PTR);
            if !is_uint && matches!(value.ty, SByte | Byte | Short | UShort | Int) {
                let raw = convert(loc, value, Long)?;
                return Ok(Expr {
                    ty,
                    kind: E::Struct(None, vec![(0, raw)]),
                });
            }
            if is_uint {
                if matches!(value.ty, Byte | UShort | UInt | Char) {
                    let raw = convert(loc, value, ULong)?;
                    return Ok(Expr {
                        ty,
                        kind: E::Struct(None, vec![(0, raw)]),
                    });
                }
                if value.ty == Int
                    && let E::Const(n) = value.kind
                    && n >= 0
                {
                    return Ok(Expr {
                        ty,
                        kind: E::Struct(None, vec![(0, constant(ULong, n))]),
                    });
                }
            }
        }
        if value.ty != ty
            && self.unsafe_depth > 0
            && let Type::Pointer(target_elem) = &ty
        {
            if value.ty == Null {
                let mut null_ptr = value;
                null_ptr.ty = ty;
                return Ok(null_ptr);
            }
            if matches!(value.ty, Type::Pointer(_)) && **target_elem == Void {
                return Ok(Expr {
                    ty,
                    kind: E::Builtin(crate::hir::Builtin::PtrCast, vec![value]),
                });
            }
        }
        convert(loc, value, ty)
    }

    pub(super) fn binary(&self, loc: &Loc, op: &str, mut lhs: Expr, mut rhs: Expr) -> Result<Expr> {
        if let Some(op) = op.strip_prefix("ref") {
            let pair = op.strip_prefix("pair");
            return self.generic_equality(loc, pair.unwrap_or(op), pair.is_some(), lhs, rhs);
        }
        if (self.nullable_inner(&lhs.ty).is_some() || self.nullable_inner(&rhs.ty).is_some())
            && lhs.ty != Type::String
            && rhs.ty != Type::String
        {
            if matches!(op, "==" | "!=") && (lhs.ty == Null || rhs.ty == Null) {
                let value = if lhs.ty == Null { rhs } else { lhs };
                let has = Expr {
                    ty: Bool,
                    kind: E::Field(Box::new(value), 1),
                };
                return Ok(if op == "!=" {
                    has
                } else {
                    Expr {
                        ty: Bool,
                        kind: E::Unary("!".into(), Box::new(has)),
                    }
                });
            }
            if matches!(op, "==" | "!=") {
                let target = self.result_type(loc, &lhs.ty, &rhs.ty)?;
                let left = self.convert_scalar(loc, lhs, target.clone())?;
                let right = self.convert_scalar(loc, rhs, target)?;
                let equal = Expr {
                    ty: Bool,
                    kind: E::Builtin(crate::hir::Builtin::Equal, vec![left, right]),
                };
                return Ok(if op == "==" {
                    equal
                } else {
                    Expr {
                        ty: Bool,
                        kind: E::Unary("!".into(), Box::new(equal)),
                    }
                });
            }
        }
        if matches!(op, "==" | "!=")
            && ((matches!(lhs.ty, Type::Pointer(_)) && rhs.ty == Null)
                || (lhs.ty == Null && matches!(rhs.ty, Type::Pointer(_))))
        {
            ensure!(
                self.unsafe_depth > 0,
                "{loc}: error CSXX2015: pointer comparisons require an unsafe block"
            );
            let ptr_val = if lhs.ty == Null { rhs } else { lhs };
            let addr = Expr {
                ty: ULong,
                kind: E::Builtin(crate::hir::Builtin::PtrCast, vec![ptr_val]),
            };
            return binary_with(loc, op, addr, constant(ULong, 0), self.overflow);
        }
        if matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=")
            && matches!(lhs.ty, Type::Pointer(_))
            && matches!(rhs.ty, Type::Pointer(_))
        {
            ensure!(
                self.unsafe_depth > 0,
                "{loc}: error CSXX2015: pointer comparisons require an unsafe block"
            );
            let left_addr = Expr {
                ty: ULong,
                kind: E::Builtin(crate::hir::Builtin::PtrCast, vec![lhs]),
            };
            let right_addr = Expr {
                ty: ULong,
                kind: E::Builtin(crate::hir::Builtin::PtrCast, vec![rhs]),
            };
            return binary_with(loc, op, left_addr, right_addr, self.overflow);
        }
        if matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=")
            && lhs.ty == rhs.ty
            && let Type::Struct(name) = &lhs.ty
        {
            if matches!(
                name.as_str(),
                stdlib::TIME_SPAN | stdlib::DATE_TIME | stdlib::DATE_TIME_OFFSET | stdlib::INT_PTR
            ) {
                let left_ticks = Expr {
                    ty: Long,
                    kind: E::Field(Box::new(lhs), 0),
                };
                let right_ticks = Expr {
                    ty: Long,
                    kind: E::Field(Box::new(rhs), 0),
                };
                return binary_with(loc, op, left_ticks, right_ticks, self.overflow);
            }
            if name == stdlib::UINT_PTR {
                let left_raw = Expr {
                    ty: ULong,
                    kind: E::Field(Box::new(lhs), 0),
                };
                let right_raw = Expr {
                    ty: ULong,
                    kind: E::Field(Box::new(rhs), 0),
                };
                return binary_with(loc, op, left_raw, right_raw, self.overflow);
            }
            if (name == stdlib::GUID || stdlib::is_option(name) || stdlib::is_result(name))
                && matches!(op, "==" | "!=")
            {
                let equal = Expr {
                    ty: Bool,
                    kind: E::Builtin(crate::hir::Builtin::Equal, vec![lhs, rhs]),
                };
                return Ok(if op == "==" {
                    equal
                } else {
                    Expr {
                        ty: Bool,
                        kind: E::Unary("!".into(), Box::new(equal)),
                    }
                });
            }
        }
        if matches!(op, "==" | "!=") {
            if (lhs.ty == Null
                && matches!(
                    &rhs.ty,
                    Type::Struct(n)
                        if matches!(
                            n.as_str(),
                            stdlib::TIME_SPAN
                                | stdlib::DATE_TIME
                                | stdlib::DATE_TIME_OFFSET
                                | stdlib::GUID
                        )
                ))
                || (rhs.ty == Null
                    && matches!(
                        &lhs.ty,
                        Type::Struct(n)
                            if matches!(
                                n.as_str(),
                                stdlib::TIME_SPAN
                                    | stdlib::DATE_TIME
                                    | stdlib::DATE_TIME_OFFSET
                                    | stdlib::GUID
                            )
                    ))
            {
                let value = if lhs.ty == Null { rhs } else { lhs };
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Sequence(
                        Box::new(value),
                        Box::new(constant(Bool, i64::from(op == "!="))),
                    ),
                });
            }
            if lhs.ty == rhs.ty && self.record_struct(&lhs.ty).is_some() {
                // Use collection equality so NaN and signed zero compare
                // consistently with Dictionary and the typed Equals method.
                let equal = Expr {
                    ty: Bool,
                    kind: E::Builtin(crate::hir::Builtin::Equal, vec![lhs, rhs]),
                };
                return Ok(if op == "==" {
                    equal
                } else {
                    Expr {
                        ty: Bool,
                        kind: E::Unary("!".into(), Box::new(equal)),
                    }
                });
            }
            // A non-nullable record struct compared with a null literal
            // still evaluates the value operand exactly once.
            if (lhs.ty == Null && self.record_struct(&rhs.ty).is_some())
                || (rhs.ty == Null && self.record_struct(&lhs.ty).is_some())
            {
                let value = if lhs.ty == Null { rhs } else { lhs };
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Sequence(
                        Box::new(value),
                        Box::new(constant(Bool, i64::from(op == "!="))),
                    ),
                });
            }
            if self.contracts.accepts(&lhs.ty, &rhs.ty) {
                rhs = self.convert_scalar(loc, rhs, lhs.ty.clone())?;
            } else if self.contracts.accepts(&rhs.ty, &lhs.ty) {
                lhs = self.convert_scalar(loc, lhs, rhs.ty.clone())?;
            }
        }
        binary_with(loc, op, lhs, rhs, self.overflow)
    }

    // A validation witness may have a class layout only so the compiler
    // can resolve interface members. Reference equality needs an explicit
    // class constraint or a concrete base class, possibly through T : U.
    // None denotes a reference with no particular class bound.
    fn equality_bound(&self, loc: &Loc, ty: &Type) -> Result<Option<Type>> {
        if let Type::Class(name) = ty
            && name.starts_with('<')
        {
            if let Some(base) = self
                .contracts
                .chain(name)
                .find(|base| !base.starts_with('<') && !self.contracts.is_interface(base))
            {
                return Ok(Some(Type::Class(base.into())));
            }
            ensure!(
                self.expansion.parameter_constraint(name) == Some(true),
                "{loc}: error CSXX2007: generic reference equality requires a class constraint or a base class"
            );
            return Ok(None);
        }
        Ok(Some(ty.clone()))
    }

    fn generic_equality(
        &self,
        loc: &Loc,
        op: &str,
        pair: bool,
        lhs: Expr,
        rhs: Expr,
    ) -> Result<Expr> {
        if lhs.ty == Null || rhs.ty == Null {
            // T == null is valid without a constraint. A non-nullable
            // value can never be null, but evaluating it may have effects.
            let (null, value) = if lhs.ty == Null {
                (&lhs, &rhs)
            } else {
                (&rhs, &lhs)
            };
            if matches!(null.kind, E::Null) {
                if value.ty.reference() {
                    let value = if lhs.ty == Null { rhs } else { lhs };
                    return Ok(null_test(value, op == "=="));
                }
                ensure!(
                    !matches!(&value.ty, Type::Struct(name) if name.starts_with('<')
                        && self.expansion.parameter_constraint(name) == Some(false)),
                    "{loc}: error CSXX2007: a struct-constrained parameter cannot be compared with null"
                );
                let value = if lhs.ty == Null { rhs } else { lhs };
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Sequence(
                        Box::new(value),
                        Box::new(constant(Bool, i64::from(op == "!="))),
                    ),
                });
            }
        }
        if lhs.ty.reference() && rhs.ty.reference() {
            // Check the open declaration. Closed arguments for independent
            // class-constrained parameters can be unrelated reference types.
            let witness = |ty: &Type| matches!(ty, Type::Class(n) if n.starts_with('<'));
            let open = if pair {
                witness(&lhs.ty) && witness(&rhs.ty)
            } else {
                witness(&lhs.ty) || witness(&rhs.ty)
            };
            if open
                && let (Some(a), Some(b)) = (
                    self.equality_bound(loc, &lhs.ty)?,
                    self.equality_bound(loc, &rhs.ty)?,
                )
            {
                let interface =
                    |ty: &Type| matches!(ty, Type::Class(n) if self.contracts.is_interface(n));
                ensure!(
                    a == b
                        || interface(&a)
                        || interface(&b)
                        || self.contracts.accepts(&a, &b)
                        || self.contracts.accepts(&b, &a),
                    "{loc}: error CSXX2007: unrelated class bounds '{a}' and '{b}' cannot be compared"
                );
            }
            if lhs.ty != rhs.ty
                || lhs.ty == Type::String
                || matches!(&lhs.ty, Type::Class(name) if self.contracts.records.contains(name))
            {
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Binary(format!("ref{op}"), Box::new(lhs), Box::new(rhs)),
                });
            }
        }
        // Keep the existing checks for unconstrained T == T and the
        // identity rules for same-type arrays and queue handles.
        binary_with(loc, op, lhs, rhs, self.overflow)
    }

    pub(super) fn dispatcher(self) -> Result<Function> {
        let interface = &self.definition.class;
        let method = &self.definition.method;
        let mut targets = vec![];
        for (loc, class) in &self.contracts.implementors[interface] {
            if class.starts_with('<') {
                continue;
            }
            let (source, contract) = if let Some(owner) = self
                .contracts
                .adapted
                .get(interface)
                .and_then(|owners| owners.get(class))
            {
                // Closing a generic interface preserves source overload order.
                // Only pointer-compatible reference positions were allowed to vary.
                let slot = self.symbols[&(interface.as_str(), method.name.as_str())]
                    .iter()
                    .position(|(_, m)| std::ptr::eq(*m, method))
                    .unwrap();
                let Some(&(_, source)) = self
                    .symbols
                    .get(&(owner.as_str(), method.name.as_str()))
                    .and_then(|group| group.get(slot))
                else {
                    bail!(
                        "{loc}: error CSXX2018: missing variant slot for '{}'",
                        overloads::signature(interface, method)
                    );
                };
                ensure!(
                    self.contracts.variant_slot(source, method),
                    "{loc}: error CSXX2018: incompatible variant slot for '{}'",
                    overloads::signature(interface, method)
                );
                (source, owner)
            } else {
                (method, interface)
            };
            // A hidden member does not remap an interface unless the derived
            // class explicitly reimplements the contract (or a subinterface).
            let owner = self
                .contracts
                .chain(class)
                .find(|name| {
                    self.contracts
                        .declared_interfaces
                        .get(*name)
                        .is_some_and(|list| {
                            list.iter().any(|i| self.contracts.derives(i, contract))
                        })
                })
                .unwrap_or(class);
            let Some((id, implementation)) =
                self.contracts
                    .slot_implementation(self.symbols, class, owner, source)
            else {
                bail!(
                    "{loc}: error CSXX2018: '{class}' does not implement '{}'",
                    overloads::signature(interface, method)
                );
            };
            ensure!(
                implementation.instance
                    && implementation.access == ast::Access::Public
                    && implementation.ret == source.ret,
                "{}: error CSXX2018: '{class}.{}' must be a public instance method matching '{}'",
                implementation.loc,
                method.name,
                overloads::signature(interface, method)
            );
            if !self.contracts.abstracts.contains(class) {
                targets.push((class.as_str(), id, implementation.is_async));
            }
        }
        Ok(dispatch(interface, method, targets))
    }
}

pub(super) fn dispatch(
    owner: &str,
    method: &Method,
    targets: Vec<(&str, usize, bool)>,
) -> Function {
    let mut locals = vec![Type::Class(owner.into())];
    locals.extend(method.params.iter().map(|(_, ty, _)| ty.clone()));
    let receiver = local(0, locals[0].clone());
    let mut cases = Vec::with_capacity(targets.len());
    for (class, id, is_async) in targets {
        let call = if is_async {
            let mut spawn_args = Vec::with_capacity(locals.len());
            spawn_args.push(Expr {
                ty: Type::Class(class.to_owned()),
                kind: E::AsInterface(Box::new(local(0, locals[0].clone()))),
            });
            spawn_args.extend(
                locals
                    .iter()
                    .enumerate()
                    .skip(1)
                    .map(|(i, t)| local(i, t.clone())),
            );
            Expr {
                ty: method.ret.clone(),
                kind: E::Builtin(
                    crate::hir::Builtin::Spawn { id, instance: true },
                    spawn_args,
                ),
            }
        } else {
            let args = locals
                .iter()
                .enumerate()
                .skip(1)
                .map(|(i, t)| local(i, t.clone()))
                .collect();
            Expr {
                ty: method.ret.clone(),
                kind: E::InstanceCall(id, Box::new(local(0, locals[0].clone())), args),
            }
        };
        let branch = if method.ret == Void {
            Stmt::Block(vec![Stmt::Expr(call), Stmt::Return(None)])
        } else {
            Stmt::Return(Some(call))
        };
        cases.push((class.to_owned(), branch));
    }
    Function {
        source: None,
        external: None,
        ffi: None,
        linker_section: None,
        separate_frame: false,
        ret: method.ret.clone(),
        param_count: locals.len(),
        locals,
        local_names: vec![],
        body: Stmt::TypeSwitch { receiver, cases },
    }
}
