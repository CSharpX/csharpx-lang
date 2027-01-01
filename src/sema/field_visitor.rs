//! Opt-in AOT field enumeration on virtual instance methods. A generated
//! override runs inside the declaring type, so its private fields are read
//! using ordinary typed expressions with no new access privileges.
use super::interfaces::Contracts;
use crate::ast::{
    Access, Class, Dispatch, Expr, ExprKind as E, File, Loc, Method, Stmt, StmtKind as S, Type,
};
use anyhow::{Result, ensure};
use std::collections::HashMap;

struct Visitor {
    template: Method,
    callback: String,
    accepted: Vec<String>,
}

fn specification(class: &Class, method: &Method, callback: &str) -> Result<Visitor> {
    ensure!(
        !class.interface
            && !class.static_class
            && method.instance
            && method.dispatch == Dispatch::Virtual
            && method.ret == Type::Void
            && method.params.is_empty()
            && method.type_params.is_empty()
            && method.contracts.is_empty()
            && !method.is_async
            && (matches!(method.body.kind, S::Empty)
                || matches!(&method.body.kind, S::Block(items) if items.is_empty())),
        "{}: error CSXX1003: [CSharpX.VisitFields] requires an empty parameterless virtual void method",
        method.loc
    );
    let mut accepted = vec![];
    for m in class.methods.iter().filter(|m| m.name == callback) {
        if m.access != Access::Private
            && m.instance
            && m.ret == Type::Void
            && m.type_params.is_empty()
            && !m.is_params
            && let [(_, Type::String, _), (_, Type::Class(target), _)] = m.params.as_slice()
        {
            accepted.push(target.clone());
        } else {
            anyhow::bail!(
                "{}: error CSXX1003: field callback '{callback}' must be an accessible void instance method taking (string, class)",
                m.loc
            );
        }
    }
    ensure!(
        !accepted.is_empty(),
        "{}: error CSXX1003: no matching field callback '{callback}' on '{}'",
        method.loc,
        class.name
    );
    Ok(Visitor {
        template: method.clone(),
        callback: callback.to_owned(),
        accepted,
    })
}

fn expr(loc: &Loc, kind: E) -> Expr {
    Expr {
        loc: loc.clone(),
        kind,
        label: None,
        qualifier: None,
    }
}

fn invoke(loc: &Loc, receiver: E, name: &str, args: Vec<Expr>) -> Stmt {
    let invoke = E::Invoke(Box::new(expr(loc, receiver)), name.to_owned(), args);
    Stmt {
        loc: loc.clone(),
        kind: S::Expr(expr(loc, invoke)),
    }
}

impl Visitor {
    fn emit(&self, class: &mut Class, contracts: &Contracts, root: bool) -> Result<()> {
        let mut calls = vec![];
        let name = &self.template.name;
        if !root {
            // A hidden callback could silently collect a different set of
            // fields. Require one inherited contract for the entire family.
            ensure!(
                !class
                    .methods
                    .iter()
                    .any(|m| (m.name == *name && m.params.is_empty()) || m.name == self.callback),
                "{}: error CSXX1003: cannot replace generated visitor '{name}' or field callback '{}' in '{}'",
                class.loc,
                self.callback,
                class.name
            );
        }
        for f in &class.fields {
            if f.is_static || f.is_const || f.property {
                continue;
            }
            let Type::Class(ty) = &f.ty else { continue };
            if !self
                .accepted
                .iter()
                .any(|target| contracts.derives(ty, target))
            {
                continue;
            }
            let value = E::Member(Box::new(expr(&f.loc, E::This)), f.name.clone());
            calls.push(invoke(
                &f.loc,
                E::This,
                &self.callback,
                vec![expr(&f.loc, E::String(f.name.clone())), expr(&f.loc, value)],
            ));
        }
        if calls.is_empty() {
            return Ok(());
        }
        if root {
            let method = class
                .methods
                .iter_mut()
                .find(|m| m.name == *name && m.visit_fields.is_some())
                .unwrap();
            method.body.kind = S::Block(calls);
        } else {
            calls.insert(0, invoke(&class.loc, E::Base, name, vec![]));
            class.methods.push(Method {
                hides_base: false,
                overload_priority: 0,
                loc: class.loc.clone(),
                name: name.clone(),
                access: self.template.access,
                dispatch: Dispatch::Override,
                instance: true,
                ret: Type::Void,
                body: Stmt {
                    loc: class.loc.clone(),
                    kind: S::Block(calls),
                },
                ..Default::default()
            });
        }
        Ok(())
    }
}

pub(super) fn synthesize(files: &mut [File], contracts: &Contracts) -> Result<()> {
    let mut visitors = HashMap::<String, Vec<Visitor>>::new();
    for c in files.iter().flat_map(|f| &f.classes) {
        for m in &c.methods {
            if let Some(target) = &m.visit_fields {
                visitors
                    .entry(c.name.clone())
                    .or_default()
                    .push(specification(c, m, target)?);
            }
        }
    }
    if visitors.is_empty() {
        return Ok(());
    }
    for c in files.iter_mut().flat_map(|f| &mut f.classes) {
        let owner = c.name.clone();
        for ancestor in contracts.chain(&owner) {
            if let Some(specs) = visitors.get(ancestor) {
                for v in specs {
                    v.emit(c, contracts, ancestor == owner)?;
                }
            }
        }
    }
    Ok(())
}
