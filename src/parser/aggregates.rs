//! Syntax shared by array declarations, array creation and struct members.
use super::{Reader, named, parts};
use crate::ast::{Expr, ExprKind, Initializers, Struct, Type};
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
    pub(super) fn with_expression(&self, node: Node) -> Result<ExprKind> {
        let children = parts(node);
        let [receiver, _, _, entries @ .., _] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        let mut fields = vec![];
        for entry in entries.iter().filter(|n| n.kind() != ",") {
            let [id, _, value] = parts(*entry)[..] else {
                return Err(self.unsupported(*entry));
            };
            fields.push((self.ident(id)?, self.expr(value)?));
        }
        Ok(ExprKind::With(self.operand(*receiver)?, fields))
    }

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

    pub(super) fn matrix_rank(&self, node: Node) -> Result<bool> {
        let rank = self.field(node, "rank")?;
        if parts(rank).iter().filter(|n| n.kind() == ",").count() != 1 {
            return Ok(false);
        }
        if self.field(node, "type")?.kind() == "array_type" {
            return Err(self.unsupported(node));
        }
        Ok(true)
    }

    pub(super) fn matrix_init(&self, ty: Type, init: Node) -> Result<ExprKind> {
        let mut values = vec![];
        let mut rows = 0;
        let mut width = None;
        for row in initializer_elements(init) {
            if row.kind() != "initializer_expression" {
                return Err(self.unsupported(row));
            }
            rows += 1;
            let mut count = 0;
            for item in initializer_elements(row) {
                count += 1;
                values.push(self.expr(item)?);
            }
            if width.replace(count).is_some_and(|n| n != count) {
                bail!(
                    "{}: error CSXX1003: rectangular arrays require equal row lengths",
                    self.loc(row)
                );
            }
        }
        let dim = |n: i32| {
            Box::new(Expr {
                loc: self.loc(init),
                qualifier: None,
                kind: ExprKind::Integer(n.to_string()),
            })
        };
        Ok(ExprKind::NewMatrix(
            ty,
            dim(rows),
            dim(width.unwrap_or(0)),
            values,
        ))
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
        if self.matrix_rank(*array)? {
            let ty = self.ty(self.field(*array, "type")?, false)?;
            let rank = self.field(*array, "rank")?;
            return match (parts(rank).as_slice(), rest) {
                ([_, rows, _, cols, _], []) => Ok(ExprKind::NewMatrix(
                    ty,
                    self.operand(*rows)?,
                    self.operand(*cols)?,
                    vec![],
                )),
                ([_, _, _], [init]) if init.kind() == "initializer_expression" => {
                    self.matrix_init(ty, *init)
                }
                _ => Err(self.unsupported(rank)),
            };
        }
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
        if ty.is_none() && elements.is_empty() && init.kind() != "collection_expression" {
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
        if let [_, row, _, col, _] = children.as_slice() {
            return Ok(ExprKind::Cell(
                Box::new(self.expr(base)?),
                Box::new(self.expr(self.only_child(*row)?)?),
                Box::new(self.expr(self.only_child(*col)?)?),
            ));
        }
        let [_, arg, _] = children.as_slice() else {
            bail!(
                "{}: error CSXX1002: provide one or two array indices",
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
            record: None,
            stored_fields: vec![],
            rules: self.parameter_rules(node, &header.type_params)?,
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
        self.new_typed(node, ty)
    }

    pub(super) fn new_typed(&self, node: Node, ty: Type) -> Result<ExprKind> {
        let initializer = named(node).find(|n| n.kind() == "initializer_expression");
        let args = match named(node).find(|n| n.kind() == "argument_list") {
            Some(args) => self.arguments(args)?,
            None if initializer.is_some() => vec![],
            None => bail!(
                "{}: error CSXX1003: expected '()' or an object initializer",
                self.loc(node)
            ),
        };
        let mut fields = vec![];
        let mut elements = Initializers::default();
        if let Some(init) = initializer {
            for entry in initializer_elements(init) {
                let (by_index, values) = match entry.kind() {
                    "assignment_expression" => {
                        let [id, op, value] = parts(entry)[..] else {
                            return Err(self.unsupported(entry));
                        };
                        if op.kind() != "=" {
                            return Err(self.unsupported(entry));
                        }
                        if id.kind() == "identifier" && elements.entries.is_empty() {
                            fields.push((self.ident(id)?, self.expr(value)?));
                            continue;
                        }
                        if id.kind() != "element_binding_expression" {
                            return Err(self.unsupported(entry));
                        }
                        let [_, arg, _] = parts(id)[..] else {
                            return Err(self.unsupported(id));
                        };
                        let key = self.only_child(arg)?;
                        (true, vec![self.expr(key)?, self.expr(value)?])
                    }
                    "initializer_expression" => {
                        let values = initializer_elements(entry)
                            .map(|value| self.expr(value))
                            .collect::<Result<Vec<_>>>()?;
                        (false, values)
                    }
                    _ => (false, vec![self.expr(entry)?]),
                };
                if !fields.is_empty()
                    || values.is_empty()
                    || (!elements.entries.is_empty() && elements.by_index != by_index)
                {
                    return Err(self.unsupported(entry));
                }
                elements.by_index = by_index;
                elements.entries.push(values);
            }
        }
        let creation = ExprKind::NewInstance(ty, args, fields);
        if elements.entries.is_empty() {
            return Ok(creation);
        }
        Ok(ExprKind::CollectionInit(
            Box::new(Expr {
                loc: self.loc(node),
                qualifier: None,
                kind: creation,
            }),
            elements,
        ))
    }
}
