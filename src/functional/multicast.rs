//! Immutable multicast lists. Only programs using delegate operations need
//! metadata dispatchers. The ordinary class layout keeps every entry traced.
use super::*;

const OPS: &str = "#Delegate";
fn helper(at: &Loc, method: &str, types: Vec<Type>, args: Vec<Expr>) -> Expr {
    expr(at, E::GenericCall(format!("{OPS}.{method}"), types, args))
}
fn returning(value: Expr) -> Stmt {
    Stmt {
        loc: value.loc.clone(),
        kind: S::Return(Some(value)),
    }
}
fn getter(value: Expr, name: &str, ty: Type) -> Method {
    let mut method = invoke(&value.loc.clone(), vec![], ty, returning(value));
    method.name = name.into();
    method
}
fn array(ty: &Type) -> Type {
    Type::Array(Box::new(ty.clone()))
}

pub(super) fn metadata(
    c: &mut Class,
    delegate: &Type,
    key: String,
    receiver: Option<Expr>,
    chain: bool,
) {
    let at = &c.loc;
    let identity = match receiver {
        Some(target) => expr(at, E::Call("#identity".into(), vec![target])),
        None => expr(at, E::Integer("0L".into())),
    };
    let list = if chain {
        helper(at, "Copy", vec![delegate.clone()], vec![name(at, "Items")])
    } else {
        expr(
            at,
            E::NewArray(Some(delegate.clone()), None, vec![expr(at, E::This)]),
        )
    };
    c.methods.extend([
        getter(expr(at, E::String(key)), "#method", Type::String),
        getter(identity, "#target", Type::Long),
        getter(list, "GetInvocationList", array(delegate)),
    ]);
}

// Declare the compiler-only slots on each delegate interface, or discard the
// unused generated implementations if no code inspects an invocation list.
pub(super) fn finish(files: &mut [File]) {
    let enabled = files.iter().flat_map(|f| &f.classes).any(|c| c.name == OPS);
    for c in files.iter_mut().flat_map(|f| &mut f.classes) {
        if !enabled {
            if c.name.contains("#lambda")
                && !c.name.ends_with("#iter")
                && !c.name.ends_with("#worker")
            {
                c.methods.truncate(1);
            }
        } else if c.delegate {
            let ty = named(
                &c.name,
                c.type_params.iter().cloned().map(Type::Struct).collect(),
            );
            for (id, ret) in [
                ("#method", Type::String),
                ("#target", Type::Long),
                ("GetInvocationList", array(&ty)),
            ] {
                let mut m = invoke(
                    &c.loc,
                    vec![],
                    ret,
                    Stmt {
                        loc: c.loc.clone(),
                        kind: S::Empty,
                    },
                );
                m.name = id.into();
                c.methods.push(m);
            }
        }
    }
}

impl Context<'_> {
    pub(super) fn enable_delegates(&mut self) -> Result<()> {
        if self.generated.iter().any(|c| c.name == OPS) {
            return Ok(());
        }
        let mut units = crate::parser::parse_units(
            std::path::Path::new("stdlib/Delegates.csxx"),
            include_str!("../../stdlib/Delegates.csxx"),
        )?;
        let mut ops = units[0].classes.remove(0);
        ops.name = OPS.into();
        // The two hidden getters are inaccessible to source code. Only the
        // comparison helper compares identity tokens, never the program.
        let same = ops.methods.iter_mut().find(|m| m.name == "Same").unwrap();
        let at = &same.loc;
        let same_value = |getter: &str| {
            let read = |arg: &str| {
                Box::new(expr(
                    at,
                    E::Invoke(Box::new(name(at, arg)), getter.to_owned(), vec![]),
                ))
            };
            Box::new(expr(at, E::Binary("==".into(), read("a"), read("b"))))
        };
        same.body = returning(expr(
            at,
            E::Binary("&&".into(), same_value("#method"), same_value("#target")),
        ));
        self.generated.push(ops);
        Ok(())
    }

    pub(super) fn delegate_op(
        &mut self,
        at: &Loc,
        ty: &Type,
        op: &str,
        left: Expr,
        right: Expr,
    ) -> Result<Expr> {
        self.enable_delegates()?;
        let ty = plain(ty);
        if matches!(op, "==" | "!=") {
            let eq = helper(at, "Equal", vec![ty.clone()], vec![left, right]);
            return Ok(if op == "==" {
                eq
            } else {
                expr(at, E::Unary("!".into(), Box::new(eq)))
            });
        }
        let mut c = class(at, format!("#chain{}", self.next()));
        c.type_params = self.type_params.to_vec();
        c.fields.push(field(at, "Items".into(), array(ty)));
        c.interfaces.push((at.clone(), ty.clone()));
        let (inputs, ret) = self.catalog.signature(ty).unwrap();
        let params: Vec<_> = inputs
            .into_iter()
            .enumerate()
            .map(|(i, t)| (at.clone(), t, format!("#a{i}")))
            .collect();
        let index = || name(at, "#index");
        let call = || {
            let entry = expr(at, E::Index(Box::new(name(at, "Items")), Box::new(index())));
            expr(
                at,
                E::Invoke(
                    Box::new(entry),
                    "Invoke".into(),
                    params.iter().map(|p| name(at, &p.2)).collect(),
                ),
            )
        };
        let stmt = |kind| Stmt {
            loc: at.clone(),
            kind,
        };
        let next = expr(at, E::Increment(Box::new(index()), true, false));
        let end = expr(
            at,
            E::Binary(
                "-".into(),
                Box::new(member(name(at, "Items"), "Length")),
                Box::new(expr(at, E::Integer("1".into()))),
            ),
        );
        let test = expr(at, E::Binary("<".into(), Box::new(index()), Box::new(end)));
        let last = if ret == Type::Void {
            stmt(S::Expr(call()))
        } else {
            returning(call())
        };
        let body = stmt(S::Block(vec![
            stmt(S::Local(
                Some(Type::Int),
                "#index".into(),
                expr(at, E::Integer("0".into())),
            )),
            stmt(S::For(
                None,
                Some(test),
                Some(next),
                Box::new(stmt(S::Expr(call()))),
            )),
            last,
        ]));
        c.methods.push(invoke(at, params, ret, body));
        metadata(&mut c, ty, String::new(), None, true);
        let chain = named(
            &c.name,
            c.type_params.iter().cloned().map(Type::Struct).collect(),
        );
        self.generated.push(c);
        let value = expr(at, E::NewInstance(chain.clone(), vec![], vec![]));
        let method = if op.starts_with('+') {
            "Combine"
        } else {
            "Remove"
        };
        Ok(helper(
            at,
            method,
            vec![ty.clone(), chain],
            vec![left, right, value],
        ))
    }
}
