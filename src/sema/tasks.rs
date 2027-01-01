//! No live mutable object or stack address may cross into another heap.
use super::*;
use crate::hir::Builtin;

fn scalar(ty: &Type) -> bool {
    ty.shareable_element()
        || matches!(ty, Type::Struct(n) if n.starts_with('<') && n.ends_with('>'))
}

pub(super) struct TaskEnv<'a> {
    pub layouts: &'a aggregates::Layouts<'a>,
    pub objects: &'a objects::Members,
    pub contracts: &'a interfaces::Contracts,
    pub expansion: &'a crate::generics::Expansion,
}

fn valid_result(
    layouts: &aggregates::Layouts<'_>,
    ty: &Type,
    visited: &mut HashSet<String>,
) -> bool {
    if ty.span_view() || ty.byte_memory() || matches!(ty, Type::Task(_)) {
        return false;
    }
    if ty.native_buffer() || ty.native_arena() {
        return visited.is_empty();
    }
    if let Type::Array(t) | Type::Matrix(t, _) = ty
        && (t.native_buffer() || t.native_arena())
    {
        return false;
    }
    if ty.numeric()
        || ty.reduced_float()
        || matches!(
            ty,
            Void | Bool
                | Char
                | Type::String
                | Type::Enum(_)
                | Type::Array(_)
                | Type::ArrayBase
                | Type::Matrix(_, _)
                | Type::Class(_)
        )
        || ty.validation_witness()
    {
        return true;
    }
    if let Type::Struct(name) = ty
        && let Some(layout) = layouts.get(name.as_str())
    {
        if !visited.insert(name.clone()) {
            return true;
        }
        return layout
            .fields
            .iter()
            .all(|(_, ft, _)| valid_result(layouts, ft, visited));
    }
    false
}

impl TaskEnv<'_> {
    pub(super) fn allowed(&self, ty: &Type, worker: bool) -> bool {
        self.allowed_inner(ty, worker, &mut HashSet::new())
    }

    fn allowed_inner(&self, ty: &Type, worker: bool, visited: &mut HashSet<String>) -> bool {
        if ty.span_view()
            || (ty.byte_memory()
                && !(worker && matches!(ty, Type::Struct(n) if n == crate::stdlib::BYTE_MEMORY)))
        {
            return false;
        }
        if ty.native_arena() || ty.native_buffer() {
            return visited.is_empty();
        }
        if worker && matches!(ty, Type::Struct(n) if n == crate::stdlib::BYTE_MEMORY) {
            return true;
        }
        if ty.numeric()
            || ty.reduced_float()
            || matches!(ty, Bool | Char | Type::String | Type::Enum(_))
            || matches!(ty, Type::Class(name) if name == crate::stdlib::TOKEN)
            || matches!(ty, Type::Class(name) if crate::stdlib::is_queue(name))
            || ty.validation_witness()
            || self.expansion.is_immutable_payload(ty, &mut HashSet::new())
        {
            return true;
        }
        if worker
            && (ty.shared_cell()
                || matches!(ty, Type::Class(n) if n == crate::stdlib::TOKEN_SOURCE)
                || matches!(ty, Type::Array(t) | Type::Matrix(t, _) if scalar(t)))
        {
            return true;
        }
        if let Type::Struct(name) = ty
            && let Some(layout) = self.layouts.get(name.as_str())
        {
            if !visited.insert(name.clone()) {
                return true;
            }
            return layout
                .fields
                .iter()
                .all(|(_, ft, _)| self.allowed_inner(ft, worker, visited));
        }
        false
    }

    fn allowed_receiver(&self, class: &str) -> bool {
        if let Some(owner) = ast::struct_owner(class) {
            return self.allowed(&Type::Struct(owner), false);
        }
        if self.contracts.is_interface(class) || self.contracts.abstracts.contains(class) {
            return false;
        }
        let Some(fields) = self.objects.get(class) else {
            return false;
        };
        fields.iter().all(|f| {
            matches!(f.setter, ast::Setter::Constructor | ast::Setter::Init)
                && !f.ty.native_buffer()
                && !f.ty.native_arena()
                && self.allowed(&f.ty, true)
        })
    }
}

pub(super) fn validate_cell(class: &ast::Class) -> Result<()> {
    if class.name.starts_with("#Shared<") {
        let ty = &class.fields[0].ty;
        ensure!(
            scalar(ty) || *ty == Type::String,
            "{}: error CSXX2027: unsupported cross-thread capture type '{ty}' after specialization",
            class.loc
        );
    }
    Ok(())
}

