//! Separate namespace scopes while preserving the imports visible at each declaration.
use super::{Reader, named, parts};
use crate::ast::{File, Import, Type};
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    pub(super) fn named_type(&self, node: Node) -> Result<Type> {
        let (prefix, name) = if node.kind() == "qualified_name" {
            let owner = self.callee(self.field(node, "qualifier")?)?;
            (format!("{owner}."), self.field(node, "name")?)
        } else if node.kind() == "member_access_expression" {
            let owner = self.callee(self.field(node, "expression")?)?;
            (format!("{owner}."), self.field(node, "name")?)
        } else {
            (String::new(), node)
        };
        if name.kind() == "generic_name" {
            let [id, list] = parts(name)[..] else {
                return Err(self.unsupported(name));
            };
            let args = named(list)
                .map(|arg| self.ty(arg, false))
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                !args.is_empty(),
                "{}: error CSXX1003: expected type arguments",
                self.loc(name)
            );
            Ok(Type::Generic(prefix + &self.ident(id)?, args))
        } else {
            Ok(Type::Struct(prefix + &self.ident(name)?))
        }
    }

    pub(super) fn units(&self, root: Node) -> Result<Vec<File>> {
        let mut units = vec![];
        self.scope(root, String::new(), vec![], &mut units)?;
        Ok(units)
    }

    fn scope(
        &self,
        root: Node,
        namespace: String,
        imports: Vec<Import>,
        units: &mut Vec<File>,
    ) -> Result<()> {
        let mut file = File {
            loc: self.loc(root),
            namespace,
            imports,
            using_system: false,
            using_io: false,
            top_level: vec![],
            classes: vec![],
            structs: vec![],
            enums: vec![],
        };
        let mut declarations = false;
        let mut file_scoped = false;
        for node in named(root) {
            match node.kind() {
                "using_directive" => {
                    ensure!(
                        !declarations && file.top_level.is_empty(),
                        "{}: error CSXX1003: using directives must come first",
                        self.loc(node)
                    );
                    let path = match parts(node).as_slice() {
                        [_, id, _] => self.callee(*id)?,
                        _ => return Err(self.unsupported(node)),
                    };
                    file.imports.push(Import {
                        loc: self.loc(node),
                        scope: file.namespace.clone(),
                        path,
                    });
                }
                "file_scoped_namespace_declaration" => {
                    ensure!(
                        file.namespace.is_empty() && !declarations && file.top_level.is_empty(),
                        "{}: error CSXX1003: a file-scoped namespace must precede all declarations",
                        self.loc(node)
                    );
                    file.namespace = self.callee(self.field(node, "name")?)?;
                    file_scoped = true;
                }
                "namespace_declaration" => {
                    ensure!(
                        !file_scoped,
                        "{}: error CSXX1003: cannot mix file-scoped and block namespaces",
                        self.loc(node)
                    );
                    let short = self.callee(self.field(node, "name")?)?;
                    let namespace = if file.namespace.is_empty() {
                        short
                    } else {
                        format!("{}.{short}", file.namespace)
                    };
                    self.scope(
                        self.field(node, "body")?,
                        namespace,
                        file.imports.clone(),
                        units,
                    )?;
                    declarations = true;
                }
                "global_statement" => {
                    ensure!(
                        file.namespace.is_empty() && !declarations,
                        "{}: error CSXX1003: top-level statements must precede type and namespace declarations",
                        self.loc(node)
                    );
                    self.push_statement(self.only_child(node)?, &mut file.top_level)?;
                }
                "delegate_declaration" => {
                    file.classes.push(self.delegate(node)?);
                    declarations = true;
                }
                "record_declaration" => {
                    self.record(node, &mut file)?;
                    declarations = true;
                }
                "class_declaration" | "interface_declaration" => {
                    let interop = file
                        .imports
                        .iter()
                        .any(|i| i.path == "System.Runtime.InteropServices");
                    file.classes.push(self.class(node, interop)?);
                    declarations = true;
                }
                "enum_declaration" => {
                    file.enums.push(self.enum_decl(node)?);
                    declarations = true;
                }
                "struct_declaration" => {
                    let interop = file
                        .imports
                        .iter()
                        .any(|i| i.path == "System.Runtime.InteropServices");
                    self.struct_decl(node, &mut file, interop)?;
                    declarations = true;
                }
                _ => bail!("{}", self.unsupported(node)),
            }
        }
        file.top_level = super::using::scope(file.top_level)?;
        file.using_system = file.imports.iter().any(|i| i.path == "System");
        file.using_io = file.imports.iter().any(|i| i.path == "System.IO");
        units.push(file);
        Ok(())
    }
}
