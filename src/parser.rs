//! Convert tree-sitter's permissive C# syntax tree to the supported CSharpX subset.
use crate::ast::*;
use anyhow::{Result, anyhow, bail};
use std::{borrow::Cow, collections::HashMap, ops::Range, path::Path};
use tree_sitter::{Node, Parser};

mod aggregates;

pub fn parse(path: &Path, source: &str) -> Result<File> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_c_sharp::LANGUAGE.into())?;
    let mut reader = Reader {
        path,
        source,
        ascii: source.is_ascii(),
        grouped: HashMap::new(),
    };
    let mut input = Cow::Borrowed(source.as_bytes());
    let mut reparses = 0;
    loop {
        let tree = parser
            .parse(input.as_ref(), None)
            .ok_or_else(|| anyhow!("{}:1:1: error CSXX1001: C# parsing failed", path.display()))?;
        let root = tree.root_node();
        let known = reader.grouped.len();
        reader.validate(root, 0)?;
        // Reparse the whole expression for precedence. (x)*(y)+1 can expose
        // another ambiguity on the second pass. Reject any remaining casts.
        if reader.grouped.len() == known || reparses == 2 {
            return reader.file(root);
        }
        for range in reader.grouped.keys() {
            input.to_mut()[range.clone()].fill(b'0');
        }
        reparses += 1;
    }
}

struct Reader<'a> {
    path: &'a Path,
    source: &'a str,
    ascii: bool,
    grouped: HashMap<Range<usize>, String>,
}

