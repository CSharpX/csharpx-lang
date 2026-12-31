//! A synchronous prefix runs on its own stack, before the first suspension.
//! Only ordinary variables shared with the caller are borrowed. No span
//! descriptor or pointer to helper storage is passed back to a coroutine.
use super::*;

fn can_move(s: &Stmt) -> bool {
    // Keep control transfers to the enclosing method and exception regions
    // intact. No loop can straddle the boundary between top-level statements.
    match s {
        Stmt::Return(_) | Stmt::Try { .. } => false,
        Stmt::Located(_, child) | Stmt::While(_, child) | Stmt::Do(_, child) => can_move(child),
        Stmt::For(init, _, _, body) => init.as_deref().is_none_or(can_move) && can_move(body),
        Stmt::If(_, yes, no) => can_move(yes) && no.as_deref().is_none_or(can_move),
        Stmt::TypeSwitch { cases, .. } => cases.iter().all(|(_, b)| can_move(b)),
        Stmt::Block(items) => items.iter().all(can_move),
        Stmt::Throw(_) | Stmt::Expr(_) | Stmt::Break | Stmt::Continue | Stmt::Unreachable => true,
    }
}

fn slots(stmt: &mut Stmt) -> HashSet<usize> {
    let mut used = HashSet::new();
    walk(stmt, &mut |e, _| {
        if let E::Load(i) | E::Address(i) = e.kind {
            used.insert(i);
        }
    });
    used
}

pub(in crate::sema) fn outline(
    def: &Definition,
    f: &mut Function,
    id: usize,
    layouts: &aggregates::Layouts,
) -> Result<Option<Function>> {
    let method = &def.method;
    if !method.is_async && method.name != "<entry>" {
        return Ok(None);
    }
    let items = match &mut f.body {
        Stmt::Block(items) => items,
        stmt => std::slice::from_mut(stmt),
    };
    let mut end = 0;
    let mut first_wait = None;
    let mut first_pointer = None;
    for (i, item) in items.iter_mut().enumerate() {
        walk(item, &mut |e, _| {
            if matches!(e.kind, E::Address(_)) || matches!(e.ty, Type::Pointer(_)) {
                first_pointer.get_or_insert(i);
            }
            if is_ref_like_type(&e.ty, layouts)
                || matches!(e.kind, E::Builtin(Builtin::StackBytes(_), _))
            {
                end = i + 1;
            }
            if matches!(e.kind, E::Builtin(Builtin::Await | Builtin::Delay, _)) {
                first_wait.get_or_insert(i);
            }
        });
    }
    if end == 0 || (!method.is_async && first_wait.is_none()) {
        return Ok(None);
    }
    let loc = &method.loc;
    let message = "a stack buffer or span must end before the first statement containing a suspension; move the view to a synchronous helper";
    ensure!(
        method.name != "#run" && first_wait.is_some_and(|at| end <= at),
        "{loc}: error CSXX2028: {message}"
    );
    ensure!(
        first_pointer.is_none_or(|i| i >= end),
        "{loc}: error CSXX2028: {message} (pointer in prefix)"
    );
    let Stmt::Block(items) = &mut f.body else {
        unreachable!()
    };
    let mut prefix = Stmt::Block(items.drain(..end).collect());
    ensure!(
        can_move(&prefix),
        "{loc}: error CSXX2028: {message} (early return or exception region)"
    );
    let used = slots(&mut prefix);
    let later: HashSet<_> = items.iter_mut().flat_map(slots).collect();
    let mut locals = vec![];
    let mut args = vec![];
    let mut map = HashMap::new();

    // Use the existing synchronous ref ABI. Assignments and calls taking
    // ref/out must update exactly the slot a later continuation will read.
    for (i, ty) in f.locals.iter().enumerate() {
        if !used.contains(&i) {
            continue;
        }
        ensure!(
            !matches!(ty, Type::Pointer(_) | Type::ByRef(..)),
            "{loc}: error CSXX2028: {message} (pointer in prefix)"
        );
        if i < f.param_count || later.contains(&i) {
            ensure!(
                !is_ref_like_type(ty, layouts),
                "{loc}: error CSXX2028: {message}"
            );
            map.insert(i, locals.len());
            let borrow = Type::ByRef(Box::new(ty.clone()), false);
            locals.push(borrow.clone());
            args.push(Expr {
                ty: borrow,
                kind: E::Borrow(Box::new(Expr {
                    ty: ty.clone(),
                    kind: E::Load(i),
                })),
            });
        }
    }
    let param_count = args.len();
    for (i, ty) in f.locals.iter_mut().enumerate() {
        if used.contains(&i) && !map.contains_key(&i) {
            map.insert(i, locals.len());
            // Preserve the remaining caller slot IDs, including catch slots,
            // without reserving a dead GC root or span in the coroutine.
            locals.push(std::mem::replace(ty, Byte));
        }
    }
    walk(&mut prefix, &mut |e, _| {
        // walk is pre-order. Skip the by-ref loads introduced below.
        if let E::Load(i) = &mut e.kind
            && !matches!(e.ty, Type::ByRef(..))
        {
            *i = map[i];
            if *i < param_count {
                e.kind = E::Deref(Box::new(Expr {
                    ty: locals[*i].clone(),
                    kind: E::Load(*i),
                }));
            }
        }
    });
    items.insert(
        0,
        Stmt::Located(
            loc.line,
            Box::new(Stmt::Expr(Expr {
                ty: Void,
                kind: E::Call(id, args),
            })),
        ),
    );
    Ok(Some(Function {
        source: f
            .source
            .as_ref()
            .map(|(name, loc)| (format!("{name}.#beforeAwait"), loc.clone())),
        external: None,
        ffi: None,
        linker_section: None,
        separate_frame: true,
        ret: Void,
        param_count,
        locals,
        local_names: vec![],
        body: prefix,
    }))
}
