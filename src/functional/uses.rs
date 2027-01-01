//! Find references crossing lambda boundaries before rewriting any locals.
//! A capture stores the binding, so sibling and nested lambdas see updates.
use super::*;

// A body belongs to a single source file. Keep the name as part of the
// declaration key because generated query parameters can share a location.
#[derive(Clone, Eq, Hash, PartialEq)]
struct Local(usize, usize, String, bool);

impl Local {
    fn new(at: &Loc, id: &str) -> Self {
        Self(at.line, at.column, id.into(), false)
    }

    fn constant(at: &Loc, id: &str) -> Self {
        Self(at.line, at.column, id.into(), true)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Usage {
    pub captured: bool,
    pub shared: bool,
    pub written: bool,
    launched: bool,
}

impl Usage {
    pub fn worker(self) -> bool {
        self.launched && !self.written
    }
}

#[derive(Default)]
pub(super) struct Captures(HashMap<Local, Usage>);

impl Captures {
    pub fn analyze(body: &Stmt, params: &[(Loc, Type, String)]) -> Self {
        let mut uses = Uses::default();
        uses.scopes.push(HashMap::new());
        for (at, _, id) in params {
            uses.declare(at, id);
        }
        uses.stmt(body);
        // Revisit immutable delegate initializers after finding Task.Run(f)
        // sites, including those inside a nested lambda.
        if uses.captures.0.values().any(|u| u.worker()) {
            uses.stmt(body);
        }
        uses.captures
    }

    pub fn get(&self, at: &Loc, id: &str) -> Usage {
        self.0.get(&Local::new(at, id)).copied().unwrap_or_default()
    }
}

#[derive(Default)]
pub(super) struct Uses {
    pub names: std::collections::BTreeSet<String>,
    pub awaits: bool,
    captures: Captures,
    workers: usize,
    scopes: Vec<HashMap<String, Local>>,
    // The first nested lambda separates bindings owned by the current
    // method from locals that will be analyzed in the lambda's own pass.
    boundary: Option<usize>,
}

impl Uses {
    fn declare(&mut self, at: &Loc, id: &str) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(id.to_owned(), Local::new(at, id));
        }
    }

