//! Convert worker lambdas into compiler-private async entry points. Each
//! argument is either copied by value or backed by independent native storage.
//! No worker may retain a pointer into another task's managed heap.
use super::*;

impl Binding {
    pub(super) fn storage_type(&self, ty: Type) -> Type {
        if self.cell {
            named(if self.shared { "#Shared" } else { "#Cell" }, vec![ty])
        } else {
            ty
        }
    }
}

fn handle(ty: &Type) -> bool {
    matches!(plain(ty), Type::Array(t) | Type::Matrix(t) if t.shareable_element())
        || matches!(plain(ty), Type::Struct(n) if n == stdlib::BYTE_MEMORY)
        || matches!(
            parts(ty),
            Some((
                stdlib::TOKEN
                    | stdlib::TOKEN_SOURCE
                    | stdlib::QUEUE
                    | stdlib::BLOCKING
                    | stdlib::CHANNEL
                    | stdlib::CHANNEL_READER
                    | stdlib::CHANNEL_WRITER,
                _
            ))
        )
}

impl Context<'_> {
    // Preserve the result shape before overload resolution so downstream
    // selectors and worker lambdas see the type yielded by await.
    pub(super) fn task_group(
        &mut self,
        at: &Loc,
        method: &str,
        types: &[Type],
        args: &mut [Expr],
    ) -> Result<Option<Type>> {
        let mut inferred = None;
        let mut known = true;
        let (args, single) = match args {
            [
                Expr {
                    qualifier: Some(Qualifier::Collection),
                    kind: E::NewArray(None, None, items),
                    ..
                },
            ] => (items.as_mut_slice(), false),
            args => {
                let single = args.len() == 1;
                (args, single)
            }
        };
        for arg in args {
            let Some(ty) = self.expr(arg, None)? else {
                known = false;
                continue;
            };
            let mut task = plain(&ty).clone();
            if single && let Some(item) = element(&ty) {
                // Materialize one sequence exactly once at the call site.
                // Null must reach the task binder rather than ToArray.
                if matches!(plain(&item), Type::Task(_))
                    && let Some((
                        kind @ (stdlib::LIST
                        | stdlib::SEQUENCE
                        | stdlib::ORDERED
                        | stdlib::GROUPING),
                        _,
                    )) = parts(&ty)
                {
                    let id = format!("#tasks{}", self.next());
                    let base = name(at, &id);
                    let array = if kind == stdlib::LIST {
                        expr(at, E::Invoke(Box::new(base), "ToArray".into(), vec![]))
                    } else {
                        self.query_call(at, base, &ty, &[], "ToArray", vec![])?.0
                    };
                    let value = std::mem::replace(arg, expr(at, E::Null));
                    *arg = expr(at, E::Guard(id, Box::new(value), Box::new(array)));
                }
                task = plain(&item).clone();
            }
            match task {
                Type::Null => {}
                Type::Task(result) => {
                    inferred = Some(match inferred {
                        Some(previous) if previous != *result => Type::Void,
                        _ => *result,
                    });
                }
                _ => known = false,
            }
        }
        let item = match types {
            [explicit] => explicit.clone(),
            [] if known => inferred.unwrap_or(Type::Void),
            _ => return Ok(None),
        };
        Ok(Some(Type::task_group(method, item)))
    }

    pub(super) fn should_box(&self, at: &Loc, id: &str, b: &mut Binding) -> Result<bool> {
        let usage = self.captures.get(at, id);
        if !usage.captured {
            return Ok(false);
        }
        b.check_capture(at, id)?;
        if !usage.shared {
            return Ok(true);
        }
        let t = b.ty.as_ref().map(plain).ok_or_else(|| {
            anyhow!("{at}: error CSXX2027: specify the type of cross-thread capture '{id}'")
        })?;
        b.shared = true;
        // A binding with no writes or address escapes has a stable value.
        // Put it in the ordinary packet, avoiding an allocation for scalars
        // and a lock plus a fresh byte copy on every string access.
        if !usage.written
            && (t.shareable_element() || *t == Type::String || self.catalog.transferable_value(t))
        {
            return Ok(false);
        }
        let parameter = |ty: &Type| matches!(ty,Type::Struct(n) if self.type_params.contains(n));
        if handle(t) || matches!(t,Type::Array(e)|Type::Matrix(e) if parameter(e)) {
            return Ok(false);
        }
        ensure!(
            t.shareable_element() || *t == Type::String || parameter(t),
            "{at}: error CSXX2027: cannot capture '{id}' of type '{t}' across tasks. Capture a scalar, string, scalar array, cancellation handle, concurrent queue or channel"
        );
        Ok(true)
    }

    pub(super) fn local_worker(
        &mut self,
        at: &Loc,
        lambda: Expr,
        ty: &Type,
    ) -> Result<(Expr, Type)> {
        let (params, result) = builtin_signature(ty).ok_or_else(|| {
            anyhow!("{at}: error CSXX2027: Task.Run expects an Action or a Func<TResult>")
        })?;
        ensure!(
            params.is_empty(),
            "{at}: error CSXX2027: Task.Run requires a parameterless delegate"
        );
        let mut launch = expr(
            at,
            E::Call("System.Threading.Tasks.Task.Run".into(), vec![lambda]),
        );
        let task = self.worker(&mut launch, None, Some(result))?;
        Ok((launch, task))
    }

    pub(super) fn worker(
        &mut self,
        e: &mut Expr,
        expected: Option<&Type>,
        declared: Option<Type>,
    ) -> Result<Type> {
        let at = &e.loc;
        let E::Call(_, mut args) = std::mem::replace(&mut e.kind, E::Null) else {
            unreachable!()
        };
        let arg = args.pop().unwrap();
        let is_async = matches!(arg.qualifier, Some(Qualifier::TaskLambda));
        if let E::Name(local) = &arg.kind {
            let binding = self.vars.get(local).and_then(|b|b.launch.as_deref()).ok_or_else(|| anyhow!(
                "{at}: error CSXX2027: Task.Run needs a local initialized with a single lambda and never reassigned"))?;
            e.kind = binding.0.kind.clone();
            e.qualifier = None;
            return Ok(binding.1.clone());
        }
        let E::Lambda(mut l) = arg.kind else {
            unreachable!()
        };
        ensure!(
            l.params.is_empty(),
            "{at}: error CSXX2027: Task.Run needs a parameterless lambda"
        );
        let mut uses = Uses::default();
        uses.stmt(&l.body);
        ensure!(
            is_async || !uses.awaits,
            "{at}: error CSXX2027: use an async lambda to await inside Task.Run"
        );
        let mut params = Vec::new();
        let mut inputs = Vec::new();
        let mut vars = HashMap::new();
        let owner = Type::Struct(self.owner.to_owned());
        for id in uses.names {
            let Some(b) = self.vars.get(&id) else {
                ensure!(
                    self.catalog.field(&owner, &id).is_none()
                        && !self.catalog.methods(&owner, &id).iter().any(|m| m.instance),
                    "{at}: error CSXX2027: implicit capture of this for '{id}' is not supported across tasks"
                );
                continue;
            };
            ensure!(
                !l.is_static,
                "{at}: error CSXX2027: a static worker cannot capture '{id}'"
            );
            // Read-only and uninitialized bindings skip capture cell creation.
            b.check_capture(at, &id)?;
            ensure!(
                !b.uninitialized,
                "{at}: error CSXX2027: initialize '{id}' at its declaration before capture"
            );
            let ty = b.ty.clone().ok_or_else(|| {
                anyhow!("{at}: error CSXX2027: cannot infer the type of worker capture '{id}'")
            })?;
            ensure!(
                b.shared
                    || (b.readonly
                        && (ty.shareable_element()
                            || ty == Type::String
                            || handle(&ty)
                            || self.catalog.transferable_value(&ty))),
                "{at}: error CSXX2027: cannot capture '{id}' of type '{ty}' across tasks"
            );
            let key = format!("#arg{}", params.len());
            let mut inner = b.clone();
            inner.storage = name(at, &key);
            vars.insert(id, inner);
            params.push((at.clone(), b.storage_type(ty), key));
            inputs.push(b.storage.clone());
        }
        let unique = self.next();
        let mut c = class(at, format!("{}#lambda{unique}#worker", self.owner));
        c.type_params = self.type_params.to_vec();
        c.sealed = false;
        c.static_class = true;
        let target = match expected.map(plain) {
            Some(Type::Task(t)) => Some(*t.clone()),
            _ => None,
        };
        let mut child = Context {
            catalog: self.catalog,
            generated: self.generated,
            serial: self.serial,
            owner: self.owner,
            type_params: self.type_params,
            linq: self.linq,
            in_lambda: true,
            in_iterator: false,
            iterator_item: None,
            forwarding: false,
            overflow: self.overflow,
            probe_budget: self.probe_budget,
            result: target.clone(),
            observed: None,
            vars,
            captures: Captures::default(),
        };
        child.body(&mut l.body, &[])?;
        let mut result = declared.or(child.observed).or(target).unwrap_or(Type::Void);
        if !is_async && let Type::Task(item) = result {
            let S::Return(Some(value)) = l.body.kind else {
                bail!(
                    "{at}: error CSXX2027: use an async worker and await the nested task in the block"
                )
            };
            result = *item;
            l.body.kind = S::Return(Some(expr(at, E::Unary("await".into(), Box::new(value)))));
        }
        if result == Type::Void
            && l.expression
            && let S::Return(Some(value)) = l.body.kind
        {
            l.body.kind = S::Expr(value);
        }
        let task = Type::Task(Box::new(result));
        let mut entry = invoke(at, params, task.clone(), self.closure_body(l.body));
        entry.name = "#run".into();
        entry.instance = false;
        entry.is_async = true;
        c.methods.push(entry);
        let ty = if c.type_params.is_empty() {
            Type::Class(c.name.clone())
        } else {
            named(
                &c.name,
                c.type_params.iter().cloned().map(Type::Struct).collect(),
            )
        };
        *e = expr(
            at,
            E::Invoke(Box::new(expr(at, E::TypeName(ty))), "#run".into(), inputs),
        );
        self.generated.push(c);
        Ok(task)
    }

    pub(super) fn run_scoped(&mut self, e: &mut Expr) -> Result<Type> {
        let at = e.loc.clone();
        let E::Call(_, mut args) = std::mem::replace(&mut e.kind, E::Null) else {
            unreachable!()
        };
        if args.len() == 2 && matches!(&args[1].kind, E::Lambda(l) if l.params.len() == 1) {
            let arg1 = args.pop().unwrap();
            let mut count_expr = args.pop().unwrap();
            self.expr(&mut count_expr, Some(&Type::Int))?;
            let is_async = matches!(arg1.qualifier, Some(Qualifier::TaskLambda));
            let E::Lambda(mut l) = arg1.kind else {
                unreachable!()
            };
            let [(idx_loc, idx_ty_opt, idx_name)] = l.params.as_slice() else {
                unreachable!()
            };
            if let Some(explicit_ty) = idx_ty_opt {
                ensure!(
                    *explicit_ty == Type::Int,
                    "{idx_loc}: error CSXX2027: Task.RunScoped indexed worker parameter must have type 'int', found '{explicit_ty}'"
                );
            }
            let idx_name = idx_name.clone();
            let idx_loc = idx_loc.clone();

            let mut uses = Uses::default();
            uses.stmt(&l.body);
            ensure!(
                is_async || !uses.awaits,
                "{at}: error CSXX2027: use an async lambda to await inside Task.RunScoped"
            );
            let mut params = vec![(idx_loc.clone(), Type::Int, "#idx".into())];
            let mut scope_params = vec![(at.clone(), Type::Int, "#count".into())];
            let mut inputs = vec![count_expr];
            let mut vars = HashMap::new();
            let mut idx_binding = Binding::plain(&idx_loc, "#idx", Some(Type::Int));
            idx_binding.readonly = false;
            vars.insert(idx_name, idx_binding);

            let owner = Type::Struct(self.owner.to_owned());
            for id in uses.names {
                if vars.contains_key(&id) {
                    continue;
                }
                let Some(b) = self.vars.get(&id) else {
                    ensure!(
                        self.catalog.field(&owner, &id).is_none()
                            && !self.catalog.methods(&owner, &id).iter().any(|m| m.instance),
                        "{at}: error CSXX2027: implicit capture of this for '{id}' is not supported across tasks"
                    );
                    continue;
                };
                ensure!(
                    !l.is_static,
                    "{at}: error CSXX2027: a static worker cannot capture '{id}'"
                );
                b.check_capture(&at, &id)?;
                ensure!(
                    !b.uninitialized,
                    "{at}: error CSXX2027: initialize '{id}' at its declaration before capture"
                );
                let ty = b.ty.clone().ok_or_else(|| {
                    anyhow!("{at}: error CSXX2027: cannot infer the type of worker capture '{id}'")
                })?;
                ensure!(
                    b.shared
                        || (b.readonly
                            && (ty.shareable_element()
                                || ty == Type::String
                                || handle(&ty)
                                || self.catalog.transferable_value(&ty))),
                    "{at}: error CSXX2027: cannot capture '{id}' of type '{ty}' across tasks"
                );
                let key = format!("#arg{}", params.len());
                let mut inner = b.clone();
                inner.storage = name(&at, &key);
                vars.insert(id, inner);
                let stored_ty = b.storage_type(ty);
                params.push((at.clone(), stored_ty.clone(), key.clone()));
                scope_params.push((at.clone(), stored_ty, key));
                inputs.push(b.storage.clone());
            }

            let unique = self.next();
            let mut c = class(&at, format!("{}#lambda{unique}#worker", self.owner));
            c.type_params = self.type_params.to_vec();
            c.sealed = false;
            c.static_class = true;
            let mut child = Context {
                catalog: self.catalog,
                generated: self.generated,
                serial: self.serial,
                owner: self.owner,
                type_params: self.type_params,
                linq: self.linq,
                in_lambda: true,
                in_iterator: false,
                iterator_item: None,
                forwarding: false,
                overflow: self.overflow,
                probe_budget: self.probe_budget,
                result: Some(Type::Void),
                observed: None,
                vars,
                captures: Captures::default(),
            };
            child.body(&mut l.body, &[])?;
            if l.expression
                && let S::Return(Some(value)) = l.body.kind
            {
                l.body.kind = S::Expr(value);
            }
            let task_void = Type::Task(Box::new(Type::Void));
            let mut entry = invoke(
                &at,
                params.clone(),
                task_void.clone(),
                self.closure_body(l.body),
            );
            entry.name = "#run".into();
            entry.instance = false;
            entry.is_async = true;
            c.methods.push(entry);

            let worker_class_ty = if c.type_params.is_empty() {
                Type::Class(c.name.clone())
            } else {
                named(
                    &c.name,
                    c.type_params.iter().cloned().map(Type::Struct).collect(),
                )
            };
            let mut run_args = vec![name(&at, "#i")];
            for (_, _, p_name) in &params[1..] {
                run_args.push(name(&at, p_name));
            }
            let spawn_call = expr(
                &at,
                E::Invoke(
                    Box::new(expr(&at, E::TypeName(worker_class_ty.clone()))),
                    "#run".into(),
                    run_args,
                ),
            );
            let mut when_all_call = expr(
                &at,
                E::Call(
                    "System.Threading.Tasks.Task.WhenAll".into(),
                    vec![name(&at, "#tasks")],
                ),
            );
            when_all_call.qualifier = Some(Qualifier::Type("Task".into()));
            let wait_when_all = expr(
                &at,
                E::Invoke(Box::new(when_all_call), "Wait".into(), vec![]),
            );
            let scope_body = Stmt {
                loc: at.clone(),
                kind: S::Block(vec![
                    Stmt {
                        loc: at.clone(),
                        kind: S::If(
                            expr(
                                &at,
                                E::Binary(
                                    "<=".into(),
                                    Box::new(name(&at, "#count")),
                                    Box::new(expr(&at, E::Integer("0".into()))),
                                ),
                            ),
                            Box::new(Stmt {
                                loc: at.clone(),
                                kind: S::Return(None),
                            }),
                            None,
                        ),
                    },
                    Stmt {
                        loc: at.clone(),
                        kind: S::Local(
                            Some(Type::Array(Box::new(task_void.clone()))),
                            "#tasks".into(),
                            expr(
                                &at,
                                E::NewArray(
                                    Some(task_void),
                                    Some(Box::new(name(&at, "#count"))),
                                    vec![],
                                ),
                            ),
                        ),
                    },
                    Stmt {
                        loc: at.clone(),
                        kind: S::For(
                            Some(Box::new(Stmt {
                                loc: at.clone(),
                                kind: S::Local(
                                    Some(Type::Int),
                                    "#i".into(),
                                    expr(&at, E::Integer("0".into())),
                                ),
                            })),
                            Some(expr(
                                &at,
                                E::Binary(
                                    "<".into(),
                                    Box::new(name(&at, "#i")),
                                    Box::new(name(&at, "#count")),
                                ),
                            )),
                            Some(expr(
                                &at,
                                E::Increment(Box::new(name(&at, "#i")), true, false),
                            )),
                            Box::new(Stmt {
                                loc: at.clone(),
                                kind: S::Expr(expr(
                                    &at,
                                    E::Assign(
                                        Box::new(expr(
                                            &at,
                                            E::Index(
                                                Box::new(name(&at, "#tasks")),
                                                Box::new(name(&at, "#i")),
                                            ),
                                        )),
                                        "=".into(),
                                        Box::new(spawn_call),
                                    ),
                                )),
                            }),
                        ),
                    },
                    Stmt {
                        loc: at.clone(),
                        kind: S::Expr(wait_when_all),
                    },
                ]),
            };
            let mut scope_fn = invoke(&at, scope_params, Type::Void, scope_body);
            scope_fn.name = "#scope".into();
            scope_fn.instance = false;
            scope_fn.is_async = false;
            c.methods.push(scope_fn);

            *e = expr(
                &at,
                E::Invoke(
                    Box::new(expr(&at, E::TypeName(worker_class_ty))),
                    "#scope".into(),
                    inputs,
                ),
            );
            self.generated.push(c);
            return Ok(Type::Void);
        }

        // Task.RunScoped(action1, action2, ...)
        let mut tasks = Vec::with_capacity(args.len());
        for arg in args {
            ensure!(
                matches!(arg.kind, E::Lambda(_) | E::Name(_)),
                "{}: error CSXX2027: Task.RunScoped expects parameterless worker lambdas or (int count, Action<int> body)",
                arg.loc
            );
            let arg_loc = arg.loc.clone();
            let mut launch = expr(
                &arg_loc,
                E::Call("System.Threading.Tasks.Task.Run".into(), vec![arg]),
            );
            self.worker(&mut launch, None, Some(Type::Void))?;
            tasks.push(launch);
        }
        let mut when_all = expr(
            &at,
            E::Call("System.Threading.Tasks.Task.WhenAll".into(), tasks),
        );
        when_all.qualifier = Some(Qualifier::Type("Task".into()));
        *e = expr(&at, E::Invoke(Box::new(when_all), "Wait".into(), vec![]));
        Ok(Type::Void)
    }
}
