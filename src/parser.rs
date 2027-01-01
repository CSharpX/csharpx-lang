//! Convert tree-sitter's permissive C# syntax tree to the supported CSharpX subset.
use crate::ast::*;
use anyhow::{Result, anyhow, bail, ensure};
use std::{borrow::Cow, collections::HashMap, ops::Range, path::Path};
use tree_sitter::{Node, Parser};

mod aggregates;
mod choices;
mod contracts;
mod declarations;
mod deconstruction;
mod enums;
mod exceptions;
mod functional;
mod pointers;
mod preproc;
mod records;
mod strings;
mod units;
mod using;
mod workers;

#[cfg(test)]
pub fn parse(path: &Path, source: &str) -> Result<File> {
    Ok(parse_units(path, source)?.remove(0))
}

pub fn default_defines() -> Vec<String> {
    crate::target::TargetSpec::host()
        .preproc_symbols(MemoryProfile::Managed)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

pub fn parse_units(path: &Path, source: &str) -> Result<Vec<File>> {
    let defines = default_defines();
    let def_blob = defines.join(";");
    let key = crate::cache::digest(&[
        path.as_os_str().as_encoded_bytes(),
        source.as_bytes(),
        def_blob.as_bytes(),
    ]);
    crate::frontend::parse_with_defines(path, source, &key, &defines)
}

#[allow(dead_code)]
pub(super) fn parse_uncached(path: &Path, source: &str) -> Result<Vec<File>> {
    parse_uncached_with_defines(path, source, &default_defines())
}

pub(super) fn parse_uncached_with_defines(
    path: &Path,
    source: &str,
    defines: &[String],
) -> Result<Vec<File>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_c_sharp::LANGUAGE.into())?;
    let mut reader = Reader {
        path,
        source,
        ascii: source.is_ascii(),
        grouped: HashMap::new(),
        pointer_updates: HashMap::new(),
        pointer_targets: HashMap::new(),
        call_types: HashMap::new(),
        tuple_names: HashMap::new(),
    };
    let mut input = Cow::Borrowed(source.as_bytes());
    preproc::preprocess(path, source, &mut input, defines)?;
    strings::mask_empty_interpolations(source, &mut input);
    let mut reparses = 0;
    loop {
        let tree = parser
            .parse(input.as_ref(), None)
            .ok_or_else(|| anyhow!("{}:1:1: error CSXX1001: C# parsing failed", path.display()))?;
        let root = tree.root_node();
        if recover_required(root, &mut input)
            || reader.recover_pointer_updates(root, &mut input)
            || reader.recover_pointer_targets(root, &mut input)
        {
            continue;
        }
        let known = reader.grouped.len() + reader.call_types.len() + reader.tuple_names.len();
        reader.validate(root, 0)?;
        reader.validate_pointer_updates(root)?;
        reader.validate_pointer_targets(root)?;
        // Reparse the whole expression for precedence. (x)*(y)+1 can expose
        // another ambiguity on the second pass. Other casts reach the checker.
        if reader.grouped.len() + reader.call_types.len() + reader.tuple_names.len() == known
            || reparses == 2
        {
            reader.validate_tuple_names(root)?;
            return reader.units(root);
        }
        for range in reader.grouped.keys() {
            input.to_mut()[range.clone()].fill(b'0');
        }
        for (range, _) in reader.tuple_names.values() {
            input.to_mut()[range.clone()].fill(b' ');
        }
        for (range, _) in reader.call_types.values() {
            for byte in &mut input.to_mut()[range.clone()] {
                if !matches!(*byte, b'\n' | b'\r') {
                    *byte = b' ';
                }
            }
        }
        reparses += 1;
    }
}

struct Reader<'a> {
    path: &'a Path,
    source: &'a str,
    ascii: bool,
    grouped: HashMap<Range<usize>, String>,
    pointer_updates: HashMap<usize, pointers::Update>,
    pointer_targets: HashMap<Range<usize>, bool>,
    // End of the method identifier -> ambiguous <T> span and recovered type.
    call_types: HashMap<usize, (Range<usize>, Type)>,
    // Type start -> original label span and name in a tuple type argument.
    tuple_names: HashMap<usize, (Range<usize>, String)>,
}

// Keep punctuation for constructs where named children alone are ambiguous
// (e.g. "using static", ref arguments and assignment operators).
fn parts(node: Node) -> Vec<Node> {
    node.children(&mut node.walk())
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn tokens<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>, depth: u32) {
    if depth > 128 || node.is_missing() || node.kind() == "comment" {
        return;
    }
    if node.child_count() == 0 {
        out.push(node);
        return;
    }
    for child in node.children(&mut node.walk()) {
        tokens(child, out, depth + 1);
    }
}

