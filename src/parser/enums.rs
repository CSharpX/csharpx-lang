//! Enum declarations preserve member locations and constant expressions.
//! Evaluation happens after all type names are known.
use super::{Reader, named, parts};
use crate::ast::EnumDecl;
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    pub(super) fn enum_decl(&self, node: Node) -> Result<EnumDecl> {
        let id = self.field(node, "name")?;
        let name = self.ident(id)?;
        let mut access = false;
        let mut wide = false;
        let mut flags = false;
        for child in named(node) {
            match child.kind() {
                "modifier" if !access && matches!(self.text(child), "public" | "internal") => {
                    access = true
                }
                "attribute_list" if !flags => {
                    let [_, attr, _] = parts(child)[..] else {
                        return Err(self.unsupported(child));
                    };
                    let [attribute] = parts(attr)[..] else {
                        return Err(self.unsupported(attr));
                    };
                    let spelling = self.callee(attribute)?;
                    ensure!(
                        matches!(
                            spelling.as_str(),
                            "Flags" | "FlagsAttribute" | "System.Flags" | "System.FlagsAttribute"
                        ),
                        "{}: error CSXX1002: only the Flags attribute is supported on enums",
                        self.loc(child)
                    );
                    flags = true;
                }
                "base_list" => {
                    let [_, base] = parts(child)[..] else {
                        return Err(self.unsupported(child));
                    };
                    wide = match self.text(base) {
                        "int" => false,
                        "long" => true,
                        _ => bail!(
                            "{}: error CSXX1002: only int and long enum underlying types are supported",
                            self.loc(base)
                        ),
                    };
                }
                "identifier" | "enum_member_declaration_list" => {}
                _ => return Err(self.unsupported(child)),
            }
        }
        let mut members = vec![];
        for entry in named(self.field(node, "body")?) {
            let member = self.field(entry, "name")?;
            let initializer = match parts(entry).as_slice() {
                [_] => None,
                [_, eq, value] if eq.kind() == "=" => Some(self.expr(*value)?),
                _ => return Err(self.unsupported(entry)),
            };
            members.push((self.loc(member), self.ident(member)?, initializer));
        }
        Ok(EnumDecl {
            loc: self.loc(id),
            name,
            wide,
            flags,
            members,
        })
    }
}
