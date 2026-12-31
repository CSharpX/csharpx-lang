//! Turn a delegate conversion into allocation of a callable object. Its
//! fields are ordinary managed roots and never store native stack addresses.
use super::*;

fn dotted(e: &Expr) -> Option<String> {
    match &e.kind {
        E::Name(n) => Some(n.clone()),
        E::Member(base, id) => Some(format!("{}.{}", dotted(base)?, id)),
        _ => None,
    }
}

impl Context<'_> {
    fn owner_type(&self) -> Type {
        self.vars
            .get(RECEIVER)
            .and_then(|v| v.ty.clone())
            .unwrap_or_else(|| Type::Struct(self.owner.into()))
    }

    // Binding an instance method snapshots its receiver at conversion time.
    // A lambda referring to the same variable instead reads the cell on call.
    pub(super) fn group(&mut self, e: &mut Expr, target: &Type) -> Result<Option<Type>> {
        let Some((inputs, _)) = self.catalog.signature(target) else {
            return Ok(None);
        };
        let at = e.loc.clone();
        let mut receiver = None;
        let args: Vec<_> = inputs
            .iter()
            .enumerate()
            .map(|(i, _)| name(&at, &format!("#arg{i}")))
            .collect();
        let call = match &mut e.kind {
            E::Name(id)
                if !self.vars.contains_key(id)
                    && !self.catalog.methods(&self.owner_type(), id).is_empty() =>
            {
                E::Call(id.clone(), args)
            }
            E::Member(base, id) => {
                if let E::TypeName(ty) = &base.kind {
                    if self.catalog.methods(ty, id).is_empty() {
                        return Ok(None);
                    }
                    E::Invoke(base.clone(), id.clone(), args)
                } else if let Some(s) = dotted(base)
                    && !self.vars.contains_key(s.split('.').next().unwrap())
                    && (self.catalog.known(&s)
                        || matches!(e.qualifier, Some(Qualifier::ImportedIntrinsic))
                        || matches!(
                            s.as_str(),
                            "System.Console"
                                | "System.Console.Error"
                                | "System.IO.File"
                                | "Console"
                                | "System.Math"
                                | "Math"
                                | "string"
                                | "int"
                                | "long"
                                | "uint"
                                | "ulong"
                                | "double"
                                | "float"
                        ))
                {
                    // Canonicalize before computing method identity. Short
                    // and fully qualified spellings denote the same target.
                    let owner = if matches!(e.qualifier, Some(Qualifier::ImportedIntrinsic)) {
                        if s == "File" {
                            "System.IO.File".to_owned()
                        } else {
                            format!("System.{s}")
                        }
                    } else {
                        s
                    };
                    E::Call(format!("{owner}.{id}"), args)
                } else {
                    let mut obj = *base.clone();
                    let Some(ty) = self.expr(&mut obj, None)? else {
                        return Ok(None);
                    };
                    if self.catalog.methods(&ty, id).is_empty() && ty != Type::String {
                        return Ok(None);
                    }
                    receiver = Some((ty, obj));
                    E::Invoke(Box::new(name(&at, "#receiver")), id.clone(), args)
                }
            }
            _ => return Ok(None),
        };
        let body = expr(&at, call);
        let kind = S::Return(Some(body));
        let lambda = Lambda {
            body: Stmt {
                loc: at.clone(),
                kind,
            },
            expression: false,
            is_static: false,
            params: inputs
                .into_iter()
                .enumerate()
                .map(|(i, t)| (at.clone(), Some(t), format!("#arg{i}")))
                .collect(),
        };
        let (key, target_expr) = match &lambda.body.kind {
            S::Return(Some(Expr {
                kind: E::Invoke(base, id, _),
                ..
            })) => {
                if let E::TypeName(ty) = &base.kind {
                    (format!("{ty}.{id}"), None)
                } else {
                    let ty = &receiver.as_ref().unwrap().0;
                    (
                        format!("{ty}.{id}"),
                        Some(member(expr(&at, E::This), "#receiver")),
                    )
                }
            }
            S::Return(Some(Expr {
                kind: E::Call(id, _),
                ..
            })) if !id.contains('.') => {
                let owner = self.owner_type();
                let instance = self.catalog.methods(&owner, id).iter().any(|m| m.instance);
                (
                    format!("{owner}.{id}"),
                    instance.then(|| member(expr(&at, E::This), "#capture0")),
                )
            }
            S::Return(Some(Expr {
                kind: E::Call(id, _),
                ..
            })) => (id.clone(), None),
            _ => unreachable!(),
        };
        let ty = self.lambda(e, lambda, Some(target), receiver, true)?;
        let c = self.generated.last_mut().unwrap();
        c.methods.truncate(1);
        super::multicast::metadata(c, &ty, key, target_expr, false);
        Ok(Some(ty))
    }

    pub(super) fn lambda(
        &mut self,
        e: &mut Expr,
        mut l: Lambda,
        expected: Option<&Type>,
        receiver: Option<(Type, Expr)>,
        forwarding: bool,
    ) -> Result<Type> {
        let at = &e.loc;
        let signature = expected.and_then(|ty| self.catalog.signature(ty));
        ensure!(
            expected.is_none() || signature.is_some(),
            "{at}: error CSXX2025: expected a delegate target for the lambda"
        );
        if let Some((params, _)) = &signature {
            ensure!(
                params.len() == l.params.len(),
                "{at}: error CSXX2025: delegate expects {} parameters, lambda declares {}",
                params.len(),
                l.params.len()
            );
        }
        let mut params = Vec::new();
        let mut used = HashSet::new();
        for (i, (loc, ty, id)) in l.params.into_iter().enumerate() {
            ensure!(
                used.insert(id.clone()),
                "{loc}: error CSXX2025: duplicate lambda parameter '{id}'"
            );
            let required = signature.as_ref().map(|s| &s.0[i]);
            if let (Some(declared), Some(required)) = (&ty, required) {
                ensure!(
                    plain(declared) == plain(required),
                    "{loc}: error CSXX2025: parameter '{id}' must have type '{required}'"
                );
            }
            let ty = ty.or_else(|| required.cloned()).ok_or_else(|| {
                anyhow!("{loc}: error CSXX2025: cannot infer lambda parameter '{id}'. Specify a delegate type")
            })?;
            ensure!(
                !matches!(ty, Type::ByRef(..) | Type::Pointer(_) | Type::Null),
                "{loc}: error CSXX2025: expected a typed value parameter"
            );
            params.push((loc, ty, id));
        }
        let mut ret = signature
            .as_ref()
            .map(|s| s.1.clone())
            .filter(|ty| *ty != Type::Null);
        if ret == Some(Type::Void)
            && l.expression
            && let S::Return(Some(value)) = l.body.kind
        {
            ensure!(
                matches!(
                    value.kind,
                    E::Call(..)
                        | E::Invoke(..)
                        | E::Assign(..)
                        | E::Increment(..)
                        | E::NewInstance(..)
                ),
                "{at}: error CSXX2025: an Action needs a statement expression"
            );
            l.body.kind = S::Expr(value);
        }
        // An unbound delegate result does not acquire a natural type from
        // a nested anonymous function during C# method type inference.
        if ret.as_ref().is_some_and(pending_output)
            && matches!(
                &l.body.kind,
                S::Return(Some(Expr {
                    kind: E::Lambda(_),
                    ..
                }))
            )
        {
            bail!("{at}: error CSXX2014: specify the method type arguments for this nested lambda");
        }
        let mut uses = Uses::default();
        uses.stmt(&l.body);
        let owner = self.owner_type();
        if uses.names.iter().any(|id| {
            !used.contains(id)
                && !self.vars.contains_key(id)
                && (self.catalog.field(&owner, id).is_some()
                    || self.catalog.methods(&owner, id).iter().any(|m| m.instance))
        }) {
            uses.names.insert(RECEIVER.to_owned());
        }
        ensure!(
            forwarding
                || !uses.names.contains(RECEIVER)
                || crate::ast::struct_owner(self.owner).is_none(),
            "{at}: error CSXX2025: a lambda in a record struct cannot capture this. Copy the value to a local first"
        );
        let unique = self.next();
        let mut c = class(at, format!("{}#lambda{unique}", self.owner));
        c.type_params = self.type_params.to_vec();
        let mut fields = vec![];
        let mut vars = HashMap::new();
        for id in uses.names {
            if used.contains(&id) {
                continue;
            }
            let Some(b) = self.vars.get(&id) else {
                continue;
            };
            ensure!(
                !l.is_static,
                "{at}: error CSXX2025: a static lambda cannot capture '{}'",
                if id == RECEIVER { "this" } else { &id }
            );
            // Read-only and uninitialized bindings skip capture cell creation.
            b.check_capture(at, &id)?;
            ensure!(
                !b.uninitialized,
                "{at}: error CSXX2025: initialize '{id}' at its declaration before capture"
            );
            let ty = b.ty.clone().ok_or_else(|| {
                anyhow!("{at}: error CSXX2025: cannot infer captured variable '{id}'")
            })?;
            ensure!(
                !matches!(ty, Type::ByRef(..) | Type::Pointer(_)),
                "{at}: error CSXX2025: cannot capture a ref, out or pointer"
            );
            let storage = b.storage_type(ty);
            let key = format!("#capture{0}", fields.len());
            c.fields.push(field(at, key.clone(), storage));
            fields.push((key.clone(), b.storage.clone()));
            let mut inner = b.clone();
            inner.launch = None;
            inner.storage = member(expr(at, E::This), &key);
            vars.insert(id, inner);
        }
        if let Some((ty, value)) = receiver {
            c.fields.push(field(at, "#receiver".to_owned(), ty.clone()));
            fields.push(("#receiver".to_owned(), value));
            let mut inner = Binding::plain(at, "#receiver", Some(ty));
            inner.storage = member(expr(at, E::This), "#receiver");
            vars.insert("#receiver".to_owned(), inner);
        }
        let mut child = Context {
            catalog: self.catalog,
            generated: self.generated,
            serial: self.serial,
            owner: self.owner,
            type_params: self.type_params,
            in_lambda: true,
            in_iterator: false,
            iterator_item: None,
            forwarding: forwarding && self.probe_budget == PROBE_BUDGET,
            overflow: self.overflow,
            probe_budget: self.probe_budget,
            result: ret.clone(),
            observed: None,
            vars,
            captures: Captures::default(),
        };
        child.body(&mut l.body, &params)?;
        if child.forwarding
            && let (Some(actual), Some(target)) = (&child.observed, &ret)
        {
            check_group_conversion(at, actual, target)?;
        }
        if ret == Some(Type::Void)
            && let S::Return(Some(_)) = &l.body.kind
        {
            ensure!(
                child.observed.as_ref().is_none_or(|ty| *ty == Type::Void),
                "{at}: error CSXX2025: a method group assigned to a void delegate must return void"
            );
            if let S::Return(Some(call)) = l.body.kind {
                l.body.kind = S::Expr(call);
            }
        }
        if ret.as_ref().is_none_or(pending_output) {
            ret = child.observed;
            if ret == Some(Type::Void)
                && l.expression
                && let S::Return(Some(value)) = l.body.kind
            {
                l.body.kind = S::Expr(value);
            }
        }
        let ret = ret.unwrap_or(Type::Void);
        ensure!(
            ret != Type::Null,
            "{at}: error CSXX2025: cannot infer the delegate return type from null"
        );
        let target = match (expected, signature) {
            (Some(ty), Some((_, result))) if pending_output(&result) => {
                with_return(plain(ty), &ret)
            }
            (Some(ty), _) => plain(ty).clone(),
            _ => delegate(params.iter().map(|p| p.1.clone()).collect(), ret.clone()),
        };
        self.require_template(at, &target);
        c.interfaces.push((at.clone(), target.clone()));
        c.methods
            .push(invoke(at, params, ret, self.closure_body(l.body)));
        super::multicast::metadata(
            &mut c,
            &target,
            String::new(),
            Some(expr(at, E::This)),
            false,
        );
        let ty = named(
            &c.name,
            c.type_params.iter().cloned().map(Type::Struct).collect(),
        );
        self.generated.push(c);
        e.kind = E::NewInstance(ty, vec![], fields);
        e.qualifier = None;
        Ok(target)
    }
}
