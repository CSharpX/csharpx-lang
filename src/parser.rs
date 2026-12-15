//! Convert tree-sitter's permissive C# syntax tree to the supported CSharpX subset.
use crate::ast::*;
use anyhow::{Result, anyhow, bail};
use std::{borrow::Cow, collections::HashMap, ops::Range, path::Path};
use tree_sitter::{Node, Parser};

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
        match self.text(node) {
            "void" if allow_void => Ok(Type::Void),
            "bool" => Ok(Type::Bool),
            "int" => Ok(Type::Int),
            "long" => Ok(Type::Long),
            "string" => Ok(Type::String),
            ty => bail!(
                "{}: error CSXX1002: invalid or unsupported type '{ty}' here",
                self.loc(node)
            ),
        }
    }

    fn file(&self, root: Node) -> Result<File> {
        let mut file = File {
            loc: self.loc(root),
            using_system: false,
            top_level: vec![],
            classes: vec![],
        };
        for node in named(root) {
            match node.kind() {
                "using_directive" => {
                    if !file.classes.is_empty() || !file.top_level.is_empty() {
                        bail!(
                            "{}: error CSXX1003: using directives must come first",
                            self.loc(node)
                        );
                    }
                    match parts(node).as_slice() {
                        [_, id, _] if self.ident(*id)? == "System" => file.using_system = true,
                        _ => bail!(
                            "{}: error CSXX1002: only 'using System;' is supported",
                            self.loc(node)
                        ),
                    }
                }
                "global_statement" => {
                    if !file.classes.is_empty() {
                        bail!(
                            "{}: error CSXX1003: top-level statements must precede classes",
                            self.loc(node)
                        );
                    }
                    file.top_level.push(self.stmt(self.only_child(node)?)?);
                }
                "class_declaration" => file.classes.push(self.class(node)?),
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
    ) -> Result<(bool, &'s [Node<'t>])> {
        let method = node.kind() == "method_declaration";
        let mut access = None;
        let mut is_static = false;
        while let [modifier, rest @ ..] = decl
            && modifier.kind() == "modifier"
        {
            let word = self.text(*modifier);
            match word {
                "static" if !is_static => is_static = true,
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
        Ok((access.unwrap_or(false), decl))
    }

    fn class(&self, node: Node) -> Result<Class> {
        let children = parts(node);
        let (_, decl) = self.modifiers(node, &children)?;
        let [kw, id, body] = decl else {
            return Err(self.unsupported(node));
        };
        if kw.kind() != "class" || body.kind() != "declaration_list" {
            return Err(self.unsupported(node));
        }
        let name = self.ident(*id)?;
        if matches!(
            self.text(*id),
            "file" | "required" | "scoped" | "extension" | "closed"
        ) {
            bail!(
                "{}: error CSXX1002: unsupported class name '{name}'",
                self.loc(*id)
            );
        }
        let mut methods = vec![];
        for member in named(*body) {
            if member.kind() != "method_declaration" {
                return Err(self.unsupported(member));
            }
            methods.push(self.method(member)?);
        }
        Ok(Class {
            loc: self.loc(node),
            name,
            methods,
        })
    }

    fn method(&self, node: Node) -> Result<Method> {
        let children = parts(node);
        let (public, decl) = self.modifiers(node, &children)?;
        let [ty, id, list, rest @ ..] = decl else {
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
        let body = match rest {
            [block] if block.kind() == "block" => self.stmt(*block)?,
            [arrow, semi] if arrow.kind() == "arrow_expression_clause" && semi.kind() == ";" => {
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
            public,
            ret,
            params,
            body,
        })
    }

    fn field<'t>(&self, node: Node<'t>, name: &str) -> Result<Node<'t>> {
        node.child_by_field_name(name)
            .ok_or_else(|| self.unsupported(node))
    }

    fn local(&self, node: Node) -> Result<StmtKind> {
        let children = parts(node);
        let [ty, var] = children.as_slice() else {
            bail!(
                "{}: error CSXX1002: declare one local at a time",
                self.loc(node)
            );
        };
        let ty = if ty.kind() == "implicit_type" {
            None
        } else {
            Some(self.ty(*ty, false)?)
        };
        match parts(*var).as_slice() {
            [id, eq, value] if eq.kind() == "=" => {
                if self.text(*id) == "await"
                    && std::iter::successors(node.parent(), |p| p.parent())
                        .any(|p| p.kind() == "global_statement")
                {
                    bail!(
                        "{}: error CSXX1003: use '@await' as a variable name in top-level statements",
                        self.loc(*id)
                    );
                }
                Ok(StmtKind::Local(ty, self.ident(*id)?, self.expr(*value)?))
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
            ExprKind::Call(..) | ExprKind::Assign(..) | ExprKind::Increment(..)
        ) {
            bail!(
                "{}: error CSXX1003: expected a call, assignment, increment or decrement",
                expr.loc
            );
        }
        Ok(expr)
    }

    fn target(&self, node: Node) -> Result<String> {
        let mut expr = self.expr(node)?;
        while let ExprKind::Group(inner) = expr.kind {
            expr = *inner;
        }
        match expr.kind {
            ExprKind::Name(name) => Ok(name),
            _ => bail!(
                "{}: error CSXX1002: expected a variable as assignment target",
                self.loc(node)
            ),
        }
    }

    fn callee(&self, node: Node) -> Result<String> {
        match node.kind() {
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
            "prefix_unary_expression" | "postfix_unary_expression" => {
                let prefix = node.kind() == "prefix_unary_expression";
                let children = parts(node);
                let &[a, b] = children.as_slice() else {
                    return Err(self.unsupported(node));
                };
                let (op, value) = if prefix { (a, b) } else { (b, a) };
                match op.kind() {
                    "++" | "--" => E::Increment(self.target(value)?, op.kind() == "++", prefix),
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
            "invocation_expression" => {
                let name = self.callee(self.field(node, "function")?)?;
                let args = named(self.field(node, "arguments")?)
                    .map(|arg| self.expr(self.only_child(arg)?))
                    .collect::<Result<_>>()?;
                E::Call(name, args)
            }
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
            System /*x*/ . Console.WriteLine(/*note*/"A\n\x42\uD83D\uDE80\u4e2d\U0001F600\\\"");"#,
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
        assert!(matches!(&args[0].kind, ExprKind::String(s) if s == "A\nB🚀中😀\\\""));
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
            ("(变量 /*x*/) + y * 2", "([变量] + (y * 2))"),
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
        let error = read("// ok\r\n/*中*/ int class = 1;")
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