// Keep punctuation for constructs where named children alone are ambiguous
// (e.g. "using static", ref arguments and assignment operators).
fn parts(node: Node) -> Vec<Node> {
    node.children(&mut node.walk())
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn named(node: Node) -> impl Iterator<Item = Node> {
    parts(node).into_iter().filter(Node::is_named)
}

impl<'a> Reader<'a> {
    fn text(&self, node: Node) -> &'a str {
        &self.source[node.byte_range()]
    }

    fn loc(&self, node: Node) -> Loc {
        let pos = node.start_position();
        let offset = node.start_byte();
        let prefix = &self.source[offset - pos.column..offset];
        Loc {
            file: self.path.to_path_buf(),
            line: pos.row + 1,
            column: if self.ascii {
                pos.column
            } else {
                prefix.chars().count()
            } + 1,
        }
    }

    fn unsupported(&self, node: Node) -> anyhow::Error {
        anyhow!(
            "{}: error CSXX1002: unsupported C# syntax '{}'",
            self.loc(node),
            node.kind()
        )
    }

    // Check anonymous tokens as well as named nodes, before lowering anything.
    fn validate(&mut self, node: Node, depth: usize) -> Result<()> {
        if node.is_missing() {
            bail!(
                "{}: error CSXX1001: expected '{}'",
                self.loc(node),
                node.kind()
            );
        }
        if node.is_error() {
            let nearby = self.text(node).chars().take(48).collect::<String>();
            bail!(
                "{}: error CSXX1001: invalid C# syntax near {nearby:?}",
                self.loc(node)
            );
        }
        if node.is_extra() && node.kind() != "comment" || node.kind().starts_with("preproc_") {
            return Err(self.unsupported(node));
        }
        if depth > 128 {
            bail!(
                "{}: error CSXX1002: syntax nesting exceeds 128 levels",
                self.loc(node)
            );
        }
        for child in node.children(&mut node.walk()) {
            self.validate(child, depth + 1)?;
        }
        // C# §12.9.8: (id) followed by + - * & is grouping, not a cast.
        // A same-width integer token forces this interpretation in tree-sitter.
        // Only mask the identifier node, restoring its name at that exact span.
        if node.kind() == "cast_expression"
            && let [_, id, _, value] = parts(node).as_slice()
            && id.kind() == "identifier"
            && value.kind() == "prefix_unary_expression"
            && let [op, _] = parts(*value).as_slice()
            && matches!(op.kind(), "+" | "-" | "*" | "&")
        {
            self.grouped.insert(id.byte_range(), self.ident(*id)?);
        }
        Ok(())
    }

    fn ident(&self, node: Node) -> Result<String> {
        if node.kind() != "identifier" {
            return Err(self.unsupported(node));
        }
        // The grammar also yields 'identifier' for reserved words in some positions.
        const RESERVED: &str = "abstract as base bool break byte case catch char checked class \
            const continue decimal default delegate do double else enum event explicit extern \
            false finally fixed float for foreach goto if implicit in int interface internal is \
            lock long namespace new null object operator out override params private protected \
            public readonly ref return sbyte sealed short sizeof stackalloc static string struct \
            switch this throw true try typeof uint ulong unchecked unsafe ushort using virtual \
            void volatile while __arglist __makeref __reftype __refvalue";
        let text = self.text(node);
        if RESERVED.split_ascii_whitespace().any(|kw| kw == text) {
            bail!(
                "{}: error CSXX1003: reserved keyword '{text}' requires '@' as an identifier",
                self.loc(node)
            );
        }
        if text.contains('\\') {
            bail!(
                "{}: error CSXX1002: Unicode escapes in identifiers are unsupported",
                self.loc(node)
            );
        }
        Ok(text.strip_prefix('@').unwrap_or(text).to_owned())
    }

    fn ty(&self, node: Node, allow_void: bool) -> Result<Type> {
        if node.kind() == "array_type" {
            let (element, size) = self.array_type(node)?;
            if size.is_some() {
                bail!(
                    "{}: error CSXX1003: an array size belongs on the initializer",
                    self.loc(node)
                );
            }
            return Ok(Type::Array(Box::new(element)));
        }
        match self.text(node) {
            "void" if allow_void => Ok(Type::Void),
            "bool" => Ok(Type::Bool),
            "int" => Ok(Type::Int),
            "long" => Ok(Type::Long),
            "float" => Ok(Type::Float),
            "double" => Ok(Type::Double),
            "string" => Ok(Type::String),
            _ if node.kind() == "identifier" => Ok(Type::Struct(self.ident(node)?)),
            ty => bail!(
                "{}: error CSXX1002: invalid or unsupported type '{ty}' here",
                self.loc(node)
            ),
        }
    }

    fn file(&self, root: Node) -> Result<File> {
        let mut using_interop = false;
        let mut file = File {
            loc: self.loc(root),
            using_system: false,
            using_io: false,
            top_level: vec![],
            classes: vec![],
            structs: vec![],
        };
        for node in named(root) {
            let after_type = !file.classes.is_empty() || !file.structs.is_empty();
            match node.kind() {
                "using_directive" => {
                    if after_type || !file.top_level.is_empty() {
                        bail!(
                            "{}: error CSXX1003: using directives must come first",
                            self.loc(node)
                        );
                    }
                    let path = match parts(node).as_slice() {
                        [_, id, _] => self.callee(*id)?,
                        _ => return Err(self.unsupported(node)),
                    };
                    match path.as_str() {
                        "System" => file.using_system = true,
                        "System.IO" => file.using_io = true,
                        "System.Runtime.InteropServices" => using_interop = true,
                        _ => bail!(
                            "{}: error CSXX1002: unsupported namespace '{path}'",
                            self.loc(node)
                        ),
                    }
                }
                "global_statement" => {
                    if after_type {
                        bail!(
                            "{}: error CSXX1003: top-level statements must precede type declarations",
                            self.loc(node)
                        );
                    }
                    file.top_level.push(self.stmt(self.only_child(node)?)?);
                }
                "class_declaration" => file.classes.push(self.class(node, using_interop)?),
                "struct_declaration" => file.structs.push(self.struct_decl(node)?),
                _ => return Err(self.unsupported(node)),
            }
        }
        Ok(file)
    }

    fn only_child<'t>(&self, node: Node<'t>) -> Result<Node<'t>> {
        match parts(node).as_slice() {
            [child] => Ok(*child),
            _ => Err(self.unsupported(node)),
        }
    }

    fn modifiers<'s, 't>(
        &self,
        node: Node,
        mut decl: &'s [Node<'t>],
    ) -> Result<(bool, bool, &'s [Node<'t>])> {
        let method = node.kind() == "method_declaration";
        let mut access = None;
        let mut is_static = false;
        let mut external = false;
        while let [modifier, rest @ ..] = decl
            && modifier.kind() == "modifier"
        {
            let word = self.text(*modifier);
            match word {
                "static" if !is_static && node.kind() != "struct_declaration" => is_static = true,
                "extern" if method && !external => external = true,
                "public" | "internal" if access.is_none() => access = Some(true),
                "private" if method && access.is_none() => access = Some(false),
                _ => bail!(
                    "{}: error CSXX1003: invalid, repeated or unsupported modifier '{word}'",
                    self.loc(*modifier)
                ),
            }
            decl = rest;
        }
        if method && !is_static {
            bail!(
                "{}: error CSXX1002: only static methods are supported",
                self.loc(node)
            );
        }
        Ok((access.unwrap_or(false), external, decl))
    }

    fn type_decl<'t>(&self, node: Node<'t>) -> Result<(String, Node<'t>)> {
        let children = parts(node);
        let (_, _, decl) = self.modifiers(node, &children)?;
        let [kw, id, body] = decl else {
            return Err(self.unsupported(node));
        };
        if !matches!(kw.kind(), "class" | "struct") || body.kind() != "declaration_list" {
            return Err(self.unsupported(node));
        }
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
        Ok((name, *body))
    }

    fn class(&self, node: Node, using_interop: bool) -> Result<Class> {
        let (name, body) = self.type_decl(node)?;
        let mut methods = vec![];
        for member in named(body) {
            if member.kind() != "method_declaration" {
                return Err(self.unsupported(member));
            }
            methods.push(self.method(member, using_interop)?);
        }
        Ok(Class {
            loc: self.loc(node),
            name,
            methods,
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

    fn method(&self, node: Node, using_interop: bool) -> Result<Method> {
        let children = parts(node);
        let (import, declaration) = match children.as_slice() {
            [list, rest @ ..] if list.kind() == "attribute_list" => {
                self.dll_import(*list, using_interop)?;
                (true, rest)
            }
            rest => (false, rest),
        };
        let (public, external, decl) = self.modifiers(node, declaration)?;
        if external != import {
            bail!(
                r#"{}: error CSXX1003: use [DllImport("__Internal")] together with static extern"#,
                self.loc(node)
            );
        }
        let [ty, id, tail @ ..] = decl else {
            return Err(self.unsupported(node));
        };
        let (type_params, tail) = match tail {
            [list, rest @ ..] if !external && list.kind() == "type_parameter_list" => {
                let params = named(*list)
                    .map(|param| self.ident(self.only_child(param)?))
                    .collect::<Result<Vec<_>>>()?;
                (params, rest)
            }
            _ => (vec![], tail),
        };
        let [list, rest @ ..] = tail else {
            return Err(self.unsupported(node));
        };
        if list.kind() != "parameter_list" {
            return Err(self.unsupported(*list));
        }
        let ret = self.ty(*ty, true)?;
        let name = self.ident(*id)?;
        let mut params = vec![];
        for p in named(*list) {
            match parts(p).as_slice() {
                [ty, id] if p.kind() == "parameter" => {
                    params.push((self.loc(*id), self.ty(*ty, false)?, self.ident(*id)?))
                }
                _ => return Err(self.unsupported(p)),
            }
        }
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
                let value = named(*arrow)
                    .next()
                    .ok_or_else(|| self.unsupported(*arrow))?;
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
            loc: self.loc(node),
            name,
            external,
            public,
            type_params,
            ret,
            params,
            body,
        })
    }

    fn field<'t>(&self, node: Node<'t>, name: &str) -> Result<Node<'t>> {
        node.child_by_field_name(name)
            .ok_or_else(|| self.unsupported(node))
    }

    fn local_type(&self, ty: Node) -> Result<Option<Type>> {
        if ty.kind() == "implicit_type" {
            Ok(None)
        } else {
            self.ty(ty, false).map(Some)
        }
    }

    fn local_name(&self, id: Node) -> Result<String> {
        if self.text(id) == "await"
            && std::iter::successors(id.parent(), |p| p.parent())
                .any(|p| p.kind() == "global_statement")
        {
            bail!(
                "{}: error CSXX1003: use '@await' as a variable name in top-level statements",
                self.loc(id)
            );
        }
        self.ident(id)
    }

    fn require_unsafe(&self, node: Node) -> Result<()> {
        if !std::iter::successors(node.parent(), |p| p.parent())
            .any(|p| p.kind() == "unsafe_statement")
        {
            bail!(
                "{}: error CSXX1003: pointers require an unsafe block",
                self.loc(node)
            );
        }
        Ok(())
    }

    fn local(&self, node: Node) -> Result<StmtKind> {
        let children = parts(node);
        let [ty, var] = children.as_slice() else {
            bail!(
                "{}: error CSXX1002: declare one local at a time",
                self.loc(node)
            );
        };
        let ty = if ty.kind() == "pointer_type" {
            self.require_unsafe(*ty)?;
            let element = self.ty(self.field(*ty, "type")?, false)?;
            if !matches!(
                element,
                Type::Bool | Type::Int | Type::Long | Type::Float | Type::Double
            ) {
                return Err(self.unsupported(*ty));
            }
            Some(Type::Pointer(Box::new(element)))
        } else {
            self.local_type(*ty)?
        };
        match parts(*var).as_slice() {
            [id, eq, value] if eq.kind() == "=" => {
                let name = self.local_name(*id)?;
                let init = match (&ty, value.kind()) {
                    (
                        Some(Type::Array(element)),
                        "initializer_expression" | "collection_expression",
                    ) => Expr {
                        loc: self.loc(*value),
                        kind: self.array_init(Some(element.as_ref().clone()), *value)?,
                    },
                    _ => self.expr(*value)?,
                };
                Ok(StmtKind::Local(ty, name, init))
            }
            [_] => bail!(
                "{}: error CSXX1002: local declarations require an initializer",
                self.loc(*var)
            ),
            _ => Err(self.unsupported(*var)),
        }
    }

    fn embedded(&self, node: Node) -> Result<Box<Stmt>> {
        if node.kind() == "local_declaration_statement" {
            bail!(
                "{}: error CSXX1003: wrap local declarations in a block here",
                self.loc(node)
            );
        }
        Ok(Box::new(self.stmt(node)?))
    }

    fn stmt(&self, node: Node) -> Result<Stmt> {
        use StmtKind as S;
        let loc = self.loc(node);
        let kind = match node.kind() {
            "block" => S::Block(named(node).map(|n| self.stmt(n)).collect::<Result<_>>()?),
            "unsafe_statement" => match parts(node).as_slice() {
                [_, body] if body.kind() == "block" => S::Unsafe(Box::new(self.stmt(*body)?)),
                _ => return Err(self.unsupported(node)),
            },
            "local_declaration_statement" => match parts(node).as_slice() {
                [decl, _] if decl.kind() == "variable_declaration" => self.local(*decl)?,
                _ => return Err(self.unsupported(node)),
            },
            "expression_statement" => match parts(node).as_slice() {
                [e, _] => S::Expr(self.statement_expr(*e)?),
                _ => return Err(self.unsupported(node)),
            },
            "if_statement" => S::If(
                self.expr(self.field(node, "condition")?)?,
                self.embedded(self.field(node, "consequence")?)?,
                node.child_by_field_name("alternative")
                    .map(|s| self.embedded(s))
                    .transpose()?,
            ),
            "while_statement" => S::While(
                self.expr(self.field(node, "condition")?)?,
                self.embedded(self.field(node, "body")?)?,
            ),
            "foreach_statement" => match parts(node).as_slice() {
                [kw, _, ty, name, _, source, _, body] if kw.kind() == "foreach" => S::ForEach(
                    self.local_type(*ty)?,
                    self.local_name(*name)?,
                    self.expr(*source)?,
                    self.embedded(*body)?,
                ),
                _ => return Err(self.unsupported(node)),
            },
            "for_statement" => {
                if parts(node).iter().any(|n| n.kind() == ",") {
                    bail!(
                        "{loc}: error CSXX1002: multiple for initializers or updates are unsupported"
                    );
                }
                let init = if let Some(n) = node.child_by_field_name("initializer") {
                    let kind = if n.kind() == "variable_declaration" {
                        self.local(n)?
                    } else {
                        S::Expr(self.statement_expr(n)?)
                    };
                    Some(Box::new(Stmt {
                        loc: self.loc(n),
                        kind,
                    }))
                } else {
                    None
                };
                S::For(
                    init,
                    node.child_by_field_name("condition")
                        .map(|e| self.expr(e))
                        .transpose()?,
                    node.child_by_field_name("update")
                        .map(|e| self.statement_expr(e))
                        .transpose()?,
                    self.embedded(self.field(node, "body")?)?,
                )
            }
            "return_statement" => S::Return(named(node).next().map(|v| self.expr(v)).transpose()?),
            "break_statement" => S::Break,
            "continue_statement" => S::Continue,
            "empty_statement" => S::Empty,
            _ => return Err(self.unsupported(node)),
        };
        Ok(Stmt { loc, kind })
    }

    fn statement_expr(&self, node: Node) -> Result<Expr> {
        let expr = self.expr(node)?;
        if !matches!(
            expr.kind,
            ExprKind::Call(..)
                | ExprKind::GenericCall(..)
                | ExprKind::Assign(..)
                | ExprKind::Increment(..)
        ) {
            bail!(
                "{}: error CSXX1003: expected a call, assignment, increment or decrement",
                expr.loc
            );
        }
        Ok(expr)
    }

    fn target(&self, node: Node) -> Result<Box<Expr>> {
        let mut expr = self.expr(node)?;
        while let ExprKind::Group(inner) = expr.kind {
            expr = *inner;
        }
        match expr.kind {
            ExprKind::Name(_) | ExprKind::Member(..) | ExprKind::Index(..) => Ok(Box::new(expr)),
            ExprKind::Unary(ref op, _) if op == "*" => Ok(Box::new(expr)),
            _ => bail!(
                "{}: error CSXX1002: expected a variable as assignment target",
                self.loc(node)
            ),
        }
    }

    fn callee(&self, node: Node) -> Result<String> {
        match node.kind() {
            // The call representation uses unescaped names. Do not interpret
            // an escaped user type such as @int as the built-in int type.
            "identifier"
                if matches!(
                    self.text(node),
                    "@int" | "@long" | "@float" | "@double" | "@string"
                ) =>
            {
                Err(self.unsupported(node))
            }
            "predefined_type"
                if matches!(
                    self.text(node),
                    "int" | "long" | "float" | "double" | "string"
                ) =>
            {
                Ok(self.text(node).to_owned())
            }
            "identifier" => self.ident(node),
            "member_access_expression" | "qualified_name" => match parts(node).as_slice() {
                [base, dot, id] if dot.kind() == "." => {
                    Ok(format!("{}.{}", self.callee(*base)?, self.ident(*id)?))
                }
                _ => Err(self.unsupported(node)),
            },
            _ => Err(self.unsupported(node)),
        }
    }

    fn invocation(&self, node: Node) -> Result<ExprKind> {
        let function = self.field(node, "function")?;
        let args = named(self.field(node, "arguments")?)
            .map(|arg| self.expr(self.only_child(arg)?))
            .collect::<Result<_>>()?;
        let (owner, generic) = match parts(function).as_slice() {
            [base, dot, id]
                if function.kind() == "member_access_expression"
                    && dot.kind() == "."
                    && id.kind() == "generic_name" =>
            {
                (Some(self.ident(*base)?), *id)
            }
            _ if function.kind() == "generic_name" => (None, function),
            _ => return Ok(ExprKind::Call(self.callee(function)?, args)),
        };
        let [id, types] = parts(generic)[..] else {
            return Err(self.unsupported(generic));
        };
        let mut name = self.ident(id)?;
        if let Some(owner) = owner {
            name = format!("{owner}.{name}");
        }
        let types = named(types)
            .map(|ty| self.ty(ty, false))
            .collect::<Result<Vec<_>>>()?;
        if types.is_empty() {
            bail!(
                "{}: error CSXX1003: expected explicit method type arguments",
                self.loc(generic)
            );
        }
        Ok(ExprKind::GenericCall(name, types, args))
    }

    // Tree-sitter may recover "1 + x = y" as "1 + (x = y)" without an ERROR.
    fn operand(&self, node: Node) -> Result<Box<Expr>> {
        if node.kind() == "assignment_expression" {
            bail!(
                "{}: error CSXX1003: an assignment operand requires parentheses",
                self.loc(node)
            );
        }
        Ok(Box::new(self.expr(node)?))
    }

    fn expr(&self, node: Node) -> Result<Expr> {
        use ExprKind as E;
        let loc = self.loc(node);
        let kind = match node.kind() {
            "identifier" => E::Name(self.ident(node)?),
            "integer_literal" => match self.grouped.get(&node.byte_range()) {
                Some(name) => E::Name(name.clone()),
                None => E::Integer(self.text(node).to_owned()),
            },
            "real_literal" => {
                let literal = self.text(node);
                if literal.ends_with(['m', 'M']) {
                    bail!("{loc}: error CSXX1002: decimal literals are unsupported");
                }
                E::Float(literal.to_owned())
            }
            "null_literal" => E::Null,
            "boolean_literal" => E::Bool(self.text(node) == "true"),
            "string_literal" => E::String(self.string(node)?),
            "verbatim_string_literal" => {
                let text = self
                    .text(node)
                    .strip_prefix("@\"")
                    .and_then(|s| s.strip_suffix('"'))
                    .ok_or_else(|| self.unsupported(node))?;
                E::String(text.replace("\"\"", "\""))
            }
            "parenthesized_expression" => match parts(node).as_slice() {
                [_, inner, _] => E::Group(Box::new(self.expr(*inner)?)),
                _ => return Err(self.unsupported(node)),
            },
            "member_access_expression" => match parts(node).as_slice() {
                [base, dot, id] if dot.kind() == "." => {
                    E::Member(Box::new(self.expr(*base)?), self.ident(*id)?)
                }
                _ => return Err(self.unsupported(node)),
            },
            "element_access_expression" => self.index(node)?,
            "array_creation_expression" | "implicit_array_creation_expression" => {
                self.new_array(node)?
            }
            "object_creation_expression" => self.new_struct(node)?,
            "prefix_unary_expression" | "postfix_unary_expression" => {
                let prefix = node.kind() == "prefix_unary_expression";
                let children = parts(node);
                let &[a, b] = children.as_slice() else {
                    return Err(self.unsupported(node));
                };
                let (op, value) = if prefix { (a, b) } else { (b, a) };
                match op.kind() {
                    // Tree-sitter groups *p++ as (*p)++. The former would
                    // increment a pointer in C#, which is unsupported.
                    "++" | "--" if !prefix && value.kind() == "prefix_unary_expression" => {
                        return Err(self.unsupported(node));
                    }
                    "++" | "--" => E::Increment(self.target(value)?, op.kind() == "++", prefix),
                    "*" | "&" if prefix => {
                        self.require_unsafe(node)?;
                        E::Unary(op.kind().to_owned(), self.operand(value)?)
                    }
                    "+" | "-" | "~" | "!" if prefix => {
                        E::Unary(op.kind().to_owned(), self.operand(value)?)
                    }
                    _ => return Err(self.unsupported(op)),
                }
            }
            "binary_expression" | "assignment_expression" => {
                let op = self.field(node, "operator")?;
                if matches!(op.kind(), "??" | "??=") {
                    return Err(self.unsupported(op));
                }
                let left = self.field(node, "left")?;
                let right = self.field(node, "right")?;
                let op = op.kind().to_owned();
                if node.kind() == "assignment_expression" {
                    E::Assign(self.target(left)?, op, Box::new(self.expr(right)?))
                } else {
                    E::Binary(op, self.operand(left)?, self.operand(right)?)
                }
            }
            "invocation_expression" => self.invocation(node)?,
            _ => return Err(self.unsupported(node)),
        };
        Ok(Expr { loc, kind })
    }

    fn string(&self, node: Node) -> Result<String> {
        // UTF-16 also handles two consecutive \u escapes forming a surrogate pair.
        let mut units = vec![];
        for part in named(node) {
            let s = self.text(part);
            let invalid = || {
                anyhow!(
                    "{}: error CSXX1004: invalid string escape {s:?}",
                    self.loc(part)
                )
            };
            let ch = match part.kind() {
                "string_literal_content" => {
                    if s.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']) {
                        bail!(
                            "{}: error CSXX1004: newline in string literal",
                            self.loc(part)
                        );
                    }
                    units.extend(s.encode_utf16());
                    continue;
                }
                "escape_sequence" => match s {
                    "\\'" => '\'',
                    "\\\"" => '"',
                    "\\\\" => '\\',
                    "\\0" => '\0',
                    "\\a" => '\x07',
                    "\\b" => '\x08',
                    "\\e" => '\x1b',
                    "\\f" => '\x0c',
                    "\\n" => '\n',
                    "\\r" => '\r',
                    "\\t" => '\t',
                    "\\v" => '\x0b',
                    _ if s.starts_with("\\u") || s.starts_with("\\x") => {
                        units.push(u16::from_str_radix(&s[2..], 16).map_err(|_| invalid())?);
                        continue;
                    }
                    _ if s.starts_with("\\U") => u32::from_str_radix(&s[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(invalid)?,
                    _ => return Err(invalid()),
                },
                _ => return Err(self.unsupported(part)),
            };
            units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        }
        String::from_utf16(&units).map_err(|_| {
            anyhow!(
                "{}: error CSXX1004: unsupported unpaired UTF-16 surrogate",
                self.loc(node)
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> Result<File> {
        parse(Path::new("app/Program.csxx"), s)
    }

    #[test]
    fn comments_and_literals_preserve_values() {
        let file = read(
            r#"using /*c*/ System;
            var @for = 0xCA_FEL;
            System /*x*/ . Console.WriteLine(/*note*/"A\n\x42\uD83D\uDE80\u2713\U0001F600\\\"");"#,
        )
        .unwrap();
        assert!(file.using_system);
        let StmtKind::Local(None, name, value) = &file.top_level[0].kind else {
            panic!()
        };
        assert_eq!(name, "for");
        assert!(matches!(&value.kind, ExprKind::Integer(n) if n == "0xCA_FEL"));
        let StmtKind::Expr(call) = &file.top_level[1].kind else {
            panic!()
        };
        let ExprKind::Call(target, args) = &call.kind else {
            panic!()
        };
        assert_eq!(target, "System.Console.WriteLine");
        assert!(matches!(&args[0].kind, ExprKind::String(s) if s == "A\nB🚀✓😀\\\""));
    }

    #[test]
    fn grouped_identifiers_use_binary_precedence_not_cast_precedence() {
        use ExprKind::*;
        fn shape(expr: &Expr) -> std::string::String {
            match &expr.kind {
                Name(n) | Integer(n) => n.clone(),
                Group(x) => format!("[{}]", shape(x)),
                Unary(op, x) => format!("({op}{})", shape(x)),
                Binary(op, x, y) => format!("({} {op} {})", shape(x), shape(y)),
                _ => panic!("unexpected expression {expr:?}"),
            }
        }
        for (source, expected) in [
            ("(Δx /*x*/) + y * 2", "([Δx] + (y * 2))"),
            ("(x) * (y) - 3", "(([x] * [y]) - 3)"),
            ("2 * (x) + (@class) & 7", "(((2 * [x]) + [class]) & 7)"),
            ("(x) - (y) - z", "(([x] - [y]) - z)"),
            ("-(2147483648)", "(-[2147483648])"),
        ] {
            let file = read(&format!("return {source};")).unwrap();
            let StmtKind::Return(Some(expr)) = &file.top_level[0].kind else {
                panic!()
            };
            assert_eq!(shape(expr), expected);
        }
        read("int x = 0; ((x)) = 1; (x)++; ++(x);").unwrap();
    }

    #[test]
    fn await_is_contextual_in_top_level_declarations() {
        for src in [
            "int await = 3;",
            "{ var await = 1; }",
            "for (int await = 0; ; ) break;",
        ] {
            let error = read(src).expect_err(src).to_string();
            assert!(error.contains("error CSXX1003: use '@await'"), "{error}");
        }
        read("int @await = 3; return @await;").unwrap();
        read("class C { static int Main() { int await = 3; return @await; } }").unwrap();
    }

    #[test]
    fn method_visibility_and_forms() {
        let file = read(
            "internal static class MathOps {
                static int Step(int n) => n + 1;
                private static int Twice(int n) { return Step(Step(n)); }
                public static long Add(long a, long b) => a + b;
                internal static void Print(int x) => System.Console.WriteLine(x);
            }",
        )
        .unwrap();
        let methods = &file.classes[0].methods;
        assert_eq!(
            methods.iter().map(|m| m.public).collect::<Vec<_>>(),
            [false, false, true, true]
        );
        assert_eq!(methods[2].params.len(), 2);
        assert!(matches!(methods[0].body.kind, StmtKind::Return(Some(_))));
        assert!(matches!(methods[3].body.kind, StmtKind::Expr(_)));
    }

    #[test]
    fn for_clauses_and_signed_steps() {
        let file = read(
            "for (int n = 0; n < 10; /*c*/ ++n) if (n != 3) continue; else break;
             for (i = 2; i > 0; i--) { while (true) break; }
             for (;;) ;",
        )
        .unwrap();
        let StmtKind::For(Some(init), Some(_), Some(step), _) = &file.top_level[0].kind else {
            panic!()
        };
        assert!(matches!(init.kind, StmtKind::Local(Some(Type::Int), ..)));
        assert!(matches!(step.kind, ExprKind::Increment(_, true, true)));
        let StmtKind::For(Some(init), _, Some(step), _) = &file.top_level[1].kind else {
            panic!()
        };
        assert!(matches!(init.kind, StmtKind::Expr(_)));
        assert!(matches!(step.kind, ExprKind::Increment(_, false, false)));
        assert!(matches!(
            file.top_level[2].kind,
            StmtKind::For(None, None, None, _)
        ));
    }

    #[test]
    fn diagnostics_keep_original_file_line_and_column() {
        let error = read("// ok\r\n/*✓*/ int class = 1;")
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("app/Program.csxx:2:11: error CSXX1003:"),
            "{error}"
        );
        let missing = read("Console.WriteLine(42;").unwrap_err().to_string();
        assert!(
            missing.contains("error CSXX1001: expected ')'"),
            "{missing}"
        );
    }

    #[test]
    fn imports_entry_parameters_and_numeric_calls() {
        let file = read(
            "using System /* comment */ . IO;
            class Program {
                static int Main(string[] args) {
                    string text = File.ReadAllText(args[0]);
                    if (text == null) return 0;
                    return int.Parse(text);
                }
            }",
        )
        .unwrap();
        assert!(file.using_io && !file.using_system);
        let main = &file.classes[0].methods[0];
        assert_eq!(main.params[0].1, Type::Array(Box::new(Type::String)));
        let StmtKind::Block(body) = &main.body.kind else {
            panic!()
        };
        let StmtKind::If(test, ..) = &body[1].kind else {
            panic!()
        };
        assert!(
            matches!(&test.kind, ExprKind::Binary(_, _, rhs) if matches!(rhs.kind, ExprKind::Null))
        );
        let StmtKind::Return(Some(expr)) = &body[2].kind else {
            panic!()
        };
        assert!(matches!(&expr.kind, ExprKind::Call(name, _) if name == "int.Parse"));
    }

    #[test]
    fn internal_native_imports_require_an_exact_scalar_signature() {
        let file = read(
            r#"using System.Runtime.InteropServices;
            static class Native {
                [DllImport("__Internal")] public static extern int Triple(int n);
                [DllImport("__Internal")] static extern double Mix(float x, long y);
                static int Wrap(int x) => Triple(x);
            }"#,
        )
        .unwrap();
        let methods = &file.classes[0].methods;
        assert!(methods[0].external && methods[0].public);
        assert!(matches!(methods[0].body.kind, StmtKind::Empty));
        assert_eq!(methods[1].ret, Type::Double);
        assert!(!methods[2].external);
        read(r#"class N { [System.Runtime.InteropServices.DllImport("__Internal")] static extern void Reset(); }"#).unwrap();
        read(r#"class N { [DllImport("__Internal")] static extern void Reset(); }"#).unwrap_err();

        for decl in [
            r#"static extern int Fn();"#,
            r#"[DllImport("__Internal")] static void Fn() {}"#,
            r#"[DllImport("__Internal")] static extern int Fn() => 1;"#,
            r#"[DllImport("__Internal")] extern int Fn();"#,
            r#"[DllImport("__Internal")] static extern bool Fn();"#,
            r#"[DllImport("__Internal")] static extern int Fn(string name);"#,
            r#"[DllImport("other")] static extern int Fn();"#,
            r#"[DllImport("__Internal", EntryPoint = "fn")] static extern int Fn();"#,
            r#"[DllImport("__Internal"), Obsolete] static extern int Fn();"#,
            r#"[DllImport("__Internal")] [Obsolete] static extern int Fn();"#,
            r#"[Obsolete] static void Fn() {}"#,
        ] {
            let source = format!("using System.Runtime.InteropServices; class N {{ {decl} }}");
            read(&source).expect_err(decl);
        }
    }

    #[test]
    fn arrays_keep_initializers_bounds_and_loop_types() {
        let file = read(
            "int[] a = {1,2,};
             double[] b = [1.5, .2e3, 5d];
             var c = new float[] {1f};
             var d = new[] {3, 5};
             var e = new int[a.Length];
             foreach (int x in a) e[x]++;",
        )
        .unwrap();
        let stmts = &file.top_level;
        for (stmt, (expected, len)) in stmts.iter().zip([
            (Some(Type::Int), 2),
            (Some(Type::Double), 3),
            (Some(Type::Float), 1),
            (None, 2),
        ]) {
            let StmtKind::Local(_, _, value) = &stmt.kind else {
                panic!()
            };
            let ExprKind::NewArray(ty, None, items) = &value.kind else {
                panic!()
            };
            assert_eq!(*ty, expected);
            assert_eq!(items.len(), len);
        }
        let StmtKind::Local(_, _, value) = &stmts[4].kind else {
            panic!()
        };
        let ExprKind::NewArray(_, Some(size), _) = &value.kind else {
            panic!()
        };
        assert!(matches!(&size.kind, ExprKind::Member(_, id) if id == "Length"));
        assert!(matches!(
            stmts[5].kind,
            StmtKind::ForEach(Some(Type::Int), ..)
        ));
    }

    #[test]
    fn struct_fields_and_nested_assignment_targets() {
        let file = read(
            "Point p = new Point { X = 1, Y = 2 };
             var points = new Point[] { p, new Point() };
             points[i++].X += p.Y;
             public struct Point { public double X, Y; }",
        )
        .unwrap();
        assert_eq!(file.structs[0].fields.len(), 2);
        let StmtKind::Local(_, _, init) = &file.top_level[0].kind else {
            panic!()
        };
        assert!(
            matches!(&init.kind, ExprKind::NewStruct(name, fields) if name == "Point" && fields.len() == 2)
        );
        let StmtKind::Expr(stmt) = &file.top_level[2].kind else {
            panic!()
        };
        let ExprKind::Assign(target, op, _) = &stmt.kind else {
            panic!()
        };
        assert_eq!(op, "+=");
        let ExprKind::Member(base, field) = &target.kind else {
            panic!()
        };
        assert_eq!(field, "X");
        assert!(
            matches!(&base.kind, ExprKind::Index(_, index) if matches!(index.kind, ExprKind::Increment(_, true, false)))
        );
    }

    #[test]
    fn pointer_syntax_requires_unsafe_and_explicit_local_types() {
        let file = read(
            "unsafe {
                int x = 3;
                int* p = &x;
                *p += 2;
                (*p)++;
                ++*p;
                System.Console.WriteLine(*p);
            }",
        )
        .unwrap();
        let StmtKind::Unsafe(body) = &file.top_level[0].kind else {
            panic!()
        };
        let StmtKind::Block(stmts) = &body.kind else {
            panic!()
        };
        let StmtKind::Local(Some(Type::Pointer(ty)), _, init) = &stmts[1].kind else {
            panic!()
        };
        assert_eq!(**ty, Type::Int);
        assert!(matches!(&init.kind, ExprKind::Unary(op, _) if op == "&"));
        let StmtKind::Expr(stmt) = &stmts[2].kind else {
            panic!()
        };
        assert!(matches!(&stmt.kind, ExprKind::Assign(target, op, _)
            if op == "+=" && matches!(&target.kind, ExprKind::Unary(deref, _) if deref == "*")));
        for source in [
            "int* p = &x;",
            "var x = *p;",
            "var p = &x;",
            "unsafe { *p++; }",
            "unsafe { string* p = &s; }",
            "unsafe { int** pp = &p; }",
            "unsafe { S* p = &x; }",
            "unsafe { int*[] a = new int*[1]; }",
            "unsafe { F<int*>(p); }",
            "struct S { public int* X; }",
            "class C { static int* F(int* p) => p; }",
        ] {
            read(source).expect_err(source);
        }
    }

    #[test]
    fn reject_unsupported_array_and_struct_forms() {
        for source in [
            "var a = new int[];",
            "int[2] x = {1,2};",
            "int[,] x = new int[1,2];",
            "var x = new int[2][];",
            "var x = new int[2][1];",
            "var a = new int[2] {1,2};",
            "var a = new[] {};",
            "var a = {1,2};",
            "int[] x = [..arr];",
            "a[ref i]++;",
            "a[1,] = 0;",
            "a[i,j] = 0;",
            "foreach (ref int v in a) v++;",
            "await foreach (var v in a) F(v);",
            "struct S { private int X; }",
            "struct S { public int X = 1; }",
            "static struct S {}",
            "struct S {} using System.IO;",
            "struct S {} return;",
            "var p = new S;",
            "var p = new S(42);",
            "var p = new S { X = {1, 2} };",
            "var p = new S { X += 1 };",
            "var x = 1.5m;",
            "var x = @int.Parse(text);",
        ] {
            let error = read(source).expect_err(source).to_string();
            assert!(error.contains("error CSXX1"), "{source}: {error}");
        }
    }

    #[test]
    fn never_drop_unsupported_syntax_or_accept_recovery_nodes() {
        for src in [
            "int i = ;",
            "var x;",
            "int i = 0, j = 1;",
            "if (true) int x = 1;",
            "int y = 2 + x = 1;",
            "int x = (int) -1;",
            "int x = (T) y;",
            "int x = (if) + 1;",
            "var x = 12uLl;",
            "var x = 0x1LL;",
            "var x = 0b100_;",
            r#"F("\u123");"#,
            r#"F("\uD800");"#,
            r#"F("\U00110000");"#,
            r#"F("\?");"#,
            "F(1,);",
            "class C { static int F(int n, /*c*/) => n; }",
            "for (;; i + 1) ;",
            "for (;; i++, j--) ;",
            "class C {} return;",
            "using static System;",
            "return; using System;",
            "class while {}",
            "private class C {}",
            "public internal class C {}",
            "class C { static static void F() {} }",
            "class C { void F() {} }",
            "class C { static void F(ref int n) {} }",
            "class C { static int x; }",
            "Console.WriteLine(ref x);",
            "Console.WriteLine(\"abc\"u8);",
            "int x = 1;\n#nullable enable\nreturn;",
            "var x = true ? 1 : 0;",
        ] {
            let err = read(src).expect_err(src).to_string();
            assert!(
                err.starts_with("app/Program.csxx:") && err.contains(": error CSXX1"),
                "{src}: {err}"
            );
        }
    }
}
