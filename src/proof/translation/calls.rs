//! Expand direct calls to internal CSharpX definitions. Each invocation
//! instantiates its own registers and slots with the actual argument terms.
//! No function, even one with source contracts, is treated as an axiom.
use super::{Graph, Sort, Term, Values, body, read, word};
use anyhow::{Context, Result, ensure};
use std::collections::HashMap;

const MAX_DEPTH: usize = 32;
const MAX_CALLS: usize = 512;
const MAX_ARGUMENTS: usize = 256;
const MAX_LINES: usize = 16_384;

pub(super) struct Calls<'a> {
    // Slices start at the definition. Body execution stops at its closing
    // brace, and never scans a second time for the same symbol.
    definitions: HashMap<usize, &'a str>,
    active: Vec<usize>,
    invocations: usize,
    lines: usize,
}

fn ordinal(text: &str) -> Result<usize> {
    let id = text
        .parse::<usize>()
        .context("invalid LLVM callee identifier")?;
    ensure!(
        text == id.to_string(),
        "noncanonical LLVM callee identifier"
    );
    Ok(id)
}

impl<'a> Calls<'a> {
    pub(super) fn new(ir: &'a str) -> Result<Self> {
        let mut definitions = HashMap::new();
        let mut rest = ir;
        for line in ir.split_inclusive('\n') {
            let definition = rest;
            rest = &rest[line.len()..];
            // The emitter uses decimal ordinals and one header line per body.
            // Also index declarations so a declaration alone cannot become a
            // usable body, or shadow a valid definition of the same name.
            let mut fields = line.split_ascii_whitespace();
            if !matches!(fields.next(), Some("define" | "declare")) {
                continue;
            }
            if let Some((_, tail)) = line.split_once("@csxx.")
                && let Some((name, _)) = tail.split_once('(')
                && name.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                let id = ordinal(name)?;
                ensure!(
                    definitions.insert(id, definition).is_none(),
                    "duplicate LLVM definition @csxx.{id}"
                );
            }
        }
        Ok(Self {
            definitions,
            active: Vec::new(),
            invocations: 0,
            lines: 0,
        })
    }

    pub(super) fn tick(&mut self) -> Result<()> {
        self.lines += 1;
        ensure!(
            self.lines <= MAX_LINES,
            "LLVM transitive instruction budget exceeded"
        );
        Ok(())
    }

    pub(super) fn call(
        &mut self,
        graph: &mut Graph,
        id: usize,
        inputs: &[Term],
        ret: Sort,
    ) -> Result<(Term, Term)> {
        ensure!(
            !self.active.contains(&id),
            "recursive LLVM call to @csxx.{id}"
        );
        ensure!(
            self.active.len() < MAX_DEPTH,
            "LLVM call depth limit exceeded"
        );
        ensure!(
            self.invocations < MAX_CALLS,
            "LLVM call expansion limit exceeded"
        );
        ensure!(inputs.len() <= MAX_ARGUMENTS, "too many LLVM arguments");
        let &definition = self
            .definitions
            .get(&id)
            .with_context(|| format!("missing LLVM body for @csxx.{id}"))?;
        self.invocations += 1;
        self.active.push(id);
        let result = body(graph, self, definition, id, inputs, ret);
        self.active.pop();
        result.with_context(|| format!("validating @csxx.{id}"))
    }

    pub(super) fn direct(
        &mut self,
        graph: &mut Graph,
        values: &Values,
        text: &str,
    ) -> Result<(Term, Term)> {
        let (ty, call) = text
            .split_once(' ')
            .context("missing LLVM call signature")?;
        let ret = word(ty)?;
        let (name, args) = call
            .strip_prefix("@csxx.")
            .and_then(|s| s.strip_suffix(')'))
            .and_then(|s| s.split_once('('))
            .context("expected a direct call to an internal CSharpX definition")?;
        let id = ordinal(name)?;
        let mut inputs = Vec::new();
        if !args.is_empty() {
            for arg in args.split(", ") {
                ensure!(inputs.len() < MAX_ARGUMENTS, "too many LLVM arguments");
                let (ty, value) = arg.split_once(' ').context("malformed LLVM argument")?;
                inputs.push(read(graph, values, word(ty)?, value)?);
            }
        }
        self.call(graph, id, &inputs, ret)
    }
}
