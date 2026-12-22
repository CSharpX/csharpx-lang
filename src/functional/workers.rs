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
}
