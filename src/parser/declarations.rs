//! Type declarations, class members, interface signatures and native imports.
use super::{Reader, named, parts};
use crate::ast::*;
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

#[derive(Default)]
struct Modifiers {
    access: Access,
    is_static: bool,
    external: bool,
    readonly: bool,
}

pub(super) struct TypeHeader<'t> {
    pub(super) name: String,
    pub(super) type_params: Vec<String>,
    pub(super) body: Node<'t>,
    static_class: bool,
    interfaces: Vec<(Loc, Type)>,
}

impl Modifiers {
    fn setter(&self) -> Setter {
        if self.readonly {
            Setter::Constructor
        } else if self.access.visible() {
            Setter::Public
        } else {
            Setter::Private
        }
    }
}

impl Reader<'_> {
    fn modifiers<'s, 't>(
        &self,
        node: Node,
        mut decl: &'s [Node<'t>],
    ) -> Result<(Modifiers, &'s [Node<'t>])> {
        let kind = node.kind();
        let mut access = None;
        let mut flags = Modifiers::default();
        while let [modifier, rest @ ..] = decl
            && modifier.kind() == "modifier"
        {
            let word = self.text(*modifier);
            match word {
                "static"
                    if !flags.is_static
                        && matches!(kind, "class_declaration" | "method_declaration") =>
                {
                    flags.is_static = true
                }
                "extern" if kind == "method_declaration" && !flags.external => {
                    flags.external = true
                }
                "readonly" if kind == "field_declaration" && !flags.readonly => {
                    flags.readonly = true
                }
                "public" if access.is_none() => access = Some(Access::Public),
                "internal" if access.is_none() => access = Some(Access::Internal),
                "private"
                    if access.is_none()
                        && !matches!(
                            kind,
                            "class_declaration" | "struct_declaration" | "interface_declaration"
                        ) =>
                {
                    access = Some(Access::Private)
                }
                _ => bail!(
                    "{}: error CSXX1003: invalid, repeated or unsupported modifier '{word}'",
                    self.loc(*modifier)
                ),
            }
            decl = rest;
        }
        flags.access = access.unwrap_or_default();
        Ok((flags, decl))
    }

    fn type_params(&self, list: Node) -> Result<Vec<String>> {
        named(list)
            .map(|p| self.ident(self.only_child(p)?))
            .collect()
    }

    fn interfaces(&self, node: Node) -> Result<Vec<(Loc, Type)>> {
        let children = parts(node);
        let (pairs, remainder) = children.as_chunks::<2>();
        if pairs.is_empty() || !remainder.is_empty() {
            return Err(self.unsupported(node));
        }
        let mut interfaces = Vec::with_capacity(pairs.len());
        for &[punctuation, item] in pairs {
            let separator = if interfaces.is_empty() { ":" } else { "," };
            if punctuation.kind() != separator
                || !matches!(
                    item.kind(),
                    "identifier" | "qualified_name" | "generic_name"
                )
            {
                return Err(self.unsupported(node));
            }
            interfaces.push((self.loc(item), self.named_type(item)?));
        }
        Ok(interfaces)
    }

    pub(super) fn type_decl<'t>(&self, node: Node<'t>) -> Result<TypeHeader<'t>> {
        let children = parts(node);
        let (flags, decl) = self.modifiers(node, &children)?;
        let [kw, id, tail @ .., body] = decl else {
            return Err(self.unsupported(node));
        };
        if !matches!(kw.kind(), "class" | "struct" | "interface")
            || body.kind() != "declaration_list"
        {
            return Err(self.unsupported(node));
        }
        let (type_params, tail) = match tail {
            [list, rest @ ..] if list.kind() == "type_parameter_list" => {
                (self.type_params(*list)?, rest)
            }
            _ => (vec![], tail),
        };
        let interfaces = match tail {
            [] => vec![],
            [list] if kw.kind() == "class" && !flags.is_static && list.kind() == "base_list" => {
                self.interfaces(*list)?
            }
            _ => return Err(self.unsupported(node)),
        };
        let name = self.ident(*id)?;
        if matches!(
            self.text(*id),
            "file" | "required" | "scoped" | "extension" | "closed"
        ) {
            bail!(
                "{}: error CSXX1002: unsupported type name '{name}'",
                self.loc(*id)
            );
        }
        Ok(TypeHeader {
            name,
            type_params,
            body: *body,
            static_class: flags.is_static,
            interfaces,
        })
    }

    pub(super) fn class(&self, node: Node, using_interop: bool) -> Result<Class> {
        let TypeHeader {
            name,
            type_params,
            static_class,
            interfaces,
            body,
        } = self.type_decl(node)?;
        let interface = node.kind() == "interface_declaration";
        let mut fields = vec![];
        let mut methods = vec![];
        for member in named(body) {
            match member.kind() {
                "method_declaration" if interface => methods.push(self.interface_method(member)?),
                _ if interface => return Err(self.unsupported(member)),
                "method_declaration" | "constructor_declaration" => {
                    methods.push(self.method(member, &name, using_interop)?);
                }
                "field_declaration" => self.class_fields(member, &mut fields)?,
                "property_declaration" => fields.push(self.property(member)?),
                _ => return Err(self.unsupported(member)),
            }
        }
        Ok(Class {
            loc: self.loc(self.field(node, "name")?),
            name,
            type_params,
            static_class,
            interface,
            interfaces,
            fields,
            methods,
        })
    }

    fn class_fields(&self, node: Node, fields: &mut Vec<ClassField>) -> Result<()> {
        let children = parts(node);
        let (flags, decl) = self.modifiers(node, &children)?;
        let [decl, semi] = decl else {
            return Err(self.unsupported(node));
        };
        if decl.kind() != "variable_declaration" || semi.kind() != ";" {
            return Err(self.unsupported(node));
        }
        let ty = self.ty(self.field(*decl, "type")?, false)?;
        for field in named(*decl).skip(1) {
            let id = self.only_child(field)?;
            fields.push(ClassField {
                loc: self.loc(id),
                name: self.ident(id)?,
                ty: ty.clone(),
                access: flags.access,
                property: false,
                setter: flags.setter(),
            });
        }
        Ok(())
    }

    fn property(&self, node: Node) -> Result<ClassField> {
        let children = parts(node);
        let (flags, decl) = self.modifiers(node, &children)?;
        let [ty, id, accessors] = decl else {
            return Err(self.unsupported(node));
        };
        if accessors.kind() != "accessor_list" {
            return Err(self.unsupported(node));
        }
        let mut get = false;
        let mut setter = None;
        for accessor in named(*accessors) {
            match parts(accessor).as_slice() {
                [kw, end] if kw.kind() == "get" && end.kind() == ";" && !get => get = true,
                [kw, end] if kw.kind() == "set" && end.kind() == ";" && setter.is_none() => {
                    setter = Some(flags.setter());
                }
                [access, kw, end]
                    if self.text(*access) == "private"
                        && flags.access.visible()
                        && kw.kind() == "set"
                        && end.kind() == ";"
                        && setter.is_none() =>
                {
                    setter = Some(Setter::Private);
                }
                _ => return Err(self.unsupported(accessor)),
            }
        }
        ensure!(
            get,
            "{}: error CSXX1003: an auto-property requires a getter",
            self.loc(*id)
        );
        Ok(ClassField {
            loc: self.loc(*id),
            name: self.ident(*id)?,
            ty: self.ty(*ty, false)?,
            access: flags.access,
            property: true,
            setter: setter.unwrap_or(Setter::Constructor),
        })
    }

    fn dll_import(&self, list: Node, using_interop: bool) -> Result<()> {
        let attr = match parts(list).as_slice() {
            [_, attr, _] if attr.kind() == "attribute" => *attr,
            _ => return Err(self.unsupported(list)),
        };
        let items = parts(attr);
        let [name, args] = items.as_slice() else {
            return Err(self.unsupported(attr));
        };
        match self.callee(*name)?.as_str() {
            "System.Runtime.InteropServices.DllImport" => {}
            "DllImport" if using_interop => {}
            "DllImport" => bail!(
                "{}: error CSXX1003: DllImport requires 'using System.Runtime.InteropServices;'",
                self.loc(*name)
            ),
            _ => return Err(self.unsupported(attr)),
        }
        if let [_, arg, _] = parts(*args).as_slice()
            && self.text(self.only_child(*arg)?) == r#""__Internal""#
        {
            return Ok(());
        }
        bail!(
            r#"{}: error CSXX1002: only [DllImport("__Internal")] is supported"#,
            self.loc(*args)
        )
    }

    fn parameters(&self, list: Node) -> Result<Vec<(Loc, Type, String)>> {
        if list.kind() != "parameter_list" {
            return Err(self.unsupported(list));
        }
        let mut params = vec![];
        for p in named(list) {
            match parts(p).as_slice() {
                [ty, id] if p.kind() == "parameter" => {
                    params.push((self.loc(*id), self.ty(*ty, false)?, self.ident(*id)?))
                }
                _ => return Err(self.unsupported(p)),
            }
        }
        Ok(params)
    }

    fn interface_method(&self, node: Node) -> Result<Method> {
        let children = parts(node);
        let decl = match children.as_slice() {
            [access, rest @ ..]
                if access.kind() == "modifier" && self.text(*access) == "public" =>
            {
                rest
            }
            rest => rest,
        };
        let [ty, id, list, semi] = decl else {
            return Err(self.unsupported(node));
        };
        if semi.kind() != ";" {
            return Err(self.unsupported(node));
        }
        Ok(Method {
            loc: self.loc(*id),
            name: self.ident(*id)?,
            type_params: vec![],
            instance: true,
            external: false,
            access: Access::Public,
            ret: self.ty(*ty, true)?,
            params: self.parameters(*list)?,
            body: Stmt {
                loc: self.loc(*semi),
                kind: StmtKind::Empty,
            },
        })
    }

    fn method(&self, node: Node, class: &str, using_interop: bool) -> Result<Method> {
        let constructor = node.kind() == "constructor_declaration";
        let children = parts(node);
        let (import, declaration) = match children.as_slice() {
            [list, rest @ ..] if !constructor && list.kind() == "attribute_list" => {
                self.dll_import(*list, using_interop)?;
                (true, rest)
            }
            rest => (false, rest),
        };
        let (flags, decl) = self.modifiers(node, declaration)?;
        let external = flags.external;
        if external != import || external && !flags.is_static {
            bail!(
                r#"{}: error CSXX1003: use [DllImport("__Internal")] together with static extern"#,
                self.loc(node)
            );
        }
        let (ret, id, tail) = match (constructor, decl) {
            (true, [id, tail @ ..]) => (Type::Void, id, tail),
            (false, [ty, id, tail @ ..]) => (self.ty(*ty, true)?, id, tail),
            _ => return Err(self.unsupported(node)),
        };
        let (type_params, tail) = match tail {
            [list, rest @ ..]
                if !constructor && !external && list.kind() == "type_parameter_list" =>
            {
                (self.type_params(*list)?, rest)
            }
            _ => (vec![], tail),
        };
        let [list, rest @ ..] = tail else {
            return Err(self.unsupported(node));
        };
        let mut name = self.ident(*id)?;
        if constructor {
            ensure!(
                name == class,
                "{}: error CSXX1003: constructor name must match '{class}'",
                self.loc(*id)
            );
            name = "<ctor>".into();
        }
        let params = self.parameters(*list)?;
        let body = match (external, rest) {
            (true, [semi]) if semi.kind() == ";" => {
                let scalar =
                    |ty: &Type| matches!(ty, Type::Int | Type::Long | Type::Float | Type::Double);
                if !name.is_ascii()
                    || !(ret == Type::Void || scalar(&ret))
                    || !params.iter().all(|(_, ty, _)| scalar(ty))
                {
                    bail!(
                        "{}: error CSXX1002: extern methods require ASCII names and int, long, float or double values, with void allowed as a return type",
                        self.loc(node)
                    );
                }
                Stmt {
                    loc: self.loc(node),
                    kind: StmtKind::Empty,
                }
            }
            (false, [block]) if block.kind() == "block" => self.stmt(*block)?,
            (false, [arrow, semi])
                if arrow.kind() == "arrow_expression_clause" && semi.kind() == ";" =>
            {
                let [_, value] = parts(*arrow)[..] else {
                    return Err(self.unsupported(*arrow));
                };
                let kind = if ret == Type::Void {
                    StmtKind::Expr(self.statement_expr(value)?)
                } else {
                    StmtKind::Return(Some(self.expr(value)?))
                };
                Stmt {
                    loc: self.loc(value),
                    kind,
                }
            }
            _ => return Err(self.unsupported(node)),
        };
        Ok(Method {
            loc: self.loc(*id),
            name,
            instance: !flags.is_static,
            external,
            access: flags.access,
            type_params,
            ret,
            params,
            body,
        })
    }
}
#[cfg(test)]
mod tests {
    use crate::ast::{Access, ExprKind as E, File, Setter, StmtKind as S, Type};
    use crate::parser::parse;
    use std::path::Path;

