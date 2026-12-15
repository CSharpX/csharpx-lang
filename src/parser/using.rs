//! Lower synchronous using into a local and a protected region before
//! binding. Initializers run outside their own cleanup and inside earlier ones.
use super::{Reader, parts};
use crate::ast::{Expr, ExprKind as E, Loc, Stmt, StmtKind as S};
use anyhow::{Result, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    pub(super) fn using_local(&self, node: Node) -> Result<S> {
        let S::Local(ty, name, init) = self.local(node)? else {
            anyhow::bail!(
                "{}: error CSXX1003: using requires an initializer",
                self.loc(node)
            );
        };
        Ok(S::Using(ty, name, init))
    }

    pub(super) fn using_statement(&self, node: Node) -> Result<S> {
        let [kw, _, resource, _, body] = parts(node)[..] else {
            return Err(self.unsupported(node));
        };
        if kw.kind() != "using" {
            return Err(self.unsupported(node));
        }
        let kind = if resource.kind() == "variable_declaration" {
            self.using_local(resource)?
        } else {
            S::Using(
                None,
                format!("#using{}", resource.start_byte()),
                self.expr(resource)?,
            )
        };
        let decl = Stmt {
            loc: self.loc(resource),
            kind,
        };
        Ok(S::Block(scope(vec![decl, *self.embedded(body)?])?))
    }
}

fn cleanup(loc: &Loc, name: &str, rest: Vec<Stmt>) -> Stmt {
    let expr = |kind| Expr {
        loc: loc.clone(),
        kind,
        qualifier: None,
    };
    let stmt = |kind| Stmt {
        loc: loc.clone(),
        kind,
    };
    let target = || Box::new(expr(E::Name(name.into())));
    let test = expr(E::Binary("!=".into(), target(), Box::new(expr(E::Null))));
    let call = expr(E::Invoke(target(), "Dispose".into(), vec![]));
    let guard = stmt(S::If(test, Box::new(stmt(S::Expr(call))), None));
    stmt(S::Try {
        body: Box::new(stmt(S::Block(rest))),
        catches: vec![],
        finally: Some(Box::new(stmt(S::Block(vec![guard])))),
    })
}

pub(super) fn scope(mut items: Vec<Stmt>) -> Result<Vec<Stmt>> {
    // Limit generated nesting just as the parser limits explicit try blocks.
    let mut depth = 0;
    for i in (0..items.len()).rev() {
        if matches!(items[i].kind, S::Using(..)) {
            depth += 1;
            ensure!(
                depth <= 64,
                "{}: error CSXX1003: too many using declarations in one block",
                items[i].loc
            );
            let rest = items.split_off(i + 1);
            let S::Using(_, name, _) = &items[i].kind else {
                unreachable!()
            };
            items.push(cleanup(&items[i].loc, name, rest));
        }
    }
    Ok(items)
}
