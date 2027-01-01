//! Compile-time lowering for:
//! 1. `async ValueTask` and `async ValueTask<T>` methods (zero-allocation synchronous
//!    fast-path prefix + outlined `async Task` / `async Task<T>` coroutine slow path).
//! 2. Iterator methods (`yield return` / `yield break`) returning `IEnumerable<T>`,
//!    `IEnumerator<T>`, `IAsyncEnumerable<T>`, or `IAsyncEnumerator<T>`.

use super::*;
use crate::ast::{
    Access, Catch, Class, ClassField, Dispatch, Expr, ExprKind as E, File, Loc, Method,
    ParameterRule, Stmt, StmtKind as S, Type, getter_name,
};
use crate::stdlib;
use anyhow::{Result, bail, ensure};
use std::collections::{HashMap, HashSet};

pub(super) fn stmt_has_yield(stmt: &Stmt) -> bool {
    match &stmt.kind {
        S::YieldReturn(_) | S::YieldBreak => true,
        S::Block(items) => items.iter().any(stmt_has_yield),
        S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => stmt_has_yield(b),
        S::If(_, yes, no) => stmt_has_yield(yes) || no.as_deref().is_some_and(stmt_has_yield),
        S::While(_, b) | S::Do(_, b) | S::ForEach(_, _, _, b) => stmt_has_yield(b),
        S::For(init, _, _, b) => init.as_deref().is_some_and(stmt_has_yield) || stmt_has_yield(b),
        S::Try {
            body,
            catches,
            finally,
        } => {
            stmt_has_yield(body)
                || catches.iter().any(|c| stmt_has_yield(&c.body))
                || finally.as_deref().is_some_and(stmt_has_yield)
        }
        _ => false,
    }
}

pub(super) fn expr_has_await(e: &Expr) -> bool {
    match &e.kind {
        E::Lambda(_) => false,
        E::Unary(op, inner) => op == "await" || expr_has_await(inner),
        E::Group(x)
        | E::Cast(_, x)
        | E::As(x, _)
        | E::Member(x, _)
        | E::ByRef(x, _)
        | E::InRef(x)
        | E::Throw(x)
        | E::Increment(x, ..)
        | E::Present(_, x)
        | E::Position(x, ..)
        | E::Capture(_, _, x)
        | E::NameOf(x, _) => expr_has_await(x),
        E::Binary(_, a, b)
        | E::Assign(a, _, b)
        | E::Index(a, b)
        | E::Pattern(_, a, b)
        | E::Bind(_, a, b, _)
        | E::Guard(_, a, b) => expr_has_await(a) || expr_has_await(b),
        E::Cell(base, indices) => expr_has_await(base) || indices.iter().any(expr_has_await),
        E::Choice(a, b, c) => expr_has_await(a) || expr_has_await(b) || expr_has_await(c),
        E::Call(_, args) | E::GenericCall(_, _, args) | E::Sequence(args) => {
            args.iter().any(expr_has_await)
        }
        E::Invoke(recv, _, args) | E::GenericInvoke(recv, _, _, args) => {
            expr_has_await(recv) || args.iter().any(expr_has_await)
        }
        E::NewInstance(_, args, fields) | E::TargetNew(args, fields, None) => {
            args.iter().any(expr_has_await) || fields.iter().any(|(_, v)| expr_has_await(v))
        }
        E::TargetNew(args, fields, Some(inits)) => {
            args.iter().any(expr_has_await)
                || fields.iter().any(|(_, v)| expr_has_await(v))
                || inits.entries.iter().flatten().any(expr_has_await)
        }
        E::CollectionInit(base, inits) => {
            expr_has_await(base) || inits.entries.iter().flatten().any(expr_has_await)
        }
        E::With(base, fields) => {
            expr_has_await(base) || fields.iter().any(|(_, v)| expr_has_await(v))
        }
        E::NewArray(_, len, items) => {
            len.as_deref().is_some_and(expr_has_await) || items.iter().any(expr_has_await)
        }
        E::NewMatrix(_, extents, values) | E::SizedInit(_, extents, values, _) => {
            extents.iter().chain(values).any(expr_has_await)
        }
        E::StackAlloc(_, n) => expr_has_await(n),
        E::Switch(arms, def) => {
            arms.iter()
                .any(|(p, v)| expr_has_await(p) || expr_has_await(v))
                || def.as_deref().is_some_and(expr_has_await)
        }
        E::Property(fields, test, _) => {
            fields.iter().any(|(_, v)| expr_has_await(v)) || expr_has_await(test)
        }
        _ => false,
    }
}

pub(super) fn stmt_has_await(stmt: &Stmt) -> bool {
    match &stmt.kind {
        S::Expr(e) | S::Return(Some(e)) | S::YieldReturn(e) | S::Throw(Some(e)) => {
            expr_has_await(e)
        }
        S::Local(_, _, e) | S::Using(_, _, e, _) | S::Const(_, _, e) => expr_has_await(e),
        S::Block(items) => items.iter().any(stmt_has_await),
        S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => stmt_has_await(b),
        S::If(c, y, n) => {
            expr_has_await(c) || stmt_has_await(y) || n.as_deref().is_some_and(stmt_has_await)
        }
        S::While(c, b) | S::Do(c, b) => expr_has_await(c) || stmt_has_await(b),
        S::ForEach(_, _, src, b) => expr_has_await(src) || stmt_has_await(b),
        S::For(init, c, st, b) => {
            init.as_deref().is_some_and(stmt_has_await)
                || c.as_ref().is_some_and(expr_has_await)
                || st.as_ref().is_some_and(expr_has_await)
                || stmt_has_await(b)
        }
        S::Try {
            body,
            catches,
            finally,
        } => {
            stmt_has_await(body)
                || catches.iter().any(|c| stmt_has_await(&c.body))
                || finally.as_deref().is_some_and(stmt_has_await)
        }
        _ => false,
    }
}

