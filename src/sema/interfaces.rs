//! Nominal, method-only interfaces. Dispatchers are ordinary typed functions,
//! so their calls participate in the same GC analysis as source calls.
use super::*;

#[derive(Default)]
pub(super) struct Contracts {
    pub(super) records: HashSet<String>,
    // A variant interface reuses the source implementation for the same
    // declaration slot. Do not add these edges to the nominal inference graph.
    variants: HashMap<String, HashSet<String>>,
    witness_bounds: HashMap<String, HashSet<Type>>,
    adapted: HashMap<String, HashMap<String, String>>,
    pub(super) witness_interfaces: HashMap<String, Vec<String>>,
    pub(super) implementors: HashMap<String, Vec<(Loc, String)>>,
    pub(super) concrete: Vec<(Loc, String)>,
    pub(super) parents: HashMap<String, String>,
    pub(super) bases: HashMap<String, HashSet<String>>,
    pub(super) abstracts: HashSet<String>,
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
    pub(super) fn convert(&self, loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
        if ty.memory_of(&value.ty) {
            return self.convert_memory(loc, value, ty);
        }
        if ty.view_of(&value.ty) {
            if value.ty.byte_view() {
                return Ok(spans::cast_view(value, ty));
            }
            let array = convert(loc, value, Type::Array(Box::new(Byte)))?;
            return Ok(spans::array_view(array, ty));
        }
        if self.contracts.accepts(&ty, &value.ty) {
            return Ok(Expr {
                ty,
                kind: E::AsInterface(Box::new(value)),
            });
        }
        convert(loc, value, ty)
    }

    pub(super) fn binary(&self, loc: &Loc, op: &str, mut lhs: Expr, mut rhs: Expr) -> Result<Expr> {
        let reference_op = op.strip_prefix("ref");
        let op = reference_op.unwrap_or(op);
        if matches!(op, "==" | "!=") {
            if self.contracts.accepts(&lhs.ty, &rhs.ty) {
                rhs = self.convert(loc, rhs, lhs.ty.clone())?;
            } else if self.contracts.accepts(&rhs.ty, &lhs.ty) {
                lhs = self.convert(loc, lhs, rhs.ty.clone())?;
            }
        }
        // Validate the ordinary operator even for an open type parameter.
        // Only strings and record classes need an explicit identity operator.
        let mut result = binary_with(loc, op, lhs, rhs, self.overflow)?;
        if reference_op.is_some()
            && let E::Binary(operator, left, _) = &mut result.kind
            && (left.ty == Type::String
                || matches!(&left.ty, Type::Class(name) if self.contracts.records.contains(name)))
        {
            operator.insert_str(0, "ref");
        }
        Ok(result)
    }

    pub(super) fn dispatcher(self) -> Result<Function> {
        let interface = &self.definition.class;
        let method = &self.definition.method;
        let mut targets = vec![];
        for (loc, class) in &self.contracts.implementors[interface] {
            if class.starts_with('<') {
                continue;
            }
            let source = if let Some(owner) = self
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
                source
            } else {
                method
            };
            let Some((id, implementation)) =
                self.contracts.implementation(self.symbols, class, source)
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
                targets.push((class.as_str(), id));
            }
        }
        Ok(dispatch(interface, method, targets))
    }
}

pub(super) fn dispatch(owner: &str, method: &Method, targets: Vec<(&str, usize)>) -> Function {
    let mut locals = vec![Type::Class(owner.into())];
    locals.extend(method.params.iter().map(|(_, ty, _)| ty.clone()));
    let mut body = vec![];
    for (class, id) in targets {
        let receiver = || Box::new(local(0, locals[0].clone()));
        let test = Expr {
            ty: Bool,
            kind: E::IsInstance(receiver(), class.to_owned()),
        };
        let args = locals
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, t)| local(i, t.clone()))
            .collect();
        let call = Expr {
            ty: method.ret.clone(),
            kind: E::InstanceCall(id, receiver(), args),
        };
        let branch = if method.ret == Void {
            Stmt::Block(vec![Stmt::Expr(call), Stmt::Return(None)])
        } else {
            Stmt::Return(Some(call))
        };
        body.push(Stmt::If(test, Box::new(branch), None));
    }
    // All possible non-null receivers are known at compile time.
    body.push(Stmt::Unreachable);
    Function {
        source: None,
        external: None,
        separate_frame: false,
        ret: method.ret.clone(),
        param_count: locals.len(),
        locals,
        body: Stmt::Block(body),
    }
}
