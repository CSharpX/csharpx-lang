//! Explicit managed exceptions. Each handler keeps the original object for
//! rethrow even when the user assigns another value to the catch variable.
use super::*;
use crate::stdlib::EXCEPTION;

impl Checker<'_> {
    pub(super) fn throw_statement(&mut self, loc: &Loc, value: Option<&ast::Expr>) -> Result<Stmt> {
        let value = match value {
            Some(value) => self.value_as(value, Type::Class(EXCEPTION.into()))?,
            None => {
                let slot = self.catch_slot.ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2022: rethrow requires an enclosing catch")
                })?;
                local(slot, self.locals[slot].clone())
            }
        };
        Ok(Stmt::Throw(value))
    }

    pub(super) fn try_statement(
        &mut self,
        body: &ast::Stmt,
        catches: &[ast::Catch],
        finally: Option<&ast::Stmt>,
    ) -> Result<(Stmt, bool)> {
        let (body, mut exits) = self.stmt(body)?;
        let mut handlers = vec![];
        let mut seen = Vec::<String>::new();
        let mut catch_all = false;
        for handler in catches {
            let loc = &handler.loc;
            let name = match &handler.ty {
                Some(Type::Class(name)) if self.contracts.derives(name, EXCEPTION) => name.as_str(),
                None => EXCEPTION,
                _ => bail!(
                    "{loc}: error CSXX2022: catch requires System.Exception or a derived class"
                ),
            };
            ensure!(
                !catch_all && !seen.iter().any(|first| self.contracts.derives(name, first)),
                "{loc}: error CSXX2022: exception type '{name}' is already handled"
            );
            seen.push(name.into());
            catch_all = name == EXCEPTION;
            let mut classes = vec![];
            if !catch_all {
                // Include the declared tag even for an abstract class. An empty
                // tag list represents a catch-all in the native emitter.
                classes.push(name.to_owned());
                classes.extend(
                    self.contracts
                        .concrete
                        .iter()
                        .filter(|(_, c)| c != name && self.contracts.derives(c, name))
                        .map(|(_, c)| c.clone()),
                );
            }
            self.scopes.push(Scope::default());
            let slot = self.locals.len();
            let ty = Type::Class(name.into());
            self.locals.push(ty.clone());
            let previous = self.catch_slot.replace(slot);
            let mut statements = vec![];
            if let Some(var) = &handler.name {
                let id = self.declare(loc, var, ty.clone())?;
                statements.push(Stmt::Expr(store(id, local(slot, ty))));
            }
            let (statement, ends) = self.stmt(&handler.body)?;
            statements.push(statement);
            self.scopes.pop();
            self.catch_slot = previous;
            exits &= ends;
            handlers.push(crate::hir::Catch {
                slot,
                classes,
                body: Stmt::Block(statements),
            });
        }
        let cleanup = if let Some(block) = finally {
            let previous = self.finally_loop.replace(self.loop_depth);
            let outer = self.catch_slot.take();
            let (cleanup, ends) = self.stmt(block)?;
            exits |= ends;
            self.catch_slot = outer;
            self.finally_loop = previous;
            Some(Box::new(cleanup))
        } else {
            None
        };
        Ok((
            Stmt::Try {
                body: Box::new(body),
                catches: handlers,
                finally: cleanup,
            },
            exits,
        ))
    }
}