    fn declare_const(&mut self, at: &Loc, id: &str) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(id.to_owned(), Local::constant(at, id));
        }
    }

    fn resolve(&self, id: &str) -> Option<(usize, &Local)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, scope)| scope.get(id).map(|local| (i, local)))
    }

    fn name(&mut self, name: &str) {
        let first = name.split('.').next().unwrap();
        let Some((scope, local)) = self.resolve(first) else {
            // Only free names need an argument or field in a generated lambda.
            self.names.insert(first.to_owned());
            return;
        };
        if local.3 {
            return;
        }
        if self.boundary.is_some_and(|start| scope < start) {
            let usage = self.captures.0.entry(local.clone()).or_default();
            usage.captured = true;
            usage.shared |= self.workers > 0;
        }
    }

    pub fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            S::Block(body) => {
                self.scopes.push(HashMap::new());
                for s in body {
                    self.stmt(s);
                }
                self.scopes.pop();
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                self.stmt(body);
                for c in catches {
                    self.scopes.push(HashMap::new());
                    if let Some(id) = &c.name {
                        self.declare(&c.loc, id);
                    }
                    self.stmt(&c.body);
                    self.scopes.pop();
                }
                if let Some(s) = finally {
                    self.stmt(s);
                }
            }
            S::For(init, cond, step, body) => {
                self.scopes.push(HashMap::new());
                if let Some(s) = init {
                    match &s.kind {
                        S::Block(items) => {
                            for item in items {
                                self.stmt(item);
                            }
                        }
                        _ => self.stmt(s),
                    }
                }
                if let Some(e) = cond {
                    self.expr(e);
                }
                if let Some(e) = step {
                    self.expr(e);
                }
                self.stmt(body);
                self.scopes.pop();
            }
            S::If(e, yes, no) => {
                let section = matches!(e.qualifier, Some(Qualifier::CaseGuard));
                if section {
                    self.scopes.push(HashMap::new());
                }
                self.expr(e);
                self.stmt(yes);
                if section {
                    self.scopes.pop();
                }
                if let Some(s) = no {
                    self.stmt(s);
                }
            }
            S::ForEach(_, id, e, body) => {
                self.expr(e);
                self.scopes.push(HashMap::new());
                self.declare(&stmt.loc, id);
                self.stmt(body);
                self.scopes.pop();
            }
            S::While(e, body) | S::Do(e, body) => {
                self.expr(e);
                self.stmt(body);
            }
            S::Unsafe(s) | S::Scoped(s) | S::Overflow(_, s) => self.stmt(s),
            S::Local(_, id, e) | S::Using(_, id, e, _) => {
                self.declare(&stmt.loc, id);
                let worker = usize::from(
                    matches!(e.kind, E::Lambda(_)) && self.captures.get(&stmt.loc, id).worker(),
                );
                self.workers += worker;
                self.expr(e);
                self.workers -= worker;
            }
            S::Uninitialized(_, id) => self.declare(&stmt.loc, id),
            S::Const(_, id, e) => {
                self.expr(e);
                self.declare_const(&stmt.loc, id);
            }
            S::Expr(e) | S::Return(Some(e)) | S::YieldReturn(e) | S::Throw(Some(e)) => self.expr(e),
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
            if let E::Name(id) = &left.kind
                && let Some((_, local)) = self.resolve(id)
            {
                self.captures.0.entry(local.clone()).or_default().written = true;
            }
        }
        match &expr.kind {
            E::Lambda(l) => {
                let previous = self.boundary;
                self.boundary.get_or_insert(self.scopes.len());
                self.scopes.push(HashMap::new());
                for (at, _, id) in &l.params {
                    self.declare(at, id);
                }
                self.stmt(&l.body);
                self.scopes.pop();
                self.boundary = previous;
            }
            E::OutVar(_, id) => self.declare(&expr.loc, id),
            E::Name(n) => self.name(n),
            E::This => self.name(RECEIVER),
            E::Unary(op, v) if op == "await" => {
                self.awaits |= self.boundary.is_none();
                self.expr(v);
            }
            E::Capture(_, id, value) => {
                self.expr(value);
                self.declare(&expr.loc, id);
            }
            E::Present(_, v)
            | E::Position(v, ..)
            | E::Group(v)
            | E::ByRef(v, _)
            | E::InRef(v)
            | E::Throw(v)
            | E::Cast(_, v)
            | E::As(v, _)
            | E::StackAlloc(_, v)
            | E::Unary(_, v)
            | E::Member(v, _)
            | E::Increment(v, ..) => self.expr(v),
            E::Property(path, body, _) => {
                for (_, member) in path {
                    self.expr(member);
                }
                self.expr(body);
            }
            E::Bind(_, a, b, _)
            | E::Guard(_, a, b)
            | E::Binary(_, a, b)
            | E::Pattern(_, a, b)
            | E::Assign(a, _, b)
            | E::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            E::Cell(base, indices) => {
                self.expr(base);
                for index in indices {
                    self.expr(index);
                }
            }
            E::Choice(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            E::Switch(cases, other) => {
                for (k, v) in cases {
                    self.scopes.push(HashMap::new());
                    self.expr(k);
                    self.expr(v);
                    self.scopes.pop();
                }
                if let Some(other) = other {
                    self.expr(other);
                }
            }
            E::NewArray(_, size, items) => {
                if let Some(n) = size {
                    self.expr(n);
                }
                for e in items {
                    self.expr(e);
                }
            }
            E::NewMatrix(_, extents, values) | E::SizedInit(_, extents, values, _) => {
                for v in extents.iter().chain(values) {
                    self.expr(v);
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
            E::TargetNew(args, fields, inits) => {
                for e in args {
                    self.expr(e);
                }
                for (_, e) in fields {
                    self.expr(e);
                }
                if let Some(items) = inits {
                    for e in items.entries.iter().flatten() {
                        self.expr(e);
                    }
                }
            }
            E::With(base, fields) => {
                self.expr(base);
                for (_, value) in fields {
                    self.expr(value);
                }
            }
            E::CollectionInit(base, items) => {
                self.expr(base);
                for e in items.entries.iter().flatten() {
                    self.expr(e);
                }
            }
            E::Sequence(items) => {
                for e in items {
                    self.expr(e);
                }
            }
            E::NameOf(..) | E::TypeEqual(..) | E::SizeOf(..) => {}
            E::Call(n, args)
                if matches!(
                    n.as_str(),
                    "System.Threading.Tasks.Task.Run" | "System.Threading.Tasks.Task.RunScoped"
                ) && matches!(expr.qualifier, Some(Qualifier::Type(_))) =>
            {
                if let [
                    Expr {
                        kind: E::Name(local),
                        ..
                    },
                ] = args.as_slice()
                    && let Some((_, local)) = self.resolve(local)
                {
                    self.captures.0.entry(local.clone()).or_default().launched = true;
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