    fn read(source: &str) -> anyhow::Result<File> {
        parse(Path::new("Classes.csxx"), source)
    }

    #[test]
    fn interface_signatures_and_qualified_implementation_lists() {
        let file = read(
            "public interface ICounter { void Add(int n); public int Get(); }\n\
             class Counter<T> : ICounter, Demo.IOther {}\n\
             class Plain : ICounter {}",
        )
        .unwrap();
        let contract = &file.classes[0];
        assert!(contract.interface && !contract.static_class);
        assert!(contract.fields.is_empty() && contract.interfaces.is_empty());
        assert_eq!(contract.methods.len(), 2);
        for method in &contract.methods {
            assert!(method.instance && method.access == Access::Public && !method.external);
            assert!(matches!(method.body.kind, S::Empty));
        }
        assert_eq!(contract.methods[0].name, "Add");
        assert_eq!(contract.methods[0].ret, Type::Void);
        assert_eq!(contract.methods[0].params[0].1, Type::Int);
        assert_eq!(contract.methods[1].ret, Type::Int);
        let counter = &file.classes[1];
        assert!(!counter.interface);
        assert_eq!(counter.type_params, ["T"]);
        assert_eq!(
            counter
                .interfaces
                .iter()
                .map(|(loc, name)| (loc.line, loc.column, name.to_string()))
                .collect::<Vec<_>>(),
            [(2, 20, "ICounter".into()), (2, 30, "Demo.IOther".into())]
        );
        assert_eq!(file.classes[2].interfaces[0].1.to_string(), "ICounter");
    }

