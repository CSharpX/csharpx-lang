//! Separate namespace scopes while preserving the imports visible at each declaration.
use super::{Reader, named, parts};
use crate::ast::{Class, File, Import, Method, Stmt, StmtKind, Type};
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    pub(super) fn named_type(&self, node: Node) -> Result<Type> {
        if node.kind() == "identifier" {
            return Ok(Type::Struct(self.ident(node)?));
        }
        let mut args = Vec::new();
        let path = self.type_path(node, &mut args)?;
        Ok(if args.is_empty() {
            Type::Struct(path)
        } else {
            Type::Generic(path, args)
        })
    }

    // Keep explicit arguments in lexical order. Record each enclosing
    // boundary in the path so arity cannot migrate between segments.
    fn type_path(&self, node: Node, args: &mut Vec<Type>) -> Result<String> {
        let (mut path, name) = match node.kind() {
            "alias_qualified_name" => {
                let [alias, _, name] = parts(node)[..] else {
                    return Err(self.unsupported(node));
                };
                (format!("{}::", self.ident(alias)?), name)
            }
            "qualified_name" | "member_access_expression" => {
                let [base, dot, name] = parts(node)[..] else {
                    return Err(self.unsupported(node));
                };
                ensure!(dot.kind() == ".", "{}", self.unsupported(node));
                let mut owner = self.type_path(base, args)?;
                if !args.is_empty() {
                    owner = crate::ast::type_owner(&owner, args.len());
                }
                owner.push('.');
                (owner, name)
            }
            _ => (String::new(), node),
        };
        if name.kind() == "generic_name" {
            let (ident, types) = self.generic_name(name)?;
            path.push_str(&ident);
            args.extend(types);
        } else {
            path.push_str(&self.ident(name)?);
        }
        Ok(path)
    }

    pub(super) fn units(&self, root: Node) -> Result<Vec<File>> {
        let mut units = vec![];
        self.scope(root, String::new(), vec![], vec![], &mut units)?;
        Ok(units)
    }

    fn scope(
        &self,
        root: Node,
        namespace: String,
        imports: Vec<Import>,
        aliases: Vec<crate::ast::UsingAlias>,
        units: &mut Vec<File>,
    ) -> Result<()> {
        let mut file = File {
            loc: self.loc(root),
            namespace,
            imports,
            aliases,
            using_system: false,
            using_io: false,
            linq_sites: vec![],
            top_level: vec![],
            classes: vec![],
            structs: vec![],
            enums: vec![],
        };
        let mut declarations = false;
        let mut file_scoped = false;
        let mut saw_local_using = false;
        let mut top_functions: Vec<Method> = vec![];
        for node in named(root) {
            match node.kind() {
                "using_directive" => {
                    ensure!(
                        !declarations && file.top_level.is_empty() && top_functions.is_empty(),
                        "{}: error CSXX1003: using directives must come first",
                        self.loc(node)
                    );
                    let tokens = parts(node);
                    let (global, rest) = match tokens.as_slice() {
                        [g, rest @ ..] if self.text(*g) == "global" => {
                            ensure!(
                                file.namespace.is_empty(),
                                "{}: error CSXX1003: global using directives cannot appear inside a namespace",
                                self.loc(node)
                            );
                            ensure!(
                                !saw_local_using,
                                "{}: error CSXX1003: global using directives must precede non-global using directives",
                                self.loc(node)
                            );
                            (true, rest)
                        }
                        rest => {
                            saw_local_using = true;
                            (false, rest)
                        }
                    };
                    if let [kw, rest @ .., id, eq, target, semi] = rest
                        && kw.kind() == "using"
                        && eq.kind() == "="
                        && semi.kind() == ";"
                        && (rest.is_empty() || matches!(rest, [u] if u.kind() == "unsafe"))
                    {
                        ensure!(
                            target.kind() != "pointer_type",
                            "{}: error CSXX1003: pointer aliases require unsafe checks at each use and are not supported",
                            self.loc(node)
                        );
                        let ty = self.ty(*target, false)?;
                        file.aliases.push(crate::ast::UsingAlias {
                            loc: self.loc(node),
                            scope: file.namespace.clone(),
                            name: self.ident(*id)?,
                            target: ty,
                            global,
                            namespace: false,
                        });
                        continue;
                    }
                    let (is_static, path) = match rest {
                        [kw, id, semi] if kw.kind() == "using" && semi.kind() == ";" => {
                            (false, self.callee(*id)?)
                        }
                        [kw, modifier, id, semi]
                            if kw.kind() == "using"
                                && modifier.kind() == "static"
                                && semi.kind() == ";" =>
                        {
                            (true, self.callee(*id)?)
                        }
                        _ => return Err(self.unsupported(node)),
                    };
                    ensure!(
                        !path.is_empty(),
                        "{}: error CSXX1001: expected a name in using directive",
                        self.loc(node)
                    );
                    file.imports.push(Import {
                        loc: self.loc(node),
                        scope: file.namespace.clone(),
                        path,
                        is_static,
                        global,
                        implicit: false,
                    });
                }
                "file_scoped_namespace_declaration" => {
                    ensure!(
                        file.namespace.is_empty()
                            && !declarations
                            && file.top_level.is_empty()
                            && top_functions.is_empty(),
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
                        file.aliases.clone(),
                        units,
                    )?;
                    declarations = true;
                }
                "global_statement" | "local_function_statement" => {
                    ensure!(
                        file.namespace.is_empty() && !declarations,
                        "{}: error CSXX1003: top-level statements must precede type and namespace declarations",
                        self.loc(node)
                    );
                    let child = if node.kind() == "global_statement" {
                        self.only_child(node)?
                    } else {
                        node
                    };
                    if child.kind() == "local_function_statement" {
                        let interop = file
                            .imports
                            .iter()
                            .any(|i| i.path == "System.Runtime.InteropServices");
                        top_functions.push(self.top_level_function(child, interop)?);
                    } else {
                        self.push_statement(child, &mut file.top_level)?;
                    }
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
                    let outer = self.class(node, interop, Default::default(), &mut file)?;
                    file.classes.push(outer);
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
                    let compiler_services = file
                        .imports
                        .iter()
                        .any(|i| i.path == "System.Runtime.CompilerServices");
                    self.struct_decl(
                        node,
                        &mut file,
                        interop,
                        compiler_services,
                        Default::default(),
                    )?;
                    declarations = true;
                }
                _ => bail!("{}", self.unsupported(node)),
            }
        }
        if !top_functions.is_empty() {
            if file.top_level.is_empty() {
                file.top_level.push(Stmt {
                    loc: top_functions[0].loc.clone(),
                    kind: StmtKind::Empty,
                });
            }
            file.classes.push(Class {
                delegate: false,
                record: false,
                com_import: None,
                loc: top_functions[0].loc.clone(),
                name: crate::ast::TOP_LEVEL_CLASS.into(),
                type_params: vec![],
                rules: vec![],
                static_class: true,
                abstract_class: false,
                sealed: false,
                interface: false,
                interfaces: vec![],
                fields: vec![],
                methods: top_functions,
                ..Default::default()
            });
        }
        file.top_level = super::using::scope(file.top_level)?;
        file.using_system = file.imports.iter().any(|i| i.path == "System");
        file.using_io = file.imports.iter().any(|i| i.path == "System.IO");
        units.push(file);
        Ok(())
    }
}
