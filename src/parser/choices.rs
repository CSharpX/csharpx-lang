//! Lower pattern tests and conditional access into ordinary expressions with
//! private bindings. A source identifier cannot contain the '#' prefix.
use super::{Reader, named, parts};
use crate::ast::{Expr, ExprKind as E, Stmt, StmtKind as S};
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

// Track canonical member paths across one is expression or switch. Only
// repeated paths need a lazy cache. Its flag is reset on each evaluation,
// including when the match runs in a loop.
#[derive(Default)]
struct Properties(std::collections::BTreeMap<String, bool>);

impl Properties {
    fn flags(self) -> impl Iterator<Item = String> {
        self.0
            .into_iter()
            .filter_map(|(path, repeated)| repeated.then(|| crate::ast::property_ready(&path)))
    }
}

impl Reader<'_> {
    fn at(&self, node: Node, kind: E) -> Expr {
        Expr {
            loc: self.loc(node),
            kind,
            qualifier: None,
        }
    }

    fn subject(&self, node: Node) -> (String, Expr) {
        let name = format!("#input.{}.{}", node.start_byte(), node.end_byte());
        (name.clone(), self.at(node, E::Name(name)))
    }

    pub(super) fn guarded(&self, node: Node, args: Option<Vec<Expr>>) -> Result<E> {
        let [base, binding] = named(node).collect::<Vec<_>>()[..] else {
            return Err(self.unsupported(node));
        };
        let (name, source) = self.subject(node);
        let obj = Box::new(source);
        let member = match binding.kind() {
            "member_binding_expression" => {
                let id = self.field(binding, "name")?;
                match args {
                    Some(args) => self.call_member(obj, id, args)?,
                    None => E::Member(obj, self.ident(id)?),
                }
            }
            "element_binding_expression" if args.is_none() => {
                match named(binding).collect::<Vec<_>>().as_slice() {
                    [index] => E::Index(obj, Box::new(self.argument(*index)?)),
                    [row, col] => E::Cell(
                        obj,
                        Box::new(self.argument(*row)?),
                        Box::new(self.argument(*col)?),
                    ),
                    _ => return Err(self.unsupported(binding)),
                }
            }
            _ => return Err(self.unsupported(binding)),
        };
        Ok(E::Guard(
            name,
            self.operand(base)?,
            Box::new(self.at(binding, member)),
        ))
    }

    // A conditional access guards all subsequent postfix operations through
    // the next grouping boundary. For a?.b.c, only a is tested for null.
    pub(super) fn extend_guard(&self, node: Node, mut kind: E) -> E {
        let receiver = match &mut kind {
            E::Member(obj, _)
            | E::Invoke(obj, ..)
            | E::GenericInvoke(obj, ..)
            | E::Index(obj, _)
            | E::Cell(obj, ..)
            | E::Assign(obj, ..) => obj,
            _ => return kind,
        };
        if !matches!(receiver.kind, E::Guard(..)) {
            return kind;
        }
        let E::Guard(name, base, access) = std::mem::replace(&mut receiver.kind, E::Null) else {
            unreachable!()
        };
        *receiver = access;
        E::Guard(name, base, Box::new(self.at(node, kind)))
    }

    // Preserve left-to-right short circuiting with logarithmic tree depth.
    // A left fold lets each nested property clause add another 64 frames
    // to every later compiler pass, even for shallow source syntax.
    fn logical(&self, node: Node, op: &str, mut tests: Vec<Expr>) -> Expr {
        if tests.len() <= 1 {
            return tests.pop().expect("missing pattern test");
        }
        let tail = tests.split_off(tests.len() / 2);
        let left = self.logical(node, op, tests);
        let right = self.logical(node, op, tail);
        self.at(node, E::Binary(op.into(), Box::new(left), Box::new(right)))
    }

    fn pattern_at(
        &self,
        node: Node,
        subject: &Expr,
        end: Option<Node>,
        properties: &mut Properties,
    ) -> Result<Expr> {
        // Tree-sitter may group "not x and y" as "not (x and y)".
        // Flatten only unparenthesized patterns, then bind not, and, or.
        let mut terms = vec![];
        flatten(node, false, false, &mut terms)?;
        ensure!(
            terms.len() <= 64,
            "{}: error CSXX1002: a pattern supports at most 64 terms",
            self.loc(node)
        );
        let mut alternatives = vec![];
        let mut group = vec![];
        let n = terms.len();
        for (i, (term, negate, new_group)) in terms.into_iter().enumerate() {
            let mut atom = self.pattern_atom(
                term,
                subject,
                if i + 1 == n { end } else { None },
                properties,
            )?;
            if negate {
                atom = self.at(term, E::Unary("!".into(), Box::new(atom)));
            }
            if new_group && !group.is_empty() {
                alternatives.push(self.logical(node, "&&", std::mem::take(&mut group)));
            }
            group.push(atom);
        }
        ensure!(!group.is_empty(), "{}", self.unsupported(node));
        alternatives.push(self.logical(node, "&&", group));
        Ok(self.logical(node, "||", alternatives))
    }

    fn pattern_atom(
        &self,
        node: Node,
        subject: &Expr,
        end: Option<Node>,
        properties: &mut Properties,
    ) -> Result<Expr> {
        let kind = match (node.kind(), parts(node).as_slice()) {
            ("parenthesized_pattern", [_, inner, _]) => {
                return self.pattern_at(*inner, subject, None, properties);
            }
            ("recursive_pattern", [clause]) if clause.kind() == "property_pattern_clause" => {
                let mut tests = vec![self.at(*clause, E::Present(Box::new(subject.clone())))];
                for (index, part) in named(*clause).enumerate() {
                    ensure!(
                        index < 64,
                        "{}: error CSXX1002: a property pattern supports at most 64 members",
                        self.loc(part)
                    );
                    let [key, colon, child] = parts(part)[..] else {
                        bail!(
                            "{}: error CSXX1002: expected a member name and ':' in a property pattern",
                            self.loc(part)
                        );
                    };
                    ensure!(colon.kind() == ":", "{}", self.unsupported(part));
                    let mut path = vec![];
                    self.property_path(key, &mut path)?;
                    tests.push(self.pattern_property(&path, child, subject, properties)?);
                }
                return Ok(self.logical(node, "&&", tests));
            }
            ("recursive_pattern", _) => bail!(
                "{}: error CSXX1002: use a property pattern without a type, positional clause or binding",
                self.loc(node)
            ),
            ("declaration_pattern" | "var_pattern" | "type_pattern", _) => bail!(
                "{}: error CSXX1002: type patterns and variable bindings are unsupported",
                self.loc(node)
            ),
            ("list_pattern", _) => bail!(
                "{}: error CSXX1002: list patterns are unsupported",
                self.loc(node)
            ),
            ("constant_pattern", [literal]) | ("relational_pattern", [_, literal]) => {
                let literal = end.unwrap_or(*literal);
                let expr = self.expr(literal)?;
                ensure!(
                    matches!(
                        expr.kind,
                        E::Integer(_)
                            | E::Float(_)
                            | E::Bool(_)
                            | E::Null
                            | E::String(_)
                            | E::Member(..)
                            | E::Cast(..)
                    ) || matches!(&expr.kind, E::Unary(sign, n) if matches!(sign.as_str(),"+"|"-") && matches!(n.kind,E::Integer(_)|E::Float(_))),
                    "{}: error CSXX1002: patterns require a literal constant or enum member",
                    self.loc(literal)
                );
                let op = if node.kind() == "constant_pattern" {
                    "=="
                } else {
                    parts(node)[0].kind()
                };
                E::Pattern(op.to_owned(), Box::new(subject.clone()), Box::new(expr))
            }
            _ => bail!(
                "{}: error CSXX1002: expected a literal, comparison, property pattern or logical pattern",
                self.loc(node)
            ),
        };
        Ok(self.at(node, kind))
    }

    fn property_path<'tree>(&self, key: Node<'tree>, path: &mut Vec<Node<'tree>>) -> Result<()> {
        match (key.kind(), parts(key).as_slice()) {
            ("identifier", _) => path.push(key),
            ("member_access_expression", [owner, dot, name])
                if dot.kind() == "." && name.kind() == "identifier" =>
            {
                self.property_path(*owner, path)?;
                path.push(*name);
            }
            _ => bail!(
                "{}: error CSXX1002: a property pattern requires a field or property name",
                self.loc(key)
            ),
        }
        Ok(())
    }

    fn pattern_property(
        &self,
        path: &[Node],
        child: Node,
        subject: &Expr,
        properties: &mut Properties,
    ) -> Result<Expr> {
        // Keep a dotted path flat. A single clause can contain dozens of
        // intermediate receivers that each need a null guard.
        let mut value = subject.clone();
        let mut bindings = Vec::with_capacity(path.len());
        for &id in path {
            let E::Name(parent) = &value.kind else {
                unreachable!()
            };
            let field = self.ident(id)?;
            let name = format!("{parent}.{field}");
            properties
                .0
                .entry(name.clone())
                .and_modify(|seen| *seen = true)
                .or_default();
            ensure!(
                properties.0.len() <= 64,
                "{}: error CSXX1002: a match supports at most 64 distinct member paths",
                self.loc(id)
            );
            let member = self.at(id, E::Member(Box::new(value), field));
            value = self.at(id, E::Name(name.clone()));
            bindings.push((name, member));
        }
        let test = if child.kind() == "discard" {
            self.at(child, E::Bool(true))
        } else {
            self.pattern_at(child, &value, None, properties)?
        };
        Ok(self.at(path[0], E::Property(bindings, Box::new(test))))
    }

    pub(super) fn is_pattern(&self, node: Node) -> Result<E> {
        let (name, subject) = self.subject(node);
        let pattern = self.field(node, "pattern")?;
        // The grammar can absorb trailing logical operators and ?: into
        // the final relational pattern. Split only the ungrouped suffix.
        let mut right = pattern;
        while matches!(
            right.kind(),
            "and_pattern" | "or_pattern" | "negated_pattern"
        ) {
            right = named(right).last().ok_or_else(|| self.unsupported(right))?;
        }
        let mut end = None;
        let mut suffix = Vec::new();
        if matches!(right.kind(), "relational_pattern" | "constant_pattern") {
            let mut value = named(right).next().ok_or_else(|| self.unsupported(right))?;
            loop {
                if value.kind() == "conditional_expression" {
                    suffix.push(value);
                    value = self.field(value, "condition")?;
                } else if value.kind() == "binary_expression"
                    && matches!(
                        self.field(value, "operator")?.kind(),
                        "&&" | "||" | "==" | "!=" | "&" | "|" | "^"
                    )
                {
                    suffix.push(value);
                    value = self.field(value, "left")?;
                } else {
                    break;
                }
            }
            end = Some(value);
        }
        let mut properties = Properties::default();
        let test = self.pattern_at(pattern, &subject, end, &mut properties)?;
        let mut expr = self.at(
            node,
            E::Bind(
                name,
                self.operand(self.field(node, "expression")?)?,
                Box::new(test),
                properties.flags().collect(),
            ),
        );
        for op in suffix.into_iter().rev() {
            let kind = if op.kind() == "conditional_expression" {
                E::Choice(
                    Box::new(expr),
                    self.operand(self.field(op, "consequence")?)?,
                    self.operand(self.field(op, "alternative")?)?,
                )
            } else {
                binary(
                    self.field(op, "operator")?.kind().into(),
                    Box::new(expr),
                    self.operand(self.field(op, "right")?)?,
                )
            };
            expr = self.at(op, kind);
        }
        Ok(expr.kind)
    }

    fn when(&self, node: Node, test: Expr) -> Result<Expr> {
        let [guard] = named(node).collect::<Vec<_>>()[..] else {
            return Err(self.unsupported(node));
        };
        Ok(self.at(
            node,
            E::Binary("&&".into(), Box::new(test), self.operand(guard)?),
        ))
    }

    pub(super) fn switch_expression(&self, node: Node) -> Result<E> {
        let nodes: Vec<_> = named(node).collect();
        let [input, arms @ ..] = nodes.as_slice() else {
            return Err(self.unsupported(node));
        };
        ensure!(
            arms.len() <= 64,
            "{}: error CSXX1002: switch expressions support at most 64 arms",
            self.loc(node)
        );
        let (name, subject) = self.subject(node);
        let mut cases = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut properties = Properties::default();
        for (index, arm) in arms.iter().enumerate() {
            let parts: Vec<_> = named(*arm).collect();
            let [pat, guard @ .., value] = parts.as_slice() else {
                return Err(self.unsupported(*arm));
            };
            let value = self.expr(*value)?;
            if pat.kind() == "discard" && guard.is_empty() {
                ensure!(
                    index + 1 == arms.len(),
                    "{}: error CSXX1003: place the discard arm last",
                    self.loc(*pat)
                );
                let result = self.at(node, E::Switch(cases, Box::new(value)));
                return Ok(E::Bind(
                    name,
                    self.operand(*input)?,
                    Box::new(result),
                    properties.flags().collect(),
                ));
            }
            let mut test = if pat.kind() == "discard" {
                self.at(*pat, E::Bool(true))
            } else {
                self.pattern_at(*pat, &subject, None, &mut properties)?
            };
            let key = pattern_key(&test, self.text(*pat));
            ensure!(
                !seen.contains(&key),
                "{}: error CSXX1003: duplicate switch arm",
                self.loc(*pat)
            );
            match guard {
                [] => {
                    seen.insert(key);
                }
                [g] if g.kind() == "when_clause" => test = self.when(*g, test)?,
                _ => return Err(self.unsupported(*arm)),
            }
            cases.push((test, value));
        }
        bail!(
            "{}: error CSXX1002: end a switch expression with a discard arm (_ => value)",
            self.loc(node)
        )
    }

    pub(super) fn switch_statement(&self, node: Node) -> Result<S> {
        let (name, subject) = self.subject(node);
        let init = Stmt {
            loc: self.loc(node),
            kind: S::Local(None, name, self.expr(self.field(node, "value")?)?),
        };
        let mut fallback = None;
        let mut cases = vec![];
        let mut labels = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut properties = Properties::default();
        for (ordinal, section) in named(self.field(node, "body")?).enumerate() {
            let loc = self.loc(section);
            ensure!(
                ordinal < 64,
                "{loc}: error CSXX1002: switch supports at most 64 labels"
            );
            let children: Vec<_> = named(section).collect();
            let mut body = children.as_slice();
            if parts(section)[0].kind() == "default" {
                labels.push(None);
            } else {
                let [pat, rest @ ..] = body else {
                    return Err(self.unsupported(section));
                };
                let mut test = self.pattern_at(*pat, &subject, None, &mut properties)?;
                let key = pattern_key(&test, self.text(*pat));
                ensure!(
                    !seen.contains(&key),
                    "{loc}: error CSXX1003: duplicate switch label"
                );
                body = rest;
                if let [clause, rest @ ..] = body
                    && clause.kind() == "when_clause"
                {
                    test = self.when(*clause, test)?;
                    body = rest;
                } else {
                    seen.insert(key);
                }
                labels.push(Some(test));
            }
            if body.is_empty() {
                continue;
            }
            let last = body.last().unwrap();
            match last.kind() {
                "break_statement" => body = &body[..body.len() - 1],
                "return_statement" | "continue_statement" | "throw_statement" => {}
                _ => bail!(
                    "{loc}: error CSXX1003: end a switch section with break, continue, return or throw"
                ),
            }
            let mut stmts = vec![];
            for stmt in body {
                if let Some(bad) = unscoped_break(*stmt) {
                    bail!(
                        "{}: error CSXX1002: only a trailing switch break is supported",
                        self.loc(bad)
                    );
                }
                self.push_statement(*stmt, &mut stmts)?;
                let statement = stmts.last().unwrap();
                ensure!(
                    !matches!(statement.kind, S::Using(..)),
                    "{}: error CSXX1003: wrap a using declaration in a block inside a switch",
                    statement.loc
                );
            }
            let branch = Stmt {
                loc: loc.clone(),
                kind: S::Block(stmts),
            };
            if labels.iter().any(Option::is_none) {
                ensure!(
                    labels.len() == 1,
                    "{loc}: error CSXX1002: give the default label its own switch section"
                );
                ensure!(
                    fallback.is_none(),
                    "{loc}: error CSXX1003: duplicate default label"
                );
                fallback = Some(Box::new(branch));
                labels.clear();
                continue;
            }
            let mut predicate = None;
            for test in labels.drain(..).flatten() {
                predicate = Some(match predicate {
                    None => test,
                    Some(previous) => self.at(
                        section,
                        E::Binary("||".into(), Box::new(previous), Box::new(test)),
                    ),
                });
            }
            if let Some(test) = predicate {
                cases.push((test, branch));
            }
        }
        ensure!(
            labels.is_empty(),
            "{}: error CSXX1003: missing switch body",
            self.loc(node)
        );
        let mut chain = fallback;
        for (test, branch) in cases.into_iter().rev() {
            chain = Some(Box::new(Stmt {
                loc: test.loc.clone(),
                kind: S::If(test, Box::new(branch), chain),
            }));
        }
        let mut block = vec![init];
        block.extend(properties.flags().map(|flag| Stmt {
            loc: self.loc(node),
            kind: S::Local(None, flag, self.at(node, E::Bool(false))),
        }));
        if let Some(branch) = chain {
            block.push(*branch);
        }
        Ok(S::Block(block))
    }
}