pub(super) fn validate_result(
    layouts: &aggregates::Layouts<'_>,
    loc: &Loc,
    ty: &Type,
) -> Result<()> {
    ensure!(
        valid_result(layouts, ty, &mut HashSet::new()),
        "{loc}: error CSXX2024: unsupported task result '{ty}'"
    );
    Ok(())
}

pub(super) fn validate_method(env: &TaskEnv<'_>, method: &Method, class: &str) -> Result<()> {
    if method.is_async {
        let loc = &method.loc;
        ensure!(
            matches!(method.ret, Type::Task(_)),
            "{loc}: error CSXX2024: async methods must return Task or Task<T>"
        );
        validate_result(env.layouts, loc, method.result())?;
        if method.instance {
            ensure!(
                env.allowed_receiver(class),
                "{loc}: error CSXX2024: instance async receiver '{class}' must not contain mutable or non-transferable fields"
            );
        }
        let total = method.params.len() + usize::from(method.instance);
        // Main runs directly on the initial heap. A normal call to Main must
        // still pass the stricter spawn checks below.
        ensure!(
            total <= 64
                && (method.entry_point()
                    || (class == crate::stdlib::LISTENER && method.name == "AcceptCoreAsync")
                    || (class == crate::stdlib::HTTP_CLIENT && method.name == "SendCoreAsync")
                    || method
                        .params
                        .iter()
                        .all(|(_, ty, _)| env.allowed(ty, method.name == "#run"))),
            "{loc}: error CSXX2024: async methods accept at most 64 transferable parameters"
        );
    }
    Ok(())
}

pub(super) fn spawn(
    env: &TaskEnv<'_>,
    loc: &Loc,
    index: usize,
    instance: bool,
    result: Type,
    args: Vec<Expr>,
    launch: (&str, &str),
) -> Result<Expr> {
    validate_result(env.layouts, loc, &result)?;
    let check_from = usize::from(instance);
    ensure!(
        args.len() <= 64
            && (launch == (crate::stdlib::LISTENER, "AcceptCoreAsync")
                || launch == (crate::stdlib::HTTP_CLIENT, "SendCoreAsync")
                || args[check_from..]
                    .iter()
                    .all(|arg| env.allowed(&arg.ty, launch.1 == "#run"))),
        "{loc}: error CSXX2024: tasks accept transferable scalar, string, struct, immutable record, CancellationToken or channel arguments"
    );
    Ok(Expr {
        ty: Type::Task(Box::new(result)),
        kind: E::Builtin(
            Builtin::Spawn {
                id: index,
                instance,
            },
            args,
        ),
    })
}

pub(super) fn wait(loc: &Loc, task: Expr, discard: bool) -> Result<Expr> {
    wait_op(loc, task, discard, Builtin::Wait)
}

pub(super) fn await_task(checker: &mut Checker<'_>, loc: &Loc, task: Expr) -> Result<Expr> {
    if let Type::Struct(s_name) = &task.ty {
        if s_name == crate::stdlib::VALUE_TASK_VOID {
            let slot = checker.locals.len();
            let vt_ty = task.ty.clone();
            checker.locals.push(vt_ty.clone());
            let save = store(slot, task);
            let inner_task = Expr {
                ty: Type::Task(Box::new(Void)),
                kind: E::Field(Box::new(local(slot, vt_ty)), 0),
            };
            let not_null = Expr {
                ty: Bool,
                kind: E::Binary(
                    "!=".into(),
                    Box::new(inner_task.clone()),
                    Box::new(Expr {
                        ty: Null,
                        kind: E::Null,
                    }),
                ),
            };
            let waited = wait_op(loc, inner_task, false, Builtin::Await)?;
            let branch = Expr {
                ty: Void,
                kind: E::Choice(Box::new(not_null), Box::new(waited), None),
            };
            return Ok(Expr {
                ty: Void,
                kind: E::Sequence(Box::new(save), Box::new(branch)),
            });
        }
        if crate::stdlib::is_generic_value_task(s_name)
            && let Some(layout) = checker.layouts.get(s_name.as_str())
        {
            let res_ty = layout
                .fields
                .first()
                .map(|(_, t, _)| t.clone())
                .unwrap_or(Void);
            let task_ty = Type::Task(Box::new(res_ty.clone()));
            let slot = checker.locals.len();
            let vt_ty = task.ty.clone();
            checker.locals.push(vt_ty.clone());
            let save = store(slot, task);
            let inner_task = Expr {
                ty: task_ty,
                kind: E::Field(Box::new(local(slot, vt_ty.clone())), 1),
            };
            let is_null = Expr {
                ty: Bool,
                kind: E::Binary(
                    "==".into(),
                    Box::new(inner_task.clone()),
                    Box::new(Expr {
                        ty: Null,
                        kind: E::Null,
                    }),
                ),
            };
            let inline_res = Expr {
                ty: res_ty.clone(),
                kind: E::Field(Box::new(local(slot, vt_ty)), 0),
            };
            let waited = wait_op(loc, inner_task, false, Builtin::Await)?;
            let branch = Expr {
                ty: res_ty.clone(),
                kind: E::Choice(
                    Box::new(is_null),
                    Box::new(inline_res),
                    Some(Box::new(waited)),
                ),
            };
            return Ok(Expr {
                ty: res_ty,
                kind: E::Sequence(Box::new(save), Box::new(branch)),
            });
        }
    }
    wait_op(loc, task, false, Builtin::Await)
}

