//! Lower pattern tests and conditional access into ordinary expressions with
//! private bindings. A source identifier cannot contain the '#' prefix.
use super::{Reader, named, parts};
use crate::ast::{Expr, ExprKind as E, Stmt, StmtKind as S, Type};
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

// Track canonical member paths across one is expression or switch. Only
// repeated paths need a lazy cache. Its flag is reset on each evaluation,
// including when the match runs in a loop.
#[derive(Default)]
struct Properties {
    paths: std::collections::BTreeMap<String, bool>,
    captures: Vec<Expr>,
}

impl Properties {
    fn flags(self) -> impl Iterator<Item = String> {
        self.paths
            .into_iter()
            .filter_map(|(path, repeated)| repeated.then(|| crate::ast::property_ready(&path)))
    }
}

impl Reader<'_> {
    fn at(&self, node: Node, kind: E) -> Expr {
        Expr {
            loc: self.loc(node),
            label: None,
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
                    Some(args) => self.call_member(*obj, id, args)?,
                    None => E::Member(obj, self.ident(id)?),
                }
            }
            "element_binding_expression" if args.is_none() => {
                match named(binding).collect::<Vec<_>>().as_slice() {
                    [index] => E::Index(obj, Box::new(self.argument(*index, false)?)),
                    indices if indices.len() >= 2 => E::Cell(
                        obj,
                        indices
                            .iter()
                            .map(|index| self.argument(*index, false))
                            .collect::<Result<_>>()?,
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

    fn pattern_type(&self, node: Node) -> Result<Type> {
        ensure!(
            node.kind() != "nullable_type",
            "{}: error CSXX1003: use a non-nullable type in a pattern",
            self.loc(node)
        );
        self.ty(node, false)
    }

    pub(super) fn typed_is(&self, node: Node) -> Result<E> {
        let (id, subject) = self.subject(node);
        let ty = self.pattern_type(self.field(node, "right")?)?;
        let test = self.at(node, E::Present(Some(ty), Box::new(subject)));
        Ok(E::Bind(
            id,
            self.operand(self.field(node, "left")?)?,
            Box::new(test),
            vec![],
        ))
    }

    fn capture(
        &self,
        ty: Option<Type>,
        id: Node,
        subject: &Expr,
        properties: &mut Properties,
    ) -> Result<()> {
        if id.kind() != "discard" && self.text(id) != "_" {
            let name = self.local_name(id)?;
            ensure!(
                properties.captures.len() < 64,
                "{}: error CSXX1002: a pattern supports at most 64 bindings",
                self.loc(id)
            );
            properties
                .captures
                .push(self.at(id, E::Capture(ty, name, Box::new(subject.clone()))));
        }
        Ok(())
    }

    // Publish variables only on the edge where the entire pattern succeeds,
    // even if an earlier component matched before a later component failed.
    fn finish_pattern(&self, node: Node, test: Expr, properties: &mut Properties) -> Expr {
        let mut tests = vec![test];
        tests.append(&mut properties.captures);
        self.logical(node, "&&", tests)
    }

    fn pattern_test(
        &self,
        node: Node,
        subject: &Expr,
        end: Option<Node>,
        properties: &mut Properties,
    ) -> Result<Expr> {
        // An outer not, unlike an inner negative subpattern, can establish
        // assignment on the false edge (if (x is not { } y) return;).
        if node.kind() == "negated_pattern"
            && let Some(inner) = named(node).next()
            && !matches!(inner.kind(), "and_pattern" | "or_pattern")
        {
            let test = self.pattern_at(inner, subject, end, properties)?;
            let test = self.finish_pattern(node, test, properties);
            return Ok(self.at(node, E::Unary("!".into(), Box::new(test))));
        }
        let test = self.pattern_at(node, subject, end, properties)?;
        Ok(self.finish_pattern(node, test, properties))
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
        let has_or = terms.iter().any(|(_, _, starts_group)| *starts_group);
        for (i, (term, negate, new_group)) in terms.into_iter().enumerate() {
            let before = properties.captures.len();
            let mut atom = self.pattern_atom(
                term,
                subject,
                if i + 1 == n { end } else { None },
                properties,
            )?;
            ensure!(
                before == properties.captures.len() || (!negate && !has_or),
                "{}: error CSXX1003: cannot declare a pattern variable under 'or' or nested 'not'",
                self.loc(term)
            );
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
            ("recursive_pattern", _) => {
                let ty = node
                    .child_by_field_name("type")
                    .map(|v| self.pattern_type(v))
                    .transpose()?;
                let mut tests =
                    vec![self.at(node, E::Present(ty.clone(), Box::new(subject.clone())))];
                for clause in named(node) {
                    if Some(clause) == node.child_by_field_name("type") {
                        continue;
                    }
                    if Some(clause) == node.child_by_field_name("name")
                        || clause.kind() == "discard"
                    {
                        self.capture(ty.clone(), clause, subject, properties)?;
                    } else if clause.kind() == "positional_pattern_clause" {
                        self.positions(clause, subject, properties, &mut tests)?;
                    } else if clause.kind() == "property_pattern_clause" {
                        for (index, part) in named(clause).enumerate() {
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
                            tests.push(self.pattern_property(
                                &path,
                                child,
                                subject,
                                ty.as_ref(),
                                properties,
                            )?);
                        }
                    } else {
                        return Err(self.unsupported(clause));
                    }
                }
                return Ok(self.logical(node, "&&", tests));
            }
            // A switch label can arrive without a constant_pattern wrapper.
            // For P(_, _) the grammar instead emits a variable designation.
            ("invocation_expression" | "tuple_expression", _) => {
                return self.position_expression(node, subject, properties);
            }
            ("declaration_pattern", [ty, clause])
                if clause.kind() == "parenthesized_variable_designation"
                    && ty.kind() != "implicit_type" =>
            {
                let ty = self.pattern_type(*ty)?;
                let mut tests =
                    vec![self.at(node, E::Present(Some(ty), Box::new(subject.clone())))];
                self.positions(*clause, subject, properties, &mut tests)?;
                return Ok(self.logical(node, "&&", tests));
            }
            ("declaration_pattern" | "declaration_expression", [ty, id]) => {
                if ty.kind() == "implicit_type" {
                    self.capture(None, *id, subject, properties)?;
                    E::Bool(true)
                } else {
                    let parsed = self.pattern_type(*ty)?;
                    self.capture(Some(parsed.clone()), *id, subject, properties)?;
                    E::Present(Some(parsed), Box::new(subject.clone()))
                }
            }
            ("type_pattern", [ty]) => {
                E::Present(Some(self.pattern_type(*ty)?), Box::new(subject.clone()))
            }
            ("discard", _) => E::Bool(true),
            ("list_pattern", _) => bail!(
                "{}: error CSXX1002: list patterns are unsupported",
                self.loc(node)
            ),
            ("constant_pattern", [literal]) | ("relational_pattern", [_, literal]) => {
                let literal = end.unwrap_or(*literal);
                let is_nameof = literal.kind() == "invocation_expression"
                    && literal
                        .child_by_field_name("function")
                        .is_some_and(|f| f.kind() == "identifier" && self.text(f) == "nameof");
                if node.kind() == "constant_pattern"
                    && !is_nameof
                    && matches!(literal.kind(), "tuple_expression" | "invocation_expression")
                {
                    return self.position_expression(literal, subject, properties);
                }
                if node.kind() == "constant_pattern"
                    && matches!(literal.kind(), "identifier" | "generic_name")
                {
                    return Ok(self.at(
                        node,
                        E::Present(Some(self.pattern_type(literal)?), Box::new(subject.clone())),
                    ));
                }
                // The grammar parses "value is Outer.Inner<T>" as a member
                // expression. A generic final segment cannot be a constant.
                if node.kind() == "constant_pattern"
                    && literal.kind() == "member_access_expression"
                    && self.field(literal, "name")?.kind() == "generic_name"
                {
                    return Ok(self.at(
                        node,
                        E::Present(Some(self.named_type(literal)?), Box::new(subject.clone())),
                    ));
                }
                let expr = self.expr(literal)?;
                ensure!(
                    matches!(
                        expr.kind,
                        E::Integer(_)
                            | E::Float(_)
                            | E::Decimal(_)
                            | E::ScalarConstant(..)
                            | E::Bool(_)
                            | E::Null
                            | E::String(_)
                            | E::Name(_)
                            | E::NameOf(..)
                            | E::SizeOf(..)
                            | E::Member(..)
                            | E::Cast(..)
                    ) || matches!(&expr.kind, E::Unary(sign, n) if matches!(sign.as_str(),"+"|"-") && matches!(n.kind,E::Integer(_)|E::Float(_)|E::Decimal(_))),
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

    // The grammar also parses simple positional clauses as invocations or
    // tuples. Accept only the same restricted argument forms on both routes.
    fn position_expression(
        &self,
        literal: Node,
        subject: &Expr,
        properties: &mut Properties,
    ) -> Result<Expr> {
        let (ty, clause) = if matches!(
            literal.kind(),
            "tuple_expression" | "parenthesized_variable_designation"
        ) {
            (None, literal)
        } else {
            let id = self.field(literal, "function")?;
            (Some(self.ty(id, false)?), self.field(literal, "arguments")?)
        };
        let mut tests = vec![self.at(literal, E::Present(ty, Box::new(subject.clone())))];
        self.positions(clause, subject, properties, &mut tests)?;
        Ok(self.logical(literal, "&&", tests))
    }

    fn positions(
        &self,
        clause: Node,
        subject: &Expr,
        properties: &mut Properties,
        tests: &mut Vec<Expr>,
    ) -> Result<()> {
        let E::Present(expected, _) = &tests[0].kind else {
            unreachable!()
        };
        let (parent, receiver) = self.pattern_receiver(subject, expected.as_ref());
        let items: Vec<_> = named(clause).collect();
        let count = items.len();
        ensure!(
            (1..=64).contains(&count),
            "{}: error CSXX1002: a positional pattern requires 1 to 64 positions",
            self.loc(clause)
        );
        for (index, item) in items.into_iter().enumerate() {
            let (label, child) = match parts(item)[..] {
                _ if clause.kind() == "parenthesized_variable_designation" => (None, item),
                [child] => (None, child),
                [key, colon, child] if key.kind() == "identifier" && colon.kind() == ":" => {
                    (Some(self.ident(key)?), child)
                }
                _ => bail!(
                    "{}: error CSXX1002: expected a simple parameter name and ':' in a positional pattern",
                    self.loc(item)
                ),
            };
            // Labels confirm the position, without changing its cache key.
            let name = format!("{parent}.#position{index}");
            self.path_name(item, &name, properties)?;
            let value = self.at(item, E::Name(name.clone()));
            let access = self.at(
                item,
                E::Position(Box::new(receiver.clone()), index, count, label),
            );
            let before = properties.captures.len();
            let test = if item.kind() == "subpattern" || child.kind() == "declaration_expression" {
                self.pattern_at(child, &value, None, properties)?
            } else if self.text(child) == "_" {
                self.at(child, E::Bool(true))
            } else if matches!(
                child.kind(),
                "tuple_expression" | "invocation_expression" | "parenthesized_variable_designation"
            ) {
                self.position_expression(child, &value, properties)?
            } else if child.kind() == "identifier" {
                self.at(
                    child,
                    E::Present(Some(self.pattern_type(child)?), Box::new(value)),
                )
            } else {
                let literal = self.expr(child)?;
                self.at(
                    child,
                    E::Pattern("==".into(), Box::new(value), Box::new(literal)),
                )
            };
            let needed = before != properties.captures.len();
            tests.push(self.at(
                item,
                E::Property(vec![(name, access)], Box::new(test), needed),
            ));
        }
        Ok(())
    }

    fn path_name(&self, id: Node, name: &str, properties: &mut Properties) -> Result<()> {
        properties
            .paths
            .entry(name.to_owned())
            .and_modify(|seen| *seen = true)
            .or_default();
        ensure!(
            properties.paths.len() <= 64,
            "{}: error CSXX1002: a match supports at most 64 distinct member paths",
            self.loc(id)
        );
        Ok(())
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

    // Accesses on a typed pattern are guarded by Present. Resolve the
    // members on the narrowed type, and never share cached getters of the
    // same name between two sibling types in a switch.
    fn pattern_receiver(&self, subject: &Expr, expected: Option<&Type>) -> (String, Expr) {
        let E::Name(name) = &subject.kind else {
            unreachable!()
        };
        let Some(ty) = expected else {
            return (name.clone(), subject.clone());
        };
        let mut receiver = subject.clone();
        receiver.kind = E::Cast(ty.clone(), Box::new(subject.clone()));
        (format!("{name}.#as<{ty}>"), receiver)
    }

    fn pattern_property(
        &self,
        path: &[Node],
        child: Node,
        subject: &Expr,
        expected: Option<&Type>,
        properties: &mut Properties,
    ) -> Result<Expr> {
        // Keep a dotted path flat. A single clause can contain dozens of
        // intermediate receivers that each need a null guard.
        let (mut parent, mut value) = self.pattern_receiver(subject, expected);
        let mut bindings = Vec::with_capacity(path.len());
        for &id in path {
            let field = self.ident(id)?;
            let name = format!("{parent}.{field}");
            self.path_name(id, &name, properties)?;
            let member = self.at(id, E::Member(Box::new(value), field));
            parent.clone_from(&name);
            value = self.at(id, E::Name(name.clone()));
            bindings.push((name, member));
        }
        let before = properties.captures.len();
        let test = if child.kind() == "discard" {
            self.at(child, E::Bool(true))
        } else {
            self.pattern_at(child, &value, None, properties)?
        };
        Ok(self.at(
            path[0],
            E::Property(
                bindings,
                Box::new(test),
                before != properties.captures.len(),
            ),
        ))
    }

    // "p is Point(var a, var b)" may arrive as a call of the is-expression.
    pub(super) fn positional_is(&self, node: Node, function: Node, clause: Node) -> Result<E> {
        let (name, subject) = self.subject(node);
        let pattern = self.field(function, "pattern")?;
        let negative = pattern.kind() == "negated_pattern";
        let inner = if negative {
            named(pattern)
                .next()
                .ok_or_else(|| self.unsupported(pattern))?
        } else {
            pattern
        };
        ensure!(
            inner.kind() == "constant_pattern",
            "{}",
            self.unsupported(pattern)
        );
        let ty = self.ty(self.only_child(inner)?, false)?;
        let mut properties = Properties::default();
        let mut tests = vec![self.at(node, E::Present(Some(ty), Box::new(subject.clone())))];
        self.positions(clause, &subject, &mut properties, &mut tests)?;
        let mut test = self.finish_pattern(node, self.logical(node, "&&", tests), &mut properties);
        if negative {
            test = self.at(node, E::Unary("!".into(), Box::new(test)));
        }
        Ok(E::Bind(
            name,
            self.operand(self.field(function, "expression")?)?,
            Box::new(test),
            properties.flags().collect(),
        ))
    }

    // Around && and || the grammar can attach the dotted suffix to the
    // whole is-expression. Only move a bare constant pattern's members.
    // Parenthesized tests, calls and properties of computed bools stay put.
    pub(super) fn qualified_is(&self, node: Node) -> Result<Option<E>> {
        let mut root = node;
        while root.kind() == "member_access_expression" {
            root = self.field(root, "expression")?;
        }
        if root.kind() != "is_pattern_expression" {
            return Ok(None);
        }
        let pattern = self.field(root, "pattern")?;
        let negative = pattern.kind() == "negated_pattern";
        let inner = if negative {
            named(pattern)
                .next()
                .ok_or_else(|| self.unsupported(pattern))?
        } else {
            pattern
        };
        if inner.kind() != "constant_pattern" {
            return Ok(None);
        }
        let head = self.only_child(inner)?;
        if !matches!(
            head.kind(),
            "identifier" | "generic_name" | "member_access_expression"
        ) {
            return Ok(None);
        }
        let mut tail = vec![];
        let mut cursor = node;
        while cursor != root {
            tail.push(self.field(cursor, "name")?);
            cursor = self.field(cursor, "expression")?;
        }
        let (id, subject) = self.subject(node);
        let kind = if tail.iter().any(|s| s.kind() == "generic_name") {
            let (mut path, mut args) = match self.named_type(head)? {
                Type::Struct(n) => (n, vec![]),
                Type::Generic(n, args) => (n, args),
                _ => return Err(self.unsupported(head)),
            };
            for segment in tail.into_iter().rev() {
                path = crate::ast::type_owner(&path, args.len());
                path.push('.');
                if segment.kind() == "generic_name" {
                    let (name, more) = self.generic_name(segment)?;
                    path.push_str(&name);
                    args.extend(more);
                } else {
                    path.push_str(&self.ident(segment)?);
                }
            }
            E::Present(Some(Type::Generic(path, args)), Box::new(subject))
        } else {
            let mut rhs = self.receiver(head)?;
            for segment in tail.into_iter().rev() {
                rhs = Box::new(self.at(segment, E::Member(rhs, self.ident(segment)?)));
            }
            E::Pattern("==".into(), Box::new(subject), rhs)
        };
        let mut test = self.at(node, kind);
        if negative {
            test = self.at(node, E::Unary("!".into(), Box::new(test)));
        }
        Ok(Some(E::Bind(
            id,
            self.operand(self.field(root, "expression")?)?,
            Box::new(test),
            vec![],
        )))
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
        let test = self.pattern_test(pattern, &subject, end, &mut properties)?;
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
        let mut expr = self.at(
            node,
            E::Binary("&&".into(), Box::new(test), self.operand(guard)?),
        );
        expr.qualifier = Some(crate::ast::Qualifier::CaseGuard);
        Ok(expr)
    }

    pub(super) fn switch_expression(&self, node: Node) -> Result<E> {
        let nodes: Vec<_> = named(node).collect();
        let [input, arms @ ..] = nodes.as_slice() else {
            return Err(self.unsupported(node));
        };
        ensure!(
            !arms.is_empty(),
            "{}: error CSXX1003: switch expression requires at least one arm",
            self.loc(node)
        );
        ensure!(
            arms.len() <= 64,
            "{}: error CSXX1002: switch expressions support at most 64 arms",
            self.loc(node)
        );
        let (name, subject) = self.subject(node);
        let mut cases = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut covered = 0;
        let mut properties = Properties::default();
        for (index, arm) in arms.iter().enumerate() {
            let parts: Vec<_> = named(*arm).collect();
            let [pat, guard @ .., value] = parts.as_slice() else {
                return Err(self.unsupported(*arm));
            };
            let value = self.expr(*value)?;
            if pat.kind() == "discard" && guard.is_empty() {
                ensure!(
                    covered != ALL,
                    "{}: error CSXX1003: unreachable switch arm after a complete match",
                    self.loc(*pat)
                );
                ensure!(
                    index + 1 == arms.len(),
                    "{}: error CSXX1003: place the discard arm last",
                    self.loc(*pat)
                );
                let result = self.at(node, E::Switch(cases, Some(Box::new(value))));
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
                self.pattern_test(*pat, &subject, None, &mut properties)?
            };
            let key = pattern_key(&test, *pat, self.source);
            ensure!(
                !seen.contains(&key),
                "{}: error CSXX1003: duplicate switch arm",
                self.loc(*pat)
            );
            let (always, possible) = coverage(&test);
            ensure!(
                possible & !covered != 0,
                "{}: error CSXX1003: unreachable switch arm",
                self.loc(*pat)
            );
            match guard {
                [] => {
                    covered |= always;
                    seen.insert(key);
                }
                [g] if g.kind() == "when_clause" => test = self.when(*g, test)?,
                _ => return Err(self.unsupported(*arm)),
            }
            cases.push((test, value));
        }
        let result = self.at(node, E::Switch(cases, None));
        Ok(E::Bind(
            name,
            self.operand(*input)?,
            Box::new(result),
            properties.flags().collect(),
        ))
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
        let mut covered = 0;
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
                let mut test = self.pattern_test(*pat, &subject, None, &mut properties)?;
                let key = pattern_key(&test, *pat, self.source);
                ensure!(
                    !seen.contains(&key),
                    "{loc}: error CSXX1003: duplicate switch label"
                );
                let (always, possible) = coverage(&test);
                ensure!(
                    possible & !covered != 0,
                    "{loc}: error CSXX1003: unreachable switch label"
                );
                body = rest;
                if let [clause, rest @ ..] = body
                    && clause.kind() == "when_clause"
                {
                    test = self.when(*clause, test)?;
                    body = rest;
                } else {
                    covered |= always;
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
        for (mut test, branch) in cases.into_iter().rev() {
            test.qualifier = Some(crate::ast::Qualifier::CaseGuard);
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
                    label: None,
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

// The two domains are null and all non-null inputs. An arm contributes
// only the domains it always matches. Keep unknown tests conservative,
// including dotted paths whose intermediate receiver might be null.
const NULL: u8 = 1;
const VALUE: u8 = 2;
const ALL: u8 = NULL | VALUE;

fn coverage(expr: &Expr) -> (u8, u8) {
    match &expr.kind {
        E::Bool(true) | E::Capture(..) => (ALL, ALL),
        // The parser cannot assume a named subtype covers all non-null
        // values of an interface. The binder knows the actual subject type.
        E::Present(Some(Type::Struct(_) | Type::Class(_) | Type::Generic(..)), _) => (0, VALUE),
        E::Present(..) => (VALUE, VALUE),
        E::Pattern(_, _, literal) if matches!(literal.kind, E::Null) => (NULL, NULL),
        E::Pattern(..) => (0, VALUE),
        E::Property(path, test, _) if path.len() == 1 && coverage(test).0 == ALL => (ALL, ALL),
        E::Binary(op, a, b) if op == "&&" || op == "||" => {
            let (first, maybe_first) = coverage(a);
            let (second, maybe_second) = coverage(b);
            if op == "&&" {
                (first & second, maybe_first & maybe_second)
            } else {
                (first | second, maybe_first | maybe_second)
            }
        }
        E::Unary(op, test) if op == "!" => {
            let (always, possible) = coverage(test);
            (ALL ^ possible, ALL ^ always)
        }
        _ => (0, ALL),
    }
}

// Normalize literal spelling before comparing unguarded labels.
fn pattern_key(test: &Expr, node: Node, source: &str) -> String {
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
    // Keep token boundaries and embedded whitespace in string literals.
    // The choice of local name never distinguishes two matches.
    fn tokens(node: Node, source: &str, key: &mut String) {
        if node.child_count() == 0 {
            key.push_str(&source[node.byte_range()]);
            key.push('\0');
            return;
        }
        let children = parts(node);
        // Named and unnamed positions select exactly the same parameter.
        // Preserve property labels, which do affect the selected member.
        if let [_, colon, child] = children[..]
            && colon.kind() == ":"
            && (node.kind() == "argument"
                || node.kind() == "subpattern"
                    && node
                        .parent()
                        .is_some_and(|p| p.kind() == "positional_pattern_clause"))
        {
            return tokens(child, source, key);
        }
        for part in children {
            if matches!(
                node.kind(),
                "declaration_pattern" | "declaration_expression" | "recursive_pattern"
            ) && Some(part) == node.child_by_field_name("name")
            {
                continue;
            }
            tokens(part, source, key);
        }
    }
    let mut key = String::from("pattern ");
    tokens(node, source, &mut key);
    key
}

fn unscoped_break(node: Node) -> Option<Node> {
    match node.kind() {
        "break_statement" => Some(node),
        "for_statement" | "foreach_statement" | "while_statement" | "do_statement"
        | "switch_statement" => None,
        _ => named(node).find_map(unscoped_break),
    }
}
