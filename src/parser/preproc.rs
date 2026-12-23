//! Target- and profile-aware C# conditional compilation preprocessor.
//! Blanks directive lines and excluded `#if` sections with ASCII spaces while
//! preserving every `\r` and `\n` byte so all AST spans and diagnostics remain exact.
use crate::ast::Loc;
use anyhow::{Result, bail, ensure};
use std::{borrow::Cow, collections::HashSet, path::Path};

struct IfFrame {
    parent_active: bool,
    branch_taken: bool,
    currently_active: bool,
    seen_else: bool,
    loc: Loc,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LexMode {
    Normal,
    BlockComment,
    VerbatimString,
    RawString { quotes: usize },
}

pub(super) fn preprocess<'s>(
    path: &Path,
    source: &'s str,
    input: &mut Cow<'s, [u8]>,
    initial_defines: &[String],
) -> Result<()> {
    // Fast path: if `#` never appears in the file, there are no preprocessor directives.
    if !source.as_bytes().contains(&b'#') {
        return Ok(());
    }

    let mut symbols: HashSet<String> = initial_defines.iter().cloned().collect();
    let mut if_stack: Vec<IfFrame> = Vec::new();
    let mut region_stack: Vec<Loc> = Vec::new();
    let mut mode = LexMode::Normal;

    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut line_start = 0usize;
    let mut line_num = 1usize;

    while line_start < len {
        let mut line_end = line_start;
        while line_end < len && bytes[line_end] != b'\n' && bytes[line_end] != b'\r' {
            line_end += 1;
        }
        let mut next_line = line_end;
        if next_line < len && bytes[next_line] == b'\r' {
            next_line += 1;
        }
        if next_line < len && bytes[next_line] == b'\n' {
            next_line += 1;
        }

        let active = if_stack.last().is_none_or(|f| f.currently_active);
        let line = &source[line_start..line_end];

        if mode == LexMode::Normal {
            let trimmed_ws = line.trim_start_matches([' ', '\t']);
            if let Some(after_hash) = trimmed_ws.strip_prefix('#') {
                let hash_byte_col = line.len() - trimmed_ws.len();
                let col = char_column(&line[..hash_byte_col]) + 1;
                let loc = Loc {
                    file: path.to_path_buf(),
                    line: line_num,
                    column: col,
                };
                let rest = after_hash.trim_start_matches([' ', '\t']);
                let kw_len = rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(rest.len());
                let kw = &rest[..kw_len];
                let arg = strip_directive_comment(&rest[kw_len..], &loc)?.trim();

                if !active {
                    match kw {
                        "if" => {
                            if_stack.push(IfFrame {
                                parent_active: false,
                                branch_taken: false,
                                currently_active: false,
                                seen_else: false,
                                loc,
                            });
                        }
                        "elif" => {
                            let Some(top) = if_stack.last_mut() else {
                                bail!(
                                    "{loc}: error CSXX1001: unexpected '#elif' without matching '#if'"
                                );
                            };
                            ensure!(
                                !top.seen_else,
                                "{loc}: error CSXX1001: '#elif' cannot follow '#else'"
                            );
                            if top.parent_active {
                                let val = eval_expr(arg, &symbols, &loc)?;
                                if !top.branch_taken && val {
                                    top.branch_taken = true;
                                    top.currently_active = true;
                                }
                            }
                        }
                        "else" => {
                            let Some(top) = if_stack.last_mut() else {
                                bail!(
                                    "{loc}: error CSXX1001: unexpected '#else' without matching '#if'"
                                );
                            };
                            ensure!(
                                !top.seen_else,
                                "{loc}: error CSXX1001: duplicate '#else' in '#if' block"
                            );
                            if top.parent_active {
                                ensure!(
                                    arg.is_empty(),
                                    "{loc}: error CSXX1001: unexpected tokens after '#else'"
                                );
                            }
                            top.seen_else = true;
                            if top.parent_active && !top.branch_taken {
                                top.branch_taken = true;
                                top.currently_active = true;
                            }
                        }
                        "endif" => {
                            let Some(top) = if_stack.pop() else {
                                bail!(
                                    "{loc}: error CSXX1001: unexpected '#endif' without matching '#if'"
                                );
                            };
                            if top.parent_active {
                                ensure!(
                                    arg.is_empty(),
                                    "{loc}: error CSXX1001: unexpected tokens after '#endif'"
                                );
                            }
                        }
                        _ => {}
                    }
                    blank_range(input, line_start, line_end);
                    line_start = next_line;
                    line_num += 1;
                    continue;
                }

                // Active branch directive handling.
                match kw {
                    "if" => {
                        let val = eval_expr(arg, &symbols, &loc)?;
                        if_stack.push(IfFrame {
                            parent_active: true,
                            branch_taken: val,
                            currently_active: val,
                            seen_else: false,
                            loc,
                        });
                        blank_range(input, line_start, line_end);
                    }
                    "elif" => {
                        let Some(top) = if_stack.last_mut() else {
                            bail!(
                                "{loc}: error CSXX1001: unexpected '#elif' without matching '#if'"
                            );
                        };
                        ensure!(
                            !top.seen_else,
                            "{loc}: error CSXX1001: '#elif' cannot follow '#else'"
                        );
                        let _ = eval_expr(arg, &symbols, &loc)?;
                        top.currently_active = false;
                        blank_range(input, line_start, line_end);
                    }
                    "else" => {
                        let Some(top) = if_stack.last_mut() else {
                            bail!(
                                "{loc}: error CSXX1001: unexpected '#else' without matching '#if'"
                            );
                        };
                        ensure!(
                            !top.seen_else,
                            "{loc}: error CSXX1001: duplicate '#else' in '#if' block"
                        );
                        ensure!(
                            arg.is_empty(),
                            "{loc}: error CSXX1001: unexpected tokens after '#else'"
                        );
                        top.seen_else = true;
                        top.currently_active = false;
                        blank_range(input, line_start, line_end);
                    }
                    "endif" => {
                        ensure!(
                            if_stack.pop().is_some(),
                            "{loc}: error CSXX1001: unexpected '#endif' without matching '#if'"
                        );
                        ensure!(
                            arg.is_empty(),
                            "{loc}: error CSXX1001: unexpected tokens after '#endif'"
                        );
                        blank_range(input, line_start, line_end);
                    }
                    "define" => {
                        validate_symbol_name(arg, "#define", &loc)?;
                        symbols.insert(arg.to_owned());
                        blank_range(input, line_start, line_end);
                    }
                    "undef" => {
                        validate_symbol_name(arg, "#undef", &loc)?;
                        symbols.remove(arg);
                        blank_range(input, line_start, line_end);
                    }
                    "region" => {
                        region_stack.push(loc);
                        blank_range(input, line_start, line_end);
                    }
                    "endregion" => {
                        ensure!(
                            region_stack.pop().is_some(),
                            "{loc}: error CSXX1001: unexpected '#endregion' without matching '#region'"
                        );
                        blank_range(input, line_start, line_end);
                    }
                    "warning" => {
                        blank_range(input, line_start, line_end);
                    }
                    "error" => {
                        let msg = rest[kw_len..].trim();
                        bail!("{loc}: error CSXX1002: #error: {msg}");
                    }
                    // Leave unsupported directives (such as `#nullable`) untouched in active code
                    // so tree-sitter and Reader::validate emit their existing CSXX1002 diagnostic.
                    _ => {}
                }

                line_start = next_line;
                line_num += 1;
                continue;
            }
        }

        if !active {
            blank_range(input, line_start, line_end);
        } else {
            advance_lex_mode(line, &mut mode);
        }

        line_start = next_line;
        line_num += 1;
    }

    if let Some(unclosed) = if_stack.last() {
        bail!("{}: error CSXX1001: expected '#endif'", unclosed.loc);
    }
    if let Some(unclosed_region) = region_stack.last() {
        bail!("{}: error CSXX1001: expected '#endregion'", unclosed_region);
    }

    Ok(())
}

