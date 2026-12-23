//! Definite assignment for uninitialized locals and out parameters in typed HIR.
use crate::{
    ast::{Loc, Method, Type},
    hir::{Expr, ExprKind as E, Function, Stmt as S},
};
use anyhow::{Result, ensure};

// One flag per local slot. Each declaration has a unique slot, including
// declarations nested in loops. None denotes an unreachable control edge.
type State = Vec<bool>;
type Edge = Option<State>;

fn join(into: &mut Edge, edge: Edge) {
    if let Some(other) = edge {
        match into {
            None => *into = Some(other),
            Some(state) => {
                for (slot, assigned) in state.iter_mut().zip(other) {
                    *slot &= assigned;
                }
            }
        }
    }
}

#[derive(Default)]
struct Exits {
    next: Edge,
    returns: Edge,
    breaks: Edge,
    continues: Edge,
}

impl Exits {
    fn merge(&mut self, other: Self) {
        join(&mut self.next, other.next);
        join(&mut self.returns, other.returns);
        join(&mut self.breaks, other.breaks);
        join(&mut self.continues, other.continues);
    }
}

struct Flow<'a> {
    names: Vec<&'a str>,
    loc: Loc,
}

pub(super) fn check(
    function: &Function,
    method: &Method,
    tracked: &[(usize, Loc, String)],
) -> Result<()> {
    let mut state = vec![true; function.locals.len()];
    let mut names = vec![""; function.locals.len()];
    for (slot, _, name) in tracked {
        state[*slot] = false;
        names[*slot] = name;
    }
    let mut flow = Flow {
        names,
        loc: method.loc.clone(),
    };
    let mut exits = flow.stmt(&function.body, state)?;
    ensure!(
        method.external || method.result() == &Type::Void || exits.next.is_none(),
        "{}: error CSXX2004: not all paths in '{}' return a value",
        method.loc,
        method.name
    );
    join(&mut exits.returns, exits.next);
    if let Some(assigned) = exits.returns {
        for (slot, loc, name) in tracked {
            ensure!(
                *slot >= function.param_count || assigned[*slot],
                "{loc}: error CSXX2021: out parameter '{name}' must be assigned before returning"
            );
        }
    }
    Ok(())
}