fn flatten<'t>(
    node: Node<'t>,
    negate: bool,
    new_group: bool,
    terms: &mut Vec<(Node<'t>, bool, bool)>,
) -> Result<()> {
    match (node.kind(), parts(node).as_slice()) {
        ("or_pattern" | "and_pattern", [left, op, right]) => {
            flatten(*left, negate, new_group, terms)?;
            flatten(*right, false, op.kind() == "or", terms)?;
        }
        ("negated_pattern", [_, inner]) => flatten(*inner, !negate, new_group, terms)?,
        _ => terms.push((node, negate, new_group)),
    }
    Ok(())
}

// Restore operators absorbed by an unparenthesized pattern on the right.
// Explicit parentheses have a Group node and always stop reassociation.
pub(super) fn binary(op: String, left: Box<Expr>, mut right: Box<Expr>) -> E {
    let precedence = |op: &str| match op {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        _ => 0,
    };
    if precedence(&op) > 0 {
        let first = match &mut right.kind {
            E::Choice(test, ..) => Some(test),
            E::Binary(next, first, _)
                if precedence(next) > 0 && precedence(next) < precedence(&op) =>
            {
                Some(first)
            }
            _ => None,
        };
        if let Some(first) = first {
            let loc = left.loc.clone();
            let saved = std::mem::replace(
                first,
                Box::new(Expr {
                    loc,
                    kind: E::Null,
                    qualifier: None,
                }),
            );
            first.kind = binary(op, left, saved);
            return right.kind;
        }
    }
    E::Binary(op, left, right)
}