fn wait_op(loc: &Loc, task: Expr, discard: bool, op: Builtin) -> Result<Expr> {
    let Type::Task(result) = &task.ty else {
        bail!(
            "{loc}: error CSXX2024: expected a task, found '{}'",
            task.ty
        );
    };
    Ok(Expr {
        ty: if discard { Void } else { (**result).clone() },
        kind: E::Builtin(op, vec![task]),
    })
}

impl Checker<'_> {
    pub(super) fn task_group(
        &mut self,
        loc: &Loc,
        method: &str,
        types: Option<&[Type]>,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let explicit = match types {
            None => None,
            Some([ty]) => {
                self.validate_type(loc, &Type::Task(Box::new(ty.clone())))?;
                Some(ty)
            }
            _ => bail!("{loc}: error CSXX2024: Task.{method}<T> takes one type argument"),
        };
        overloads::validate_named_call_site(args)?;
        for arg in args {
            if let Some(lbl) = arg.label.as_deref() {
                ensure!(
                    args.len() == 1 && lbl == "tasks",
                    "{}: error CSXX2008: 'Task.{method}' has no parameter named '{lbl}'",
                    arg.loc
                );
            }
        }
        // A collection expression supplies the expanded elements directly:
        // [null] is one null task, whereas null by itself denotes a null vector.
        let (args, collection) = match args {
            [
                ast::Expr {
                    qualifier: Some(ast::Qualifier::Collection),
                    kind: A::NewArray(None, None, items),
                    ..
                },
            ] => (items.as_slice(), true),
            _ => (args, false),
        };
        let mut values = args
            .iter()
            .map(|arg| match arg.kind {
                // Both permissible parameter types are references. Delay
                // choosing the task or vector overload until all are bound.
                A::Default(None) => Ok(Expr {
                    ty: Null,
                    kind: E::Null,
                }),
                _ => self.expr(arg),
            })
            .collect::<Result<Vec<_>>>()?;

        // A single task vector (or null literal) binds in normal form.
        // A single handle still goes through the expanded params overload.
        let vector = !collection
            && matches!(values.as_slice(), [v] if matches!(v.ty, Type::Array(_) | Null));
        let mut inferred = None;
        for (arg, value) in args.iter().zip(&values) {
            let ty = match &value.ty {
                Null => continue,
                Type::Array(item) if vector => item.as_ref(),
                ty => ty,
            };
            let Type::Task(result) = ty else {
                bail!(
                    "{}: error CSXX2024: Task.{method} expects task arguments or one task sequence, found '{}'",
                    arg.loc,
                    value.ty
                )
            };
            if let Some(expected) = explicit {
                ensure!(
                    result.as_ref() == expected,
                    "{}: error CSXX2024: Task.{method}<{expected}> requires Task<{expected}> elements, found '{ty}'",
                    arg.loc
                );
            }
            // Task<T> is invariant. Two different result types can only
            // use the non-generic overload, even for numeric results.
            inferred = Some(match inferred {
                Some(previous) if previous != result.as_ref() => &Void,
                _ => result.as_ref(),
            });
        }
        let result = explicit.or(inferred).cloned().unwrap_or(Void);
        ensure!(
            method != "WhenAll" || !(result.native_buffer() || result.native_arena()),
            "{loc}: error CSXX2035: Task.WhenAll would copy native owners into an array. Await and dispose each result separately"
        );
        let item = Type::Task(Box::new(result.clone()));
        let array = Type::Array(Box::new(item.clone()));
        let input = if vector {
            self.convert(loc, values.pop().unwrap(), array)?
        } else {
            let length = constant(Int, values.len() as i64);
            let values = values
                .into_iter()
                .map(|v| self.convert(loc, v, item.clone()))
                .collect::<Result<_>>()?;
            Expr {
                ty: array,
                kind: E::Array(Box::new(length), values),
            }
        };
        let op = if method == "WhenAll" {
            Builtin::WhenAll
        } else {
            Builtin::WhenAny
        };
        Ok(Expr {
            ty: Type::task_group(method, result),
            kind: E::Builtin(op, vec![input]),
        })
    }

    pub(super) fn task_run(&mut self, loc: &Loc, args: &[ast::Expr]) -> Result<Expr> {
        let [target] = args else {
            bail!("{loc}: error CSXX2024: Task.Run expects a method group or worker lambda");
        };
        if let Some(lbl) = target.label.as_deref() {
            ensure!(
                matches!(lbl, "function" | "action"),
                "{}: error CSXX2008: 'Task.Run' has no parameter named '{lbl}'",
                target.loc
            );
        }
        let call = self.expr(target)?;
        // Worker lambdas have already become private async entry points.
        // An async static method already queues its body and returns a flat
        // task. Launch once even when it was passed as a method group.
        if matches!(call.kind, E::Builtin(Builtin::Spawn { .. }, _)) {
            return Ok(call);
        }
        let E::Call(id, params) = call.kind else {
            bail!("{loc}: error CSXX2024: Task.Run requires a synchronous static method");
        };
        ensure!(
            !self
                .symbols
                .values()
                .flatten()
                .any(|(i, m)| *i == id && m.external),
            "{loc}: error CSXX2024: Task.Run requires a CSharpX method"
        );
        spawn(&self.task_env(), loc, id, false, call.ty, params, ("", ""))
    }

    pub(super) fn interlocked(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        use crate::hir::AtomicOp::*;
        overloads::validate_named_call_site(args)?;
        let (op, n, pnames): (_, usize, &[&str]) = match name {
            "Increment" => (Increment, 1, &["location"]),
            "Decrement" => (Decrement, 1, &["location"]),
            "Read" => (Read, 1, &["location"]),
            "Add" => (Add, 2, &["location1", "value"]),
            "Exchange" => (Exchange, 2, &["location1", "value"]),
            "CompareExchange" => (CompareExchange, 3, &["location1", "value", "comparand"]),
            _ => bail!("{loc}: error CSXX2027: unsupported Interlocked operation '{name}'"),
        };
        ensure!(
            args.len() == n,
            "{loc}: error CSXX2027: Interlocked.{name} expects {n} arguments starting with a ref variable"
        );
        let callee = format!("Interlocked.{name}");
        let order = overloads::match_names(&callee, args, |i| Some(pnames[i]), n)
            .or_else(|err| {
                if n >= 2 {
                    overloads::match_names(
                        &callee,
                        args,
                        |i| Some(if i == 0 { "location" } else { pnames[i] }),
                        n,
                    )
                } else {
                    Err(err)
                }
            })
            .map_err(|msg| anyhow!("{msg}"))?;
        let loc_call_idx = order.iter().position(|&p| p == 0).unwrap();
        ensure!(
            matches!(args[loc_call_idx].kind, A::ByRef(_, false)),
            "{loc}: error CSXX2027: Interlocked.{name} expects {n} arguments starting with a ref variable"
        );
        // Determine the atomic scalar type from the ref target without altering evaluation order.
        let saved_locals = self.locals.len();
        let probe = self.argument(&args[loc_call_idx])?.unwrap();
        self.locals.truncate(saved_locals);
        let Type::ByRef(inner, _) = &probe.ty else {
            unreachable!()
        };
        let ty = *inner.clone();
        ensure!(
            ty == Long || (ty == Int && !matches!(op, Read)),
            "{loc}: error CSXX2027: Interlocked.{name} requires a ref int or ref long (Read requires ref long)"
        );
        let mut evaluated = Vec::with_capacity(n);
        for (arg, &p) in args.iter().zip(&order) {
            let expr = if p == 0 {
                self.argument(arg)?.unwrap()
            } else {
                self.value_as(arg, ty.clone())?
            };
            evaluated.push((&arg.loc, p, expr));
        }
        let (values, prefix) = self.order_evaluated_arguments(n, evaluated);
        let call = Expr {
            ty,
            kind: E::Builtin(Builtin::Interlocked(op), values),
        };
        Ok(Self::with_prefix(prefix, call))
    }

    pub(super) fn sleep(&mut self, loc: &Loc, args: &[ast::Expr]) -> Result<Expr> {
        let [ms] = args else {
            bail!("{loc}: error CSXX2024: Thread.Sleep expects an integer duration");
        };
        if let Some(lbl) = ms.label.as_deref() {
            ensure!(
                matches!(lbl, "millisecondsTimeout" | "timeout"),
                "{}: error CSXX2008: 'Thread.Sleep' has no parameter named '{lbl}'",
                ms.loc
            );
        }
        Ok(Expr {
            ty: Void,
            kind: E::Builtin(Builtin::Sleep, vec![self.value_as(ms, Int)?]),
        })
    }
}
