//! Fuse a single-use array filter and projection into a checked integral sum.
//! Work on bound calls, before LLVM's GC and exception effect analysis. A
//! stored pipeline, user method, index-aware overload or other source never
//! reaches this transformation.
use super::*;
use crate::hir::walk::walk;
use std::path::Path;

pub(crate) const FUSED: &str = "csxx.linq.array.sum";

#[derive(Clone, Copy, PartialEq)]
enum Operator {
    Array,
    Where,
    Select,
    Sum,
}

struct Callback {
    id: usize,
    loc: Loc,
    input: Type,
    result: Type,
    needs_receiver: bool,
}

#[derive(Default)]
struct Catalog {
    operators: HashMap<usize, Operator>,
    required: HashMap<Type, usize>,
    callbacks: HashMap<Type, Callback>,
}

impl Catalog {
    fn collect(program: &mut Program) -> Self {
        let mut catalog = Catalog::default();
        for (id, f) in program.functions.iter_mut().enumerate() {
            let Some((name, loc)) = &f.source else {
                continue;
            };
            let params = &f.locals[..f.param_count];
            if loc.file == Path::new("stdlib/Linq.csxx")
                && let Some(member) = name.strip_prefix("System.Linq.Enumerable.")
            {
                let op = match member.split('<').next() {
                    Some("FromArray") => Operator::Array,
                    Some("ApplyFilter") => Operator::Where,
                    Some("Select") => Operator::Select,
                    Some("Sum") => Operator::Sum,
                    Some("Required") => {
                        catalog.required.insert(f.ret.clone(), id);
                        continue;
                    }
                    _ => continue,
                };
                catalog.operators.insert(id, op);
            } else if let [receiver @ Type::Class(class), input @ (Int | Long)] = params
                && class.contains("#lambda")
                && name.strip_suffix(".Invoke") == Some(class.as_str())
                && matches!(f.ret, Bool | Int | Long)
            {
                let mut needs_receiver = false;
                walk(&mut f.body, &mut |e, _| {
                    needs_receiver |= matches!(e.kind, E::Load(0) | E::Address(0));
                });
                catalog.callbacks.insert(
                    receiver.clone(),
                    Callback {
                        id,
                        loc: loc.clone(),
                        needs_receiver,
                        input: input.clone(),
                        result: f.ret.clone(),
                    },
                );
            }
        }
        catalog
    }

    fn args<'a>(&self, e: &'a mut Expr, op: Operator) -> Option<&'a mut [Expr]> {
        match &mut e.kind {
            E::Call(id, args) if self.operators.get(id) == Some(&op) => Some(args),
            _ => None,
        }
    }

    fn callback<'a>(
        &self,
        arg: &'a mut Expr,
        input: &Type,
        output: &Type,
    ) -> Option<(&Callback, &'a mut Expr)> {
        let E::AsInterface(inner) = &mut arg.kind else {
            return None;
        };
        let E::NewObject {
            constructor: None,
            args,
            fields,
        } = &inner.kind
        else {
            return None;
        };
        // The source can be null. Preserve the timing of validation by
        // admitting only fresh compiler closures with inert capture loads.
        // A delegate factory, nullable variable or bound receiver expression
        // must follow the ordinary operator-by-operator evaluation path.
        if !args.is_empty() || !fields.iter().all(|(_, e)| matches!(e.kind, E::Load(_))) {
            return None;
        }
        let invoke = self.callbacks.get(&inner.ty)?;
        (invoke.input == *input && invoke.result == *output).then_some((invoke, inner))
    }

    fn fuse(&self, e: &mut Expr, id: usize) -> Option<Function> {
        if !matches!(e.ty, Int | Long) || !matches!(e.kind, E::Call(..)) {
            return None;
        }
        let result = e.ty.clone();
        let [projection] = self.args(e, Operator::Sum)? else {
            return None;
        };
        let [filter, selector] = self.args(projection, Operator::Select)? else {
            return None;
        };
        let [source, predicate, indexed, skip, take] = self.args(filter, Operator::Where)? else {
            return None;
        };
        if !matches!(indexed.kind, E::Null)
            || !matches!(skip.kind, E::Const(0))
            || !matches!(take.kind, E::Const(0))
        {
            return None;
        }
        let required = *self.required.get(&source.ty)?;
        let sequence = source.ty.clone();
        let [array] = self.args(source, Operator::Array)? else {
            return None;
        };
        let Type::Array(item) = &array.ty else {
            return None;
        };
        let (test, predicate) = self.callback(predicate, item, &Bool)?;
        let (map, selector) = self.callback(selector, item, &result)?;
        let args = vec![
            take_expr(array),
            test.receiver(predicate),
            map.receiver(selector),
        ];
        let helper = make_loop(&args, sequence, required, test, map);
        e.kind = E::Call(id, args);
        Some(helper)
    }
}

fn take_expr(e: &mut Expr) -> Expr {
    Expr {
        ty: e.ty.clone(),
        kind: std::mem::replace(&mut e.kind, E::Null),
    }
}