pub(super) fn iterator_element(ret: &Type) -> Option<(Type, bool, bool)> {
    match ret {
        Type::Generic(n, args) if args.len() == 1 => match n.as_str() {
            stdlib::SEQUENCE => Some((args[0].clone(), true, false)),
            stdlib::ITERATOR => Some((args[0].clone(), false, false)),
            stdlib::ASYNC_SEQUENCE => Some((args[0].clone(), true, true)),
            stdlib::ASYNC_ITERATOR => Some((args[0].clone(), false, true)),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn lower(files: &mut [File]) -> Result<()> {
    let mut serial = 0usize;
    for file in files.iter_mut() {
        if file.namespace == "System"
            || file.namespace.starts_with("System.")
            || file.namespace == "Microsoft.Win32"
            || file.namespace.starts_with("Microsoft.Win32.")
        {
            continue;
        }
        ensure!(
            !file.top_level.iter().any(stmt_has_yield),
            "{}: error CSXX2004: yield statements cannot appear in top-level statements",
            file.loc
        );
        let mut iter_classes = Vec::new();
        for class in &mut file.classes {
            if class.interface {
                continue;
            }
            let mut extra_methods = Vec::new();
            for method in &mut class.methods {
                if stmt_has_yield(&method.body) {
                    serial += 1;
                    let synthesized = lower_iterator_method(
                        &class.name,
                        &class.type_params,
                        &class.rules,
                        method,
                        serial,
                    )?;
                    iter_classes.push(synthesized);
                } else if method.is_async && is_value_task_ret(&method.ret) {
                    serial += 1;
                    if let Some(helper) = lower_async_value_task_method(method, serial) {
                        extra_methods.push(helper);
                    }
                    capture_value_task_faults(method);
                }
            }
            class.methods.extend(extra_methods);
        }
        file.classes.extend(iter_classes);
    }
    Ok(())
}

// The synchronous prefix is part of an async method. A thrown exception,
// including an implicit runtime fault, must be observed by awaiting its
// result. The normal inline path still needs no Task allocation.
fn capture_value_task_faults(method: &mut Method) {
    let at = &method.loc;
    let error = "#vtError";
    let args = vec![name(at, error)];
    let factory = format!("{}.FromException", stdlib::TASK);
    let call = match &method.ret {
        Type::Generic(_, types) => E::GenericCall(factory, types.clone(), args),
        _ => E::Call(factory, args),
    };
    let mut fault = expr(at, call);
    fault.qualifier = Some(Qualifier::Type("Task".into()));
    let result = wrap_value_task_return(at, &method.ret, Some(fault));
    let body = std::mem::replace(
        &mut method.body,
        Stmt {
            loc: at.clone(),
            kind: S::Empty,
        },
    );
    method.body.kind = S::Try {
        body: Box::new(body),
        catches: vec![Catch {
            loc: at.clone(),
            ty: Some(Type::Class(stdlib::EXCEPTION.into())),
            name: Some(error.into()),
            body: Stmt {
                loc: at.clone(),
                kind: S::Return(Some(result)),
            },
        }],
        finally: None,
    };
}

fn is_value_task_ret(ty: &Type) -> bool {
    matches!(ty, Type::Struct(n) if n == stdlib::VALUE_TASK_VOID)
        || matches!(ty, Type::Generic(n, args) if n == stdlib::VALUE_TASK && args.len() == 1)
}

fn wrap_value_task_return(at: &Loc, vt_ty: &Type, inner: Option<Expr>) -> Expr {
    match vt_ty {
        Type::Struct(n) if n == stdlib::VALUE_TASK_VOID => match inner {
            None => expr(at, E::Default(Some(vt_ty.clone()))),
            Some(task_expr) => expr(at, E::NewInstance(vt_ty.clone(), vec![task_expr], vec![])),
        },
        Type::Generic(_, _) => {
            let val = inner.unwrap_or_else(|| expr(at, E::Default(None)));
            expr(at, E::NewInstance(vt_ty.clone(), vec![val], vec![]))
        }
        _ => unreachable!(),
    }
}

fn rewrite_sync_vt_returns(stmt: &mut Stmt, vt_ty: &Type) {
    match &mut stmt.kind {
        S::Return(val) => {
            let inner = val.take();
            *val = Some(wrap_value_task_return(&stmt.loc, vt_ty, inner));
        }
        S::Block(items) => {
            for s in items {
                rewrite_sync_vt_returns(s, vt_ty);
            }
        }
        S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => rewrite_sync_vt_returns(b, vt_ty),
        S::If(_, y, n) => {
            rewrite_sync_vt_returns(y, vt_ty);
            if let Some(no) = n {
                rewrite_sync_vt_returns(no, vt_ty);
            }
        }
        S::While(_, b) | S::Do(_, b) | S::ForEach(_, _, _, b) => rewrite_sync_vt_returns(b, vt_ty),
        S::For(_, _, _, b) => rewrite_sync_vt_returns(b, vt_ty),
        S::Try {
            body,
            catches,
            finally,
        } => {
            rewrite_sync_vt_returns(body, vt_ty);
            for c in catches {
                rewrite_sync_vt_returns(&mut c.body, vt_ty);
            }
            if let Some(f) = finally {
                rewrite_sync_vt_returns(f, vt_ty);
            }
        }
        _ => {}
    }
}

fn top_declared_local(stmt: &Stmt) -> Option<&str> {
    match &stmt.kind {
        S::Local(_, id, _)
        | S::Using(_, id, _, _)
        | S::Const(_, id, _)
        | S::Uninitialized(_, id) => Some(id.as_str()),
        _ => None,
    }
}

fn lower_async_value_task_method(method: &mut Method, serial: usize) -> Option<Method> {
    let vt_ty = method.ret.clone();
    let inner_res = match &vt_ty {
        Type::Struct(n) if n == stdlib::VALUE_TASK_VOID => Type::Void,
        Type::Generic(_, args) => args[0].clone(),
        _ => unreachable!(),
    };
    let at = method.loc.clone();

    if !stmt_has_await(&method.body) {
        method.is_async = false;
        rewrite_sync_vt_returns(&mut method.body, &vt_ty);
        if inner_res == Type::Void {
            let ret_default = Stmt {
                loc: at.clone(),
                kind: S::Return(Some(wrap_value_task_return(&at, &vt_ty, None))),
            };
            match &mut method.body.kind {
                S::Block(items) => items.push(ret_default),
                _ => {
                    let old = std::mem::replace(&mut method.body.kind, S::Empty);
                    method.body.kind = S::Block(vec![
                        Stmt {
                            loc: method.body.loc.clone(),
                            kind: old,
                        },
                        ret_default,
                    ]);
                }
            }
        }
        return None;
    }

    // Split leading synchronous guard statements (without local bindings or await)
    // onto the zero-allocation stack fast path, and outline the suspending suffix.
    let items = match std::mem::replace(&mut method.body.kind, S::Empty) {
        S::Block(items) => items,
        other => vec![Stmt {
            loc: method.body.loc.clone(),
            kind: other,
        }],
    };
    let mut split = 0;
    while split < items.len()
        && !stmt_has_await(&items[split])
        && top_declared_local(&items[split]).is_none()
        && !matches!(items[split].kind, S::Using(..))
    {
        split += 1;
    }
    let mut prefix: Vec<Stmt> = items[..split].to_vec();
    for s in &mut prefix {
        rewrite_sync_vt_returns(s, &vt_ty);
    }
    let suffix: Vec<Stmt> = items[split..].to_vec();

    let helper_name = format!("#vt${}${serial}", method.name);
    let helper_params: Vec<(Loc, Type, String)> = method
        .params
        .iter()
        .map(|(l, t, n)| (l.clone(), t.clone(), n.clone()))
        .collect();
    let helper_task_ty = Type::Task(Box::new(inner_res));
    let helper = Method {
        hides_base: false,
        overload_priority: 0,
        extension: false,
        contracts: vec![],
        is_async: true,
        is_partial: false,
        dispatch: Dispatch::Normal,
        base_args: None,
        this_init: false,
        loc: at.clone(),
        name: helper_name.clone(),
        type_params: method.type_params.clone(),
        rules: method.rules.clone(),
        instance: method.instance,
        external: false,
        ffi: None,
        access: Access::Private,
        ret: helper_task_ty,
        params: helper_params,
        param_defaults: vec![],
        param_in: vec![],
        param_scoped: vec![],
        is_params: false,
        linker_section: None,
        is_panic_handler: false,
        is_fuzz_target: false,
        visit_fields: None,
        body: Stmt {
            loc: at.clone(),
            kind: S::Block(suffix),
        },
    };

    let call_args: Vec<Expr> = method.params.iter().map(|(l, _, n)| name(l, n)).collect();
    let targs: Vec<Type> = method
        .type_params
        .iter()
        .cloned()
        .map(Type::Struct)
        .collect();
    let call_expr = if method.instance {
        if targs.is_empty() {
            expr(
                &at,
                E::Invoke(Box::new(expr(&at, E::This)), helper_name, call_args),
            )
        } else {
            expr(
                &at,
                E::GenericInvoke(Box::new(expr(&at, E::This)), helper_name, targs, call_args),
            )
        }
    } else if targs.is_empty() {
        expr(&at, E::Call(helper_name, call_args))
    } else {
        expr(&at, E::GenericCall(helper_name, targs, call_args))
    };

    prefix.push(Stmt {
        loc: at.clone(),
        kind: S::Return(Some(expr(
            &at,
            E::NewInstance(vt_ty, vec![call_expr], vec![]),
        ))),
    });
    method.is_async = false;
    method.body = Stmt {
        loc: at,
        kind: S::Block(prefix),
    };
    Some(helper)
}

fn check_no_value_return(stmt: &Stmt) -> Result<()> {
    match &stmt.kind {
        S::Return(Some(_)) => bail!(
            "{}: error CSXX2004: cannot return a value from an iterator; use 'yield return' or 'yield break'",
            stmt.loc
        ),
        S::Return(None) => bail!(
            "{}: error CSXX2004: use 'yield break' instead of 'return' in an iterator method",
            stmt.loc
        ),
        S::Block(items) => {
            for s in items {
                check_no_value_return(s)?;
            }
        }
        S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => check_no_value_return(b)?,
        S::If(_, y, n) => {
            check_no_value_return(y)?;
            if let Some(no) = n {
                check_no_value_return(no)?;
            }
        }
        S::While(_, b) | S::Do(_, b) | S::ForEach(_, _, _, b) => check_no_value_return(b)?,
        S::For(init, _, _, b) => {
            if let Some(i) = init {
                check_no_value_return(i)?;
            }
            check_no_value_return(b)?;
        }
        S::Try {
            body,
            catches,
            finally,
        } => {
            if stmt_has_yield(body) && !catches.is_empty() {
                bail!(
                    "{}: error CSXX2022: cannot yield a value in the body of a try block with a catch clause",
                    stmt.loc
                );
            }
            for c in catches {
                if stmt_has_yield(&c.body) {
                    bail!(
                        "{}: error CSXX2022: cannot yield a value in the body of a catch clause",
                        c.loc
                    );
                }
            }
            if let Some(f) = finally
                && stmt_has_yield(f)
            {
                bail!(
                    "{}: error CSXX2022: cannot yield a value in the body of a finally clause",
                    f.loc
                );
            }
            check_no_value_return(body)?;
            for c in catches {
                check_no_value_return(&c.body)?;
            }
            if let Some(f) = finally {
                check_no_value_return(f)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn lower_iterator_method(
    class_name: &str,
    class_tparams: &[String],
    class_rules: &[ParameterRule],
    method: &mut Method,
    serial: usize,
) -> Result<Class> {
    let at = method.loc.clone();
    let Some((elem_ty, is_enumerable, is_async_iter)) = iterator_element(&method.ret) else {
        bail!(
            "{}: error CSXX2004: iterator method '{}' must return IEnumerable<T>, IEnumerator<T>, IAsyncEnumerable<T>, or IAsyncEnumerator<T>, found '{}'",
            method.loc,
            method.name,
            method.ret
        );
    };
    ensure!(
        is_async_iter || !method.is_async,
        "{}: error CSXX2024: async iterator method '{}' must return IAsyncEnumerable<T> or IAsyncEnumerator<T>",
        method.loc,
        method.name
    );
    ensure!(
        !method.is_params
            && method.param_in.iter().all(|&f| !f)
            && method.params.iter().all(|(_, ty, _)| !matches!(
                ty,
                Type::ByRef(..) | Type::Pointer(_)
            ) && !ty.contains_span_view()),
        "{}: error CSXX2028: iterator methods cannot have ref, out, in, pointer, or span parameters",
        method.loc
    );
    check_no_value_return(&method.body)?;

    if is_async_iter && stmt_has_await(&method.body) {
        return lower_async_channel_iterator(
            class_name,
            class_tparams,
            class_rules,
            method,
            elem_ty,
            is_enumerable,
            serial,
        );
    }

    // Demand-driven state machine for synchronous iterators and non-suspending async iterators.
    let iter_name = format!("{class_name}#lambda{serial}#iter");
    let all_tparams: Vec<String> = class_tparams
        .iter()
        .chain(&method.type_params)
        .cloned()
        .collect();
    let all_rules: Vec<ParameterRule> = class_rules.iter().chain(&method.rules).cloned().collect();

    let self_ty = if method.instance {
        let owner_base = crate::ast::struct_owner(class_name).unwrap_or_else(|| class_name.into());
        Some(named(
            &owner_base,
            class_tparams.iter().cloned().map(Type::Struct).collect(),
        ))
    } else {
        None
    };

    let mut compiler = SyncStateCompiler::new(&at, &elem_ty, self_ty.is_some());
    for (_, p_ty, p_name) in &method.params {
        let fld = format!("#p_{p_name}");
        compiler.param_map.insert(p_name.clone(), fld.clone());
        compiler.fields.push(field(&at, fld.clone(), p_ty.clone()));
        if is_enumerable {
            compiler
                .fields
                .push(field(&at, format!("#init_{p_name}"), p_ty.clone()));
        }
    }
    if let Some(st) = &self_ty {
        compiler.fields.push(field(&at, "#self".into(), st.clone()));
    }

    let raw_body = std::mem::replace(
        &mut method.body,
        Stmt {
            loc: at.clone(),
            kind: S::Empty,
        },
    );
    compiler.compile_root(&raw_body)?;
    let move_next_body = compiler.finish_move_next(&at);
    let dispose_body = compiler.finish_dispose(&at);

    let mut iter_class = class(&at, iter_name.clone());
    iter_class.type_params = all_tparams.clone();
    iter_class.rules = all_rules;

    if is_async_iter {
        if is_enumerable {
            iter_class.interfaces.push((
                at.clone(),
                Type::Generic(stdlib::ASYNC_SEQUENCE.into(), vec![elem_ty.clone()]),
            ));
        }
        iter_class.interfaces.push((
            at.clone(),
            Type::Generic(stdlib::ASYNC_ITERATOR.into(), vec![elem_ty.clone()]),
        ));
        iter_class
            .interfaces
            .push((at.clone(), Type::Class(stdlib::ASYNC_DISPOSABLE.into())));
    } else {
        if is_enumerable {
            iter_class.interfaces.push((
                at.clone(),
                Type::Generic(stdlib::SEQUENCE.into(), vec![elem_ty.clone()]),
            ));
        }
        iter_class.interfaces.push((
            at.clone(),
            Type::Generic(stdlib::ITERATOR.into(), vec![elem_ty.clone()]),
        ));
    }

    iter_class
        .fields
        .push(field(&at, "#state".into(), Type::Int));
    iter_class
        .fields
        .push(field(&at, "#current".into(), elem_ty.clone()));
    iter_class.fields.extend(compiler.fields);

    // Parameterized constructor initializing `#state` (-2 for enumerable, 0 for enumerator).
    let mut ctor_params = Vec::new();
    let mut ctor_stmts = vec![assign_this_field(
        &at,
        "#state",
        int_lit(&at, if is_enumerable { -2 } else { 0 }),
    )];
    if let Some(st) = &self_ty {
        ctor_params.push((at.clone(), st.clone(), "#self_in".into()));
        ctor_stmts.push(assign_this_field(&at, "#self", name(&at, "#self_in")));
    }
    for (p_loc, p_ty, p_name) in &method.params {
        let arg_id = format!("#in_{p_name}");
        ctor_params.push((p_loc.clone(), p_ty.clone(), arg_id.clone()));
        ctor_stmts.push(assign_this_field(
            &at,
            &format!("#p_{p_name}"),
            name(&at, &arg_id),
        ));
        if is_enumerable {
            ctor_stmts.push(assign_this_field(
                &at,
                &format!("#init_{p_name}"),
                name(&at, &arg_id),
            ));
        }
    }
    iter_class.methods.push(make_method(
        &at,
        "<ctor>",
        ctor_params,
        Type::Void,
        Stmt {
            loc: at.clone(),
            kind: S::Block(ctor_stmts),
        },
    ));

    let iter_closed_ty = named(
        &iter_name,
        all_tparams.iter().cloned().map(Type::Struct).collect(),
    );

    if is_async_iter {
        // Non-suspending async iterator: MoveNext() returns bool, MoveNextAsync() wraps it in ValueTask<bool>!
        let vt_bool = Type::Generic(stdlib::VALUE_TASK.into(), vec![Type::Bool]);
        iter_class.methods.push(make_method(
            &at,
            "#MoveNextSync",
            vec![],
            Type::Bool,
            move_next_body,
        ));
        iter_class.methods.push(make_method(
            &at,
            "MoveNextAsync",
            vec![],
            vt_bool.clone(),
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(expr(
                    &at,
                    E::NewInstance(
                        vt_bool,
                        vec![expr(
                            &at,
                            E::Invoke(Box::new(expr(&at, E::This)), "#MoveNextSync".into(), vec![]),
                        )],
                        vec![],
                    ),
                ))),
            },
        ));
        iter_class.methods.push(make_method(
            &at,
            &getter_name("Current"),
            vec![],
            elem_ty.clone(),
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(this_field(&at, "#current"))),
            },
        ));
        let mut disp_stmts = vec![dispose_body];
        disp_stmts.push(Stmt {
            loc: at.clone(),
            kind: S::Return(Some(member(
                expr(&at, E::TypeName(Type::Task(Box::new(Type::Void)))),
                "CompletedTask",
            ))),
        });
        iter_class.methods.push(make_method(
            &at,
            "DisposeAsync",
            vec![],
            Type::Task(Box::new(Type::Void)),
            Stmt {
                loc: at.clone(),
                kind: S::Block(disp_stmts),
            },
        ));
        if is_enumerable {
            let ret_iface = Type::Generic(stdlib::ASYNC_ITERATOR.into(), vec![elem_ty.clone()]);
            iter_class.methods.push(make_get_enumerator_method(
                &at,
                "GetAsyncEnumerator",
                &iter_closed_ty,
                ret_iface,
                self_ty.is_some(),
                &method.params,
            ));
        }
    } else {
        iter_class.methods.push(make_method(
            &at,
            "MoveNext",
            vec![],
            Type::Bool,
            move_next_body,
        ));
        iter_class.methods.push(make_method(
            &at,
            "Current",
            vec![],
            elem_ty.clone(),
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(this_field(&at, "#current"))),
            },
        ));
        iter_class.methods.push(make_method(
            &at,
            "Dispose",
            vec![],
            Type::Void,
            dispose_body,
        ));
        if is_enumerable {
            let ret_iface = Type::Generic(stdlib::ITERATOR.into(), vec![elem_ty.clone()]);
            iter_class.methods.push(make_get_enumerator_method(
                &at,
                "GetEnumerator",
                &iter_closed_ty,
                ret_iface,
                self_ty.is_some(),
                &method.params,
            ));
        }
    }

    // Rewrite original method to instantiate `#Iter` with zero eager work.
    let mut new_args = Vec::new();
    if self_ty.is_some() {
        new_args.push(expr(&at, E::This));
    }
    for (p_loc, _, p_name) in &method.params {
        new_args.push(name(p_loc, p_name));
    }
    method.is_async = false;
    method.body = Stmt {
        loc: at.clone(),
        kind: S::Return(Some(expr(
            &at,
            E::NewInstance(iter_closed_ty, new_args, vec![]),
        ))),
    };

    Ok(iter_class)
}

fn lower_async_channel_iterator(
    class_name: &str,
    class_tparams: &[String],
    class_rules: &[ParameterRule],
    method: &mut Method,
    elem_ty: Type,
    is_enumerable: bool,
    serial: usize,
) -> Result<Class> {
    let at = method.loc.clone();
    let iter_name = format!("{class_name}#lambda{serial}#iter");
    let all_tparams: Vec<String> = class_tparams
        .iter()
        .chain(&method.type_params)
        .cloned()
        .collect();
    let all_rules: Vec<ParameterRule> = class_rules.iter().chain(&method.rules).cloned().collect();

    let self_ty = if method.instance {
        let owner_base = crate::ast::struct_owner(class_name).unwrap_or_else(|| class_name.into());
        Some(named(
            &owner_base,
            class_tparams.iter().cloned().map(Type::Struct).collect(),
        ))
    } else {
        None
    };

    let ch_ty = Type::Generic(stdlib::CHANNEL.into(), vec![elem_ty.clone()]);
    let reader_ty = Type::Generic(stdlib::CHANNEL_READER.into(), vec![elem_ty.clone()]);
    let writer_ty = Type::Generic(stdlib::CHANNEL_WRITER.into(), vec![elem_ty.clone()]);
    let cts_ty = Type::Class(stdlib::TOKEN_SOURCE.into());
    let token_ty = Type::Class(stdlib::TOKEN.into());
    let task_void = Type::Task(Box::new(Type::Void));
    let vt_bool = Type::Generic(stdlib::VALUE_TASK.into(), vec![Type::Bool]);

    let mut iter_class = class(&at, iter_name.clone());
    iter_class.type_params = all_tparams.clone();
    iter_class.rules = all_rules;

    if is_enumerable {
        iter_class.interfaces.push((
            at.clone(),
            Type::Generic(stdlib::ASYNC_SEQUENCE.into(), vec![elem_ty.clone()]),
        ));
    }
    iter_class.interfaces.push((
        at.clone(),
        Type::Generic(stdlib::ASYNC_ITERATOR.into(), vec![elem_ty.clone()]),
    ));
    iter_class
        .interfaces
        .push((at.clone(), Type::Class(stdlib::ASYNC_DISPOSABLE.into())));

    iter_class
        .fields
        .push(field(&at, "#state".into(), Type::Int));
    iter_class
        .fields
        .push(field(&at, "#current".into(), elem_ty.clone()));
    iter_class
        .fields
        .push(field(&at, "#need_pop".into(), Type::Bool));
    iter_class
        .fields
        .push(field(&at, "#reader".into(), reader_ty.clone()));
    iter_class
        .fields
        .push(field(&at, "#cts".into(), cts_ty.clone()));
    iter_class
        .fields
        .push(field(&at, "#producer".into(), task_void.clone()));
    if let Some(st) = &self_ty {
        iter_class
            .fields
            .push(field(&at, "#self".into(), st.clone()));
    }
    for (_, p_ty, p_name) in &method.params {
        iter_class
            .fields
            .push(field(&at, format!("#init_{p_name}"), p_ty.clone()));
    }

    // Rewrite `yield return v;` -> `await #writer.WriteAsync(v, #ct);` and `yield break;` -> `return;`
    // inside the producer coroutine.
    let mut producer_body = std::mem::replace(
        &mut method.body,
        Stmt {
            loc: at.clone(),
            kind: S::Empty,
        },
    );
    rewrite_async_producer_yields(&mut producer_body, self_ty.is_some());

    // Wrap producer body in try { try { body } catch (OperationCanceledException) {} } finally { #writer.TryComplete(); }
    let try_inner = Stmt {
        loc: at.clone(),
        kind: S::Try {
            body: Box::new(producer_body),
            catches: vec![Catch {
                loc: at.clone(),
                ty: Some(Type::Class(stdlib::CANCELED.into())),
                name: None,
                body: Stmt {
                    loc: at.clone(),
                    kind: S::Block(vec![]),
                },
            }],
            finally: None,
        },
    };
    let complete_writer = Stmt {
        loc: at.clone(),
        kind: S::Expr(expr(
            &at,
            E::Invoke(Box::new(name(&at, "#writer")), "TryComplete".into(), vec![]),
        )),
    };
    let wrapped_producer = Stmt {
        loc: at.clone(),
        kind: S::Try {
            body: Box::new(try_inner),
            catches: vec![],
            finally: Some(Box::new(Stmt {
                loc: at.clone(),
                kind: S::Block(vec![complete_writer]),
            })),
        },
    };

    let mut prod_params = vec![
        (at.clone(), writer_ty, "#writer".into()),
        (at.clone(), token_ty, "#ct".into()),
    ];
    if let Some(st) = &self_ty {
        prod_params.push((at.clone(), st.clone(), "#self_arg".into()));
    }
    for (p_loc, p_ty, p_name) in &method.params {
        prod_params.push((p_loc.clone(), p_ty.clone(), p_name.clone()));
    }
    let mut prod_method = make_method(
        &at,
        "#ProduceAsync",
        prod_params,
        task_void.clone(),
        wrapped_producer,
    );
    prod_method.instance = false;
    prod_method.is_async = true;
    prod_method.access = Access::Private;
    iter_class.methods.push(prod_method);

    // Helper `#EnsureStarted()`
    let mut start_args = vec![
        member(name(&at, "#ch"), "Writer"),
        member(this_field(&at, "#cts"), "Token"),
    ];
    if self_ty.is_some() {
        start_args.push(this_field(&at, "#self"));
    }
    for (_, _, p_name) in &method.params {
        start_args.push(this_field(&at, &format!("#init_{p_name}")));
    }
    let iter_closed_ty = named(
        &iter_name,
        all_tparams.iter().cloned().map(Type::Struct).collect(),
    );
    let create_bounded = {
        let mut c = expr(
            &at,
            E::GenericCall(
                format!("{}.CreateBounded", stdlib::CHANNEL_FACTORY),
                vec![elem_ty.clone()],
                vec![int_lit(&at, 1)],
            ),
        );
        c.qualifier = Some(Qualifier::Type("Channel".into()));
        c
    };
    let start_produce_call = {
        let mut c = expr(
            &at,
            E::Invoke(
                Box::new(expr(&at, E::TypeName(iter_closed_ty.clone()))),
                "#ProduceAsync".into(),
                start_args,
            ),
        );
        if all_tparams.is_empty() {
            c = expr(
                &at,
                E::Call(
                    format!("{iter_name}.#ProduceAsync"),
                    match c.kind {
                        E::Invoke(_, _, a) => a,
                        _ => unreachable!(),
                    },
                ),
            );
            c.qualifier = Some(Qualifier::Type(iter_name.clone().into()));
        }
        c
    };
    let ensure_started_body = Stmt {
        loc: at.clone(),
        kind: S::If(
            expr(
                &at,
                E::Binary(
                    "==".into(),
                    Box::new(this_field(&at, "#state")),
                    Box::new(int_lit(&at, 0)),
                ),
            ),
            Box::new(Stmt {
                loc: at.clone(),
                kind: S::Block(vec![
                    assign_this_field(&at, "#state", int_lit(&at, 1)),
                    assign_this_field(
                        &at,
                        "#cts",
                        expr(&at, E::NewInstance(cts_ty.clone(), vec![], vec![])),
                    ),
                    Stmt {
                        loc: at.clone(),
                        kind: S::Local(Some(ch_ty), "#ch".into(), create_bounded),
                    },
                    assign_this_field(&at, "#reader", member(name(&at, "#ch"), "Reader")),
                    assign_this_field(&at, "#producer", start_produce_call),
                ]),
            }),
            None,
        ),
    };
    let mut ensure_method = make_method(
        &at,
        "#EnsureStarted",
        vec![],
        Type::Void,
        ensure_started_body,
    );
    ensure_method.access = Access::Private;
    iter_class.methods.push(ensure_method);

    // MoveNextAsync():
    // 1. If `#state == -1`, return `new ValueTask<bool>(false)`.
    // 2. `#EnsureStarted()`.
    // 3. If `#need_pop`, pop unread item first (`#reader.TryRead(out #discard)`), `#need_pop = false`.
    // 4. Fast path: if `#reader.TryRead(out #fast)`, `#current = #fast; return new ValueTask<bool>(true);`
    // 5. Slow path: `#need_pop = true; return new ValueTask<bool>(#WaitNextAsync(#reader, #producer));`
    let wait_call = expr(
        &at,
        E::Invoke(
            Box::new(this_field(&at, "#reader")),
            "WaitToReadAsync".into(),
            vec![],
        ),
    );
    let move_next_async_body = Stmt {
        loc: at.clone(),
        kind: S::Block(vec![
            Stmt {
                loc: at.clone(),
                kind: S::If(
                    expr(
                        &at,
                        E::Binary(
                            "==".into(),
                            Box::new(this_field(&at, "#state")),
                            Box::new(int_lit(&at, -1)),
                        ),
                    ),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Return(Some(expr(
                            &at,
                            E::NewInstance(vt_bool.clone(), vec![bool_lit(&at, false)], vec![]),
                        ))),
                    }),
                    None,
                ),
            },
            Stmt {
                loc: at.clone(),
                kind: S::Expr(expr(
                    &at,
                    E::Invoke(
                        Box::new(expr(&at, E::This)),
                        "#EnsureStarted".into(),
                        vec![],
                    ),
                )),
            },
            Stmt {
                loc: at.clone(),
                kind: S::If(
                    this_field(&at, "#need_pop"),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Block(vec![
                            assign_this_field(&at, "#need_pop", bool_lit(&at, false)),
                            Stmt {
                                loc: at.clone(),
                                kind: S::Expr(expr(
                                    &at,
                                    E::Invoke(
                                        Box::new(this_field(&at, "#reader")),
                                        "TryRead".into(),
                                        vec![expr(
                                            &at,
                                            E::OutVar(Some(elem_ty.clone()), "#drop".into()),
                                        )],
                                    ),
                                )),
                            },
                        ]),
                    }),
                    None,
                ),
            },
            Stmt {
                loc: at.clone(),
                kind: S::If(
                    expr(
                        &at,
                        E::Invoke(
                            Box::new(this_field(&at, "#reader")),
                            "TryRead".into(),
                            vec![expr(&at, E::OutVar(Some(elem_ty.clone()), "#fast".into()))],
                        ),
                    ),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Block(vec![
                            assign_this_field(&at, "#current", name(&at, "#fast")),
                            Stmt {
                                loc: at.clone(),
                                kind: S::Return(Some(expr(
                                    &at,
                                    E::NewInstance(
                                        vt_bool.clone(),
                                        vec![bool_lit(&at, true)],
                                        vec![],
                                    ),
                                ))),
                            },
                        ]),
                    }),
                    None,
                ),
            },
            assign_this_field(&at, "#need_pop", bool_lit(&at, true)),
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(expr(
                    &at,
                    E::NewInstance(vt_bool, vec![wait_call], vec![]),
                ))),
            },
        ]),
    };
    iter_class.methods.push(make_method(
        &at,
        "MoveNextAsync",
        vec![],
        Type::Generic(stdlib::VALUE_TASK.into(), vec![Type::Bool]),
        move_next_async_body,
    ));

    // Current getter: if `#need_pop`, pop item into `#current` and clear `#need_pop`.
    let current_getter_body = Stmt {
        loc: at.clone(),
        kind: S::Block(vec![
            Stmt {
                loc: at.clone(),
                kind: S::If(
                    this_field(&at, "#need_pop"),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Block(vec![
                            assign_this_field(&at, "#need_pop", bool_lit(&at, false)),
                            Stmt {
                                loc: at.clone(),
                                kind: S::If(
                                    expr(
                                        &at,
                                        E::Invoke(
                                            Box::new(this_field(&at, "#reader")),
                                            "TryRead".into(),
                                            vec![expr(
                                                &at,
                                                E::OutVar(Some(elem_ty.clone()), "#next".into()),
                                            )],
                                        ),
                                    ),
                                    Box::new(assign_this_field(
                                        &at,
                                        "#current",
                                        name(&at, "#next"),
                                    )),
                                    None,
                                ),
                            },
                        ]),
                    }),
                    None,
                ),
            },
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(this_field(&at, "#current"))),
            },
        ]),
    };
    iter_class.methods.push(make_method(
        &at,
        &getter_name("Current"),
        vec![],
        elem_ty.clone(),
        current_getter_body,
    ));

    // DisposeAsync(): cancel `#cts`, drain any 1 buffered item so producer unblocks, return `#producer`.
    let dispose_async_body = Stmt {
        loc: at.clone(),
        kind: S::Block(vec![
            Stmt {
                loc: at.clone(),
                kind: S::If(
                    expr(
                        &at,
                        E::Binary(
                            "==".into(),
                            Box::new(this_field(&at, "#state")),
                            Box::new(int_lit(&at, 1)),
                        ),
                    ),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Block(vec![
                            assign_this_field(&at, "#state", int_lit(&at, -1)),
                            Stmt {
                                loc: at.clone(),
                                kind: S::Expr(expr(
                                    &at,
                                    E::Invoke(
                                        Box::new(this_field(&at, "#cts")),
                                        "Cancel".into(),
                                        vec![],
                                    ),
                                )),
                            },
                            Stmt {
                                loc: at.clone(),
                                kind: S::Expr(expr(
                                    &at,
                                    E::Invoke(
                                        Box::new(this_field(&at, "#reader")),
                                        "TryRead".into(),
                                        vec![expr(
                                            &at,
                                            E::OutVar(Some(elem_ty.clone()), "#drain".into()),
                                        )],
                                    ),
                                )),
                            },
                            Stmt {
                                loc: at.clone(),
                                kind: S::Return(Some(this_field(&at, "#producer"))),
                            },
                        ]),
                    }),
                    None,
                ),
            },
            assign_this_field(&at, "#state", int_lit(&at, -1)),
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(member(
                    expr(&at, E::TypeName(task_void.clone())),
                    "CompletedTask",
                ))),
            },
        ]),
    };
    iter_class.methods.push(make_method(
        &at,
        "DisposeAsync",
        vec![],
        task_void,
        dispose_async_body,
    ));

    // Constructor
    let mut ctor_params = Vec::new();
    let mut ctor_stmts = vec![assign_this_field(
        &at,
        "#state",
        int_lit(&at, if is_enumerable { -2 } else { 0 }),
    )];
    if let Some(st) = &self_ty {
        ctor_params.push((at.clone(), st.clone(), "#self_in".into()));
        ctor_stmts.push(assign_this_field(&at, "#self", name(&at, "#self_in")));
    }
    for (p_loc, p_ty, p_name) in &method.params {
        let arg_id = format!("#in_{p_name}");
        ctor_params.push((p_loc.clone(), p_ty.clone(), arg_id.clone()));
        ctor_stmts.push(assign_this_field(
            &at,
            &format!("#init_{p_name}"),
            name(&at, &arg_id),
        ));
    }
    iter_class.methods.push(make_method(
        &at,
        "<ctor>",
        ctor_params,
        Type::Void,
        Stmt {
            loc: at.clone(),
            kind: S::Block(ctor_stmts),
        },
    ));

    if is_enumerable {
        let ret_iface = Type::Generic(stdlib::ASYNC_ITERATOR.into(), vec![elem_ty]);
        iter_class.methods.push(make_get_enumerator_method(
            &at,
            "GetAsyncEnumerator",
            &iter_closed_ty,
            ret_iface,
            self_ty.is_some(),
            &method.params,
        ));
    }

    let mut new_args = Vec::new();
    if self_ty.is_some() {
        new_args.push(expr(&at, E::This));
    }
    for (p_loc, _, p_name) in &method.params {
        new_args.push(name(p_loc, p_name));
    }
    method.is_async = false;
    method.body = Stmt {
        loc: at.clone(),
        kind: S::Return(Some(expr(
            &at,
            E::NewInstance(iter_closed_ty, new_args, vec![]),
        ))),
    };

    Ok(iter_class)
}

