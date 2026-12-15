//! Nominal, method-only interfaces. Dispatchers are ordinary typed functions,
//! so their calls participate in the same GC analysis as source calls.
use super::*;

#[derive(Default)]
pub(super) struct Contracts {
    pub(super) implementors: HashMap<String, Vec<(Loc, String)>>,
    pub(super) concrete: Vec<(Loc, String)>,
    pub(super) parents: HashMap<String, String>,
    pub(super) bases: HashMap<String, HashSet<String>>,
    pub(super) abstracts: HashSet<String>,
    pub(super) field_owners: HashMap<String, Vec<String>>,
    pub(super) virtuals: HashMap<usize, usize>,
}

impl Contracts {
    pub(super) fn is_interface(&self, name: &str) -> bool {
        self.implementors.contains_key(name)
    }

    pub(super) fn accepts(&self, target: &Type, source: &Type) -> bool {
        let (Type::Class(target), Type::Class(source)) = (target, source) else {
            return false;
        };
        self.bases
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
        let mut targets = vec![];
        for (loc, class) in &self.contracts.implementors[interface] {
            let Some((id, implementation)) =
                self.contracts.implementation(self.symbols, class, method)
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
        ret: method.ret.clone(),
        param_count: locals.len(),
        locals,
        body: Stmt::Block(body),
    }
}
