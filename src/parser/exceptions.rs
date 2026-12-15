//! Exception statements and the direct throw form of expression-bodied methods.
use super::{Reader, parts};
use crate::ast::{Catch, StmtKind};
use anyhow::{Result, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    pub(super) fn throw_stmt(&self, node: Node) -> Result<StmtKind> {
        let value = match (node.kind(), parts(node).as_slice()) {
            ("throw_statement", [_, semi]) if semi.kind() == ";" => None,
            ("throw_statement", [_, value, semi]) if semi.kind() == ";" => Some(*value),
            ("throw_expression", [_, value]) => Some(*value),
            _ => return Err(self.unsupported(node)),
        };
        Ok(StmtKind::Throw(value.map(|n| self.expr(n)).transpose()?))
    }

    pub(super) fn try_stmt(&self, node: Node) -> Result<StmtKind> {
        let children = parts(node);
        let [_, body, clauses @ ..] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        if body.kind() != "block" || clauses.is_empty() {
            return Err(self.unsupported(node));
        }
        let body = Box::new(self.stmt(*body)?);
        let (clauses, finally) = match clauses {
            [rest @ .., last] if last.kind() == "finally_clause" => {
                let [_, block] = parts(*last)[..] else {
                    return Err(self.unsupported(*last));
                };
                if block.kind() != "block" {
                    return Err(self.unsupported(block));
                }
                (rest, Some(Box::new(self.stmt(block)?)))
            }
            _ => (clauses, None),
        };
        let mut catches = vec![];
        for (index, &clause) in clauses.iter().enumerate() {
            if clause.kind() != "catch_clause" {
                return Err(self.unsupported(clause));
            }
            let catch = self.catch_clause(clause)?;
            ensure!(
                catch.ty.is_some() || index + 1 == clauses.len(),
                "{}: error CSXX1003: an untyped catch must be the last handler",
                catch.loc
            );
            catches.push(catch);
        }
        Ok(StmtKind::Try {
            body,
            catches,
            finally,
        })
    }

    fn catch_clause(&self, node: Node) -> Result<Catch> {
        let (ty, name, block) = match parts(node).as_slice() {
            [_, block] => (None, None, *block),
            [_, decl, block] if decl.kind() == "catch_declaration" => {
                let (ty, name) = match parts(*decl).as_slice() {
                    [_, ty, _] => (*ty, None),
                    [_, ty, id, _] => (*ty, Some(self.local_name(*id)?)),
                    _ => return Err(self.unsupported(*decl)),
                };
                (Some(self.ty(ty, false)?), name, *block)
            }
            _ => return Err(self.unsupported(node)),
        };
        if block.kind() != "block" {
            return Err(self.unsupported(block));
        }
        Ok(Catch {
            loc: self.loc(node),
            ty,
            name,
            body: self.stmt(block)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::ast::{ExprKind as E, StmtKind as S, Type};
    use crate::parser::parse;
    use std::path::Path;

    #[test]
    fn typed_and_untyped_handlers_keep_rethrows_and_finally_blocks() {
        let file = parse(
            Path::new("Handlers.csxx"),
            "try { throw new System.Exception(); }
             catch (Demo.Failure e) { throw; }
             catch (Exception) {}
             catch {}
             finally { CleanUp(); }
             try {} finally {}
             class C { public int Fail() => throw new Exception(); }",
        )
        .unwrap();
        let S::Try {
            body,
            catches,
            finally,
        } = &file.top_level[0].kind
        else {
            panic!()
        };
        let S::Block(stmts) = &body.kind else {
            panic!()
        };
        assert!(
            matches!(&stmts[0].kind, S::Throw(Some(e)) if matches!(e.kind, E::NewInstance(..)))
        );
        assert_eq!(catches.len(), 3);
        assert_eq!(catches[0].ty, Some(Type::Struct("Demo.Failure".into())));
        assert_eq!(catches[0].name.as_deref(), Some("e"));
        assert!(
            matches!(&catches[0].body.kind, S::Block(stmts) if matches!(stmts[0].kind, S::Throw(None)))
        );
        assert!(catches[1].ty.is_some() && catches[1].name.is_none());
        assert!(catches[2].ty.is_none() && catches[2].name.is_none());
        assert!(finally.is_some());
        assert!(
            matches!(&file.top_level[1].kind, S::Try { catches, finally: Some(_), .. } if catches.is_empty())
        );
        assert!(matches!(
            file.classes[0].methods[0].body.kind,
            S::Throw(Some(_))
        ));
    }

    #[test]
    fn incomplete_try_handlers_and_filters_are_rejected() {
        for source in [
            "try {}",
            "try {} catch {} catch (Exception e) {}",
            "try {} catch (Exception e) when (true) {}",
            "try {} catch when (true) {}",
            "int x = throw new Exception();",
        ] {
            parse(Path::new("Handlers.csxx"), source).expect_err(source);
        }
    }
}