fn rewrite_async_producer_yields(stmt: &mut Stmt, has_self: bool) {
    if has_self {
        rewrite_this_in_stmt(stmt, "#self_arg", false);
    }
    rewrite_yields_inner(stmt);
}

fn rewrite_yields_inner(stmt: &mut Stmt) {
    let at = stmt.loc.clone();
    match &mut stmt.kind {
        S::YieldReturn(val) => {
            let v = std::mem::replace(val, expr(&at, E::Null));
            stmt.kind = S::Expr(expr(
                &at,
                E::Unary(
                    "await".into(),
                    Box::new(expr(
                        &at,
                        E::Invoke(
                            Box::new(name(&at, "#writer")),
                            "WriteAsync".into(),
                            vec![v, name(&at, "#ct")],
                        ),
                    )),
                ),
            ));
        }
        S::YieldBreak => {
            stmt.kind = S::Return(None);
        }
        S::Block(items) => {
            for s in items {
                rewrite_yields_inner(s);
            }
        }
        S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => rewrite_yields_inner(b),
        S::If(_, y, n) => {
            rewrite_yields_inner(y);
            if let Some(no) = n {
                rewrite_yields_inner(no);
            }
        }
        S::While(_, b) | S::Do(_, b) | S::ForEach(_, _, _, b) => rewrite_yields_inner(b),
        S::For(init, _, _, b) => {
            if let Some(i) = init {
                rewrite_yields_inner(i);
            }
            rewrite_yields_inner(b);
        }
        S::Try {
            body,
            catches,
            finally,
        } => {
            rewrite_yields_inner(body);
            for c in catches {
                rewrite_yields_inner(&mut c.body);
            }
            if let Some(f) = finally {
                rewrite_yields_inner(f);
            }
        }
        _ => {}
    }
}

