//! Enum declarations preserve member locations and constant expressions.
//! Evaluation happens after all type names are known.
use super::{Reader, named, parts};
use crate::ast::{Access, EnumDecl, EnumRepr};
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    pub(super) fn enum_decl(&self, node: Node) -> Result<EnumDecl> {
        let id = self.field(node, "name")?;
        let name = self.ident(id)?;
        let mut access = None;
        let mut repr = EnumRepr::Int;
        let mut flags = false;
        for child in named(node) {
            match child.kind() {
                "modifier" if access.is_none() => {
                    access = Some(match self.text(child) {
                        "public" => Access::Public,
                        "internal" => Access::Internal,
                        "private"
                            if node
                                .parent()
                                .and_then(|p| p.parent())
                                .is_some_and(|parent| parent.kind() == "class_declaration") =>
                        {
                            Access::Private
                        }
                        _ => return Err(self.unsupported(child)),
                    });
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
                    repr = match self.text(base) {
                        "sbyte" | "System.SByte" => EnumRepr::SByte,
                        "byte" | "System.Byte" => EnumRepr::Byte,
                        "short" | "System.Int16" => EnumRepr::Short,
                        "ushort" | "System.UInt16" => EnumRepr::UShort,
                        "int" | "System.Int32" => EnumRepr::Int,
                        "uint" | "System.UInt32" => EnumRepr::UInt,
                        "long" | "System.Int64" => EnumRepr::Long,
                        "ulong" | "System.UInt64" => EnumRepr::ULong,
                        _ => bail!(
                            "{}: error CSXX1002: supported enum underlying types are sbyte, byte, short, ushort, int, uint, long and ulong",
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
            declared_access: access,
            loc: self.loc(id),
            name,
            repr,
            flags,
            members,
        })
    }
}