fn blank_range<'s>(input: &mut Cow<'s, [u8]>, start: usize, end: usize) {
    if start < end {
        input.to_mut()[start..end].fill(b' ');
    }
}

fn char_column(prefix: &str) -> usize {
    if prefix.is_ascii() {
        prefix.len()
    } else {
        prefix.chars().count()
    }
}

fn strip_directive_comment<'a>(text: &'a str, loc: &Loc) -> Result<&'a str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'/' {
            return Ok(&text[..i]);
        }
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let Some(close) = text[i + 2..].find("*/") else {
                bail!("{loc}: error CSXX1001: unterminated comment on preprocessor line");
            };
            let after = text[i + 2 + close + 2..].trim();
            if !after.is_empty() && !after.starts_with("//") {
                bail!(
                    "{loc}: error CSXX1001: unexpected tokens after comment on preprocessor line"
                );
            }
            return Ok(&text[..i]);
        }
        i += 1;
    }
    Ok(text)
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

fn validate_symbol_name(name: &str, directive: &str, loc: &Loc) -> Result<()> {
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(is_ident_start) && chars.all(is_ident_continue);
    ensure!(
        valid && !matches!(name, "true" | "false"),
        "{loc}: error CSXX1001: invalid preprocessor symbol '{name}' in {directive}"
    );
    Ok(())
}