// The grammar can consume an assignment to a local called 'required' as
// a member modifier inside a block. Change the first byte in the parsing
// copy only. All identifiers and diagnostics still read the original text.
fn recover_required(root: Node, input: &mut Cow<[u8]>) -> bool {
    if !root.has_error() || !input.windows(8).any(|w| w == b"required") {
        return false;
    }
    let mut leaves = Vec::new();
    tokens(root, &mut leaves, 0);
    let mut changed = false;
    for pair in leaves.windows(2) {
        let word = pair[0];
        if word.kind() != "required" || &input[word.byte_range()] != b"required" {
            continue;
        }
        let tail = &input[pair[1].start_byte()..];
        if [
            "=", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "??=",
        ]
        .iter()
        .any(|op| tail.starts_with(op.as_bytes()))
        {
            input.to_mut()[word.start_byte()] = b'_';
            changed = true;
        }
    }
    changed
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
        let feature = match node.kind() {
            "lambda_expression" | "anonymous_method_expression" => {
                "expected a synchronous lambda or a Task.Run worker"
            }
            "record_declaration" => {
                "only non-generic positional record classes and record structs ending with ';' are supported"
            }
            "lock_statement" => "lock is unsupported. Workers cannot share mutable managed objects",
            "local_declaration_statement"
                if self.text(node).starts_with("using")
                    || self.text(node).starts_with("await using") =>
            {
                "expected a using declaration with one initialized resource"
            }
            "using_statement" => "expected a using statement with one disposable resource",
            "array_rank_specifier" => {
                "use one length per axis or omit all lengths for a rectangular initializer"
            }
            "local_function_statement" => {
                "local functions are unsupported. Declare a static method on a class"
            }
            "query_expression" => "expected a from clause followed by where, orderby or select",
            kind => {
                return anyhow!(
                    "{}: error CSXX1002: unsupported C# syntax '{}'",
                    self.loc(node),
                    kind.replace('_', " ")
                );
            }
        };
        anyhow!("{}: error CSXX1002: {feature}", self.loc(node))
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
        if node.kind() == "attribute" {
            self.check_contract_target(node)?;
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
        // new List<(A key, B value)> { ... } can be parsed as
        // ((new List) < (A key, B value)) > { ... }. Mask only names in
        // declaration expressions. Reparse the initializer and any postfixes
        // normally, then restore names on the matching tuple elements.
        if node.kind() == "binary_expression"
            && node
                .child_by_field_name("operator")
                .is_some_and(|n| n.kind() == ">")
            && self.text(self.field(node, "right")?).starts_with('{')
            && let left = self.field(node, "left")?
            && left.kind() == "binary_expression"
            && left
                .child_by_field_name("operator")
                .is_some_and(|n| n.kind() == "<")
            && let creation = self.field(left, "left")?
            && creation.kind() == "object_creation_expression"
            && !named(creation)
                .any(|n| matches!(n.kind(), "argument_list" | "initializer_expression"))
            && let tuple = self.field(left, "right")?
            && tuple.kind() == "tuple_expression"
        {
            for arg in named(tuple) {
                if let [decl] = parts(arg).as_slice()
                    && decl.kind() == "declaration_expression"
                    && let Some(label) = decl.child_by_field_name("name")
                    && label.kind() == "identifier"
                {
                    self.tuple_names
                        .insert(decl.start_byte(), (label.byte_range(), self.ident(label)?));
                }
            }
        }
        // C# generic disambiguation: when a valid type argument list is
        // followed by '(', the invocation wins. In particular the grammar
        // can parse (float)x.Read<Half>(i) as two comparisons. Mask only
        // the angle list and reparse so postfixes and casts bind normally.
        if node.kind() == "binary_expression"
            && let Some(gt) = node
                .child_by_field_name("operator")
                .filter(|t| t.kind() == ">")
            && self.text(self.field(node, "right")?).starts_with('(')
            && let left = self.field(node, "left")?
            && left.kind() == "binary_expression"
            && let Some(lt) = left
                .child_by_field_name("operator")
                .filter(|t| t.kind() == "<")
        {
            let arg = self.field(left, "right")?;
            let mut last = self.field(left, "left")?;
            while last.kind() != "identifier" && last.child_count() > 0 {
                last = last.child(last.child_count() as u32 - 1).unwrap();
            }
            if last.kind() == "identifier"
                && matches!(
                    arg.kind(),
                    "identifier" | "member_access_expression" | "qualified_name"
                )
                && let Ok(ty) = self.named_type(arg)
            {
                self.call_types
                    .insert(last.end_byte(), (lt.start_byte()..gt.end_byte(), ty));
            }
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

    fn validate_tuple_names(&self, root: Node) -> Result<()> {
        for &start in self.tuple_names.keys() {
            let mut current = root.descendant_for_byte_range(start, start + 1);
            while let Some(n) = current {
                if n.kind() == "tuple_element" || n.start_byte() != start {
                    break;
                }
                current = n.parent();
            }
            ensure!(
                current.is_some_and(|n| n.kind() == "tuple_element"
                    && n.start_byte() == start
                    && n.child_by_field_name("name").is_none()),
                "{}: error CSXX1001: expected a named tuple type argument",
                self.loc(current.unwrap_or(root))
            );
        }
        Ok(())
    }

    fn ty(&self, node: Node, allow_void: bool) -> Result<Type> {
        if node.kind() == "tuple_type" {
            let mut fields = Vec::new();
            let mut types = Vec::new();
            for element in named(node) {
                types.push(self.ty(self.field(element, "type")?, false)?);
                fields.push((
                    element
                        .child_by_field_name("name")
                        .map(|n| self.ident(n))
                        .transpose()?
                        .or_else(|| {
                            self.tuple_names
                                .get(&element.start_byte())
                                .map(|(_, s)| s.clone())
                        }),
                    true,
                ));
            }
            return Ok(Type::Generic(
                crate::tuples::signature(&self.loc(node), &fields)?,
                types,
            ));
        }
        if node.kind() == "nullable_type" {
            return Ok(Type::Annotated(Box::new(
                self.ty(self.field(node, "type")?, false)?,
            )));
        }
        if node.kind() == "array_type" {
            if self.matrix_rank(node)? {
                let rank = self.field(node, "rank")?;
                let arity = self.rectangular_arity(rank)?;
                if named(rank).next().is_some() {
                    return Err(self.unsupported(rank));
                }
                return Ok(Type::Matrix(
                    Box::new(self.ty(self.field(node, "type")?, false)?),
                    arity,
                ));
            }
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
            "char" => Ok(Type::Char),
            "sbyte" => Ok(Type::SByte),
            "byte" => Ok(Type::Byte),
            "short" => Ok(Type::Short),
            "ushort" => Ok(Type::UShort),
            "int" => Ok(Type::Int),
            "long" => Ok(Type::Long),
            "uint" => Ok(Type::UInt),
            "ulong" => Ok(Type::ULong),
            "float" => Ok(Type::Float),
            "double" => Ok(Type::Double),
            "decimal" => Ok(Type::Decimal),
            "nint" => Ok(Type::Struct(crate::stdlib::INT_PTR.into())),
            "nuint" => Ok(Type::Struct(crate::stdlib::UINT_PTR.into())),
            "string" => Ok(Type::String),
            "object" => Ok(Type::Struct(crate::stdlib::OBJECT.into())),
            _ if matches!(
                node.kind(),
                "identifier" | "qualified_name" | "alias_qualified_name" | "generic_name"
            ) =>
            {
                self.named_type(node)
            }
            ty => bail!(
                "{}: error CSXX1002: invalid or unsupported type '{ty}' here",
                self.loc(node)
            ),
        }
    }

    fn only_child<'t>(&self, node: Node<'t>) -> Result<Node<'t>> {
        match parts(node).as_slice() {
            [child] => Ok(*child),
            _ => Err(self.unsupported(node)),
        }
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
            && std::iter::successors(id.parent(), |p| p.parent()).any(|p| {
                p.kind() == "global_statement"
                    || (p.kind() == "method_declaration"
                        && parts(p)
                            .iter()
                            .any(|n| n.kind() == "modifier" && self.text(*n) == "async"))
            })
        {
            bail!(
                "{}: error CSXX1003: use '@await' as a variable name in an async context",
                self.loc(id)
            );
        }
        self.ident(id)
    }

    pub(super) fn ty_or_ptr(&self, node: Node, allow_void: bool) -> Result<Type> {
        if node.kind() == "pointer_type" {
            self.require_unsafe(node)?;
            let element = self.ty(self.field(node, "type")?, true)?;
            if element != Type::Void
                && !(element.numeric() && element != Type::Decimal)
                && !matches!(element, Type::Bool | Type::Char | Type::Struct(_))
            {
                return Err(self.unsupported(node));
            }
            return Ok(Type::Pointer(Box::new(element)));
        }
        self.ty(node, allow_void)
    }

    pub(super) fn in_unsafe_context(&self, node: Node) -> bool {
        std::iter::successors(Some(node), |p| p.parent()).any(|p| {
            p.kind() == "unsafe_statement"
                || (matches!(
                    p.kind(),
                    "class_declaration"
                        | "struct_declaration"
                        | "method_declaration"
                        | "local_function_statement"
                        | "constructor_declaration"
                        | "field_declaration"
                ) && parts(p)
                    .iter()
                    .any(|n| n.kind() == "modifier" && self.text(*n) == "unsafe"))
        })
    }

    fn require_unsafe(&self, node: Node) -> Result<()> {
        if !self.in_unsafe_context(node) {
            bail!(
                "{}: error CSXX1003: pointers require an unsafe block",
                self.loc(node)
            );
        }
        Ok(())
    }

    pub(super) fn locals(&self, node: Node, output: &mut Vec<Stmt>) -> Result<()> {
        let children = parts(node);
        let [ty_node, rest @ ..] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        if rest.is_empty() || rest.len() % 2 == 0 {
            return Err(self.unsupported(node));
        }
        let mut vars = Vec::with_capacity(rest.len().div_ceil(2));
        for (idx, item) in rest.iter().enumerate() {
            if idx % 2 == 0 {
                if item.kind() != "variable_declarator" {
                    return Err(self.unsupported(*item));
                }
                vars.push(*item);
            } else if item.kind() != "," {
                return Err(self.unsupported(*item));
            }
        }
        let (is_scoped, ty_node) = if ty_node.kind() == "scoped_type" {
            (
                true,
                named(*ty_node)
                    .last()
                    .ok_or_else(|| self.unsupported(*ty_node))?,
            )
        } else {
            (false, *ty_node)
        };
        let ty = if ty_node.kind() == "pointer_type" {
            Some(self.ty_or_ptr(ty_node, false)?)
        } else {
            self.local_type(ty_node)?
        };
        if ty.is_none() && vars.len() > 1 {
            bail!(
                "{}: error CSXX1003: implicitly-typed variables cannot have multiple declarators",
                self.loc(node)
            );
        }
        for var in vars {
            let decl = self.local_declarator(ty.clone(), var)?;
            output.push(Stmt {
                loc: self.loc(var),
                kind: if is_scoped {
                    StmtKind::Scoped(Box::new(Stmt {
                        loc: self.loc(var),
                        kind: decl,
                    }))
                } else {
                    decl
                },
            });
        }
        Ok(())
    }

    pub(super) fn const_locals(&self, node: Node, output: &mut Vec<Stmt>) -> Result<()> {
        let children = parts(node);
        let [ty_node, rest @ ..] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        if rest.is_empty() || rest.len() % 2 == 0 {
            return Err(self.unsupported(node));
        }
        ensure!(
            ty_node.kind() != "implicit_type",
            "{}: error CSXX1003: implicitly-typed variables cannot be constant",
            self.loc(*ty_node)
        );
        let ty = self.ty(*ty_node, false)?;
        for (idx, item) in rest.iter().enumerate() {
            if idx % 2 == 1 {
                if item.kind() != "," {
                    return Err(self.unsupported(*item));
                }
                continue;
            }
            if item.kind() != "variable_declarator" {
                return Err(self.unsupported(*item));
            }
            let [id, eq, value] = parts(*item)[..] else {
                bail!(
                    "{}: error CSXX1003: a const local requires an initializer",
                    self.loc(*item)
                );
            };
            if eq.kind() != "=" {
                return Err(self.unsupported(*item));
            }
            output.push(Stmt {
                loc: self.loc(*item),
                kind: StmtKind::Const(ty.clone(), self.local_name(id)?, self.expr(value)?),
            });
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
        let (is_scoped, ty_node) = if ty.kind() == "scoped_type" {
            (
                true,
                named(*ty).last().ok_or_else(|| self.unsupported(*ty))?,
            )
        } else {
            (false, *ty)
        };
        let ty = if ty_node.kind() == "pointer_type" {
            Some(self.ty_or_ptr(ty_node, false)?)
        } else {
            self.local_type(ty_node)?
        };
        let decl = self.local_declarator(ty, *var)?;
        if is_scoped {
            Ok(StmtKind::Scoped(Box::new(Stmt {
                loc: self.loc(node),
                kind: decl,
            })))
        } else {
            Ok(decl)
        }
    }

    fn local_declarator(&self, ty: Option<Type>, var: Node) -> Result<StmtKind> {
        match parts(var).as_slice() {
            [id, eq, value] if eq.kind() == "=" => {
                let name = self.local_name(*id)?;
                let init = match (&ty, value.kind()) {
                    (
                        Some(Type::Array(element)),
                        "initializer_expression" | "collection_expression",
                    ) => Expr {
                        label: None,
                        qualifier: None,
                        loc: self.loc(*value),
                        kind: self.array_init(Some(element.as_ref().clone()), *value)?,
                    },
                    (Some(Type::Matrix(element, rank)), "initializer_expression") => Expr {
                        label: None,
                        qualifier: None,
                        loc: self.loc(*value),
                        kind: self.matrix_init(element.as_ref().clone(), *rank, *value)?,
                    },
                    _ => self.expr(*value)?,
                };
                Ok(StmtKind::Local(ty, name, init))
            }
            [id] => match ty {
                None => bail!(
                    "{}: error CSXX1002: inferred locals require an initializer",
                    self.loc(var)
                ),
                Some(ty) => Ok(StmtKind::Uninitialized(ty, self.local_name(*id)?)),
            },
            _ => Err(self.unsupported(var)),
        }
    }

    fn embedded(&self, node: Node) -> Result<Box<Stmt>> {
        use StmtKind as S;
        // An embedded statement has its own scope for out variables and
        // deconstruction outputs, even when the source omits braces.
        let mut body = vec![];
        if !self.try_unpack(node, &mut body)? {
            if node.kind() == "local_declaration_statement" {
                bail!(
                    "{}: error CSXX1003: wrap local declarations in a block here",
                    self.loc(node)
                );
            }
            let statement = self.stmt(node)?;
            if matches!(statement.kind, S::Block(_)) {
                return Ok(Box::new(statement));
            }
            body.push(statement);
        }
        Ok(Box::new(Stmt {
            loc: self.loc(node),
            kind: S::Block(body),
        }))
    }

    fn stmt(&self, node: Node) -> Result<Stmt> {
        use StmtKind as S;
        let loc = self.loc(node);
        let kind = match node.kind() {
            "block" => {
                let mut statements = vec![];
                for n in named(node) {
                    self.push_statement(n, &mut statements)?;
                }
                S::Block(using::scope(statements)?)
            }
            "using_statement" => self.using_statement(node)?,
            "checked_statement" => match parts(node).as_slice() {
                [mode, body] if body.kind() == "block" => {
                    S::Overflow(mode.kind() == "checked", Box::new(self.stmt(*body)?))
                }
                _ => return Err(self.unsupported(node)),
            },
            "unsafe_statement" => match parts(node).as_slice() {
                [_, body] if body.kind() == "block" => S::Unsafe(Box::new(self.stmt(*body)?)),
                _ => return Err(self.unsupported(node)),
            },
            "local_declaration_statement" => match parts(node).as_slice() {
                [decl, _] if decl.kind() == "variable_declaration" => self.local(*decl)?,
                [mod_node, decl, _]
                    if mod_node.kind() == "modifier"
                        && self.text(*mod_node) == "const"
                        && decl.kind() == "variable_declaration" =>
                {
                    let mut out = vec![];
                    self.const_locals(*decl, &mut out)?;
                    if out.len() == 1 {
                        out.pop().unwrap().kind
                    } else {
                        S::Block(out)
                    }
                }
                [mod_node, decl, _]
                    if (mod_node.kind() == "modifier" || mod_node.kind() == "scoped")
                        && self.text(*mod_node) == "scoped"
                        && decl.kind() == "variable_declaration" =>
                {
                    S::Scoped(Box::new(Stmt {
                        loc: self.loc(*decl),
                        kind: self.local(*decl)?,
                    }))
                }
                [kw, decl, _] if kw.kind() == "using" => self.using_local(*decl, Disposal::Sync)?,
                [wait, kw, decl, _] if wait.kind() == "await" && kw.kind() == "using" => {
                    self.using_local(*decl, Disposal::Async)?
                }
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
            "switch_statement" => self.switch_statement(node)?,
            "do_statement" => S::Do(
                self.expr(self.field(node, "condition")?)?,
                self.embedded(self.field(node, "body")?)?,
            ),
            "while_statement" => S::While(
                self.expr(self.field(node, "condition")?)?,
                self.embedded(self.field(node, "body")?)?,
            ),
            "yield_statement" => match parts(node).as_slice() {
                [y, kw, value, semi]
                    if y.kind() == "yield" && kw.kind() == "return" && semi.kind() == ";" =>
                {
                    S::YieldReturn(self.expr(*value)?)
                }
                [y, kw, semi]
                    if y.kind() == "yield" && kw.kind() == "break" && semi.kind() == ";" =>
                {
                    S::YieldBreak
                }
                _ => return Err(self.unsupported(node)),
            },
            "foreach_statement" => match parts(node).as_slice() {
                [wait, kw, _, ty, pattern, _, source, _, body]
                    if wait.kind() == "await"
                        && kw.kind() == "foreach"
                        && ty.kind() == "implicit_type"
                        && pattern.kind() == "tuple_pattern" =>
                {
                    self.await_foreach_unpack(node, *pattern, *source, *body)?
                }
                [wait, kw, _, pattern, _, source, _, body]
                    if wait.kind() == "await"
                        && kw.kind() == "foreach"
                        && pattern.kind() == "tuple_expression" =>
                {
                    self.await_foreach_unpack(node, *pattern, *source, *body)?
                }
                [wait, kw, _, ty, name, _, source, _, body]
                    if wait.kind() == "await" && kw.kind() == "foreach" =>
                {
                    self.await_foreach_stmt(
                        node,
                        self.local_type(*ty)?,
                        self.local_name(*name)?,
                        self.expr(*source)?,
                        *self.embedded(*body)?,
                    )?
                }
                [kw, _, ty, pattern, _, source, _, body]
                    if kw.kind() == "foreach"
                        && ty.kind() == "implicit_type"
                        && pattern.kind() == "tuple_pattern" =>
                {
                    self.foreach_unpack(*pattern, *source, *body)?
                }
                [kw, _, pattern, _, source, _, body]
                    if kw.kind() == "foreach" && pattern.kind() == "tuple_expression" =>
                {
                    self.foreach_unpack(*pattern, *source, *body)?
                }
                [kw, _, ty, name, _, source, _, body] if kw.kind() == "foreach" => S::ForEach(
                    self.local_type(*ty)?,
                    self.local_name(*name)?,
                    self.expr(*source)?,
                    self.embedded(*body)?,
                ),
                _ => return Err(self.unsupported(node)),
            },
            "for_statement" => {
                let children = parts(node);
                let [kw, open, middle @ .., close, body] = children.as_slice() else {
                    return Err(self.unsupported(node));
                };
                if kw.kind() != "for" || open.kind() != "(" || close.kind() != ")" {
                    return Err(self.unsupported(node));
                }
                let semis: Vec<usize> = middle
                    .iter()
                    .enumerate()
                    .filter_map(|(i, n)| (n.kind() == ";").then_some(i))
                    .collect();
                let [s1, s2] = semis.as_slice() else {
                    return Err(self.unsupported(node));
                };
                let init_nodes = &middle[..*s1];
                let cond_nodes = &middle[*s1 + 1..*s2];
                let update_nodes = &middle[*s2 + 1..];
                let init = match init_nodes {
                    [] => None,
                    [decl] if decl.kind() == "variable_declaration" => {
                        let mut stmts = vec![];
                        self.locals(*decl, &mut stmts)?;
                        Some(Box::new(if stmts.len() == 1 {
                            stmts.pop().unwrap()
                        } else {
                            Stmt {
                                loc: self.loc(*decl),
                                kind: S::Block(stmts),
                            }
                        }))
                    }
                    exprs => {
                        let mut list = self.comma_statement_exprs(node, exprs)?;
                        Some(Box::new(if list.len() == 1 {
                            let e = list.pop().unwrap();
                            Stmt {
                                loc: e.loc.clone(),
                                kind: S::Expr(e),
                            }
                        } else {
                            Stmt {
                                loc: list[0].loc.clone(),
                                kind: S::Block(
                                    list.into_iter()
                                        .map(|e| Stmt {
                                            loc: e.loc.clone(),
                                            kind: S::Expr(e),
                                        })
                                        .collect(),
                                ),
                            }
                        }))
                    }
                };
                let cond = match cond_nodes {
                    [] => None,
                    [e] => Some(self.expr(*e)?),
                    _ => return Err(self.unsupported(node)),
                };
                let update = if update_nodes.is_empty() {
                    None
                } else {
                    let mut list = self.comma_statement_exprs(node, update_nodes)?;
                    Some(if list.len() == 1 {
                        list.pop().unwrap()
                    } else {
                        Expr {
                            loc: list[0].loc.clone(),
                            label: None,
                            qualifier: None,
                            kind: ExprKind::Sequence(list),
                        }
                    })
                };
                S::For(init, cond, update, self.embedded(*body)?)
            }
            "return_statement" => match parts(node).as_slice() {
                [_, _] => S::Return(None),
                [_, value, _] => S::Return(Some(self.expr(*value)?)),
                _ => return Err(self.unsupported(node)),
            },
            "throw_statement" => self.throw_stmt(node)?,
            "try_statement" => self.try_stmt(node)?,
            "break_statement" => S::Break,
            "continue_statement" => S::Continue,
            "empty_statement" => S::Empty,
            _ => return Err(self.unsupported(node)),
        };
        // Loop headers can introduce out variables. Their scope includes
        // the loop body and ends before the next statement.
        if matches!(kind, S::While(..) | S::Do(..) | S::ForEach(..)) {
            return Ok(Stmt {
                loc: loc.clone(),
                kind: S::Block(vec![Stmt { loc, kind }]),
            });
        }
        Ok(Stmt { loc, kind })
    }

    fn comma_statement_exprs(&self, parent: Node, items: &[Node]) -> Result<Vec<Expr>> {
        if items.is_empty() || items.len().is_multiple_of(2) {
            return Err(self.unsupported(parent));
        }
        let mut out = Vec::with_capacity(items.len().div_ceil(2));
        for (idx, item) in items.iter().enumerate() {
            if idx.is_multiple_of(2) {
                out.push(self.statement_expr(*item)?);
            } else if item.kind() != "," {
                return Err(self.unsupported(*item));
            }
        }
        Ok(out)
    }

    fn nameof_target(&self, node: Node, top: bool) -> Result<(Expr, String)> {
        let loc = self.loc(node);
        match node.kind() {
            "identifier" => {
                let id = self.ident(node)?;
                Ok((
                    Expr {
                        loc,
                        label: None,
                        qualifier: None,
                        kind: ExprKind::Name(id.clone()),
                    },
                    id,
                ))
            }
            "generic_name" => {
                let [id, types] = parts(node)[..] else {
                    return Err(self.unsupported(node));
                };
                let name = self.ident(id)?;
                let mut args = Vec::new();
                let named_args: Vec<Node> = named(types).collect();
                let all_omitted = named_args.is_empty()
                    || named_args
                        .iter()
                        .all(|n| n.kind() == "omitted_type_argument");
                if all_omitted {
                    let arity = 1 + parts(types).iter().filter(|n| n.kind() == ",").count();
                    args.resize(arity, Type::Void);
                } else {
                    for arg in named_args {
                        if arg.kind() == "omitted_type_argument" {
                            bail!(
                                "{}: error CSXX1003: unbound generic in nameof cannot mix omitted and concrete type arguments",
                                self.loc(node)
                            );
                        }
                        args.push(self.ty(arg, false)?);
                    }
                }
                Ok((
                    Expr {
                        loc,
                        label: None,
                        qualifier: None,
                        kind: ExprKind::TypeName(Type::Generic(name.clone(), args)),
                    },
                    name,
                ))
            }
            "this" if !top => Ok((
                Expr {
                    loc,
                    label: None,
                    qualifier: None,
                    kind: ExprKind::This,
                },
                "this".into(),
            )),
            "base" if !top => Ok((
                Expr {
                    loc,
                    label: None,
                    qualifier: None,
                    kind: ExprKind::Base,
                },
                "base".into(),
            )),
            "predefined_type" if !top => {
                let ty = self.ty(node, false)?;
                Ok((
                    Expr {
                        loc,
                        label: None,
                        qualifier: None,
                        kind: ExprKind::TypeName(ty),
                    },
                    self.text(node).to_owned(),
                ))
            }
            "member_access_expression" | "qualified_name" => match parts(node).as_slice() {
                [base, dot, id] if dot.kind() == "." => {
                    let (base_expr, _) = self.nameof_target(*base, false)?;
                    let member_name = if id.kind() == "generic_name" {
                        let [ident, types] = parts(*id)[..] else {
                            return Err(self.unsupported(*id));
                        };
                        for arg in named(types) {
                            if arg.kind() != "omitted_type_argument" {
                                self.ty(arg, false)?;
                            }
                        }
                        self.ident(ident)?
                    } else {
                        self.ident(*id)?
                    };
                    Ok((
                        Expr {
                            loc,
                            label: None,
                            qualifier: None,
                            kind: ExprKind::Member(Box::new(base_expr), member_name.clone()),
                        },
                        member_name,
                    ))
                }
                _ => bail!(
                    "{loc}: error CSXX1003: nameof expects an identifier, member access, or type name"
                ),
            },
            _ => bail!(
                "{loc}: error CSXX1003: nameof expects an identifier, member access, or type name"
            ),
        }
    }

    fn statement_expr(&self, node: Node) -> Result<Expr> {
        let expr = self.expr(node)?;
        if matches!(&expr.kind, ExprKind::Guard(_, _, body) if matches!(body.kind, ExprKind::Invoke(..) | ExprKind::GenericInvoke(..) | ExprKind::Assign(..)))
        {
            return Ok(expr);
        }
        if !matches!(&expr.kind, ExprKind::Unary(op, _) if op == "await")
            && !matches!(
                expr.kind,
                ExprKind::Call(..)
                    | ExprKind::GenericCall(..)
                    | ExprKind::Invoke(..)
                    | ExprKind::GenericInvoke(..)
                    | ExprKind::NewInstance(..)
                    | ExprKind::CollectionInit(..)
                    | ExprKind::Assign(..)
                    | ExprKind::Increment(..)
            )
        {
            bail!(
                "{}: error CSXX1003: expected a call, object creation, assignment, increment or decrement",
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
            ExprKind::Name(_) | ExprKind::Member(..) | ExprKind::Index(..) | ExprKind::Cell(..) => {
                Ok(Box::new(expr))
            }
            ExprKind::Unary(ref op, _) if op == "*" => Ok(Box::new(expr)),
            ExprKind::Invoke(_, ref method, _) if method == crate::ast::INDEX_GET => {
                Ok(Box::new(expr))
            }
            _ => bail!(
                "{}: error CSXX1002: expected a writable variable",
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
                    "@bool"
                        | "@char"
                        | "@sbyte"
                        | "@byte"
                        | "@short"
                        | "@ushort"
                        | "@int"
                        | "@uint"
                        | "@long"
                        | "@ulong"
                        | "@float"
                        | "@double"
                        | "@decimal"
                        | "@string"
                ) =>
            {
                Err(self.unsupported(node))
            }
            "predefined_type"
                if matches!(
                    self.text(node),
                    "bool"
                        | "char"
                        | "sbyte"
                        | "byte"
                        | "short"
                        | "ushort"
                        | "int"
                        | "uint"
                        | "long"
                        | "ulong"
                        | "float"
                        | "double"
                        | "decimal"
                        | "string"
                ) =>
            {
                Ok(self.text(node).to_owned())
            }
            "identifier" => self.ident(node),
            "alias_qualified_name" => match parts(node).as_slice() {
                [alias, _, name] => Ok(format!("{}::{}", self.ident(*alias)?, self.ident(*name)?)),
                _ => Err(self.unsupported(node)),
            },
            "member_access_expression" | "qualified_name" => match parts(node).as_slice() {
                [base, dot, id] if dot.kind() == "." => {
                    Ok(format!("{}.{}", self.callee(*base)?, self.ident(*id)?))
                }
                _ => Err(self.unsupported(node)),
            },
            _ => Err(self.unsupported(node)),
        }
    }

    fn arguments(&self, args: Node) -> Result<Vec<Expr>> {
        named(args).map(|arg| self.argument(arg, true)).collect()
    }

    fn argument(&self, arg: Node, method_call: bool) -> Result<Expr> {
        if arg.kind() != "argument" {
            return Err(self.unsupported(arg));
        }
        let children = parts(arg);
        let (label, rest) = match children.as_slice() {
            [key, colon, rest @ ..] if method_call && colon.kind() == ":" => {
                (Some(self.ident(*key)?.into_boxed_str()), rest)
            }
            [nc, rest @ ..] if method_call && nc.kind() == "name_colon" => {
                let [key, colon] = parts(*nc)[..] else {
                    return Err(self.unsupported(*nc));
                };
                if colon.kind() != ":" {
                    return Err(self.unsupported(*nc));
                }
                (Some(self.ident(key)?.into_boxed_str()), rest)
            }
            other => (None, other),
        };
        let (out, value) = match rest {
            [value] if value.kind() == "collection_expression" => {
                return Ok(Expr {
                    label,
                    qualifier: Some(Qualifier::Collection),
                    loc: self.loc(*value),
                    kind: self.array_init(None, *value)?,
                });
            }
            // In an ordinary argument, the grammar can read `x * y` as
            // a pointer declaration. A declaration here requires `out`,
            // which the two-part argument path handles separately.
            [value] if value.kind() == "declaration_expression" => {
                let ty = self.field(*value, "type")?;
                if ty.kind() != "pointer_type" {
                    return Err(self.unsupported(*value));
                }
                let mut left = self.field(ty, "type")?;
                let mut right = self.operand(self.field(*value, "name")?)?;
                // In a value argument x **p is multiplication by *p.
                // Every extra star still requires an unsafe context.
                while left.kind() == "pointer_type" {
                    self.require_unsafe(left)?;
                    right = Box::new(Expr {
                        label: None,
                        qualifier: None,
                        loc: self.loc(left),
                        kind: ExprKind::Unary("*".into(), right),
                    });
                    left = self.field(left, "type")?;
                }
                if !matches!(left.kind(), "identifier" | "qualified_name") {
                    return Err(self.unsupported(*value));
                }
                return Ok(Expr {
                    label,
                    qualifier: None,
                    loc: self.loc(*value),
                    kind: choices::binary("*".into(), self.operand(left)?, right),
                });
            }
            [value] => {
                let mut expr = self.expr(*value)?;
                expr.label = label;
                return Ok(expr);
            }
            [modifier, value] if method_call && modifier.kind() == "in" => {
                if value.kind() == "declaration_expression" {
                    return Err(self.unsupported(*value));
                }
                return Ok(Expr {
                    label,
                    qualifier: None,
                    loc: self.loc(arg),
                    kind: ExprKind::InRef(Box::new(self.expr(*value)?)),
                });
            }
            [modifier, value] if method_call && matches!(modifier.kind(), "ref" | "out") => {
                (modifier.kind() == "out", *value)
            }
            _ => return Err(self.unsupported(arg)),
        };
        let (loc, kind, discard) = if out && value.kind() == "declaration_expression" {
            let [ty, id] = parts(value)[..] else {
                return Err(self.unsupported(value));
            };
            // Inspect the source spelling before local_name removes '@'.
            // A declared discard cannot shadow an existing '_' binding.
            let discard = self.text(id) == "_";
            let name = if discard {
                format!("#outDiscard{}", id.start_byte())
            } else {
                self.local_name(id)?
            };
            (
                self.loc(id),
                ExprKind::OutVar(self.local_type(ty)?, name),
                discard,
            )
        } else {
            (
                self.loc(arg),
                ExprKind::ByRef(self.target(value)?, out),
                out && self.text(value) == "_",
            )
        };
        Ok(Expr {
            label,
            qualifier: discard.then_some(Qualifier::OutDiscard),
            loc,
            kind,
        })
    }

    fn constructed_receiver(&self, node: Node) -> Result<bool> {
        let mut current = node;
        while current.kind() == "member_access_expression" {
            if self.field(current, "name")?.kind() == "generic_name" {
                return Ok(true);
            }
            current = self.field(current, "expression")?;
        }
        Ok(current.kind() == "generic_name")
    }

    // The grammar allows bare base expressions. C# only permits base here
    // as the immediate receiver of a member access or invocation.
    // Tree-sitter can group *(T*)argv[i] as (*(T*)argv)[i]. Primary
    // expressions bind before the unary operators and casts. A Group
    // keeps an explicitly parenthesized receiver such as (*p)[i] intact.
    fn projection(
        &self,
        node: Node,
        base: Expr,
        project: impl FnOnce(Box<Expr>) -> ExprKind,
    ) -> ExprKind {
        match base {
            Expr {
                kind: ExprKind::Unary(op, target),
                ..
            } if op == "&" || op == "*" => ExprKind::Unary(
                op,
                Box::new(Expr {
                    loc: self.loc(node),
                    label: None,
                    qualifier: None,
                    kind: self.projection(node, *target, project),
                }),
            ),
            Expr {
                kind: ExprKind::Cast(ty, target),
                ..
            } => ExprKind::Cast(
                ty,
                Box::new(Expr {
                    loc: self.loc(node),
                    label: None,
                    qualifier: None,
                    kind: self.projection(node, *target, project),
                }),
            ),
            other => project(Box::new(other)),
        }
    }

    fn receiver(&self, node: Node) -> Result<Box<Expr>> {
        let expr = if node.kind() == "base" {
            Expr {
                loc: self.loc(node),
                label: None,
                qualifier: None,
                kind: ExprKind::Base,
            }
        } else if node.kind() == "generic_name"
            || (node.kind() == "member_access_expression"
                && self.field(node, "name")?.kind() == "generic_name")
        {
            // A closed type can qualify a static call or a method group.
            Expr {
                loc: self.loc(node),
                label: None,
                qualifier: None,
                kind: ExprKind::TypeName(self.named_type(node)?),
            }
        } else {
            self.expr(node)?
        };
        Ok(Box::new(expr))
    }

    // Plain dotted names still need semantic lookup to distinguish a type
    // owner from a variable. A computed receiver is always an expression.
    fn dotted_receiver(mut node: Node) -> bool {
        while node.kind() == "member_access_expression" {
            let [base, dot, _] = parts(node)[..] else {
                return false;
            };
            if dot.kind() != "." {
                return false;
            }
            node = base;
        }
        matches!(
            node.kind(),
            "identifier" | "predefined_type" | "qualified_name" | "alias_qualified_name"
        )
    }

    fn generic_name(&self, generic: Node) -> Result<(String, Vec<Type>)> {
        let [id, types] = parts(generic)[..] else {
            return Err(self.unsupported(generic));
        };
        let types = named(types)
            .map(|ty| self.ty(ty, false))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !types.is_empty(),
            "{}: error CSXX1003: expected explicit method type arguments",
            self.loc(generic)
        );
        Ok((self.ident(id)?, types))
    }

    fn call_member(&self, receiver: Expr, id: Node, args: Vec<Expr>) -> Result<ExprKind> {
        if id.kind() == "generic_name" {
            let (name, types) = self.generic_name(id)?;
            Ok(self.projection(id, receiver, |target| {
                ExprKind::GenericInvoke(target, name, types, args)
            }))
        } else {
            let name = self.ident(id)?;
            Ok(self.projection(id, receiver, |target| ExprKind::Invoke(target, name, args)))
        }
    }

    fn invocation(&self, node: Node) -> Result<ExprKind> {
        let function = self.field(node, "function")?;
        self.invocation_target(node, function, Some(self.field(node, "arguments")?))
    }

    fn invocation_target(
        &self,
        node: Node,
        function: Node,
        arguments: Option<Node>,
    ) -> Result<ExprKind> {
        // Handle *GetPointer() and *(int*)Native.Get() before processing
        // the argument list. Bind the call once, inside the prefixes.
        let invoked = |inner| -> Result<Box<Expr>> {
            Ok(Box::new(Expr {
                loc: self.loc(inner),
                label: None,
                qualifier: None,
                kind: self.invocation_target(node, inner, arguments)?,
            }))
        };
        if function.kind() == "prefix_unary_expression"
            && let [op, value] = parts(function)[..]
            && matches!(op.kind(), "*" | "&")
        {
            self.require_unsafe(function)?;
            return Ok(ExprKind::Unary(op.kind().into(), invoked(value)?));
        }
        if function.kind() == "cast_expression" {
            return Ok(ExprKind::Cast(
                self.ty_or_ptr(self.field(function, "type")?, false)?,
                invoked(self.field(function, "value")?)?,
            ));
        }
        let call_args = || arguments.map_or_else(|| Ok(Vec::new()), |args| self.arguments(args));
        if let Some((_, ty)) = self.call_types.get(&function.end_byte()) {
            let args = call_args()?;
            let types = vec![ty.clone()];
            if function.kind() == "member_access_expression"
                && let [base, dot, id] = parts(function)[..]
                && dot.kind() == "."
                && (!Self::dotted_receiver(base) || self.constructed_receiver(base)?)
            {
                return Ok(ExprKind::GenericInvoke(
                    self.receiver(base)?,
                    self.ident(id)?,
                    types,
                    args,
                ));
            }
            return Ok(ExprKind::GenericCall(self.callee(function)?, types, args));
        }
        if function.kind() == "is_pattern_expression"
            && let Some(arguments) = arguments
        {
            return self.positional_is(node, function, arguments);
        }
        if function.kind() == "member_access_expression"
            && self.text(function).ends_with("Run")
            && let Some(arguments) = arguments
            && let Some(call) = self.worker_lambda(function, arguments)?
        {
            return Ok(call);
        }
        if function.kind() == "identifier"
            && self.text(function) == "nameof"
            && let Some(arguments) = arguments
        {
            let arg_nodes: Vec<Node> = named(arguments).collect();
            if let [arg] = arg_nodes.as_slice()
                && let [target] = parts(*arg).as_slice()
                && let Ok((expr, simple)) = self.nameof_target(*target, true)
            {
                return Ok(ExprKind::NameOf(Box::new(expr), simple));
            }
        }
        // Resolve a static typeof(T) during generic specialization.
        if function.kind() == "member_access_expression"
            && let Some(arguments) = arguments
            && let [base, _, id] = parts(function).as_slice()
            && self.text(*id) == "CreateInstance"
            && matches!(
                self.text(*base),
                "Array" | "System.Array" | "global::System.Array"
            )
            && let [first, rest @ ..] = named(arguments).collect::<Vec<_>>().as_slice()
            && let [first] = parts(*first).as_slice()
            && let Some(element) = self.compared_type(*first)?
        {
            let args = rest
                .iter()
                .map(|a| self.argument(*a, true))
                .collect::<Result<_>>()?;
            return Ok(ExprKind::GenericCall(
                self.callee(function)?,
                vec![element],
                args,
            ));
        }
        let args = call_args()?;
        if matches!(
            function.kind(),
            "element_access_expression" | "invocation_expression" | "parenthesized_expression"
        ) {
            return Ok(ExprKind::Invoke(
                self.operand(function)?,
                "Invoke".into(),
                args,
            ));
        }
        let (owner, generic) = match parts(function).as_slice() {
            [base, dot, id]
                if function.kind() == "member_access_expression" && dot.kind() == "." =>
            {
                if base.kind() == "predefined_type" && self.text(*base) == "object" {
                    if self.text(*id) == "ReferenceEquals" {
                        return Ok(ExprKind::Call("#referenceEquals".into(), args));
                    }
                    if self.text(*id) == "Equals" {
                        return Ok(ExprKind::Call("System.Object.Equals".into(), args));
                    }
                }
                if !Self::dotted_receiver(*base) || self.constructed_receiver(*base)? {
                    return self.call_member(*self.receiver(*base)?, *id, args);
                }
                if id.kind() != "generic_name" {
                    return Ok(ExprKind::Call(self.callee(function)?, args));
                }
                (Some(self.callee(*base)?), *id)
            }
            _ if function.kind() == "generic_name" => (None, function),
            _ => return Ok(ExprKind::Call(self.callee(function)?, args)),
        };
        let (mut name, types) = self.generic_name(generic)?;
        if let Some(owner) = owner {
            name = format!("{owner}.{name}");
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

    fn compared_type(&self, mut node: Node) -> Result<Option<Type>> {
        while node.kind() == "parenthesized_expression" {
            let [_, inner, _] = parts(node)[..] else {
                return Err(self.unsupported(node));
            };
            node = inner;
        }
        if node.kind() != "typeof_expression" {
            return Ok(None);
        }
        Ok(Some(self.ty_or_ptr(self.field(node, "type")?, true)?))
    }

    fn expr(&self, node: Node) -> Result<Expr> {
        use ExprKind as E;
        let loc = self.loc(node);
        let kind = match node.kind() {
            _ if !self.pointer_targets.is_empty()
                && self.pointer_targets.contains_key(&node.byte_range()) =>
            {
                self.pointer_target(node, self.pointer_targets[&node.byte_range()])?
            }
            "identifier" => E::Name(self.ident(node)?),
            "this" => E::This,
            "character_literal" => self.character_expression(node)?,
            "integer_literal" => match self.grouped.get(&node.byte_range()) {
                Some(name) => E::Name(name.clone()),
                None => {
                    let literal = self.text(node);
                    if literal.ends_with(['m', 'M']) {
                        E::Decimal(literal.to_owned())
                    } else {
                        E::Integer(literal.to_owned())
                    }
                }
            },
            "real_literal" => {
                let literal = self.text(node);
                if literal.ends_with(['m', 'M']) {
                    E::Decimal(literal.to_owned())
                } else {
                    E::Float(literal.to_owned())
                }
            }
            "default_expression" => E::Default(
                node.child_by_field_name("type")
                    .map(|ty| self.ty_or_ptr(ty, false))
                    .transpose()?,
            ),
            "sizeof_expression" => E::SizeOf(self.ty_or_ptr(self.field(node, "type")?, false)?),
            "typeof_expression" => bail!(
                "{loc}: error CSXX1002: typeof is supported only in typeof(A) == typeof(B) or != comparisons"
            ),
            "checked_expression" => match parts(node).as_slice() {
                [mode, _, inner, _] => {
                    E::Unary(mode.kind().to_owned(), Box::new(self.expr(*inner)?))
                }
                _ => return Err(self.unsupported(node)),
            },
            "cast_expression" => E::Cast(
                self.ty_or_ptr(self.field(node, "type")?, false)?,
                self.operand(self.field(node, "value")?)?,
            ),
            "as_expression" => E::As(
                Box::new(self.expr(self.field(node, "left")?)?),
                self.ty(self.field(node, "right")?, false)?,
            ),
            "null_literal" => E::Null,
            "boolean_literal" => E::Bool(self.text(node) == "true"),
            "string_literal" | "interpolated_string_expression" => self.string_expression(node)?,
            "raw_string_literal" => self.raw_string_expression(node)?,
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
            "alias_qualified_name" => E::Name(self.callee(node)?),
            "member_access_expression" if let Some(test) = self.qualified_is(node)? => test,
            "member_access_expression" | "pointer_member_access_expression" | "qualified_name" => {
                match parts(node).as_slice() {
                    [base, dot, id]
                        if dot.kind() == "."
                            && base.kind() == "predefined_type"
                            && self.text(*base) == "decimal" =>
                    {
                        let name = self.ident(*id)?;
                        E::decimal_bound(&name).ok_or_else(|| {
                            anyhow!("{loc}: error CSXX2005: 'decimal' has no field '{name}'")
                        })?
                    }
                    [base, dot, id]
                        if dot.kind() == "."
                            && base.kind() == "predefined_type"
                            && Type::integer_alias(self.text(*base)).is_some() =>
                    {
                        let name = self.ident(*id)?;
                        let ty = self.ty(*base, false)?;
                        E::integer_bound(ty.clone(), &name).ok_or_else(|| {
                            anyhow!("{loc}: error CSXX2005: '{ty}' has no field '{name}'")
                        })?
                    }
                    [base, dot, id]
                        if dot.kind() == "."
                            && base.kind() == "predefined_type"
                            && matches!(self.text(*base), "float" | "double") =>
                    {
                        let name = self.ident(*id)?;
                        let single = self.text(*base) == "float";
                        E::float_bound(single, &name).ok_or_else(|| {
                            anyhow!(
                                "{loc}: error CSXX2005: '{}' has no field '{name}'",
                                self.text(*base)
                            )
                        })?
                    }
                    [base, dot, id]
                        if dot.kind() == "."
                            && base.kind() == "predefined_type"
                            && self.text(*base) == "string" =>
                    {
                        let name = self.ident(*id)?;
                        ensure!(
                            name == "Empty",
                            "{loc}: error CSXX2005: 'string' has no field '{name}'"
                        );
                        E::String(String::new())
                    }
                    [base, dot, id] if dot.kind() == "." => {
                        let name = self.ident(*id)?;
                        self.projection(node, *self.receiver(*base)?, |owner| {
                            E::Member(owner, name)
                        })
                    }
                    [base, arrow, id] if arrow.kind() == "->" => {
                        self.require_unsafe(node)?;
                        let name = self.ident(*id)?;
                        self.projection(node, *self.operand(*base)?, |pointer| {
                            let deref = Expr {
                                loc: self.loc(*base),
                                label: None,
                                qualifier: None,
                                kind: E::Unary("*".into(), pointer),
                            };
                            E::Member(Box::new(deref), name)
                        })
                    }
                    _ => return Err(self.unsupported(node)),
                }
            }
            "element_access_expression" => self.index(node)?,
            "stackalloc_expression" => {
                let invalid = || {
                    anyhow!(
                        "{loc}: error CSXX2029: use stackalloc T[N] with a constant count and no initializer"
                    )
                };
                let [_, array] = parts(node)[..] else {
                    return Err(invalid());
                };
                let (element, size) = self.array_type(array).map_err(|_| invalid())?;
                E::StackAlloc(element, self.operand(size.ok_or_else(invalid)?)?)
            }
            "implicit_stackalloc_expression" => {
                bail!("{loc}: error CSXX2029: use an explicit stackalloc T[N]")
            }
            "array_creation_expression" | "implicit_array_creation_expression" => {
                self.new_array(node)?
            }
            "collection_expression" => {
                return Ok(Expr {
                    loc,
                    label: None,
                    qualifier: Some(Qualifier::Collection),
                    kind: self.array_init(None, node)?,
                });
            }
            "tuple_expression" => {
                let mut values = self.arguments(node)?;
                let mut fields = Vec::with_capacity(values.len());
                for value in &mut values {
                    ensure!(
                        !matches!(value.kind, E::ByRef(..) | E::InRef(_) | E::OutVar(..)),
                        "{}: error CSXX1003: a tuple needs a value at each position",
                        value.loc
                    );
                    fields.push(if let Some(label) = value.label.take() {
                        (Some(label.into_string()), true)
                    } else {
                        let inferred = match &value.kind {
                            E::Name(id) | E::Member(_, id) => Some(id.clone()),
                            _ => None,
                        };
                        (inferred, false)
                    });
                }
                let name = crate::tuples::signature(&loc, &fields)?;
                E::NewInstance(Type::Generic(name, vec![]), values, vec![])
            }
            "object_creation_expression" => self.new_struct(node)?,
            "implicit_object_creation_expression" => self.new_implicit(node)?,
            "throw_expression" => {
                let mut cur = node;
                while let Some(p) = cur.parent()
                    && p.kind() == "parenthesized_expression"
                {
                    cur = p;
                }
                let allowed = cur.parent().is_some_and(|p| match p.kind() {
                    "conditional_expression" => {
                        p.child_by_field_name("consequence") == Some(cur)
                            || p.child_by_field_name("alternative") == Some(cur)
                    }
                    "binary_expression" => {
                        p.child_by_field_name("right") == Some(cur)
                            && p.child_by_field_name("operator")
                                .is_some_and(|op| op.kind() == "??")
                    }
                    "assignment_expression" => {
                        p.child_by_field_name("right") == Some(cur)
                            && p.child_by_field_name("operator")
                                .is_some_and(|op| op.kind() == "??=")
                    }
                    "switch_expression_arm" => true,
                    _ => false,
                });
                if !allowed {
                    bail!(
                        "{loc}: error CSXX1003: throw expressions are only valid in '??', '??=', '?:', switch arms, and '=>' bodies"
                    );
                }
                match parts(node).as_slice() {
                    [_, value] => E::Throw(Box::new(self.expr(*value)?)),
                    _ => return Err(self.unsupported(node)),
                }
            }
            "with_expression" => self.with_expression(node)?,
            "await_expression" => {
                let [_, value] = parts(node)[..] else {
                    return Err(self.unsupported(node));
                };
                E::Unary("await".into(), self.operand(value)?)
            }
            "prefix_unary_expression" | "postfix_unary_expression" => {
                let prefix = node.kind() == "prefix_unary_expression";
                let children = parts(node);
                let &[a, b] = children.as_slice() else {
                    return Err(self.unsupported(node));
                };
                let (op, value) = if prefix { (a, b) } else { (b, a) };
                match op.kind() {
                    // Tree-sitter groups *p++ as (*p)++. Explicit grouping
                    // has a parenthesized_expression and stays untouched.
                    "++" | "--" if !prefix && value.kind() == "prefix_unary_expression" => {
                        if let [star, id] = parts(value)[..]
                            && star.kind() == "*"
                        {
                            return Ok(Expr {
                                loc: self.loc(node),
                                label: None,
                                qualifier: None,
                                kind: self.updated_pointer(star, id, op.kind() == "++", false)?,
                            });
                        }
                        return Err(self.unsupported(node));
                    }
                    "++" | "--" => E::Increment(self.target(value)?, op.kind() == "++", prefix),
                    "*" | "&" if prefix => {
                        self.require_unsafe(node)?;
                        if op.kind() == "*"
                            && let Some(update) = self.recovered_pointer(op, value)?
                        {
                            update
                        } else {
                            E::Unary(op.kind().to_owned(), self.operand(value)?)
                        }
                    }
                    "+" | "-" | "~" | "!" if prefix => {
                        E::Unary(op.kind().to_owned(), self.operand(value)?)
                    }
                    "!" if !prefix => self.expr(value)?.kind,
                    _ => return Err(self.unsupported(op)),
                }
            }
            "conditional_expression" => E::Choice(
                self.operand(self.field(node, "condition")?)?,
                Box::new(self.expr(self.field(node, "consequence")?)?),
                Box::new(self.expr(self.field(node, "alternative")?)?),
            ),
            "is_pattern_expression" => self.is_pattern(node)?,
            "is_expression" => self.typed_is(node)?,
            "lambda_expression" | "anonymous_method_expression" => self.lambda(node)?,
            "query_expression" => self.query(node)?,
            "switch_expression" => self.switch_expression(node)?,
            "conditional_access_expression" => self.guarded(node, None)?,
            "invocation_expression"
                if self.field(node, "function")?.kind() == "conditional_access_expression" =>
            {
                self.guarded(
                    self.field(node, "function")?,
                    Some(self.arguments(self.field(node, "arguments")?)?),
                )?
            }
            "binary_expression" | "assignment_expression" => {
                let op = self.field(node, "operator")?;
                let left = self.field(node, "left")?;
                let right = self.field(node, "right")?;
                let op = op.kind().to_owned();
                if node.kind() == "assignment_expression" {
                    let target = if matches!(
                        left.kind(),
                        "conditional_access_expression"
                            | "member_access_expression"
                            | "pointer_member_access_expression"
                            | "element_access_expression"
                    ) {
                        Box::new(self.expr(left)?)
                    } else {
                        self.target(left)?
                    };
                    E::Assign(target, op, Box::new(self.expr(right)?))
                } else if matches!(op.as_str(), "==" | "!=")
                    && let Some(a) = self.compared_type(left)?
                    && let Some(b) = self.compared_type(right)?
                {
                    E::TypeEqual(a, b, op == "==")
                } else {
                    choices::binary(op, self.operand(left)?, self.operand(right)?)
                }
            }
            "invocation_expression" => self.invocation(node)?,
            _ => return Err(self.unsupported(node)),
        };
        Ok(Expr {
            loc,
            label: None,
            kind: self.extend_guard(node, kind),
            qualifier: None,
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
        assert!(file.imports.iter().any(|i| i.path == "System"));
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
            methods.iter().map(|m| m.access).collect::<Vec<_>>(),
            [
                Access::Private,
                Access::Private,
                Access::Public,
                Access::Internal
            ]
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
        assert!(file.imports.iter().any(|i| i.path == "System.IO"));
        assert!(!file.imports.iter().any(|i| i.path == "System"));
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
        assert!(methods[0].external && methods[0].access.visible());
        assert!(matches!(methods[0].body.kind, StmtKind::Empty));
        assert_eq!(methods[1].ret, Type::Double);
        assert!(!methods[2].external);
        read(r#"class N { [System.Runtime.InteropServices.DllImport("__Internal")] static extern void Reset(); }"#).unwrap();
        read(
            r#"using System.Runtime.InteropServices; class N {
            [DllImport("__Internal")] static extern bool Flag();
            [DllImport("other", EntryPoint = "fn")] static unsafe extern void* Open(nint h);
            [UnmanagedCallersOnly(EntryPoint = "cb")] static int OnTick(int x) => x + 1;
        }"#,
        )
        .unwrap();
        read(r#"class N { [DllImport("__Internal")] static extern void Reset(); }"#).unwrap_err();

        for decl in [
            r#"static extern int Fn();"#,
            r#"[DllImport("__Internal")] static void Fn() {}"#,
            r#"[DllImport("__Internal")] static extern int Fn() => 1;"#,
            r#"[DllImport("__Internal")] extern int Fn();"#,
            r#"[DllImport("")] static extern int Fn();"#,
            r#"[DllImport("__Internal", Unknown = "x")] static extern int Fn();"#,
            r#"[UnmanagedCallersOnly] int BadInstance() => 1;"#,
            r#"[UnmanagedCallersOnly] static extern int BadExtern();"#,
            r#"[DllImport("__Internal"), Obsolete] static extern int Fn();"#,
            r#"[DllImport("__Internal")] [Obsolete] static extern int Fn();"#,
            r#"[Obsolete] static void Fn() {}"#,
        ] {
            let source = format!("using System.Runtime.InteropServices; class N {{ {decl} }}");
            read(&source).expect_err(decl);
        }
    }

    #[test]
    fn embedded_local_declarations_are_rejected_at_the_declaration() {
        for declaration in ["int x = 0;", "int x = 0, y = 1;"] {
            let error = read(&format!("if (true)\n    {declaration}")).unwrap_err();
            assert!(
                error.to_string().contains(":2:5: error CSXX1003"),
                "{error}"
            );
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
        let StmtKind::Block(scope) = &stmts[5].kind else {
            panic!("expected a scope for the foreach header")
        };
        assert_eq!(scope.len(), 1);
        assert!(matches!(
            scope[0].kind,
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
            matches!(&init.kind, ExprKind::NewInstance(Type::Struct(name), args, fields) if name == "Point" && args.is_empty() && fields.len() == 2)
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
    fn pointer_call_targets_require_unsafe_and_cannot_turn_a_call_into_a_variable() {
        for source in [
            "*Get() = 2;",
            "*Get(p) += 3;",
            "unsafe { Get(p) += 1; }",
            "unsafe { a * Get(b) = 2; }",
            "unsafe { *Get(p) == 2; }",
            "unsafe { *Get()() = 2; }",
            "unsafe { x + *Get(p) = 1; }",
        ] {
            assert!(read(source).is_err(), "{source}");
        }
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
        read("unsafe { void* p = (void*)0; S* sp = (S*)p; sp->X = 1; }").unwrap();
        let file = read("unsafe { int* p; }").unwrap();
        let StmtKind::Unsafe(body) = &file.top_level[0].kind else {
            panic!()
        };
        assert!(matches!(&body.kind, StmtKind::Block(items)
            if matches!(&items[0].kind, StmtKind::Uninitialized(Type::Pointer(t), id)
                if **t == Type::Int && id == "p")));
        for source in [
            "int* p = &x;",
            "var x = *p;",
            "var p = &x;",
            "unsafe { *p++; }",
            "unsafe { string* p = &s; }",
            "unsafe { int** pp = &p; }",
            "unsafe { decimal* p = &d; }",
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
            "int[,,] x = new int[1,2,3] {{{1,2,3},{4,5,6}}};",
            "var x = new int[][2];",
            "var x = new int[2][1];",
            "var a = new int[2] {1,2};",
            "var a = new[] {};",
            "var a = {1,2};",
            "int[] x = [..arr];",
            "a[ref i]++;",
            "a[1,] = 0;",
            "foreach (ref int v in a) v++;",
            "struct S { protected int X; }",
            "struct S { public required int X; }",
            "static struct S {}",
            "struct S {} using System.IO;",
            "struct S {} return;",
            "var p = new S;",
            "var p = new S(ref 42);",
            "var p = new S { X = {1, 2} };",
            "var p = new S { X += 1 };",
            "var x = @int.Parse(text);",
        ] {
            let error = read(source).expect_err(source).to_string();
            assert!(error.contains("error CSXX1"), "{source}: {error}");
        }
        read("var x = new int[2][]; int[][][] y = new int[3][][];").unwrap();
        read("int[,,] x = new int[1,2,3]; x[0,1,2] = 42;").unwrap();
        // The binder distinguishes user indexers from arrays and matrices.
        read("a[i,j,k] = 0;").unwrap();
        read("var x = 1.5m; char c = 'A'; struct S { private int x; public int Y = 1; }").unwrap();
    }

    #[test]
    fn positional_generic_records_accept_member_bodies() {
        read("record struct Label<T>(T Name);").unwrap();
        read("record Label<T>(T Name) { public T Copy => Name; }").unwrap();
    }

    #[test]
    fn explain_valid_csharp_outside_the_subset() {
        for (source, feature) in [
            (
                "record struct Label<T>(T[,] Names);",
                "positional record properties",
            ),
            ("class C { void Run() { lock(this) {} } }", "lock"),
            (
                "int[,,] values = new int[1,1,1] {{{0}}};",
                "omit all lengths",
            ),
            (r#"var msg = $"value {1:C2}";"#, "interpolation format"),
            ("await using File a = x, b = y;", "one local at a time"),
            (
                "class C { void Run() { int Sum() => 1; } }",
                "local functions",
            ),
        ] {
            let error = read(source).unwrap_err().to_string();
            assert!(
                error.contains("error CSXX1002") && error.contains(feature),
                "{source}: {error}"
            );
        }
        read("await foreach (var n in xs) {}").unwrap();
        read("class C { System.Collections.Generic.IEnumerable<int> Seq() { yield return 1; yield break; } }").unwrap();
        read("int Sum() => 1;").unwrap();
    }

    #[test]
    fn never_drop_unsupported_syntax_or_accept_recovery_nodes() {
        for src in [
            "int i = ;",
            "var x;",
            "var i = 0, j = 1;",
            "int i = 0, ;",
            "if (true) int x = 1;",
            "int y = 2 + x = 1;",
            "int x = (void) -1;",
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
            "for (;; i++, ) ;",
            "class C {} return;",
            "using static;",
            "return; using System;",
            "class while {}",
            "private class C {}",
            "public internal class C {}",
            "class C { static static void F() {} }",
            "class C { virtual void F() {} }",
            "class C { static void F(params int n) {} }",
            "class C { static void F(int a = 1, int b) {} }",
            "Console.WriteLine(\"abc\"u8);",
            "int x = 1;\n#nullable enable\nreturn;",
        ] {
            let err = read(src).expect_err(src).to_string();
            assert!(
                err.starts_with("app/Program.csxx:") && err.contains(": error CSXX1"),
                "{src}: {err}"
            );
        }
    }
}
