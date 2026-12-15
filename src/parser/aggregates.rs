//! Syntax shared by array declarations, array creation and struct members.
use super::{Reader, named, parts};
use crate::ast::{ExprKind, Struct, Type};
use anyhow::{Result, bail};
use tree_sitter::Node;

// 'this' is anonymous in the C# grammar and can occur as an initializer
// element. Retain it by skipping just the delimiters and separators.
fn initializer_elements(node: Node) -> impl Iterator<Item = Node> {
    parts(node)
        .into_iter()
        .filter(|n| !matches!(n.kind(), "{" | "}" | "[" | "]" | ","))
}

impl Reader<'_> {
    // Declarations and allocations both have an array_type node. Keep the
    // optional size so callers can validate where an expression is allowed.
    pub(super) fn array_type<'t>(&self, node: Node<'t>) -> Result<(Type, Option<Node<'t>>)> {
        let element = self.field(node, "type")?;
        let rank = self.field(node, "rank")?;
        let size = match parts(rank).as_slice() {
            [_, _] => None,
            [_, size, _] if size.is_named() => Some(*size),
            _ => return Err(self.unsupported(rank)),
        };
        if element.kind() == "array_type" {
            bail!(
                "{}: error CSXX1002: jagged arrays are unsupported",
                self.loc(element)
            );
        }
        Ok((self.ty(element, false)?, size))
    }

    pub(super) fn new_array(&self, node: Node) -> Result<ExprKind> {
        let children = parts(node);
        if node.kind() == "implicit_array_creation_expression" {
            let [_, open, close, init] = children.as_slice() else {
                return Err(self.unsupported(node));
            };
            if open.kind() != "[" || close.kind() != "]" {
                return Err(self.unsupported(node));
            }
            return self.array_init(None, *init);
        }
        let [_, array, rest @ ..] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        let (ty, size) = self.array_type(*array)?;
        match (size, rest) {
            (Some(n), []) => Ok(ExprKind::NewArray(
                Some(ty),
                Some(Box::new(self.expr(n)?)),
                vec![],
            )),
            (None, [init]) => self.array_init(Some(ty), *init),
            (None, []) => bail!(
                "{}: error CSXX1003: an array requires a size or an initializer",
                self.loc(node)
            ),
            _ => bail!(
                "{}: error CSXX1002: omit the array size when providing an initializer",
                self.loc(node)
            ),
        }
    }

    pub(super) fn array_init(&self, ty: Option<Type>, init: Node) -> Result<ExprKind> {
        let mut elements = vec![];
        for node in initializer_elements(init) {
            let value = match init.kind() {
                "initializer_expression" => node,
                "collection_expression" => {
                    let element = self.only_child(node)?;
                    if element.kind() != "expression_element" {
                        return Err(self.unsupported(element));
                    }
                    self.only_child(element)?
                }
                _ => return Err(self.unsupported(init)),
            };
            elements.push(self.expr(value)?);
        }
        if ty.is_none() && elements.is_empty() {
            bail!(
                "{}: error CSXX1003: an empty array needs an explicit element type",
                self.loc(init)
            );
        }
        Ok(ExprKind::NewArray(ty, None, elements))
    }

    pub(super) fn index(&self, node: Node) -> Result<ExprKind> {
        let base = self.field(node, "expression")?;
        // C# treats new T[n][i] as a second rank specifier. Parenthesizing
        // the allocation or adding an initializer makes indexing unambiguous.
        if base.kind() == "array_creation_expression"
            && !named(base).any(|part| part.kind() == "initializer_expression")
        {
            bail!(
                "{}: error CSXX1003: parenthesize the array creation before indexing it",
                self.loc(base)
            );
        }
        let subscript = self.field(node, "subscript")?;
        let children = parts(subscript);
        let [_, arg, _] = children.as_slice() else {
            bail!(
                "{}: error CSXX1002: provide exactly one array index",
                self.loc(subscript)
            );
        };
        let index = self.expr(self.only_child(*arg)?)?;
        Ok(ExprKind::Index(Box::new(self.expr(base)?), Box::new(index)))
    }

    pub(super) fn struct_decl(&self, node: Node) -> Result<Struct> {
        let header = self.type_decl(node)?;
        let mut fields = vec![];
        for member in named(header.body) {
            let children = parts(member);
            let [access, decl, _] = children.as_slice() else {
                return Err(self.unsupported(member));
            };
            if member.kind() != "field_declaration"
                || self.text(*access) != "public"
                || decl.kind() != "variable_declaration"
            {
                return Err(self.unsupported(member));
            }
            let ty = self.ty(self.field(*decl, "type")?, false)?;
            for field in named(*decl).skip(1) {
                let id = self.only_child(field)?;
                fields.push((self.loc(id), ty.clone(), self.ident(id)?));
            }
        }
        Ok(Struct {
            loc: self.loc(self.field(node, "name")?),
            name: header.name,
            type_params: header.type_params,
            fields,
        })
    }

    pub(super) fn new_struct(&self, node: Node) -> Result<ExprKind> {
        let node_type = self.field(node, "type")?;
        let ty = self.ty(node_type, false)?;
        if !matches!(ty, Type::Struct(_) | Type::Generic(..)) {
            return Err(self.unsupported(node_type));
        }
        let initializer = node.child_by_field_name("initializer");
        let args = match node.child_by_field_name("arguments") {
            Some(args) => self.arguments(args)?,
            None if initializer.is_some() => vec![],
            None => bail!(
                "{}: error CSXX1003: expected '()' or an object initializer",
                self.loc(node)
            ),
        };
        let mut fields = vec![];
        if let Some(init) = initializer {
            for entry in initializer_elements(init) {
                let children = parts(entry);
                let [id, op, value] = children.as_slice() else {
                    return Err(self.unsupported(entry));
                };
                if entry.kind() != "assignment_expression" || op.kind() != "=" {
                    return Err(self.unsupported(entry));
                }
                fields.push((self.ident(*id)?, self.expr(*value)?));
            }
        }
        Ok(ExprKind::NewInstance(ty, args, fields))
    }
}