fn advance_lex_mode(line: &str, mode: &mut LexMode) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        match *mode {
            LexMode::BlockComment => {
                if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    *mode = LexMode::Normal;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            LexMode::VerbatimString => {
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
                        i += 2;
                    } else {
                        *mode = LexMode::Normal;
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
            LexMode::RawString { quotes } => {
                if bytes[i] == b'"' {
                    let mut run = 0usize;
                    while i + run < len && bytes[i + run] == b'"' {
                        run += 1;
                    }
                    if run >= quotes {
                        *mode = LexMode::Normal;
                    }
                    i += run;
                } else {
                    i += 1;
                }
            }
            LexMode::Normal => {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                    break;
                }
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    *mode = LexMode::BlockComment;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    i += 1;
                    while i < len {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else if bytes[i] == b'\'' {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    continue;
                }
                // Check raw string (`"""...` or `$"""...`) or verbatim string (`@"..."`, `$@"..."`, `@$"..."`).
                let mut p = i;
                let mut saw_at = false;
                while p < len && (bytes[p] == b'$' || bytes[p] == b'@') {
                    if bytes[p] == b'@' {
                        saw_at = true;
                    }
                    p += 1;
                }
                if p < len && bytes[p] == b'"' {
                    let mut qrun = 0usize;
                    while p + qrun < len && bytes[p + qrun] == b'"' {
                        qrun += 1;
                    }
                    if !saw_at && qrun >= 3 {
                        *mode = LexMode::RawString { quotes: qrun };
                        i = p + qrun;
                        continue;
                    }
                    if saw_at {
                        *mode = LexMode::VerbatimString;
                        i = p + 1;
                        continue;
                    }
                    // Normal single-line string literal.
                    i = p + 1;
                    while i < len {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    continue;
                }
                i += 1;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok<'a> {
    Ident(&'a str),
    LParen,
    RParen,
    Not,
    And,
    Or,
    Eq,
    Ne,
}

fn tokenize_expr<'a>(expr: &'a str, loc: &Loc) -> Result<Vec<Tok<'a>>> {
    let mut out = Vec::new();
    let mut rest = expr;
    while !rest.is_empty() {
        rest = rest.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            break;
        }
        if let Some(tail) = rest.strip_prefix("&&") {
            out.push(Tok::And);
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("||") {
            out.push(Tok::Or);
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("==") {
            out.push(Tok::Eq);
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("!=") {
            out.push(Tok::Ne);
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('!') {
            out.push(Tok::Not);
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('(') {
            out.push(Tok::LParen);
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix(')') {
            out.push(Tok::RParen);
            rest = tail;
        } else {
            let mut chars = rest.char_indices();
            let Some((_, first)) = chars.next() else {
                break;
            };
            ensure!(
                is_ident_start(first),
                "{loc}: error CSXX1001: unexpected character '{first}' in preprocessor expression"
            );
            let mut end = rest.len();
            for (idx, ch) in chars {
                if !is_ident_continue(ch) {
                    end = idx;
                    break;
                }
            }
            out.push(Tok::Ident(&rest[..end]));
            rest = &rest[end..];
        }
    }
    ensure!(
        !out.is_empty(),
        "{loc}: error CSXX1001: expected preprocessor expression"
    );
    Ok(out)
}

struct ExprParser<'a, 'b> {
    tokens: &'b [Tok<'a>],
    pos: usize,
    symbols: &'b HashSet<String>,
    loc: &'b Loc,
}

impl<'a, 'b> ExprParser<'a, 'b> {
    fn peek(&self) -> Option<&Tok<'a>> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Result<bool> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some(&Tok::Or) {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = lhs || rhs;
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<bool> {
        let mut lhs = self.parse_eq()?;
        while self.peek() == Some(&Tok::And) {
            self.pos += 1;
            let rhs = self.parse_eq()?;
            lhs = lhs && rhs;
        }
        Ok(lhs)
    }

    fn parse_eq(&mut self) -> Result<bool> {
        let mut lhs = self.parse_unary()?;
        while let Some(op @ (Tok::Eq | Tok::Ne)) = self.peek().cloned() {
            self.pos += 1;
            let rhs = self.parse_unary()?;
            lhs = if op == Tok::Eq {
                lhs == rhs
            } else {
                lhs != rhs
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<bool> {
        if self.peek() == Some(&Tok::Not) {
            self.pos += 1;
            return Ok(!self.parse_unary()?);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<bool> {
        match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.pos += 1;
                let val = self.parse_or()?;
                ensure!(
                    self.peek() == Some(&Tok::RParen),
                    "{}: error CSXX1001: expected ')' in preprocessor expression",
                    self.loc
                );
                self.pos += 1;
                Ok(val)
            }
            Some(Tok::Ident("true")) => {
                self.pos += 1;
                Ok(true)
            }
            Some(Tok::Ident("false")) => {
                self.pos += 1;
                Ok(false)
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                Ok(self.symbols.contains(name))
            }
            _ => bail!(
                "{}: error CSXX1001: invalid preprocessor expression",
                self.loc
            ),
        }
    }
}

fn eval_expr(expr: &str, symbols: &HashSet<String>, loc: &Loc) -> Result<bool> {
    let tokens = tokenize_expr(expr, loc)?;
    let mut parser = ExprParser {
        tokens: &tokens,
        pos: 0,
        symbols,
        loc,
    };
    let value = parser.parse_or()?;
    ensure!(
        parser.pos == tokens.len(),
        "{loc}: error CSXX1001: unexpected trailing token in preprocessor expression"
    );
    Ok(value)
}
