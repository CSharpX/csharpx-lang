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
