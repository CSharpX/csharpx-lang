//! Preserve the user's byte positions when the C# grammar rejects
//! *p++ = value or *--p. Only mask an update on a bare identifier, and
//! require the second parse to consume that exact identifier under '*'.
use super::*;

pub(super) struct Update {
    operand: Range<usize>,
    prefix: bool,
    increment: bool,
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

impl Reader<'_> {
    // The grammar groups *Get(p) as (*Get)(p) and disallows invocation
    // on the left of '='. Replace only the two delimiters with brackets,
    // or spaces for (), and remember the exact span. The ordinary argument
    // parser handles the actual expressions on the second, valid tree.
    pub(super) fn recover_pointer_targets(&mut self, root: Node, input: &mut Cow<[u8]>) -> bool {
        if !root.has_error() || !input.contains(&b'*') || !input.contains(&b'=') {
            return false;
        }
        let mut leaves = Vec::new();
        tokens(root, &mut leaves, 0);
        let mut opens = Vec::new();
        let mut recovered = false;
        for (i, token) in leaves.iter().enumerate() {
            match token.kind() {
                "(" => {
                    opens.push(i);
                    continue;
                }
                ")" => (),
                _ => continue,
            }
            let Some(start) = opens.pop() else { continue };
            let open = leaves[start];
            let Some(call) = open.parent().and_then(|n| n.parent()) else {
                continue;
            };
            if call.kind() != "invocation_expression" || input[call.start_byte()] != b'*' {
                continue;
            }
            let Some(fun) = call.child_by_field_name("function") else {
                continue;
            };
            if fun.has_error() || fun.end_byte() > open.start_byte() {
                continue;
            }
            let Some(op) = leaves[i + 1..].iter().find(|node| node.kind() != ")") else {
                continue;
            };
            let rest = &input[op.start_byte()..];
            if rest.starts_with(b"==")
                || rest.starts_with(b"=>")
                || ![
                    "=", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", ">>>=",
                ]
                .iter()
                .any(|s| rest.starts_with(s.as_bytes()))
            {
                continue;
            }
            let empty = start + 1 == i;
            let end = if empty {
                fun.end_byte()
            } else {
                token.end_byte()
            };
            let span = call.start_byte()..end;
            if self.pointer_targets.contains_key(&span) {
                continue;
            }
            self.pointer_targets.insert(span, empty);
            input.to_mut()[open.start_byte()] = if empty { b' ' } else { b'[' };
            input.to_mut()[token.start_byte()] = if empty { b' ' } else { b']' };
            recovered = true;
        }
        recovered
    }

    pub(super) fn validate_pointer_targets(&self, root: Node) -> Result<()> {
        for span in self.pointer_targets.keys() {
            let target = root
                .descendant_for_byte_range(span.start, span.end)
                .unwrap_or(root);
            let mut left = target;
            while let Some(parent) = left
                .parent()
                .filter(|p| p.kind() == "parenthesized_expression")
            {
                left = parent;
            }
            ensure!(
                target.byte_range() == *span
                    && left
                        .parent()
                        .is_some_and(|n| n.kind() == "assignment_expression"
                            && n.child_by_field_name("left") == Some(left)),
                "{}: error CSXX1001: expected a pointer assignment",
                self.loc(target)
            );
            self.require_unsafe(target)?;
        }
        Ok(())
    }

    pub(super) fn pointer_target(&self, node: Node, empty: bool) -> Result<ExprKind> {
        let (fun, args) = if empty {
            // A call on a computed delegate would recurse into the same
            // masked node. Only ordinary functions and member calls qualify.
            if !matches!(
                node.kind(),
                "prefix_unary_expression"
                    | "member_access_expression"
                    | "pointer_member_access_expression"
            ) {
                return Err(self.unsupported(node));
            }
            (node, None)
        } else if let [fun, args] = parts(node)[..]
            && args.kind() == "bracketed_argument_list"
        {
            (fun, Some(args))
        } else {
            return Err(self.unsupported(node));
        };
        let target = self.invocation_target(node, fun, args)?;
        ensure!(
            matches!(&target, ExprKind::Unary(op, _) if op == "*"),
            "{}: error CSXX1002: expected a pointer assignment target",
            self.loc(node)
        );
        Ok(target)
    }

    pub(super) fn recover_pointer_updates(&mut self, root: Node, input: &mut Cow<[u8]>) -> bool {
        if !root.has_error()
            || !self.pointer_updates.is_empty()
            || !input.contains(&b'*')
            || !(self.source.contains("++") || self.source.contains("--"))
        {
            return false;
        }
        let mut leaves = Vec::new();
        tokens(root, &mut leaves, 0);
        for (i, window) in leaves.windows(3).enumerate() {
            let [star, a, b] = window else { continue };
            if star.kind() != "*" {
                continue;
            }
            let (id, op, prefix) = match (a.kind(), b.kind()) {
                ("++" | "--", "identifier") => (b, a, true),
                ("identifier", "++" | "--") => (a, b, false),
                _ => continue,
            };
            // Do not change multiplication such as x * ++y, even if a
            // different expression in this file needs a recovery pass.
            let unary = star
                .parent()
                .is_some_and(|n| n.kind() == "prefix_unary_expression");
            if !unary
                && i > 0
                && !matches!(
                    leaves[i - 1].kind(),
                    "{" | "("
                        | "["
                        | ","
                        | ";"
                        | "="
                        | "=>"
                        | "return"
                        | "?"
                        | ":"
                        | "+="
                        | "-="
                        | "*="
                        | "/="
                        | "%="
                        | "&="
                        | "|="
                        | "^="
                )
            {
                continue;
            }
            let update = Update {
                operand: id.byte_range(),
                prefix,
                increment: op.kind() == "++",
            };
            input.to_mut()[op.byte_range()].fill(b' ');
            self.pointer_updates.insert(star.start_byte(), update);
        }
        !self.pointer_updates.is_empty()
    }

    pub(super) fn validate_pointer_updates(&self, root: Node) -> Result<()> {
        for (&at, update) in &self.pointer_updates {
            let token = root.descendant_for_byte_range(at, at + 1).unwrap_or(root);
            ensure!(
                token.kind() == "*"
                    && token
                        .parent()
                        .is_some_and(|node| node.kind() == "prefix_unary_expression"
                            && matches!(parts(node)[..], [_, id]
                            if id.kind() == "identifier" && id.byte_range() == update.operand)),
                "{}: error CSXX1001: parenthesize the updated pointer operand",
                self.loc(token)
            );
        }
        Ok(())
    }

    pub(super) fn updated_pointer(
        &self,
        star: Node,
        id: Node,
        increment: bool,
        prefix: bool,
    ) -> Result<ExprKind> {
        self.require_unsafe(star)?;
        Ok(ExprKind::Unary(
            "*".into(),
            Box::new(Expr {
                loc: self.loc(id),
                label: None,
                qualifier: None,
                kind: ExprKind::Increment(self.target(id)?, increment, prefix),
            }),
        ))
    }

    pub(super) fn recovered_pointer(&self, star: Node, id: Node) -> Result<Option<ExprKind>> {
        let Some(update) = self.pointer_updates.get(&star.start_byte()) else {
            return Ok(None);
        };
        self.updated_pointer(star, id, update.increment, update.prefix)
            .map(Some)
    }
}
