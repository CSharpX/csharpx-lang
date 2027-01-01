//! Inline bound, effect-free scalar helpers into one pointwise tile DAG.
//! Arguments are already specialized. Keep every binding in the caller's
//! value-number space and isolate local slot numbers at each call.
use super::*;

const MAX_DEPTH: usize = 24;
// Bound traversal separately from the number of unique nodes. An identity
// helper can otherwise expand a large call tree without emitting any nodes.
const MAX_VISITS: usize = MAX_NODES * 8;

#[derive(Default)]
pub(super) struct Expansion {
    pub(super) depth: usize,
    visits: usize,
    pub(super) calls: BTreeMap<String, usize>,
    pub(super) helpers: HashSet<usize>,
    results: HashMap<(usize, Vec<Value>), Value>,
}

impl Expansion {
    pub(super) fn visit(&mut self) -> Result<()> {
        if self.depth > 0 {
            self.visits += 1;
            ensure!(
                self.visits <= MAX_VISITS,
                "tile helper expansion exceeds {MAX_VISITS} visits"
            );
        }
        Ok(())
    }
}

impl Builder<'_> {
    pub(super) fn inline_helper(&mut self, id: usize, args: &[Expr]) -> Result<Value> {
        let f = &self.functions[id];
        let label = name(f)?;
        let (_, location) = f.source.as_ref().context("missing tile helper source")?;
        ensure!(
            f.ret == Type::Float
                && args.len() == f.param_count
                && f.locals.iter().all(|t| *t == Type::Float),
            "{location}: pure tile helper '{label}' requires only float parameters, locals and return value"
        );
        ensure!(
            self.expansion.depth < MAX_DEPTH,
            "{location}: tile helper '{label}' exceeds the {MAX_DEPTH} call depth limit"
        );

        let values = args
            .iter()
            .map(|e| self.value(e))
            .collect::<Result<Vec<_>>>()?;
        *self.expansion.calls.entry(label.to_owned()).or_default() += 1;
        let key = (id, values);
        if let Some(&value) = self.expansion.results.get(&key) {
            return Ok(value);
        }

        let parent = std::mem::replace(&mut self.function, f);
        let locals = std::mem::replace(
            &mut self.locals,
            key.1.iter().copied().enumerate().collect(),
        );
        let call_line = std::mem::replace(&mut self.line, location.line);
        self.expansion.depth += 1;
        let result = self
            .helper_statement(&f.body)
            .and_then(|v| v.context("expected a final float return"))
            .with_context(|| {
                format!(
                    "{}:{}: invalid pure tile helper '{label}'",
                    location.file.display(),
                    self.line
                )
            });
        self.expansion.depth -= 1;
        self.function = parent;
        self.locals = locals;
        self.line = call_line;
        let value = result?;
        self.expansion.helpers.insert(id);
        self.expansion.results.insert(key, value);
        Ok(value)
    }

    fn helper_statement(&mut self, s: &S) -> Result<Option<Value>> {
        self.expansion.visit()?;
        match s {
            S::Located(line, inner) => {
                self.line = *line;
                self.helper_statement(inner)
            }
            S::Block(body) => {
                let mut output = None;
                for stmt in body {
                    ensure!(output.is_none(), "tile helper return must be final");
                    output = self.helper_statement(stmt)?;
                }
                Ok(output)
            }
            S::Return(Some(value)) => Ok(Some(self.value(value)?)),
            S::Expr(e)
                if matches!(
                    e.kind,
                    E::Assign {
                        op: None,
                        postfix: false,
                        ..
                    }
                ) =>
            {
                self.statement(s)?;
                Ok(None)
            }
            _ => bail!("tile helper requires straight-line float temporaries and a final return"),
        }
    }
}

// A helper validated as part of a tile may still have a non-tile caller.
// Callers precede callees when walking the existing checked order backwards.
// Avoid suppressing errors in unrelated, unused scalar kernels.
pub(in crate::gpu) fn inlined_only(
    program: &mut Program,
    tiles: &BTreeMap<usize, Plan>,
    order: &[usize],
    implicit: &[HashSet<usize>],
) -> HashSet<usize> {
    // Device functions written in CSharpX in the compiler prelude are
    // emitted only when needed. Walk callers before callees to retain
    // the entire dependency chain of every reachable implementation.
    let mut hidden: HashSet<_> = order
        .iter()
        .copied()
        .filter(|&id| {
            program.functions[id]
                .source
                .as_ref()
                .is_some_and(|(_, loc)| loc.file == std::path::Path::new("<gpu>"))
        })
        .collect();
    for plan in tiles.values() {
        if let Plan::Map(map) = plan {
            hidden.extend(map.helpers.iter().copied());
        }
    }
    if !hidden.is_empty() {
        for &id in order.iter().rev() {
            if tiles.contains_key(&id) || hidden.contains(&id) {
                continue;
            }
            // A prelude helper can itself use software operations. Retain
            // its implicit callees only when the helper has a live caller.
            for callee in &implicit[id] {
                hidden.remove(callee);
            }
            hir::walk::walk(&mut program.functions[id].body, &mut |e, _| {
                if let E::Call(callee, _) = e.kind {
                    hidden.remove(&callee);
                }
            });
        }
    }
    hidden
}