fn rewrite_this_in_expr(e: &mut Expr, replacement: &str, on_this_field: bool) {
    match &mut e.kind {
        E::This => {
            if on_this_field {
                *e = this_field(&e.loc, replacement);
            } else {
                e.kind = E::Name(replacement.into());
            }
        }
        E::Lambda(_) => {}
        E::Unary(_, x)
        | E::Group(x)
        | E::Cast(_, x)
        | E::As(x, _)
        | E::Member(x, _)
        | E::ByRef(x, _)
        | E::InRef(x)
        | E::Throw(x)
        | E::Increment(x, ..)
        | E::Present(_, x)
        | E::Position(x, ..)
        | E::Capture(_, _, x)
        | E::NameOf(x, _) => rewrite_this_in_expr(x, replacement, on_this_field),
        E::Binary(_, a, b)
        | E::Assign(a, _, b)
        | E::Index(a, b)
        | E::Pattern(_, a, b)
        | E::Bind(_, a, b, _)
        | E::Guard(_, a, b) => {
            rewrite_this_in_expr(a, replacement, on_this_field);
            rewrite_this_in_expr(b, replacement, on_this_field);
        }
        E::Cell(base, indices) => {
            rewrite_this_in_expr(base, replacement, on_this_field);
            for index in indices {
                rewrite_this_in_expr(index, replacement, on_this_field);
            }
        }
        E::Choice(a, b, c) => {
            rewrite_this_in_expr(a, replacement, on_this_field);
            rewrite_this_in_expr(b, replacement, on_this_field);
            rewrite_this_in_expr(c, replacement, on_this_field);
        }
        E::Call(_, args) | E::GenericCall(_, _, args) | E::Sequence(args) => {
            for a in args {
                rewrite_this_in_expr(a, replacement, on_this_field);
            }
        }
        E::Invoke(recv, _, args) | E::GenericInvoke(recv, _, _, args) => {
            rewrite_this_in_expr(recv, replacement, on_this_field);
            for a in args {
                rewrite_this_in_expr(a, replacement, on_this_field);
            }
        }
        E::NewInstance(_, args, fields) | E::TargetNew(args, fields, None) => {
            for a in args {
                rewrite_this_in_expr(a, replacement, on_this_field);
            }
            for (_, v) in fields {
                rewrite_this_in_expr(v, replacement, on_this_field);
            }
        }
        E::TargetNew(args, fields, Some(inits)) => {
            for a in args {
                rewrite_this_in_expr(a, replacement, on_this_field);
            }
            for (_, v) in fields {
                rewrite_this_in_expr(v, replacement, on_this_field);
            }
            for a in inits.entries.iter_mut().flatten() {
                rewrite_this_in_expr(a, replacement, on_this_field);
            }
        }
        E::CollectionInit(base, inits) => {
            rewrite_this_in_expr(base, replacement, on_this_field);
            for a in inits.entries.iter_mut().flatten() {
                rewrite_this_in_expr(a, replacement, on_this_field);
            }
        }
        E::With(base, fields) => {
            rewrite_this_in_expr(base, replacement, on_this_field);
            for (_, v) in fields {
                rewrite_this_in_expr(v, replacement, on_this_field);
            }
        }
        E::NewArray(_, len, items) => {
            if let Some(l) = len {
                rewrite_this_in_expr(l, replacement, on_this_field);
            }
            for i in items {
                rewrite_this_in_expr(i, replacement, on_this_field);
            }
        }
        E::NewMatrix(_, extents, values) | E::SizedInit(_, extents, values, _) => {
            for v in extents.iter_mut().chain(values) {
                rewrite_this_in_expr(v, replacement, on_this_field);
            }
        }
        E::StackAlloc(_, n) => rewrite_this_in_expr(n, replacement, on_this_field),
        E::Switch(arms, def) => {
            for (p, v) in arms {
                rewrite_this_in_expr(p, replacement, on_this_field);
                rewrite_this_in_expr(v, replacement, on_this_field);
            }
            if let Some(d) = def {
                rewrite_this_in_expr(d, replacement, on_this_field);
            }
        }
        E::Property(fields, test, _) => {
            for (_, v) in fields {
                rewrite_this_in_expr(v, replacement, on_this_field);
            }
            rewrite_this_in_expr(test, replacement, on_this_field);
        }
        _ => {}
    }
}

