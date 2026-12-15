//! Decode string tokens and lower interpolation into ordinary string additions.
use super::{Reader, parts};
use crate::ast::{Expr, ExprKind as E};
use anyhow::{Result, anyhow, bail, ensure};
use std::borrow::Cow;
use tree_sitter::Node;

// Tree-sitter's scanner does not start an interpolation for exactly two quotes.
// Present $"" as a plain empty string while preserving byte positions. The
// reader always takes token text from the original, including inside @"...".
pub(super) fn mask_empty_interpolations<'s>(source: &'s str, input: &mut Cow<'s, [u8]>) {
    let bytes = source.as_bytes();
    for (at, _) in source.match_indices("$\"\"") {
        if bytes.get(at + 3) != Some(&b'"')
            && !bytes[..at].ends_with(b"@")
            && !bytes[..at].ends_with(b"$")
        {
            input.to_mut()[at] = b' ';
        }
    }
}

fn concat(left: Expr, right: Expr) -> Expr {
    Expr {
        loc: left.loc.clone(),
        qualifier: None,
        kind: E::Binary("+".into(), Box::new(left), Box::new(right)),
    }
}

impl Reader<'_> {
    pub(super) fn string_expression(&self, node: Node) -> Result<E> {
        let children = parts(node);
        let (verbatim, content) = match children.as_slice() {
            [open, body @ .., close] if open.kind() == "\"" && close.kind() == "\"" => {
                (false, body)
            }
            [prefix, open, body @ .., close] if prefix.kind() == "interpolation_start" => {
                ensure!(
                    open.kind() == "\"" && close.kind() == "\"",
                    "{}: error CSXX1002: raw interpolated strings are unsupported",
                    self.loc(node)
                );
                let verbatim = match self.text(*prefix) {
                    "$" => false,
                    "$@" | "@$" => true,
                    _ => bail!(
                        "{}: error CSXX1004: invalid interpolation prefix",
                        self.loc(node)
                    ),
                };
                (verbatim, body)
            }
            _ => return Err(self.unsupported(node)),
        };

        let mut segments = vec![];
        let mut start = 0;
        for (i, &part) in content.iter().enumerate() {
            if part.kind() != "interpolation" {
                continue;
            }
            let prefix = self.literal(node, &content[start..i], verbatim)?;
            let value = self.interpolation(part)?;
            // Keep even an empty prefix. Each segment must be a string before
            // two adjacent numeric values are joined, and null must yield "".
            segments.push(concat(prefix, value));
            start = i + 1;
        }
        if segments.is_empty() || start < content.len() {
            segments.push(self.literal(node, &content[start..], verbatim)?);
        }

        // Pair neighboring segments so a long flat string does not introduce
        // linear recursion in later passes. Evaluation remains left to right.
        while segments.len() > 1 {
            let mut items = segments.into_iter();
            segments = Vec::with_capacity(items.len().div_ceil(2));
            while let Some(left) = items.next() {
                segments.push(match items.next() {
                    Some(right) => concat(left, right),
                    None => left,
                });
            }
        }
        Ok(segments.pop().unwrap().kind)
    }

    fn interpolation(&self, part: Node) -> Result<Expr> {
        let children = parts(part);
        for &child in &children {
            if matches!(
                child.kind(),
                "interpolation_format_clause" | "interpolation_alignment_clause"
            ) {
                bail!(
                    "{}: error CSXX1002: interpolation format and alignment clauses are unsupported",
                    self.loc(child)
                );
            }
        }
        let [open, value, close] = children[..] else {
            return Err(self.unsupported(part));
        };
        ensure!(
            self.text(open) == "{" && self.text(close).trim_start() == "}",
            "{}: error CSXX1004: invalid interpolation braces",
            self.loc(part)
        );
        ensure!(
            value.kind() != "conditional_expression",
            "{}: error CSXX1003: parenthesize a conditional expression inside an interpolation",
            self.loc(value)
        );
        self.expr(value)
    }

    fn literal(&self, node: Node, content: &[Node], verbatim: bool) -> Result<Expr> {
        // UTF-16 also handles two consecutive \u escapes forming a surrogate pair.
        let mut units = vec![];
        for &part in content {
            let s = self.text(part);
            if part.kind() == "escape_sequence" {
                self.escape(part, &mut units)?;
                if node.kind() == "interpolated_string_expression"
                    && matches!(units.last(), Some(0x7b | 0x7d))
                {
                    bail!(
                        "{}: error CSXX1004: double literal braces in an interpolated string",
                        self.loc(part)
                    );
                }
                continue;
            }
            if !verbatim && s.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']) {
                bail!(
                    "{}: error CSXX1004: newline in string literal",
                    self.loc(part)
                );
            }
            match part.kind() {
                "string_literal_content" => units.extend(s.encode_utf16()),
                "string_content" => {
                    let mut chars = s.chars();
                    while let Some(ch) = chars.next() {
                        if matches!(ch, '{' | '}') || (verbatim && ch == '"') {
                            ensure!(
                                chars.next() == Some(ch),
                                "{}: error CSXX1004: literal '{ch}' must be doubled in an interpolated string",
                                self.loc(part)
                            );
                        }
                        units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
                    }
                }
                _ => return Err(self.unsupported(part)),
            }
        }
        let value = String::from_utf16(&units).map_err(|_| {
            anyhow!(
                "{}: error CSXX1004: unsupported unpaired UTF-16 surrogate",
                self.loc(node)
            )
        })?;
        Ok(Expr {
            loc: self.loc(content.first().copied().unwrap_or(node)),
            qualifier: None,
            kind: E::String(value),
        })
    }

    fn escape(&self, part: Node, units: &mut Vec<u16>) -> Result<()> {
        let s = self.text(part);
        let invalid = || {
            anyhow!(
                "{}: error CSXX1004: invalid string escape {s:?}",
                self.loc(part)
            )
        };
        let ch = match s {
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
                return Ok(());
            }
            _ if s.starts_with("\\U") => u32::from_str_radix(&s[2..], 16)
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(invalid)?,
            _ => return Err(invalid()),
        };
        units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
        Ok(())
    }
}