impl Callback {
    fn receiver(&self, closure: &mut Expr) -> Expr {
        let mut value = take_expr(closure);
        // A direct call to an Invoke that never reads its implicit first
        // argument needs no object. Capturing closures retain their GC roots.
        if !self.needs_receiver {
            value.kind = E::Null;
        }
        value
    }
}

fn operation(ty: Type, left: Expr, op: &str, right: Expr) -> Expr {
    Expr {
        ty,
        kind: E::Binary(op.into(), Box::new(left), Box::new(right)),
    }
}

fn make_loop(
    args: &[Expr],
    sequence: Type,
    required: usize,
    test: &Callback,
    map: &Callback,
) -> Function {
    const INDEX: usize = 3;
    const CURRENT: usize = 4;
    const TOTAL: usize = 5;
    const LENGTH: usize = 6;
    const DATA: usize = 7;
    let array = || local(0, args[0].ty.clone());
    let index = || local(INDEX, Int);
    let current = || local(CURRENT, test.input.clone());
    let total = || local(TOTAL, map.result.clone());
    let invoke = |f: &Callback, slot: usize| Expr {
        ty: f.result.clone(),
        kind: E::Call(f.id, vec![local(slot, args[slot].ty.clone()), current()]),
    };
    // Preserve the very same library exception, message and uncaught path
    // as FromArray(null) followed by Required(null).
    let missing = operation(
        Bool,
        array(),
        "==",
        Expr {
            ty: args[0].ty.clone(),
            kind: E::Null,
        },
    );
    let reject = Stmt::Expr(Expr {
        ty: sequence.clone(),
        kind: E::Call(
            required,
            vec![Expr {
                ty: sequence,
                kind: E::Null,
            }],
        ),
    });
    let length = Expr {
        ty: Int,
        kind: E::Length(Box::new(array())),
    };
    // Only int[] and long[] reach this point. Slot 0 roots the fixed,
    // nonmoving payload or its worker proxy at every possible GC poll.
    // Resolve element zero once, after ruling out an empty vector. INDEX
    // starts at zero and increments only when < LENGTH, so it cannot wrap.
    // Keep the ordinary dereference to preserve shared atomic loads.
    let pointer = Type::Pointer(Box::new(test.input.clone()));
    let first = Expr {
        ty: test.input.clone(),
        kind: E::Index(Box::new(array()), Box::new(constant(Int, 0))),
    };
    let base = Expr {
        ty: pointer.clone(),
        kind: E::Borrow(Box::new(first)),
    };
    let slot = Expr {
        ty: pointer.clone(),
        kind: E::Builtin(
            crate::hir::Builtin::ArrayOffset,
            vec![local(DATA, pointer.clone()), index()],
        ),
    };
    let read = Expr {
        ty: test.input.clone(),
        kind: E::Deref(Box::new(slot)),
    };
    // Cache the element, not its address. A predicate can mutate this
    // array and the projection still receives the original Current value.
    let add = operation(map.result.clone(), total(), "checked+", invoke(map, 2));
    let body = Stmt::Block(vec![
        Stmt::Expr(store(CURRENT, read)),
        Stmt::If(
            invoke(test, 1),
            Box::new(Stmt::Expr(store(TOTAL, add))),
            None,
        ),
    ]);
    let mut locals: Vec<_> = args.iter().map(|e| e.ty.clone()).collect();
    locals.extend([Int, test.input.clone(), map.result.clone(), Int, pointer]);
    let body = Stmt::Block(vec![
        Stmt::If(missing, Box::new(reject), None),
        Stmt::Expr(store(TOTAL, constant(map.result.clone(), 0))),
        Stmt::Expr(store(LENGTH, length)),
        Stmt::If(
            operation(Bool, local(LENGTH, Int), "==", constant(Int, 0)),
            Box::new(Stmt::Return(Some(total()))),
            None,
        ),
        Stmt::Expr(store(DATA, base)),
        Stmt::For(
            Some(Box::new(Stmt::Expr(store(INDEX, constant(Int, 0))))),
            Some(operation(Bool, index(), "<", local(LENGTH, Int))),
            Some(store(INDEX, operation(Int, index(), "+", constant(Int, 1)))),
            Box::new(body),
        ),
        Stmt::Return(Some(total())),
    ]);
    Function {
        source: Some((FUSED.into(), test.loc.clone())),
        external: None,
        ffi: None,
        linker_section: None,
        separate_frame: false,
        ret: map.result.clone(),
        param_count: args.len(),
        locals,
        local_names: vec![],
        body: Stmt::Located(test.loc.line, Box::new(body)),
    }
}

pub(crate) fn optimize(program: &mut Program) {
    let catalog = Catalog::collect(program);
    if catalog.callbacks.is_empty() || catalog.required.is_empty() {
        return;
    }
    let start = program.functions.len();
    let mut helpers = Vec::new();
    for f in &mut program.functions {
        walk(&mut f.body, &mut |e, _| {
            if let Some(helper) = catalog.fuse(e, start + helpers.len()) {
                helpers.push(helper);
            }
        });
    }
    program.functions.extend(helpers);
}