fn rewrite_this_in_stmt(stmt: &mut Stmt, replacement: &str, on_this_field: bool) {
    match &mut stmt.kind {
        S::Expr(e) | S::Return(Some(e)) | S::YieldReturn(e) | S::Throw(Some(e)) => {
            rewrite_this_in_expr(e, replacement, on_this_field);
        }
        S::Local(_, _, e) | S::Using(_, _, e, _) | S::Const(_, _, e) => {
            rewrite_this_in_expr(e, replacement, on_this_field);
        }
        S::Block(items) => {
            for s in items {
                rewrite_this_in_stmt(s, replacement, on_this_field);
            }
        }
        S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => {
            rewrite_this_in_stmt(b, replacement, on_this_field);
        }
        S::If(c, y, n) => {
            rewrite_this_in_expr(c, replacement, on_this_field);
            rewrite_this_in_stmt(y, replacement, on_this_field);
            if let Some(no) = n {
                rewrite_this_in_stmt(no, replacement, on_this_field);
            }
        }
        S::While(c, b) | S::Do(c, b) => {
            rewrite_this_in_expr(c, replacement, on_this_field);
            rewrite_this_in_stmt(b, replacement, on_this_field);
        }
        S::ForEach(_, _, src, b) => {
            rewrite_this_in_expr(src, replacement, on_this_field);
            rewrite_this_in_stmt(b, replacement, on_this_field);
        }
        S::For(init, c, st, b) => {
            if let Some(i) = init {
                rewrite_this_in_stmt(i, replacement, on_this_field);
            }
            if let Some(cond) = c {
                rewrite_this_in_expr(cond, replacement, on_this_field);
            }
            if let Some(step) = st {
                rewrite_this_in_expr(step, replacement, on_this_field);
            }
            rewrite_this_in_stmt(b, replacement, on_this_field);
        }
        S::Try {
            body,
            catches,
            finally,
        } => {
            rewrite_this_in_stmt(body, replacement, on_this_field);
            for c in catches {
                rewrite_this_in_stmt(&mut c.body, replacement, on_this_field);
            }
            if let Some(f) = finally {
                rewrite_this_in_stmt(f, replacement, on_this_field);
            }
        }
        _ => {}
    }
}

struct LoopTargets {
    continue_state: i32,
    break_state: i32,
    finally_depth: usize,
}

#[derive(Clone)]
struct FinallyRegion {
    flag_field: String,
    cleanup: Stmt,
}