    #[test]
    fn generic_interfaces_retain_type_arguments_and_qualified_names() {
        let file = read(
            "interface IReader<T> { T Read(); }
                         class Box<T> : IReader<T>, Demo.IMap<string, T> {}",
        )
        .unwrap();
        assert_eq!(file.classes[0].type_params, ["T"]);
        let names: Vec<_> = file.classes[1]
            .interfaces
            .iter()
            .map(|(_, ty)| ty.to_string())
            .collect();
        assert_eq!(names, ["IReader<T>", "Demo.IMap<string, T>"]);
    }

    #[test]
    fn interface_syntax_is_limited_to_public_instance_signatures() {
        for source in [
            "private interface I {}",
            "static interface I {}",
            "interface I : IBase {}",
            "interface I { int X; }",
            "interface I { int X { get; } }",
            "interface I { I(); }",
            "interface I { class Nested {} }",
            "interface I { static void F(); }",
            "interface I { private void F(); }",
            "interface I { internal void F(); }",
            "interface I { public public void F(); }",
            "interface I { T F<T>(T x); }",
            "interface I { void F(ref int x); }",
            "interface I { void F(int x = 1); }",
            "interface I { void F() {} }",
            "interface I { int F() => 42; }",
            "class C : A() {}",
            "static class C : I {}",
            "struct S : I {}",
        ] {
            let error = read(source).expect_err(source).to_string();
            assert!(error.contains("error CSXX1"), "{source}: {error}");
        }
    }

