//! Bind visibility before generic expansion. A public descendant of a
//! private type cannot be named outside the private type's lexical scope.
use super::{File, Loc, Result, SourceSymbols, Type, ancestors, ast, qualify};
use crate::ast::Access;
use anyhow::ensure;
use std::collections::HashMap;

#[derive(Clone, Copy)]
enum Audience<'a> {
    Public,
    Assembly,
    Inside(&'a str),
}

// Remove the synthetic arity and static member table suffixes in diagnostics.
fn spelling(symbol: &str) -> String {
    symbol
        .split('.')
        .map(|part| part.split('#').next().unwrap_or(part))
        .collect::<Vec<_>>()
        .join(".")
}

impl SourceSymbols {
    pub(super) fn collect_access(&mut self, units: &[File]) -> Result<()> {
        let mut declarations = HashMap::new();
        for file in units {
            // Only names containing a dot *before* qualification are nested.
            let classes = file
                .classes
                .iter()
                .filter(|c| !c.name.is_empty() && ast::struct_owner(&c.name).is_none())
                .map(|c| (&c.name, c.type_params.len(), c.declared_access, &c.loc));
            let structs = file
                .structs
                .iter()
                .map(|s| (&s.name, s.type_params.len(), s.declared_access, &s.loc));
            let enums = file
                .enums
                .iter()
                .map(|e| (&e.name, 0, e.declared_access, &e.loc));
            for (name, arity, access, loc) in classes.chain(structs).chain(enums) {
                if name.starts_with('#') {
                    continue;
                }
                let symbol = self.symbol(qualify(&file.namespace, name), arity);
                let (nested, prior) = declarations
                    .entry(symbol)
                    .or_insert((name.contains('.'), None));
                if let Some(explicit) = access {
                    ensure!(
                        !*nested || prior.is_none_or(|x| x == explicit),
                        "{loc}: error CSXX2002: conflicting accessibility on partial type '{name}'"
                    );
                    *prior = Some(explicit);
                }
            }
        }
        for (symbol, (nested, access)) in declarations {
            if !nested {
                if access != Some(Access::Public) {
                    self.internal_roots.insert(symbol);
                }
            } else if access == Some(Access::Internal) {
                self.internal_types.insert(symbol);
            } else if access.unwrap_or_default() == Access::Private {
                self.private_types.insert(symbol);
            }
        }
        Ok(())
    }

    fn boundary<'a>(&self, symbol: &'a str) -> Option<&'a str> {
        if self.private_types.is_empty() {
            return None;
        }
        let symbol = symbol.strip_suffix("#members").unwrap_or(symbol);
        ancestors(symbol)
            .find(|s| self.private_types.contains(*s))?
            .rsplit_once('.')
            .map(|(owner, _)| owner)
    }

    pub(super) fn type_visible(&self, from: Option<&str>, symbol: &str) -> bool {
        self.boundary(symbol).is_none_or(|owner| {
            from.is_some_and(|path| ancestors(path).any(|scope| scope == owner))
        })
    }

    pub(super) fn check_type_access(
        &self,
        loc: &Loc,
        from: Option<&str>,
        symbol: &str,
    ) -> Result<()> {
        ensure!(
            self.type_visible(from, symbol),
            "{loc}: error CSXX2017: nested type '{}' is inaccessible",
            spelling(symbol)
        );
        Ok(())
    }

    fn audience<'a>(&self, owner: &'a str, member: Access) -> Audience<'a> {
        let owner = owner.strip_suffix("#members").unwrap_or(owner);
        if member == Access::Private {
            Audience::Inside(owner)
        } else if let Some(scope) = self.boundary(owner) {
            Audience::Inside(scope)
        } else if member == Access::Internal
            || ancestors(owner)
                .any(|p| self.internal_roots.contains(p) || self.internal_types.contains(p))
        {
            Audience::Assembly
        } else {
            Audience::Public
        }
    }

    // Every caller of a visible member needs access to the entire signature,
    // including type arguments, tuple elements, array and reference targets.
    fn signature(&self, loc: &Loc, audience: Audience<'_>, ty: &Type) -> Result<()> {
        let symbol = match ty {
            Type::Task(t)
            | Type::Annotated(t)
            | Type::Matrix(t, _)
            | Type::Array(t)
            | Type::Pointer(t)
            | Type::ByRef(t, _) => return self.signature(loc, audience, t),
            Type::Generic(name, args) => {
                for arg in args {
                    self.signature(loc, audience, arg)?;
                }
                name
            }
            Type::Enum(t) => &t.name,
            Type::Struct(name) | Type::Class(name) => name,
            _ => return Ok(()),
        };
        let visible = match audience {
            Audience::Inside(scope) => self.type_visible(Some(scope), symbol),
            Audience::Assembly => self.boundary(symbol).is_none(),
            Audience::Public => {
                self.boundary(symbol).is_none()
                    && !ancestors(symbol).any(|s| self.internal_types.contains(s))
            }
        };
        ensure!(
            visible,
            "{loc}: error CSXX2017: inconsistent accessibility, type '{}' is less accessible than its declaration",
            spelling(symbol)
        );
        Ok(())
    }

    pub(super) fn check_signatures(&self, units: &[File]) -> Result<()> {
        for unit in units {
            for s in &unit.structs {
                for (i, (loc, ty, _)) in s.fields.iter().enumerate() {
                    let access = s.stored_field(i).map_or(Access::Public, |a| a.0);
                    self.signature(loc, self.audience(&s.name, access), ty)?;
                }
                for rule in &s.rules {
                    for ty in &rule.bounds {
                        self.signature(&s.loc, self.audience(&s.name, Access::Public), ty)?;
                    }
                }
            }
            for c in &unit.classes {
                let scope = self.audience(&c.name, Access::Public);
                for (loc, base) in &c.interfaces {
                    self.signature(loc, scope, base)?;
                }
                for rule in &c.rules {
                    for ty in &rule.bounds {
                        self.signature(&c.loc, scope, ty)?;
                    }
                }
                for field in &c.fields {
                    self.signature(&field.loc, self.audience(&c.name, field.access), &field.ty)?;
                }
                for m in &c.methods {
                    let audience = self.audience(&c.name, m.access);
                    self.signature(&m.loc, audience, &m.ret)?;
                    for (loc, ty, _) in &m.params {
                        self.signature(loc, audience, ty)?;
                    }
                    for rule in &m.rules {
                        for ty in &rule.bounds {
                            self.signature(&m.loc, audience, ty)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
