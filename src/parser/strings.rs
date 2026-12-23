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
        label: None,
        qualifier: None,
        kind: E::Binary("+".into(), Box::new(left), Box::new(right)),
    }
}

fn is_newline_char(ch: char) -> bool {
    matches!(ch, '\r' | '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

fn is_raw_whitespace(ch: char) -> bool {
    !is_newline_char(ch)
        && (ch == ' ' || ch == '\t' || ch == '\x0b' || ch == '\x0c' || ch.is_whitespace())
}

fn max_quote_run(text: &str) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for ch in text.chars() {
        if ch == '"' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn max_char_run(text: &str, target: char) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for ch in text.chars() {
        if ch == target {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn split_first_newline(s: &str) -> Option<(&str, &str)> {
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if is_newline_char(ch) {
            let mut end = idx + ch.len_utf8();
            if ch == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
                end += 1;
            }
            return Some((&s[..idx], &s[end..]));
        }
    }
    None
}

fn split_last_newline(s: &str) -> Option<(&str, &str)> {
    for (idx, ch) in s.char_indices().rev() {
        if is_newline_char(ch) {
            let start = if ch == '\n' && s[..idx].ends_with('\r') {
                idx - 1
            } else {
                idx
            };
            return Some((&s[..start], &s[idx + ch.len_utf8()..]));
        }
    }
    None
}

fn split_lines_preserving_terminators(s: &str) -> Vec<(&str, Option<&str>)> {
    let mut out = Vec::new();
    let mut line_start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if is_newline_char(ch) {
            let mut term_end = idx + ch.len_utf8();
            if ch == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
                chars.next();
                term_end += 1;
            }
            out.push((&s[line_start..idx], Some(&s[idx..term_end])));
            line_start = term_end;
        }
    }
    out.push((&s[line_start..], None));
    out
}

fn dedent_raw_segments(
    loc: &crate::ast::Loc,
    segments: &mut [String],
    quotes: usize,
) -> Result<()> {
    for seg in segments.iter() {
        ensure!(
            max_quote_run(seg) < quotes,
            "{loc}: error CSXX1004: raw string content contains a quote sequence matching the delimiter length"
        );
    }
    let multiline = segments.iter().any(|s| s.chars().any(is_newline_char));
    if !multiline {
        ensure!(
            segments.len() > 1 || !segments[0].is_empty(),
            "{loc}: error CSXX1004: single-line raw string literal cannot be empty"
        );
        ensure!(
            !segments.first().unwrap().starts_with('"') && !segments.last().unwrap().ends_with('"'),
            "{loc}: error CSXX1004: single-line raw string cannot start or end with a quote"
        );
        return Ok(());
    }
    let Some((open_ws, after_open)) = split_first_newline(&segments[0]) else {
        bail!(
            "{loc}: error CSXX1004: multi-line raw string opening delimiter must be followed by a newline"
        );
    };
    ensure!(
        open_ws.chars().all(is_raw_whitespace),
        "{loc}: error CSXX1004: multi-line raw string opening line cannot contain non-whitespace text"
    );
    segments[0] = after_open.to_owned();

    let last_idx = segments.len() - 1;
    let Some((before_close, close_ws)) = split_last_newline(&segments[last_idx]) else {
        bail!(
            "{loc}: error CSXX1004: multi-line raw string closing delimiter must be on its own line"
        );
    };
    ensure!(
        close_ws.chars().all(is_raw_whitespace),
        "{loc}: error CSXX1004: multi-line raw string closing line can only contain indentation whitespace"
    );
    let indent = close_ws.to_owned();
    segments[last_idx] = before_close.to_owned();

    let mut at_line_start = true;
    for (idx, seg) in segments.iter_mut().enumerate() {
        let has_following_hole = idx < last_idx;
        let parts = split_lines_preserving_terminators(seg);
        let mut rebuilt = String::with_capacity(seg.len());
        for (p_idx, (line, term)) in parts.iter().enumerate() {
            let hole_on_this_line =
                term.is_none() && has_following_hole && p_idx + 1 == parts.len();
            if at_line_start {
                let ws_only = !hole_on_this_line && line.chars().all(is_raw_whitespace);
                if ws_only {
                    if let Some(stripped) = line.strip_prefix(&indent) {
                        rebuilt.push_str(stripped);
                    } else if indent.starts_with(line) {
                        // Whitespace-only line shorter than closing indentation trims to empty.
                    } else {
                        bail!(
                            "{loc}: error CSXX1004: raw string line whitespace does not match closing delimiter indentation"
                        );
                    }
                } else if let Some(stripped) = line.strip_prefix(&indent) {
                    rebuilt.push_str(stripped);
                } else {
                    bail!(
                        "{loc}: error CSXX1004: raw string line has less indentation than the closing delimiter"
                    );
                }
            } else {
                rebuilt.push_str(line);
            }
            if let Some(t) = term {
                rebuilt.push_str(t);
                at_line_start = true;
            } else if has_following_hole {
                at_line_start = false;
            }
        }
        *seg = rebuilt;
    }
    Ok(())
}

impl Reader<'_> {
    pub(super) fn raw_string_expression(&self, node: Node) -> Result<E> {
        let loc = self.loc(node);
        let children = parts(node);
        let [open, content, close] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        if open.kind() != "raw_string_start"
            || content.kind() != "raw_string_content"
            || close.kind() != "raw_string_end"
        {
            return Err(self.unsupported(node));
        }
        let open_text = self.text(*open);
        let close_text = self.text(*close);
        let quotes = open_text.len();
        ensure!(
            quotes >= 3 && open_text.bytes().all(|b| b == b'"') && close_text == open_text,
            "{loc}: error CSXX1004: mismatched raw string delimiters"
        );
        let mut segments = vec![self.text(*content).to_owned()];
        dedent_raw_segments(&loc, &mut segments, quotes)?;
        Ok(E::String(segments.pop().unwrap()))
    }

    pub(super) fn string_expression(&self, node: Node) -> Result<E> {
        let children = parts(node);
        let (verbatim, content) = match children.as_slice() {
            [open, body @ .., close] if open.kind() == "\"" && close.kind() == "\"" => {
                (false, body)
            }
            [prefix, open, body @ .., close]
                if prefix.kind() == "interpolation_start"
                    && open.kind() == "interpolation_quote"
                    && close.kind() == "interpolation_quote" =>
            {
                return self.raw_interpolated_string(node, *prefix, *open, body, *close);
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
            let value = self.interpolation(part, 1)?;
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

    fn raw_interpolated_string(
        &self,
        node: Node,
        prefix: Node,
        open: Node,
        content: &[Node],
        close: Node,
    ) -> Result<E> {
        let loc = self.loc(node);
        let prefix_text = self.text(prefix);
        let dollars = prefix_text.len();
        ensure!(
            dollars >= 1 && prefix_text.bytes().all(|b| b == b'$'),
            "{loc}: error CSXX1004: invalid raw interpolation prefix"
        );
        let open_text = self.text(open);
        let close_text = self.text(close);
        let quotes = open_text.len();
        ensure!(
            quotes >= 3 && open_text.bytes().all(|b| b == b'"') && close_text == open_text,
            "{loc}: error CSXX1004: mismatched raw interpolated string delimiters"
        );

        let mut raw_texts = Vec::new();
        let mut text_locs = Vec::new();
        let mut holes = Vec::new();
        let mut start = 0;
        for (i, &part) in content.iter().enumerate() {
            if part.kind() != "interpolation" {
                continue;
            }
            let (seg_loc, seg_text) = self.raw_segment(node, &content[start..i], dollars)?;
            raw_texts.push(seg_text);
            text_locs.push(seg_loc);
            holes.push(self.interpolation(part, dollars)?);
            start = i + 1;
        }
        let (tail_loc, tail_text) = self.raw_segment(node, &content[start..], dollars)?;
        raw_texts.push(tail_text);
        text_locs.push(tail_loc);

        dedent_raw_segments(&loc, &mut raw_texts, quotes)?;

        let mut segments = Vec::new();
        for (idx, hole) in holes.into_iter().enumerate() {
            let prefix_expr = Expr {
                loc: text_locs[idx].clone(),
                label: None,
                qualifier: None,
                kind: E::String(std::mem::take(&mut raw_texts[idx])),
            };
            segments.push(concat(prefix_expr, hole));
        }
        let last_text = raw_texts.pop().unwrap();
        if segments.is_empty() || !last_text.is_empty() {
            segments.push(Expr {
                loc: text_locs.last().unwrap().clone(),
                label: None,
                qualifier: None,
                kind: E::String(last_text),
            });
        }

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

    fn raw_segment(
        &self,
        node: Node,
        content: &[Node],
        dollars: usize,
    ) -> Result<(crate::ast::Loc, String)> {
        let seg_loc = self.loc(content.first().copied().unwrap_or(node));
        let mut out = String::new();
        for &part in content {
            if part.kind() != "string_content" {
                return Err(self.unsupported(part));
            }
            out.push_str(self.text(part));
        }
        ensure!(
            max_char_run(&out, '{') < dollars && max_char_run(&out, '}') < dollars,
            "{seg_loc}: error CSXX1004: raw interpolated string contains too many consecutive braces for its '$' count"
        );
        Ok((seg_loc, out))
    }

    fn interpolation(&self, part: Node, dollars: usize) -> Result<Expr> {
        let children = parts(part);
        let [open, value, clauses @ .., close] = &children[..] else {
            return Err(self.unsupported(part));
        };
        let open_text = self.text(*open);
        let close_trimmed = self.text(*close).trim_start();
        ensure!(
            open_text.len() == dollars
                && open_text.bytes().all(|b| b == b'{')
                && close_trimmed.len() == dollars
                && close_trimmed.bytes().all(|b| b == b'}'),
            "{}: error CSXX1004: invalid interpolation braces",
            self.loc(part)
        );
        ensure!(
            value.kind() != "conditional_expression",
            "{}: error CSXX1003: parenthesize a conditional expression inside an interpolation",
            self.loc(*value)
        );
        let value = self.expr(*value)?;
        // The source puts alignment before the format. Format the operand
        // first, then count the resulting digits and sign when padding.
        let (value, clauses) = match clauses {
            [rest @ .., clause] if clause.kind() == "interpolation_format_clause" => {
                (self.format_number(value, *clause)?, rest)
            }
            _ => (value, clauses),
        };
        let alignment = match clauses {
            [] => return Ok(value),
            [clause] if clause.kind() == "interpolation_alignment_clause" => *clause,
            _ => return Err(self.unsupported(part)),
        };
        let [comma, width] = parts(alignment)[..] else {
            return Err(self.unsupported(alignment));
        };
        if comma.kind() != "," {
            return Err(self.unsupported(alignment));
        }
        // Pad just this value before adding any surrounding literal text.
        // Keep a single copy of the operand, including any side effects.
        Ok(Expr {
            loc: self.loc(alignment),
            label: None,
            qualifier: None,
            kind: E::Call("#align".into(), vec![value, self.expr(width)?]),
        })
    }

    fn format_number(&self, value: Expr, clause: Node) -> Result<Expr> {
        let loc = self.loc(clause);
        let Some(spec) = self.text(clause).strip_prefix(':') else {
            return Err(self.unsupported(clause));
        };
        let format = match spec.as_bytes() {
            [b'G' | b'g'] => spec.to_owned(),
            [
                b'D' | b'd' | b'X' | b'x' | b'N' | b'n' | b'F' | b'f',
                digits @ ..,
            ] if digits.iter().all(u8::is_ascii_digit) => {
                // Leading zeroes do not affect precision. Materialize at most
                // three ASCII bytes and never parse an unbounded integer.
                let precision = spec[1..].trim_start_matches('0');
                ensure!(
                    precision.len() <= 2,
                    "{loc}: error CSXX1002: interpolation format precision must be between 0 and 99"
                );
                // N uses the default precision of two, while N0 omits the
                // fractional part. Preserve an explicit zero for all formats.
                if !digits.is_empty() && precision.is_empty() {
                    format!("{}0", &spec[..1])
                } else {
                    format!("{}{precision}", &spec[..1])
                }
            }
            _ => bail!(
                "{loc}: error CSXX1002: interpolation format must be G, D, X or N in either case, with optional precision for D, X and N"
            ),
        };
        let literal = Expr {
            loc: loc.clone(),
            label: None,
            qualifier: None,
            kind: E::String(format),
        };
        Ok(Expr {
            loc,
            label: None,
            qualifier: None,
            kind: E::Call("#formatNumber".into(), vec![value, literal]),
        })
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
            label: None,
            qualifier: None,
            kind: E::String(value),
        })
    }

    pub(super) fn character_expression(&self, node: Node) -> Result<E> {
        let children = parts(node);
        let [open, content @ .., close] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        if open.kind() != "'" || close.kind() != "'" {
            return Err(self.unsupported(node));
        }
        let mut units = vec![];
        for &part in content {
            if part.kind() == "escape_sequence" {
                self.escape(part, &mut units)?;
                continue;
            }
            let s = self.text(part);
            if part.kind() != "character_literal_content"
                || s.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'])
            {
                bail!(
                    "{}: error CSXX1004: invalid character literal",
                    self.loc(node)
                );
            }
            units.extend(s.encode_utf16());
        }
        ensure!(
            units.len() == 1,
            "{}: error CSXX1004: character literal must represent a single UTF-16 code unit",
            self.loc(node)
        );
        Ok(E::ScalarConstant(
            crate::ast::Type::Char,
            i64::from(units[0]),
        ))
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
