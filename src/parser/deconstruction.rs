//! Flat statement deconstruction. Run one instance method into private
//! output slots before converting or assigning any visible destination.
use super::{Reader, named, parts};
use crate::ast::{Expr, ExprKind as E, Loc, Qualifier, Stmt, StmtKind as S, Type};
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

enum Destination {
    Declare(Option<Type>, String),
    Assign(String, bool),
    Discard,
}

fn value(at: &Loc, name: String) -> Expr {
    Expr {
        loc: at.clone(),
        label: None,
        kind: E::Name(name),
        qualifier: None,
    }
}

impl Reader<'_> {
    // Expand into the surrounding scope so declarations remain in scope
    // after this statement, including at top level and in switch sections.
    pub(super) fn push_statement(&self, node: Node, output: &mut Vec<Stmt>) -> Result<()> {
        if self.try_unpack(node, output)? {
            return Ok(());
        }
        if node.kind() == "local_declaration_statement" {
            match parts(node).as_slice() {
                [decl, semi] if decl.kind() == "variable_declaration" && semi.kind() == ";" => {
                    return self.locals(*decl, output);
                }
                [mod_node, decl, semi]
                    if mod_node.kind() == "modifier"
                        && self.text(*mod_node) == "const"
                        && decl.kind() == "variable_declaration"
                        && semi.kind() == ";" =>
                {
                    return self.const_locals(*decl, output);
                }
                _ => {}
            }
        }
        output.push(self.stmt(node)?);
        Ok(())
    }

    pub(super) fn try_unpack(&self, node: Node, output: &mut Vec<Stmt>) -> Result<bool> {
        if !matches!(
            node.kind(),
            "local_declaration_statement" | "expression_statement"
        ) {
            return Ok(false);
        }
        if let [body, _] = parts(node).as_slice() {
            if node.kind() == "local_declaration_statement"
                && let [ty, declaration] = parts(*body)[..]
                && ty.kind() == "implicit_type"
                && let [pattern, eq, source] = parts(declaration)[..]
                && pattern.kind() == "tuple_pattern"
                && eq.kind() == "="
            {
                self.unpack(pattern, self.expr(source)?, false, output)?;
                return Ok(true);
            }
            if node.kind() == "expression_statement"
                && body.kind() == "assignment_expression"
                && let [pattern, eq, source] = parts(*body)[..]
                && pattern.kind() == "tuple_expression"
                && eq.kind() == "="
            {
                self.unpack(pattern, self.expr(source)?, false, output)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn destination(&self, item: Node) -> Result<Destination> {
        match item.kind() {
            "discard" => return Ok(Destination::Discard),
            "identifier" => return Ok(Destination::Declare(None, self.local_name(item)?)),
            "argument" => match parts(item).as_slice() {
                [arg] if arg.kind() == "declaration_expression" => {
                    let [ty, id] = parts(*arg)[..] else {
                        return Err(self.unsupported(item));
                    };
                    let ty = self.local_type(ty)?;
                    if self.text(id) == "_" && ty.is_none() {
                        return Ok(Destination::Discard);
                    }
                    // A typed discard still requires an implicit conversion.
                    let id = if self.text(id) == "_" {
                        format!("#discard{}", id.start_byte())
                    } else {
                        self.local_name(id)?
                    };
                    return Ok(Destination::Declare(ty, id));
                }
                [arg] if arg.kind() == "identifier" => {
                    return Ok(Destination::Assign(
                        self.ident(*arg)?,
                        self.text(*arg) == "_",
                    ));
                }
                _ => {}
            },
            _ => {}
        }
        bail!(
            "{}: error CSXX1002: use flat local names, declarations or discards in a deconstruction",
            self.loc(item)
        )
    }

    pub(super) fn foreach_unpack(&self, pattern: Node, source: Node, body: Node) -> Result<S> {
        let at = self.loc(pattern);
        let item = format!("#item{}", pattern.start_byte());
        let mut block = vec![];
        self.unpack(pattern, value(&at, item.clone()), true, &mut block)?;
        block.push(*self.embedded(body)?);
        Ok(S::ForEach(
            None,
            item,
            self.expr(source)?,
            Box::new(Stmt {
                loc: at,
                kind: S::Block(block),
            }),
        ))
    }

    pub(super) fn await_foreach_unpack(
        &self,
        node: Node,
        pattern: Node,
        source: Node,
        body: Node,
    ) -> Result<S> {
        let at = self.loc(pattern);
        let item = format!("#item{}", pattern.start_byte());
        let mut block = vec![];
        self.unpack(pattern, value(&at, item.clone()), true, &mut block)?;
        block.push(*self.embedded(body)?);
        self.await_foreach_stmt(
            node,
            None,
            item,
            self.expr(source)?,
            Stmt {
                loc: at,
                kind: S::Block(block),
            },
        )
    }

    pub(super) fn await_foreach_stmt(
        &self,
        node: Node,
        ty: Option<crate::ast::Type>,
        name: String,
        source: Expr,
        body: Stmt,
    ) -> Result<S> {
        let at = self.loc(node);
        let enum_id = format!("#ae{}", node.start_byte());
        let mk_expr = |kind| Expr {
            loc: at.clone(),
            label: None,
            qualifier: None,
            kind,
        };
        let get_enum = mk_expr(E::Invoke(
            Box::new(source),
            "GetAsyncEnumerator".into(),
            vec![],
        ));
        let move_next = mk_expr(E::Unary(
            "await".into(),
            Box::new(mk_expr(E::Invoke(
                Box::new(mk_expr(E::Name(enum_id.clone()))),
                "MoveNextAsync".into(),
                vec![],
            ))),
        ));
        let mut current = mk_expr(E::Member(
            Box::new(mk_expr(E::Name(enum_id.clone()))),
            "Current".into(),
        ));
        current.qualifier = Some(crate::ast::Qualifier::IterationElement);
        let loop_body = Stmt {
            loc: at.clone(),
            kind: S::Block(vec![
                Stmt {
                    loc: at.clone(),
                    kind: S::Local(ty, name, current),
                },
                body,
            ]),
        };
        let while_stmt = Stmt {
            loc: at.clone(),
            kind: S::While(move_next, Box::new(loop_body)),
        };
        let using_decl = Stmt {
            loc: at,
            kind: S::Using(None, enum_id, get_enum, crate::ast::Disposal::Async),
        };
        Ok(S::Block(super::using::scope(vec![using_decl, while_stmt])?))
    }

    fn unpack(
        &self,
        pattern: Node,
        source: Expr,
        iteration: bool,
        output: &mut Vec<Stmt>,
    ) -> Result<()> {
        let at = self.loc(pattern);
        let mut args = vec![];
        let mut assignments = vec![];
        for item in named(pattern) {
            let loc = self.loc(item);
            let slot = format!("#unpack{}", item.start_byte());
            args.push(Expr {
                loc: loc.clone(),
                label: None,
                kind: E::OutVar(None, slot.clone()),
                qualifier: None,
            });
            let mut rhs = value(&loc, slot);
            if iteration {
                rhs.qualifier = Some(Qualifier::IterationElement);
            }
            let kind = match self.destination(item)? {
                Destination::Declare(ty, name) => S::Local(ty, name, rhs),
                Destination::Assign(_, false) if iteration => bail!(
                    "{loc}: error CSXX1003: a foreach deconstruction must declare new iteration variables"
                ),
                Destination::Assign(name, ambiguous) => S::Expr(Expr {
                    loc: loc.clone(),
                    label: None,
                    kind: E::Assign(Box::new(value(&loc, name)), "=".into(), Box::new(rhs)),
                    qualifier: ambiguous.then_some(if iteration {
                        Qualifier::IterationDiscard
                    } else {
                        Qualifier::Deconstruction
                    }),
                }),
                Destination::Discard => continue,
            };
            assignments.push(Stmt { loc, kind });
        }
        ensure!(
            args.len() >= 2,
            "{at}: error CSXX1003: deconstruction needs at least two positions"
        );
        let call = Expr {
            loc: at.clone(),
            label: None,
            kind: E::Invoke(Box::new(source), "Deconstruct".into(), args),
            qualifier: Some(Qualifier::Deconstruction),
        };
        output.push(Stmt {
            loc: at,
            kind: S::Expr(call),
        });
        output.extend(assignments);
        Ok(())
    }
}