    #[test]
    fn generic_class_members_keep_visibility_and_accessors() {
        let file = read(
            "public class Box<T> {
                readonly private int x, y;
                public T Data;
                public int Id { get; }
                public int Count { get; private set; }
                public string Description { get; set; }
                T Hidden { get; set; }
                public Box(T data, int id) { this.Data = data; Id = id; }
                private void Reset() => this.Clear();
                public static int Size() => 1;
            }
            static class Factory { static Box<int> Create() => new Box<int>(0, 1); }",
        )
        .unwrap();
        let class = &file.classes[0];
        assert_eq!(class.type_params, ["T"]);
        assert!(!class.static_class && file.classes[1].static_class);
        assert_eq!(
            class
                .fields
                .iter()
                .map(|f| (f.name.as_str(), f.access.visible(), f.property, f.setter))
                .collect::<Vec<_>>(),
            [
                ("x", false, false, Setter::Constructor),
                ("y", false, false, Setter::Constructor),
                ("Data", true, false, Setter::Public),
                ("Id", true, true, Setter::Constructor),
                ("Count", true, true, Setter::Private),
                ("Description", true, true, Setter::Public),
                ("Hidden", false, true, Setter::Private),
            ]
        );
        let ctor = &class.methods[0];
        assert_eq!(ctor.loc.line, 8);
        assert_eq!(ctor.loc.column, 24);
        assert_eq!(ctor.name, "<ctor>");
        assert_eq!(ctor.ret, Type::Void);
        assert_eq!(ctor.params.len(), 2);
        assert!(ctor.access.visible() && ctor.instance && !ctor.external);
        let reset = &class.methods[1];
        assert!(reset.instance && !reset.access.visible());
        let S::Expr(call) = &reset.body.kind else {
            panic!()
        };
        assert!(
            matches!(&call.kind, E::Invoke(r, name, _) if matches!(r.kind, E::This) && name == "Clear")
        );
        assert!(!class.methods[2].instance);
    }

    #[test]
    fn this_is_preserved_in_bodies_arguments_and_initializers() {
        let file = read(
            "class Node {
                private Node(Node parent) => this.Parent = parent;
                Node Self() => this;
                Node Other() { return this; }
                Node[] Copies() => new Node[] { this, this };
                Node Copy() => new Node(this) { Parent = this };
                bool Same(Node other) => this == other;
            }",
        )
        .unwrap();
        let methods = &file.classes[0].methods;
        assert!(!methods[0].access.visible());
        assert!(matches!(&methods[1].body.kind, S::Return(Some(x)) if matches!(x.kind, E::This)));
        let S::Block(stmts) = &methods[2].body.kind else {
            panic!()
        };
        assert!(matches!(&stmts[0].kind, S::Return(Some(x)) if matches!(x.kind, E::This)));
        let S::Return(Some(array)) = &methods[3].body.kind else {
            panic!()
        };
        assert!(
            matches!(&array.kind, E::NewArray(_, _, xs) if xs.len() == 2 && xs.iter().all(|x| matches!(x.kind, E::This)))
        );
        let S::Return(Some(object)) = &methods[4].body.kind else {
            panic!()
        };
        let E::NewInstance(_, args, init) = &object.kind else {
            panic!()
        };
        assert!(matches!(args[0].kind, E::This));
        assert!(matches!(init[0].1.kind, E::This));
    }

    #[test]
    fn computed_receivers_and_constructed_statements() {
        let file = read(
            "new C(1) { Value = 2 };
             obj.Next.Read();
             factory.Make().Read(1);
             items[i++].Read(2);
             new C(3).Read(3);
             (obj).Read(4);
             Make().Next.Read(5);",
        )
        .unwrap();
        let S::Expr(first) = &file.top_level[0].kind else {
            panic!()
        };
        assert!(
            matches!(&first.kind, E::NewInstance(_, args, init) if args.len() == 1 && init.len() == 1)
        );
        let S::Expr(second) = &file.top_level[1].kind else {
            panic!()
        };
        assert!(matches!(&second.kind, E::Call(name, _) if name == "obj.Next.Read"));
        for stmt in &file.top_level[2..] {
            let S::Expr(call) = &stmt.kind else { panic!() };
            assert!(
                matches!(&call.kind, E::Invoke(_, name, args) if name == "Read" && args.len() == 1)
            );
        }
    }

    #[test]
    fn unsupported_class_features_are_diagnostics() {
        for source in [
            "class C(int x) {}",
            "class C<T> where T : struct {}",
            "class C { public Wrong() {} }",
            "class C { static C() {} }",
            "class C { public C() : base() {} }",
            "class C { public C(int x = 1) {} }",
            "class C { public int X = 1; }",
            "class C { public int X, Y = 2; }",
            "class C { public static int X; }",
            "class C { public static int X { get; set; } }",
            "class C { public int X { get; } = 1; }",
            "class C { public int X { get; get; } }",
            "class C { public int X { set; } }",
            "class C { public int X { get; set; set; } }",
            "class C { public int X { get; init; } }",
            "class C { private int X { get; private set; } }",
            "class C { public int X { private get; set; } }",
            "class C { public int X { get { return 1; } } }",
            "class C { public int X => 1; }",
            "class C { public void F() => this; }",
            "new C(value: 1);",
            "new C(ref value);",
            "new C().Get<int>();",
        ] {
            let error = read(source).expect_err(source).to_string();
            assert!(error.contains("error CSXX1"), "{source}: {error}");
        }
    }
}