impl Flow<'_> {
    fn stmt(&mut self, stmt: &S, mut state: State) -> Result<Exits> {
        let mut result = Exits::default();
        match stmt {
            S::Located(line, child) => {
                let old = (self.loc.line, self.loc.column);
                self.loc.line = *line;
                self.loc.column = 1;
                result = self.stmt(child, state)?;
                (self.loc.line, self.loc.column) = old;
            }
            S::Block(body) => {
                result.next = Some(state);
                for child in body {
                    let Some(next) = result.next.take() else {
                        break;
                    };
                    result.merge(self.stmt(child, next)?);
                }
            }
            S::Expr(value) => {
                self.value(value, &mut state)?;
                result.next = Some(state);
            }
            S::Return(value) => {
                if let Some(value) = value {
                    self.value(value, &mut state)?;
                }
                result.returns = Some(state);
            }
            S::Throw(value) => self.value(value, &mut state)?,
            S::Break => result.breaks = Some(state),
            S::Continue => result.continues = Some(state),
            S::Unreachable => {}
            S::If(cond, yes, no) => {
                let (when_true, when_false) = self.condition(cond, state)?;
                if let Some(input) = when_true {
                    result = self.stmt(yes, input)?;
                }
                if let Some(input) = when_false {
                    if let Some(no) = no {
                        result.merge(self.stmt(no, input)?);
                    } else {
                        join(&mut result.next, Some(input));
                    }
                }
            }
            S::Do(cond, body) => {
                let exits = self.stmt(body, state)?;
                let mut test = exits.next;
                join(&mut test, exits.continues);
                result.next = exits.breaks;
                if let Some(input) = test {
                    let (_, done) = self.condition(cond, input)?;
                    join(&mut result.next, done);
                }
                result.returns = exits.returns;
            }
            S::While(cond, body) => result = self.loop_body(state, Some(cond), None, body)?,
            S::For(init, cond, update, body) => {
                if let Some(init) = init {
                    result = self.stmt(init, state)?;
                } else {
                    result.next = Some(state);
                }
                if let Some(input) = result.next.take() {
                    result.merge(self.loop_body(input, cond.as_ref(), update.as_ref(), body)?);
                }
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                result = self.stmt(body, state.clone())?;
                // A fault can occur before the first assignment in the try.
                for catch in catches {
                    result.merge(self.stmt(&catch.body, state.clone())?);
                }
                if let Some(block) = finally {
                    // Check the finally block even on exceptional paths. Its
                    // guaranteed writes apply to every outgoing edge. A block
                    // that cannot complete normally cancels those edges.
                    let Some(writes) = self.stmt(block, state)?.next else {
                        return Ok(Exits::default());
                    };
                    for path in [
                        &mut result.next,
                        &mut result.returns,
                        &mut result.breaks,
                        &mut result.continues,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        for (slot, write) in path.iter_mut().zip(&writes) {
                            *slot |= *write;
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    fn loop_body(
        &mut self,
        input: State,
        cond: Option<&Expr>,
        update: Option<&Expr>,
        body: &S,
    ) -> Result<Exits> {
        // Assignments only add facts. The first iteration has the fewest
        // guarantees, and only a false condition or a break can reach the exit.
        let (enter, mut next) = match cond {
            Some(cond) => self.condition(cond, input)?,
            None => (Some(input), None),
        };
        let mut result = Exits::default();
        if let Some(input) = enter {
            let mut inner = self.stmt(body, input)?;
            join(&mut next, inner.breaks);
            result.returns = inner.returns;
            if let Some(update) = update {
                join(&mut inner.next, inner.continues);
                if let Some(mut state) = inner.next {
                    self.value(update, &mut state)?;
                }
            }
        }
        result.next = next;
        Ok(result)
    }

    // Track distinct true and false edges until a condition is used as a
    // value. In "flag && Parse(out x)" only the true edge guarantees x.
    fn condition(&self, expr: &Expr, mut input: State) -> Result<(Edge, Edge)> {
        match &expr.kind {
            E::Sequence(init, result) => {
                self.value(init, &mut input)?;
                self.condition(result, input)
            }
            E::Choice(test, yes, Some(no)) => {
                let (a, b) = self.condition(test, input)?;
                let mut paths = (None, None);
                for (edge, value) in [(a, yes), (b, no)] {
                    if let Some(s) = edge {
                        let (t, f) = self.condition(value, s)?;
                        join(&mut paths.0, t);
                        join(&mut paths.1, f);
                    }
                }
                Ok(paths)
            }
            E::Const(0) => Ok((None, Some(input))),
            E::Const(_) => Ok((Some(input), None)),
            E::Unary(op, inner) if op == "!" => {
                let (yes, no) = self.condition(inner, input)?;
                Ok((no, yes))
            }
            E::Binary(op, left, right)
                if matches!(op.as_str(), "==" | "!=")
                    && left.ty == Type::Bool
                    && right.ty == Type::Bool =>
            {
                // Comparing to a constant bool preserves or reverses the
                // conditional assignment facts of the other operand.
                let (inner, expected) = match (&left.kind, &right.kind) {
                    (E::Const(n), _) => (right, *n != 0),
                    (_, E::Const(n)) => (left, *n != 0),
                    _ => {
                        self.value(expr, &mut input)?;
                        return Ok((Some(input.clone()), Some(input)));
                    }
                };
                let (yes, no) = self.condition(inner, input)?;
                if expected == (op == "==") {
                    Ok((yes, no))
                } else {
                    Ok((no, yes))
                }
            }
            E::Binary(op, left, right) if op == "&&" || op == "||" => {
                let (mut yes, mut no) = self.condition(left, input)?;
                let test = if op == "&&" { yes.take() } else { no.take() };
                if let Some(test) = test {
                    let (right_yes, right_no) = self.condition(right, test)?;
                    join(&mut yes, right_yes);
                    join(&mut no, right_no);
                }
                Ok((yes, no))
            }
            _ => {
                self.value(expr, &mut input)?;
                Ok((Some(input.clone()), Some(input)))
            }
        }
    }

    fn read(&self, slot: usize, state: &State) -> Result<()> {
        ensure!(
            state[slot],
            "{}: error CSXX2021: use of unassigned variable '{}'",
            self.loc,
            self.names[slot]
        );
        Ok(())
    }

    // Evaluating a destination still reads its receiver and any subscripts.
    // A by-reference parameter's destination is a dereference of its slot.
    fn destination(&self, target: &Expr, state: &mut State) -> Result<Option<usize>> {
        match &target.kind {
            E::Load(slot) => return Ok(Some(*slot)),
            E::Deref(ptr) if matches!(ptr.ty, Type::ByRef(..)) => match &ptr.kind {
                E::Load(slot) => return Ok(Some(*slot)),
                E::Borrow(inner) => return self.destination(inner, state),
                _ => {}
            },
            _ => {}
        }
        self.value(target, state)?;
        Ok(None)
    }

    fn arguments(&self, args: &[Expr], state: &mut State) -> Result<()> {
        let mut writes = vec![];
        for arg in args {
            if let E::Borrow(target) = &arg.kind
                && matches!(arg.ty, Type::ByRef(_, true))
            {
                if let Some(slot) = self.destination(target, state)? {
                    writes.push(slot);
                }
            } else {
                self.value(arg, state)?;
            }
        }
        // Later arguments are evaluated before the callee can write to out
        // parameters. This rejects F(out x, x) when x starts unassigned.
        for slot in writes {
            state[slot] = true;
        }
        Ok(())
    }

    fn value(&self, expr: &Expr, state: &mut State) -> Result<()> {
        match &expr.kind {
            E::Const(_) | E::Float(_) | E::Decimal(_) | E::Null | E::String(_) | E::Static(_) => {}
            E::Load(slot) | E::Address(slot) => self.read(*slot, state)?,
            E::Assign {
                target, op, value, ..
            } => {
                let dest = self.destination(target, state)?;
                if op.is_some()
                    && let Some(slot) = dest
                {
                    self.read(slot, state)?;
                }
                if op.as_deref() == Some("??") {
                    self.value(value, &mut state.clone())?;
                } else {
                    self.value(value, state)?;
                }
                if let Some(slot) = dest {
                    state[slot] = true;
                }
            }
            E::Binary(op, ..) if op == "&&" || op == "||" => {
                let (mut yes, no) = self.condition(expr, state.clone())?;
                join(&mut yes, no);
                if let Some(after) = yes {
                    *state = after;
                }
            }
            E::Choice(test, yes, no) => {
                let (mut a, mut b) = self.condition(test, state.clone())?;
                if let Some(then) = &mut a {
                    self.value(yes, then)?;
                }
                if let (Some(otherwise), Some(no)) = (&mut b, no) {
                    self.value(no, otherwise)?;
                }
                join(&mut a, b);
                if let Some(after) = a {
                    *state = after;
                }
            }
            E::Binary(op, left, right) if op == "??" => {
                self.value(left, state)?;
                self.value(right, &mut state.clone())?;
            }
            E::Sequence(left, right)
            | E::Binary(_, left, right)
            | E::Index(left, right)
            | E::Item {
                receiver: left,
                index: right,
                ..
            } => {
                self.value(left, state)?;
                self.value(right, state)?;
            }
            E::Deref(inner)
            | E::Borrow(inner)
            | E::Length(inner)
            | E::Unary(_, inner)
            | E::Widen(inner)
            | E::Field(inner, _)
            | E::ObjectField(inner, _)
            | E::AsInterface(inner)
            | E::IsInstance(inner, _) => self.value(inner, state)?,
            E::Cell(base, row, col) => {
                self.value(base, state)?;
                self.value(row, state)?;
                self.value(col, state)?;
            }
            E::Matrix(rows, cols, values) => {
                self.value(rows, state)?;
                self.value(cols, state)?;
                for value in values {
                    self.value(value, state)?;
                }
            }
            E::Array(length, elements) => {
                self.value(length, state)?;
                for element in elements {
                    self.value(element, state)?;
                }
            }
            E::Struct(_, fields) | E::NewObject { fields, .. } | E::RecordCopy(_, fields) => {
                match &expr.kind {
                    E::NewObject { args, .. } => self.arguments(args, state)?,
                    E::RecordCopy(base, _) | E::Struct(Some(base), _) => self.value(base, state)?,
                    _ => {}
                }
                for (_, field) in fields {
                    self.value(field, state)?;
                }
            }
            E::CollectionInit(base, calls) => {
                self.value(base, state)?;
                for (_, args) in calls {
                    self.arguments(args, state)?;
                }
            }
            E::InstanceCall(_, receiver, args) => {
                self.value(receiver, state)?;
                self.arguments(args, state)?;
            }
            E::Call(_, args) | E::Builtin(_, args) => self.arguments(args, state)?,
        }
        Ok(())
    }
}