struct SyncStateCompiler {
    fields: Vec<ClassField>,
    param_map: HashMap<String, String>,
    scopes: Vec<HashMap<String, String>>,
    local_counter: usize,
    blocks: Vec<Vec<Stmt>>,
    cur_state: usize,
    loops: Vec<LoopTargets>,
    active_finally: Vec<FinallyRegion>,
    all_finally: Vec<FinallyRegion>,
    has_self: bool,
}

impl SyncStateCompiler {
    fn new(_at: &Loc, _elem_ty: &Type, has_self: bool) -> Self {
        Self {
            fields: vec![],
            param_map: HashMap::new(),
            scopes: vec![HashMap::new()],
            local_counter: 0,
            blocks: vec![vec![]],
            cur_state: 0,
            loops: vec![],
            active_finally: vec![],
            all_finally: vec![],
            has_self,
        }
    }

    fn alloc_state(&mut self) -> usize {
        let id = self.blocks.len();
        self.blocks.push(vec![]);
        id
    }

    fn push_stmt(&mut self, s: Stmt) {
        self.blocks[self.cur_state].push(s);
    }

    fn goto_state(&mut self, at: &Loc, target: i32) {
        self.push_stmt(assign_this_field(at, "#state", int_lit(at, target)));
        self.push_stmt(Stmt {
            loc: at.clone(),
            kind: S::Continue,
        });
    }

    fn declare_hoisted(&mut self, at: &Loc, src_name: &str, ty: Type) -> String {
        let id = self.local_counter;
        self.local_counter += 1;
        let field_name = format!("#loc{id}_{src_name}");
        self.fields.push(field(at, field_name.clone(), ty));
        self.scopes
            .last_mut()
            .unwrap()
            .insert(src_name.to_owned(), field_name.clone());
        field_name
    }

    fn resolve_var(&self, var_name: &str) -> Option<&str> {
        for scope in self.scopes.iter().rev() {
            if let Some(f) = scope.get(var_name) {
                return Some(f.as_str());
            }
        }
        self.param_map.get(var_name).map(String::as_str)
    }

    fn rewrite_expr(&mut self, e: &mut Expr) {
        let at = e.loc.clone();
        match &mut e.kind {
            E::This if self.has_self => {
                e.kind = this_field(&at, "#self").kind;
            }
            E::Name(id) => {
                if let Some(fld) = self.resolve_var(id).map(str::to_owned) {
                    // Preserve the argument label when replacing a local.
                    e.kind = this_field(&at, &fld).kind;
                }
            }
            E::OutVar(_, id) if matches!(e.qualifier, Some(Qualifier::OutCell(_))) => {
                // The iterator and each escaping delegate share the cell.
                // Replacing its field on a later MoveNext must leave an
                // earlier delegate's cell alive.
                let Some(Qualifier::OutCell(cell)) = e.qualifier.take() else {
                    unreachable!()
                };
                let fld = self.declare_hoisted(&at, id, *cell.clone());
                let init = expr(
                    &at,
                    E::NewInstance(
                        *cell,
                        vec![],
                        vec![("Value".into(), expr(&at, E::Default(None)))],
                    ),
                );
                let dst = this_field(&at, &fld);
                let owner = expr(&at, E::Assign(Box::new(dst), "=".into(), Box::new(init)));
                e.kind = E::ByRef(Box::new(member(owner, "Value")), true);
            }
            E::OutVar(Some(ty), id) if id != "_" && !id.starts_with("#discard") => {
                let fld = self.declare_hoisted(&at, id, ty.clone());
                *e = expr(&at, E::ByRef(Box::new(this_field(&at, &fld)), true));
            }
            E::Capture(Some(ty), id, inner) => {
                self.rewrite_expr(inner);
                if id != "_" {
                    let _ = self.declare_hoisted(&at, id, ty.clone());
                }
            }
            E::Lambda(l) => {
                // Rewrite hoisted variables inside nested lambdas only if not shadowed by lambda params.
                let shadowed: HashSet<&str> = l.params.iter().map(|(_, _, n)| n.as_str()).collect();
                self.rewrite_lambda_stmt(&mut l.body, &shadowed);
            }
            E::Unary(_, x)
            | E::Group(x)
            | E::Cast(_, x)
            | E::As(x, _)
            | E::Member(x, _)
            | E::ByRef(x, _)
            | E::InRef(x)
            | E::Throw(x)
            | E::Increment(x, ..)
            | E::Present(_, x)
            | E::Position(x, ..)
            | E::Capture(None, _, x)
            | E::NameOf(x, _) => self.rewrite_expr(x),
            E::Binary(_, a, b)
            | E::Assign(a, _, b)
            | E::Index(a, b)
            | E::Pattern(_, a, b)
            | E::Bind(_, a, b, _)
            | E::Guard(_, a, b) => {
                self.rewrite_expr(a);
                self.rewrite_expr(b);
            }
            E::Cell(base, indices) => {
                self.rewrite_expr(base);
                for index in indices {
                    self.rewrite_expr(index);
                }
            }
            E::Choice(a, b, c) => {
                self.rewrite_expr(a);
                self.rewrite_expr(b);
                self.rewrite_expr(c);
            }
            E::Call(_, args) | E::GenericCall(_, _, args) | E::Sequence(args) => {
                for a in args {
                    self.rewrite_expr(a);
                }
            }
            E::Invoke(recv, _, args) | E::GenericInvoke(recv, _, _, args) => {
                self.rewrite_expr(recv);
                for a in args {
                    self.rewrite_expr(a);
                }
            }
            E::NewInstance(_, args, fields) | E::TargetNew(args, fields, None) => {
                for a in args {
                    self.rewrite_expr(a);
                }
                for (_, v) in fields {
                    self.rewrite_expr(v);
                }
            }
            E::TargetNew(args, fields, Some(inits)) => {
                for a in args {
                    self.rewrite_expr(a);
                }
                for (_, v) in fields {
                    self.rewrite_expr(v);
                }
                for a in inits.entries.iter_mut().flatten() {
                    self.rewrite_expr(a);
                }
            }
            E::CollectionInit(base, inits) => {
                self.rewrite_expr(base);
                for a in inits.entries.iter_mut().flatten() {
                    self.rewrite_expr(a);
                }
            }
            E::With(base, fields) => {
                self.rewrite_expr(base);
                for (_, v) in fields {
                    self.rewrite_expr(v);
                }
            }
            E::NewArray(_, len, items) => {
                if let Some(l) = len {
                    self.rewrite_expr(l);
                }
                for i in items {
                    self.rewrite_expr(i);
                }
            }
            E::NewMatrix(_, extents, values) | E::SizedInit(_, extents, values, _) => {
                for v in extents.iter_mut().chain(values) {
                    self.rewrite_expr(v);
                }
            }
            E::StackAlloc(_, n) => self.rewrite_expr(n),
            E::Switch(arms, def) => {
                for (p, v) in arms {
                    self.rewrite_expr(p);
                    self.rewrite_expr(v);
                }
                if let Some(d) = def {
                    self.rewrite_expr(d);
                }
            }
            E::Property(fields, test, _) => {
                for (_, v) in fields {
                    self.rewrite_expr(v);
                }
                self.rewrite_expr(test);
            }
            _ => {}
        }
    }

    fn rewrite_lambda_stmt(&mut self, stmt: &mut Stmt, shadowed: &HashSet<&str>) {
        let _ = (stmt, shadowed);
    }

    fn compile_root(&mut self, body: &Stmt) -> Result<()> {
        self.compile_stmt(body)?;
        let at = &body.loc;
        self.emit_unwind_finally(at, 0);
        self.push_stmt(assign_this_field(at, "#state", int_lit(at, -1)));
        self.push_stmt(Stmt {
            loc: at.clone(),
            kind: S::Return(Some(bool_lit(at, false))),
        });
        Ok(())
    }

    fn enter_finally(&mut self, at: &Loc, cleanup: Stmt) {
        let flag = format!("#fin{}", self.all_finally.len());
        self.fields.push(field(at, flag.clone(), Type::Bool));
        self.push_stmt(assign_this_field(at, &flag, bool_lit(at, true)));
        let region = FinallyRegion {
            flag_field: flag,
            cleanup,
        };
        self.active_finally.push(region.clone());
        self.all_finally.push(region);
    }

    fn leave_finally(&mut self, at: &Loc) {
        self.emit_unwind_finally(at, self.active_finally.len() - 1);
        self.active_finally.pop();
    }

    fn cleanup(at: &Loc, region: &FinallyRegion) -> Stmt {
        Stmt {
            loc: at.clone(),
            kind: S::If(
                this_field(at, &region.flag_field),
                Box::new(Stmt {
                    loc: at.clone(),
                    kind: S::Block(vec![
                        // Clear before calling user code, even if Dispose throws.
                        assign_this_field(at, &region.flag_field, bool_lit(at, false)),
                        region.cleanup.clone(),
                    ]),
                }),
                None,
            ),
        }
    }

    fn emit_unwind_finally(&mut self, at: &Loc, target_depth: usize) {
        for i in (target_depth..self.active_finally.len()).rev() {
            self.push_stmt(Self::cleanup(at, &self.active_finally[i]));
        }
    }

