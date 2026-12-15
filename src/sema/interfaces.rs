//! Nominal, method-only interfaces. Dispatchers are ordinary typed functions,
//! so their calls participate in the same GC analysis as source calls.
use super::*;

#[derive(Default)]
pub(super) struct Contracts {
    // Each implementation list follows source order for deterministic IR.
    implementors: HashMap<String, Vec<(Loc, String)>>,
    // Conversion checks can query a class directly even for large arrays
    // containing many different implementations of the same interface.
    interfaces: HashMap<String, HashSet<String>>,
}

impl Contracts {
    pub(super) fn collect(files: &[ast::File]) -> Result<Self> {
        let classes = || files.iter().flat_map(|f| &f.classes);
        let mut contracts = Self::default();
        for class in classes().filter(|c| c.interface) {
            contracts.implementors.insert(class.name.clone(), vec![]);
        }
        for class in classes().filter(|c| !c.interfaces.is_empty()) {
            let seen = contracts.interfaces.entry(class.name.clone()).or_default();
            for (loc, ty) in &class.interfaces {
                let Type::Class(name) = ty else {
                    bail!("{loc}: error CSXX2018: expected an interface, found '{ty}'");
                };
                ensure!(
                    !class.static_class && !class.interface,
                    "{loc}: error CSXX2018: only instance classes can implement interfaces"
                );
                ensure!(
                    seen.insert(name.clone()),
                    "{loc}: error CSXX2018: duplicate interface '{name}'"
                );
                let classes = contracts.implementors.get_mut(name).ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2018: expected an interface, found '{name}'")
                })?;
                classes.push((loc.clone(), class.name.clone()));
            }
        }
        Ok(contracts)
    }

    pub(super) fn is_interface(&self, name: &str) -> bool {
        self.implementors.contains_key(name)
    }

    pub(super) fn accepts(&self, target: &Type, source: &Type) -> bool {
        let (Type::Class(target), Type::Class(source)) = (target, source) else {
            return false;
        };
        self.interfaces
            .get(source)
            .is_some_and(|interfaces| interfaces.contains(target))
    }
}

impl Checker<'_> {
    pub(super) fn convert(&self, loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
        if self.contracts.accepts(&ty, &value.ty) {
            return Ok(Expr {
                ty,
                kind: E::AsInterface(Box::new(value)),
            });
        }
        convert(loc, value, ty)
    }

    pub(super) fn binary(&self, loc: &Loc, op: &str, mut lhs: Expr, mut rhs: Expr) -> Result<Expr> {
        if matches!(op, "==" | "!=") {
            if self.contracts.accepts(&lhs.ty, &rhs.ty) {
                rhs = self.convert(loc, rhs, lhs.ty.clone())?;
            } else if self.contracts.accepts(&rhs.ty, &lhs.ty) {
                lhs = self.convert(loc, lhs, rhs.ty.clone())?;
            }
        }
        binary(loc, op, lhs, rhs)
    }

    pub(super) fn dispatcher(self) -> Result<Function> {
        let interface = &self.definition.class;
        let method = &self.definition.method;
        let mut body = vec![];
        for (loc, class) in &self.contracts.implementors[interface] {
            let Some(&(id, implementation)) =
                self.symbols.get(&(class, &method.name)).and_then(|group| {
                    group.iter().find(|(_, m)| {
                        m.params
                            .iter()
                            .map(|p| &p.1)
                            .eq(method.params.iter().map(|p| &p.1))
                    })
                })
            else {
                bail!(
                    "{loc}: error CSXX2018: '{class}' does not implement '{}'",
                    overloads::signature(interface, method)
                );
            };
            ensure!(
                implementation.instance
                    && implementation.access == ast::Access::Public
                    && implementation.ret == method.ret,
                "{}: error CSXX2018: '{class}.{}' must be a public instance method matching '{}'",
                implementation.loc,
                method.name,
                overloads::signature(interface, method)
            );
            let receiver = || Box::new(local(0, self.locals[0].clone()));
            let test = Expr {
                ty: Bool,
                kind: E::IsInstance(receiver(), class.clone()),
            };
            let args = self
                .locals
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
        Ok(Function {
            source: None,
            external: None,
            ret: method.ret.clone(),
            param_count: self.locals.len(),
            locals: self.locals,
            body: Stmt::Block(body),
        })
    }
}
