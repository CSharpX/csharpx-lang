//! Find references crossing lambda boundaries before rewriting any locals.
//! A capture stores the binding, so sibling and nested lambdas see updates.
use super::*;

#[derive(Default)]
pub(super) struct Uses {
    pub names: std::collections::BTreeSet<String>,
    pub captured: HashSet<String>,
    pub shared: HashSet<String>,
    pub awaits: bool,
    pub worker_targets: HashSet<String>,
    pub written: HashSet<String>,
    workers: usize,
    parameters: Vec<HashSet<String>>,
}

impl Uses {
    fn name(&mut self, name: &str) {
        let first = name.split('.').next().unwrap();
        if self.parameters.iter().any(|params| params.contains(first)) {
            return;
        }
        self.names.insert(first.to_owned());
        if !self.parameters.is_empty() {
            self.captured.insert(first.to_owned());
            if self.workers > 0 {
                self.shared.insert(first.to_owned());
            }
        }
    }

    pub fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            S::Block(body) => {
                for s in body {
                    self.stmt(s);
                }
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                self.stmt(body);
                for c in catches {
                    self.stmt(&c.body);
                }
                if let Some(s) = finally {
                    self.stmt(s);
                }
            }
            S::For(init, cond, step, body) => {
                if let Some(s) = init {
                    self.stmt(s);
                }
                if let Some(e) = cond {
                    self.expr(e);
                }
                if let Some(e) = step {
                    self.expr(e);
                }
                self.stmt(body);
            }
            S::If(e, yes, no) => {
                self.expr(e);
                self.stmt(yes);
                if let Some(s) = no {
                    self.stmt(s);
                }
            }
            S::ForEach(_, _, e, body) | S::While(e, body) | S::Do(e, body) => {
                self.expr(e);
                self.stmt(body);
            }
            S::Unsafe(s) => self.stmt(s),
            S::Local(_, id, e)
                if self.worker_targets.contains(id) && matches!(e.kind, E::Lambda(_)) =>
            {
                self.workers += 1;
                self.expr(e);
                self.workers -= 1;
            }
            S::Expr(e) | S::Local(_, _, e) | S::Return(Some(e)) | S::Throw(Some(e)) => self.expr(e),
            _ => {}
        }
    }

    fn expr(&mut self, expr: &Expr) {
        let write = match &expr.kind {
            E::Assign(v, ..) | E::ByRef(v, _) | E::Increment(v, ..) => Some(v),
            E::Unary(op, v) if op == "&" => Some(v),
            _ => None,
        };
        if let Some(v) = write {
            let mut left = v.as_ref();
            while let E::Group(inner) = &left.kind {
                left = inner;
            }
            if let E::Name(id) = &left.kind {
                self.written.insert(id.clone());
            }
        }
        match &expr.kind {
            E::Lambda(l) => {
                self.parameters
                    .push(l.params.iter().map(|p| p.2.clone()).collect());
                self.stmt(&l.body);
                self.parameters.pop();
            }
            E::Name(n) => self.name(n),
            E::This => self.name("this"),
            E::Unary(op, v) if op == "await" => {
                self.awaits |= self.parameters.is_empty();
                self.expr(v);
            }
            E::Group(v)
            | E::ByRef(v, _)
            | E::Cast(_, v)
            | E::Unary(_, v)
            | E::Member(v, _)
            | E::Increment(v, ..) => self.expr(v),
            E::Bind(_, a, b)
            | E::Guard(_, a, b)
            | E::Binary(_, a, b)
            | E::Pattern(_, a, b)
            | E::Assign(a, _, b)
            | E::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            E::Choice(a, b, c) | E::Cell(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            E::Switch(cases, other) => {
                for (k, v) in cases {
                    self.expr(k);
                    self.expr(v);
                }
                self.expr(other);
            }
            E::NewArray(_, size, items) => {
                if let Some(n) = size {
                    self.expr(n);
                }
                for e in items {
                    self.expr(e);
                }
            }
            E::NewMatrix(_, rows, cols, items) => {
                self.expr(rows);
                self.expr(cols);
                for e in items {
                    self.expr(e);
                }
            }
            E::NewInstance(_, args, fields) => {
                for e in args {
                    self.expr(e);
                }
                for (_, e) in fields {
                    self.expr(e);
                }
            }
            E::CollectionInit(base, items) => {
                self.expr(base);
                for e in items.entries.iter().flatten() {
                    self.expr(e);
                }
            }
            E::Call(n, args)
                if n == "System.Threading.Tasks.Task.Run"
                    && matches!(expr.qualifier, Some(Qualifier::Type(_))) =>
            {
                if let [
                    Expr {
                        kind: E::Name(local),
                        ..
                    },
                ] = args.as_slice()
                {
                    self.worker_targets.insert(local.clone());
                }
                self.workers += 1;
                for e in args {
                    self.expr(e);
                }
                self.workers -= 1;
            }
            E::Call(n, args) | E::GenericCall(n, _, args) => {
                self.name(n);
                for e in args {
                    self.expr(e);
                }
            }
            E::Invoke(base, _, args) | E::GenericInvoke(base, _, _, args) => {
                self.expr(base);
                for e in args {
                    self.expr(e);
                }
            }
            _ => {}
        }
    }
}