    fn compile_stmt(&mut self, stmt: &Stmt) -> Result<()> {
        let at = &stmt.loc;
        match &stmt.kind {
            S::Empty => {}
            S::Block(items) => {
                self.scopes.push(HashMap::new());
                for item in items {
                    self.compile_stmt(item)?;
                }
                self.scopes.pop();
            }
            S::Unsafe(inner) => {
                if !stmt_has_yield(inner) {
                    let mut cloned = (**inner).clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(Stmt {
                        loc: at.clone(),
                        kind: S::Unsafe(Box::new(cloned)),
                    });
                } else {
                    bail!(
                        "{at}: error CSXX2015: yield statements cannot appear inside an unsafe block"
                    );
                }
            }
            S::Scoped(inner) => self.compile_stmt(inner)?,
            S::Overflow(checked, inner) => {
                if !stmt_has_yield(inner) {
                    let mut cloned = (**inner).clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(Stmt {
                        loc: at.clone(),
                        kind: S::Overflow(*checked, Box::new(cloned)),
                    });
                } else {
                    self.compile_stmt(inner)?;
                }
            }
            S::Local(ty, id, init) | S::Using(ty, id, init, _) => {
                let Some(ty) = ty.clone() else {
                    bail!(
                        "{at}: error CSXX2003: specify an explicit type for iterator local '{id}'"
                    );
                };
                ensure!(
                    !ty.contains_span_view(),
                    "{at}: error CSXX2028: span or ref struct local '{id}' cannot be declared in an iterator method"
                );
                let mut init = init.clone();
                self.rewrite_expr(&mut init);
                let fld = self.declare_hoisted(at, id, ty);
                self.push_stmt(assign_this_field(at, &fld, init));
            }
            S::Uninitialized(ty, id) => {
                ensure!(
                    !ty.contains_span_view(),
                    "{at}: error CSXX2028: span or ref struct local '{id}' cannot be declared in an iterator method"
                );
                let fld = self.declare_hoisted(at, id, ty.clone());
                self.push_stmt(assign_this_field(
                    at,
                    &fld,
                    expr(at, E::Default(Some(ty.clone()))),
                ));
            }
            S::Const(ty, id, init) => {
                let mut init = init.clone();
                self.rewrite_expr(&mut init);
                let fld = self.declare_hoisted(at, id, ty.clone());
                self.push_stmt(assign_this_field(at, &fld, init));
            }
            S::Expr(e) => {
                let mut e = e.clone();
                self.rewrite_expr(&mut e);
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Expr(e),
                });
            }
            S::Throw(e) => {
                let mut e = e.clone();
                if let Some(inner) = &mut e {
                    self.rewrite_expr(inner);
                }
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Throw(e),
                });
            }
            S::YieldReturn(val) => {
                let mut val = val.clone();
                self.rewrite_expr(&mut val);
                let resume = self.alloc_state();
                self.push_stmt(assign_this_field(at, "#current", val));
                self.push_stmt(assign_this_field(at, "#state", int_lit(at, resume as i32)));
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Return(Some(bool_lit(at, true))),
                });
                self.cur_state = resume;
            }
            S::YieldBreak => {
                self.emit_unwind_finally(at, 0);
                self.push_stmt(assign_this_field(at, "#state", int_lit(at, -1)));
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Return(Some(bool_lit(at, false))),
                });
                let dead = self.alloc_state();
                self.cur_state = dead;
            }
            S::Break => {
                let Some(top) = self.loops.last() else {
                    bail!("{at}: error CSXX2022: no enclosing loop out of which to break");
                };
                let target = top.break_state;
                let depth = top.finally_depth;
                self.emit_unwind_finally(at, depth);
                self.goto_state(at, target);
                let dead = self.alloc_state();
                self.cur_state = dead;
            }
            S::Continue => {
                let Some(top) = self.loops.last() else {
                    bail!("{at}: error CSXX2022: no enclosing loop in which to continue");
                };
                let target = top.continue_state;
                let depth = top.finally_depth;
                self.emit_unwind_finally(at, depth);
                self.goto_state(at, target);
                let dead = self.alloc_state();
                self.cur_state = dead;
            }
            S::If(cond, yes, no) => {
                if !stmt_has_yield(stmt) && self.loops.is_empty() {
                    let mut cloned = stmt.clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(cloned);
                    return Ok(());
                }
                let mut cond = cond.clone();
                self.rewrite_expr(&mut cond);
                let yes_state = self.alloc_state();
                let no_state = self.alloc_state();
                let join_state = self.alloc_state();
                self.push_stmt(assign_this_field(
                    at,
                    "#state",
                    expr(
                        at,
                        E::Choice(
                            Box::new(cond),
                            Box::new(int_lit(at, yes_state as i32)),
                            Box::new(int_lit(at, no_state as i32)),
                        ),
                    ),
                ));
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Continue,
                });

                self.cur_state = yes_state;
                self.compile_stmt(yes)?;
                self.goto_state(at, join_state as i32);

                self.cur_state = no_state;
                if let Some(no) = no {
                    self.compile_stmt(no)?;
                }
                self.goto_state(at, join_state as i32);

                self.cur_state = join_state;
            }
            S::While(cond, body) => {
                if !stmt_has_yield(body) {
                    let mut cloned = stmt.clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(cloned);
                    return Ok(());
                }
                let head_state = self.alloc_state();
                let body_state = self.alloc_state();
                let exit_state = self.alloc_state();
                self.goto_state(at, head_state as i32);

                self.cur_state = head_state;
                let mut cond = cond.clone();
                self.rewrite_expr(&mut cond);
                self.push_stmt(assign_this_field(
                    at,
                    "#state",
                    expr(
                        at,
                        E::Choice(
                            Box::new(cond),
                            Box::new(int_lit(at, body_state as i32)),
                            Box::new(int_lit(at, exit_state as i32)),
                        ),
                    ),
                ));
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Continue,
                });

                self.loops.push(LoopTargets {
                    continue_state: head_state as i32,
                    break_state: exit_state as i32,
                    finally_depth: self.active_finally.len(),
                });
                self.cur_state = body_state;
                self.compile_stmt(body)?;
                self.goto_state(at, head_state as i32);
                self.loops.pop();

                self.cur_state = exit_state;
            }
            S::Do(cond, body) => {
                if !stmt_has_yield(body) {
                    let mut cloned = stmt.clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(cloned);
                    return Ok(());
                }
                let body_state = self.alloc_state();
                let cond_state = self.alloc_state();
                let exit_state = self.alloc_state();
                self.goto_state(at, body_state as i32);

                self.loops.push(LoopTargets {
                    continue_state: cond_state as i32,
                    break_state: exit_state as i32,
                    finally_depth: self.active_finally.len(),
                });
                self.cur_state = body_state;
                self.compile_stmt(body)?;
                self.goto_state(at, cond_state as i32);
                self.loops.pop();

                self.cur_state = cond_state;
                let mut cond = cond.clone();
                self.rewrite_expr(&mut cond);
                self.push_stmt(assign_this_field(
                    at,
                    "#state",
                    expr(
                        at,
                        E::Choice(
                            Box::new(cond),
                            Box::new(int_lit(at, body_state as i32)),
                            Box::new(int_lit(at, exit_state as i32)),
                        ),
                    ),
                ));
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Continue,
                });

                self.cur_state = exit_state;
            }
            S::For(init, cond, step, body) => {
                if !stmt_has_yield(body) {
                    let mut cloned = stmt.clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(cloned);
                    return Ok(());
                }
                self.scopes.push(HashMap::new());
                if let Some(i) = init {
                    self.compile_stmt(i)?;
                }
                let head_state = self.alloc_state();
                let body_state = self.alloc_state();
                let step_state = self.alloc_state();
                let exit_state = self.alloc_state();
                self.goto_state(at, head_state as i32);

                self.cur_state = head_state;
                if let Some(c) = cond {
                    let mut c = c.clone();
                    self.rewrite_expr(&mut c);
                    self.push_stmt(assign_this_field(
                        at,
                        "#state",
                        expr(
                            at,
                            E::Choice(
                                Box::new(c),
                                Box::new(int_lit(at, body_state as i32)),
                                Box::new(int_lit(at, exit_state as i32)),
                            ),
                        ),
                    ));
                    self.push_stmt(Stmt {
                        loc: at.clone(),
                        kind: S::Continue,
                    });
                } else {
                    self.goto_state(at, body_state as i32);
                }

                self.loops.push(LoopTargets {
                    continue_state: step_state as i32,
                    break_state: exit_state as i32,
                    finally_depth: self.active_finally.len(),
                });
                self.cur_state = body_state;
                self.compile_stmt(body)?;
                self.goto_state(at, step_state as i32);
                self.loops.pop();

                self.cur_state = step_state;
                if let Some(st) = step {
                    let mut st = st.clone();
                    self.rewrite_expr(&mut st);
                    self.push_stmt(Stmt {
                        loc: at.clone(),
                        kind: S::Expr(st),
                    });
                }
                self.goto_state(at, head_state as i32);
                self.scopes.pop();

                self.cur_state = exit_state;
            }
            S::ForEach(elem_ty, id, source, body) => {
                if !stmt_has_yield(body) {
                    let mut cloned = stmt.clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(cloned);
                    return Ok(());
                }
                let Some(item_ty) = elem_ty.clone() else {
                    bail!(
                        "{at}: error CSXX2003: specify an explicit element type for foreach variable '{id}' in iterator"
                    );
                };
                // Lower yielding foreach via Enumerable.ToArray / IEnumerable<T>.GetEnumerator():
                let seq_ty = Type::Generic(stdlib::SEQUENCE.into(), vec![item_ty.clone()]);
                let enum_ty = Type::Generic(stdlib::ITERATOR.into(), vec![item_ty.clone()]);
                let mut src = source.clone();
                self.rewrite_expr(&mut src);
                let enum_field = self.declare_hoisted(at, "#fe_enum", enum_ty);
                let get_enum = expr(
                    at,
                    E::Invoke(
                        Box::new(expr(at, E::Cast(seq_ty, Box::new(src)))),
                        "GetEnumerator".into(),
                        vec![],
                    ),
                );
                self.push_stmt(assign_this_field(at, &enum_field, get_enum));
                // A suspended foreach owns its cursor until normal completion,
                // break, yield break, failure or disposal by the consumer.
                let close = expr(
                    at,
                    E::Invoke(
                        Box::new(this_field(at, &enum_field)),
                        "Dispose".into(),
                        vec![],
                    ),
                );
                self.enter_finally(
                    at,
                    Stmt {
                        loc: at.clone(),
                        kind: S::Expr(close),
                    },
                );

                self.scopes.push(HashMap::new());
                let elem_field = self.declare_hoisted(at, id, item_ty);
                let head_state = self.alloc_state();
                let body_state = self.alloc_state();
                let exit_state = self.alloc_state();
                self.goto_state(at, head_state as i32);

                self.cur_state = head_state;
                let move_next = expr(
                    at,
                    E::Invoke(
                        Box::new(this_field(at, &enum_field)),
                        "MoveNext".into(),
                        vec![],
                    ),
                );
                self.push_stmt(assign_this_field(
                    at,
                    "#state",
                    expr(
                        at,
                        E::Choice(
                            Box::new(move_next),
                            Box::new(int_lit(at, body_state as i32)),
                            Box::new(int_lit(at, exit_state as i32)),
                        ),
                    ),
                ));
                self.push_stmt(Stmt {
                    loc: at.clone(),
                    kind: S::Continue,
                });

                self.loops.push(LoopTargets {
                    continue_state: head_state as i32,
                    break_state: exit_state as i32,
                    finally_depth: self.active_finally.len(),
                });
                self.cur_state = body_state;
                let cur_val = expr(
                    at,
                    E::Invoke(
                        Box::new(this_field(at, &enum_field)),
                        "Current".into(),
                        vec![],
                    ),
                );
                self.push_stmt(assign_this_field(at, &elem_field, cur_val));
                self.compile_stmt(body)?;
                self.goto_state(at, head_state as i32);
                self.loops.pop();
                self.scopes.pop();

                self.cur_state = exit_state;
                self.leave_finally(at);
            }
            S::Try {
                body,
                catches: _,
                finally,
            } => {
                if !stmt_has_yield(stmt) {
                    let mut cloned = stmt.clone();
                    self.rewrite_non_yielding_stmt(&mut cloned)?;
                    self.push_stmt(cloned);
                    return Ok(());
                }
                if let Some(fin) = finally {
                    let mut fin_stmt = (**fin).clone();
                    self.rewrite_non_yielding_stmt(&mut fin_stmt)?;
                    self.enter_finally(at, fin_stmt);
                    self.compile_stmt(body)?;
                    self.leave_finally(at);
                } else {
                    self.compile_stmt(body)?;
                }
            }
            S::Return(_) => unreachable!("checked by check_no_value_return"),
        }
        Ok(())
    }

    fn rewrite_non_yielding_stmt(&mut self, stmt: &mut Stmt) -> Result<()> {
        match &mut stmt.kind {
            S::Block(items) => {
                self.scopes.push(HashMap::new());
                for s in items {
                    self.rewrite_non_yielding_stmt(s)?;
                }
                self.scopes.pop();
            }
            S::Unsafe(b) | S::Scoped(b) | S::Overflow(_, b) => self.rewrite_non_yielding_stmt(b)?,
            S::Local(ty, id, init) | S::Using(ty, id, init, _) => {
                self.rewrite_expr(init);
                if let Some(t) = ty.clone()
                    && !t.contains_span_view()
                {
                    let fld = self.declare_hoisted(&stmt.loc, id, t);
                    let rhs = std::mem::replace(init, expr(&stmt.loc, E::Null));
                    *stmt = assign_this_field(&stmt.loc, &fld, rhs);
                }
            }
            S::Const(_, _, init) => self.rewrite_expr(init),
            S::Expr(e) | S::Throw(Some(e)) => self.rewrite_expr(e),
            S::If(c, y, n) => {
                self.rewrite_expr(c);
                self.rewrite_non_yielding_stmt(y)?;
                if let Some(no) = n {
                    self.rewrite_non_yielding_stmt(no)?;
                }
            }
            S::While(c, b) | S::Do(c, b) => {
                self.rewrite_expr(c);
                self.rewrite_non_yielding_stmt(b)?;
            }
            S::ForEach(_, id, src, b) => {
                self.rewrite_expr(src);
                self.scopes.push(HashMap::new());
                let _ = id;
                self.rewrite_non_yielding_stmt(b)?;
                self.scopes.pop();
            }
            S::For(init, c, st, b) => {
                self.scopes.push(HashMap::new());
                if let Some(i) = init {
                    self.rewrite_non_yielding_stmt(i)?;
                }
                if let Some(cond) = c {
                    self.rewrite_expr(cond);
                }
                if let Some(step) = st {
                    self.rewrite_expr(step);
                }
                self.rewrite_non_yielding_stmt(b)?;
                self.scopes.pop();
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                self.rewrite_non_yielding_stmt(body)?;
                for c in catches {
                    self.rewrite_non_yielding_stmt(&mut c.body)?;
                }
                if let Some(f) = finally {
                    self.rewrite_non_yielding_stmt(f)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn finish_move_next(&mut self, at: &Loc) -> Stmt {
        let mut loop_body = Vec::new();
        // If state < 0 (e.g. -1 finished or -2 unstarted), return false immediately.
        loop_body.push(Stmt {
            loc: at.clone(),
            kind: S::If(
                expr(
                    at,
                    E::Binary(
                        "<".into(),
                        Box::new(this_field(at, "#state")),
                        Box::new(int_lit(at, 0)),
                    ),
                ),
                Box::new(Stmt {
                    loc: at.clone(),
                    kind: S::Return(Some(bool_lit(at, false))),
                }),
                None,
            ),
        });
        for (idx, stmts) in self.blocks.drain(..).enumerate() {
            if stmts.is_empty() {
                continue;
            }
            loop_body.push(Stmt {
                loc: at.clone(),
                kind: S::If(
                    expr(
                        at,
                        E::Binary(
                            "==".into(),
                            Box::new(this_field(at, "#state")),
                            Box::new(int_lit(at, idx as i32)),
                        ),
                    ),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Block(stmts),
                    }),
                    None,
                ),
            });
        }
        loop_body.push(Stmt {
            loc: at.clone(),
            kind: S::Return(Some(bool_lit(at, false))),
        });
        let body = Stmt {
            loc: at.clone(),
            kind: S::While(
                bool_lit(at, true),
                Box::new(Stmt {
                    loc: at.clone(),
                    kind: S::Block(loop_body),
                }),
            ),
        };
        if self.all_finally.is_empty() {
            return body;
        }
        // A failing MoveNext must unwind before returning to a manual caller.
        // A normal yield suspends and keeps every active region alive.
        Stmt {
            loc: at.clone(),
            kind: S::Try {
                body: Box::new(body),
                catches: vec![Catch {
                    loc: at.clone(),
                    ty: None,
                    name: None,
                    body: Stmt {
                        loc: at.clone(),
                        kind: S::Block(vec![
                            self.finish_dispose(at),
                            Stmt {
                                loc: at.clone(),
                                kind: S::Throw(None),
                            },
                        ]),
                    },
                }],
                finally: None,
            },
        }
    }

    fn finish_dispose(&self, at: &Loc) -> Stmt {
        let mut stmts = vec![assign_this_field(at, "#state", int_lit(at, -1))];
        // Protect each outer region from exceptions in an inner cleanup.
        if let Some(unwind) = self
            .all_finally
            .iter()
            .map(|r| Self::cleanup(at, r))
            .reduce(|outer, inner| Stmt {
                loc: at.clone(),
                kind: S::Try {
                    body: Box::new(inner),
                    catches: vec![],
                    finally: Some(Box::new(outer)),
                },
            })
        {
            stmts.push(unwind);
        }
        Stmt {
            loc: at.clone(),
            kind: S::Block(stmts),
        }
    }
}

fn int_lit(at: &Loc, n: i32) -> Expr {
    if n < 0 {
        expr(
            at,
            E::Unary("-".into(), Box::new(expr(at, E::Integer((-n).to_string())))),
        )
    } else {
        expr(at, E::Integer(n.to_string()))
    }
}

fn bool_lit(at: &Loc, b: bool) -> Expr {
    expr(at, E::Bool(b))
}

fn this_field(at: &Loc, field_name: &str) -> Expr {
    member(expr(at, E::This), field_name)
}

fn assign_this_field(at: &Loc, field_name: &str, rhs: Expr) -> Stmt {
    Stmt {
        loc: at.clone(),
        kind: S::Expr(expr(
            at,
            E::Assign(
                Box::new(this_field(at, field_name)),
                "=".into(),
                Box::new(rhs),
            ),
        )),
    }
}

fn make_method(
    at: &Loc,
    name_str: &str,
    params: Vec<(Loc, Type, String)>,
    ret: Type,
    body: Stmt,
) -> Method {
    Method {
        hides_base: false,
        overload_priority: 0,
        extension: false,
        contracts: vec![],
        loc: at.clone(),
        name: name_str.into(),
        params,
        param_defaults: vec![],
        param_in: vec![],
        param_scoped: vec![],
        is_params: false,
        ret,
        body,
        type_params: vec![],
        rules: vec![],
        access: Access::Public,
        is_async: false,
        is_partial: false,
        instance: true,
        external: false,
        ffi: None,
        base_args: None,
        this_init: false,
        dispatch: Dispatch::Normal,
        linker_section: None,
        is_panic_handler: false,
        is_fuzz_target: false,
        visit_fields: None,
    }
}

fn make_get_enumerator_method(
    at: &Loc,
    method_name: &str,
    iter_closed_ty: &Type,
    ret_iface: Type,
    has_self: bool,
    params: &[(Loc, Type, String)],
) -> Method {
    let mut clone_args = Vec::new();
    if has_self {
        clone_args.push(this_field(at, "#self"));
    }
    for (_, _, p_name) in params {
        clone_args.push(this_field(at, &format!("#init_{p_name}")));
    }
    let body = Stmt {
        loc: at.clone(),
        kind: S::Block(vec![
            Stmt {
                loc: at.clone(),
                kind: S::If(
                    expr(
                        at,
                        E::Binary(
                            "==".into(),
                            Box::new(this_field(at, "#state")),
                            Box::new(int_lit(at, -2)),
                        ),
                    ),
                    Box::new(Stmt {
                        loc: at.clone(),
                        kind: S::Block(vec![
                            assign_this_field(at, "#state", int_lit(at, 0)),
                            Stmt {
                                loc: at.clone(),
                                kind: S::Return(Some(expr(at, E::This))),
                            },
                        ]),
                    }),
                    None,
                ),
            },
            Stmt {
                loc: at.clone(),
                kind: S::Local(
                    Some(iter_closed_ty.clone()),
                    "#clone".into(),
                    expr(
                        at,
                        E::NewInstance(iter_closed_ty.clone(), clone_args, vec![]),
                    ),
                ),
            },
            Stmt {
                loc: at.clone(),
                kind: S::Expr(expr(
                    at,
                    E::Assign(
                        Box::new(member(name(at, "#clone"), "#state")),
                        "=".into(),
                        Box::new(int_lit(at, 0)),
                    ),
                )),
            },
            Stmt {
                loc: at.clone(),
                kind: S::Return(Some(name(at, "#clone"))),
            },
        ]),
    };
    make_method(at, method_name, vec![], ret_iface, body)
}