// Normalize literal spelling before comparing unguarded labels. Complex
// patterns use their source spelling until a full coverage pass is available.
fn pattern_key(test: &Expr, source: &str) -> String {
    if let E::Pattern(op, _, value) = &test.kind {
        let (negative, kind) = match &value.kind {
            E::Unary(sign, n) => (sign == "-", &n.kind),
            other => (false, other),
        };
        match kind {
            E::Integer(text) => {
                let raw = text.replace('_', "").to_ascii_lowercase();
                let digits = raw.trim_end_matches(['u', 'l']);
                let (base, digits) = if let Some(n) = digits.strip_prefix("0x") {
                    (16, n)
                } else if let Some(n) = digits.strip_prefix("0b") {
                    (2, n)
                } else {
                    (10, digits)
                };
                if let Ok(n) = i128::from_str_radix(digits, base) {
                    return format!("number {op} {}", if negative { -n } else { n });
                }
            }
            E::String(text) => return format!("text {op} {text}"),
            _ => {}
        }
    }
    format!("pattern {source}")
}

fn unscoped_break(node: Node) -> Option<Node> {
    match node.kind() {
        "break_statement" => Some(node),
        "for_statement" | "foreach_statement" | "while_statement" | "do_statement"
        | "switch_statement" => None,
        _ => named(node).find_map(unscoped_break),
    }
}
