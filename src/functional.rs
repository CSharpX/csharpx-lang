//! Closure conversion after namespace binding and before specialization.
//! Delegates are nominal interfaces. Each lambda supplies a concrete Invoke
//! implementation. Captured locals use one managed cell per lexical binding.
use crate::{
    ast::{ExprKind as E, StmtKind as S, *},
    stdlib,
};
use anyhow::{Result, anyhow, bail, ensure};
use std::collections::{HashMap, HashSet};
mod arguments;
mod closures;
mod expressions;
mod iterators;
mod linq;
mod multicast;
mod types;
mod uses;
mod workers;
pub(crate) use linq::is_linq_method;
pub(crate) use types::substitute;
use types::*;
use uses::{Captures, Uses};

// The source identifier @this and the implicit instance receiver can
// coexist, including in a positional record's generated constructor.
const RECEIVER: &str = "#this";

fn expr(at: &Loc, kind: E) -> Expr {
    Expr {
        loc: at.clone(),
        label: None,
        qualifier: None,
        kind,
    }
}
fn name(at: &Loc, s: &str) -> Expr {
    expr(at, E::Name(s.into()))
}
fn member(obj: Expr, field: &str) -> Expr {
    expr(&obj.loc.clone(), E::Member(Box::new(obj), field.into()))
}
fn class(at: &Loc, name: String) -> Class {
    Class {
        loc: at.clone(),
        name,
        type_params: vec![],
        rules: vec![],
        delegate: false,
        record: false,
        com_import: None,
        interface: false,
        sealed: true,
        abstract_class: false,
        static_class: false,
        interfaces: vec![],
        fields: vec![],
        methods: vec![],
        ..Default::default()
    }
}
fn field(at: &Loc, name: String, ty: Type) -> ClassField {
    ClassField {
        loc: at.clone(),
        name,
        ty,
        access: Access::Public,
        property: false,
        required: false,
        is_static: false,
        is_const: false,
        const_value: None,
        setter: Setter::Public,
        ..Default::default()
    }
}
fn invoke(at: &Loc, params: Vec<(Loc, Type, String)>, ret: Type, body: Stmt) -> Method {
    Method {
        hides_base: false,
        overload_priority: 0,
        contracts: vec![],
        loc: at.clone(),
        name: "Invoke".into(),
        params,
        param_defaults: vec![],
        param_in: vec![],
        is_params: false,
        ret,
        body,
        type_params: vec![],
        rules: vec![],
        access: Access::Public,
        is_async: false,
        instance: true,
        external: false,
        ffi: None,
        base_args: None,
        this_init: false,
        dispatch: Dispatch::Normal,
        ..Default::default()
    }
}
fn template(at: &Loc, tag: String, count: usize) -> Class {
    let mut c = class(at, tag);
    c.type_params = (0..count).map(|i| format!("#T{i}")).collect();
    let ty = named(
        &c.name,
        c.type_params.iter().cloned().map(Type::Struct).collect(),
    );
    let (params, ret) = builtin_signature(&ty).unwrap();
    c.delegate = true;
    c.interface = true;
    c.sealed = false;
    let arity = params.len();
    let family = c.name.split_once('#').map_or(c.name.as_str(), |(f, _)| f);
    c.methods.push(invoke(
        at,
        params
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let name = match (family, arity, i) {
                    ("System.Predicate", _, _) => "obj".to_owned(),
                    ("System.Comparison", _, 0) => "x".to_owned(),
                    ("System.Comparison", _, _) => "y".to_owned(),
                    (_, 1, _) => "arg".to_owned(),
                    _ => format!("arg{}", i + 1),
                };
                (at.clone(), t, name)
            })
            .collect(),
        ret,
        Stmt {
            loc: at.clone(),
            kind: S::Empty,
        },
    ));
    c
}

pub fn builtin_types(files: &mut [File], required: &HashSet<String>) {
    let Some(first) = files.first_mut() else {
        return;
    };
    crate::tuples::templates(first, required);
    let mut names: Vec<_> = required
        .iter()
        .filter(|s| {
            matches!(
                s.split_once('#'),
                Some((
                    "System.Func" | "System.Action" | "System.Predicate" | "System.Comparison",
                    _
                ))
            )
        })
        .collect();
    names.sort();
    for name in names {
        if let Some(n) = name.rsplit('#').next().and_then(|n| n.parse().ok()) {
            first.classes.push(template(&first.loc, name.clone(), n));
        }
    }
}

#[derive(Clone)]
struct Binding {
    ty: Option<Type>,
    storage: Expr,
    const_expr: Option<Expr>,
    cell: bool,
    shared: bool,
    launch: Option<Box<(Expr, Type)>>,
    readonly: bool,
    uninitialized: bool,
}

impl Binding {
    fn plain(at: &Loc, id: &str, ty: Option<Type>) -> Self {
        Self {
            ty,
            storage: name(at, id),
            const_expr: None,
            cell: false,
            shared: false,
            launch: None,
            readonly: false,
            uninitialized: false,
        }
    }
    fn check_capture(&self, at: &Loc, id: &str) -> Result<()> {
        if let Some(ty) = &self.ty
            && ty.contains_span_view()
        {
            bail!(
                "{at}: error CSXX2028: cannot capture '{id}' of type '{ty}' in a closure or task"
            );
        }
        Ok(())
    }

    fn value(&self, at: &Loc) -> Expr {
        let mut e = self.storage.clone();
        e.loc = at.clone();
        if self.cell { member(e, "Value") } else { e }
    }
}

// Divide the speculative work available to a nested call across competing
// targets. A deep chain of ambiguous lambdas must not multiply indefinitely.
const PROBE_BUDGET: usize = 64;

fn check_group_conversion(at: &Loc, actual: &Type, target: &Type) -> Result<()> {
    ensure!(
        !crate::sema::widens(plain(actual), plain(target)),
        "{at}: error CSXX2025: numeric conversion from '{actual}' to '{target}' in a method group requires an explicit lambda"
    );
    Ok(())
}

struct Context<'a> {
    catalog: &'a Catalog,
    generated: &'a mut Vec<Class>,
    serial: &'a mut usize,
    owner: &'a str,
    type_params: &'a [String],
    in_lambda: bool,
    in_iterator: bool,
    iterator_item: Option<Type>,
    forwarding: bool,
    overflow: Option<bool>,
    probe_budget: usize,
    result: Option<Type>,
    observed: Option<Type>,
    vars: HashMap<String, Binding>,
    captures: Captures,
}

pub fn lower(files: &mut [File]) -> Result<()> {
    let catalog = Catalog::new(files);
    let mut serial = 0;
    let mut generated_names = HashSet::new();
    for file in files.iter_mut() {
        if file.namespace == "System"
            || file.namespace.starts_with("System.")
            || file.namespace == "Microsoft.Win32"
            || file.namespace.starts_with("Microsoft.Win32.")
        {
            continue;
        }
        let mut generated = vec![];
        if !file.top_level.is_empty() {
            let top_owner = if file.classes.iter().any(|c| c.name == TOP_LEVEL_CLASS) {
                TOP_LEVEL_CLASS
            } else {
                ""
            };
            let mut body = Stmt {
                loc: file.loc.clone(),
                kind: S::Block(std::mem::take(&mut file.top_level)),
            };
            let mut context = Context {
                catalog: &catalog,
                generated: &mut generated,
                serial: &mut serial,
                owner: top_owner,
                type_params: &[],
                in_lambda: false,
                in_iterator: false,
                iterator_item: None,
                forwarding: false,
                overflow: None,
                probe_budget: PROBE_BUDGET,
                observed: None,
                result: None,
                vars: HashMap::new(),
                captures: Captures::default(),
            };
            context.body(
                &mut body,
                &[(
                    file.loc.clone(),
                    Type::Array(Box::new(Type::String)),
                    "args".into(),
                )],
            )?;
            let S::Block(stmts) = body.kind else {
                unreachable!()
            };
            file.top_level = stmts;
        }
        for class in &mut file.classes {
            if class.interface {
                continue;
            }
            for (at, base) in &class.interfaces {
                ensure!(
                    catalog.signature(base).is_none(),
                    "{at}: error CSXX2025: a delegate cannot be used as a base type"
                );
            }
            for method in &mut class.methods {
                let first_generated = generated.len();
                let params: Vec<_> = class
                    .type_params
                    .iter()
                    .chain(&method.type_params)
                    .cloned()
                    .collect();
                let is_iter = iterators::stmt_has_yield(&method.body);
                let iter_elem = if is_iter {
                    iterators::iterator_element(&method.ret).map(|(elem, _, _)| elem)
                } else {
                    None
                };
                let mut context = Context {
                    catalog: &catalog,
                    generated: &mut generated,
                    serial: &mut serial,
                    owner: &class.name,
                    type_params: &params,
                    in_lambda: false,
                    in_iterator: is_iter,
                    iterator_item: iter_elem,
                    forwarding: false,
                    overflow: None,
                    probe_budget: PROBE_BUDGET,
                    observed: None,
                    result: Some(method.result().clone()),
                    vars: HashMap::new(),
                    captures: Captures::default(),
                };
                // Generic base arguments run before this and any captured
                // parameter cells exist. Bind their open operand types using
                // the original constructor parameters.
                if let Some(args) = &mut method.base_args
                    && !params.is_empty()
                {
                    for (at, ty, id) in &method.params {
                        context
                            .vars
                            .insert(id.clone(), Binding::plain(at, id, Some(ty.clone())));
                    }
                    for arg in args {
                        context.expr(arg, None)?;
                    }
                    context.vars.clear();
                }
                if method.instance && method.name != "#init" {
                    let owner = crate::ast::struct_owner(&class.name);
                    let ty = named(
                        owner.as_deref().unwrap_or(&class.name),
                        class
                            .type_params
                            .iter()
                            .cloned()
                            .map(Type::Struct)
                            .collect(),
                    );
                    let mut binding = Binding::plain(&method.loc, RECEIVER, Some(ty));
                    binding.storage.kind = E::This;
                    context.vars.insert(RECEIVER.into(), binding);
                }
                context.body(&mut method.body, &method.params)?;
                for c in &mut generated[first_generated..] {
                    if c.name.contains("#lambda") || c.name.starts_with("#chain") {
                        c.rules
                            .extend(class.rules.iter().chain(&method.rules).cloned());
                    }
                }
            }
        }
        file.classes.extend(
            generated
                .into_iter()
                .filter(|c| generated_names.insert(c.name.clone())),
        );
    }
    multicast::finish(files);
    iterators::lower(files)?;
    Ok(())
}

impl Context<'_> {
    fn next(&mut self) -> usize {
        *self.serial += 1;
        *self.serial
    }
    fn require_template(&mut self, at: &Loc, ty: &Type) {
        if let Some((id, types)) = parts(ty)
            && builtin_signature(ty).is_some()
            && !self.catalog.known(id)
            && !self.generated.iter().any(|c| c.name == id)
        {
            self.generated.push(template(at, id.into(), types.len()));
        }
    }

    fn cell_type(&mut self, at: &Loc, ty: Type, shared: bool) -> Type {
        let class_name = if shared { "#Shared" } else { "#Cell" };
        if !self.generated.iter().any(|c| c.name == class_name) {
            let mut cell = class(at, class_name.into());
            cell.type_params.push("#T".into());
            cell.fields
                .push(field(at, "Value".into(), Type::Struct("#T".into())));
            self.generated.push(cell);
        }
        Type::Generic(class_name.into(), vec![ty])
    }

    fn cell(&mut self, at: &Loc, ty: Type, value: Expr, shared: bool) -> (Type, Expr) {
        let cell = self.cell_type(at, ty, shared);
        let init = expr(
            at,
            E::NewInstance(cell.clone(), vec![], vec![("Value".into(), value)]),
        );
        (cell, init)
    }

    fn body(&mut self, body: &mut Stmt, params: &[(Loc, Type, String)]) -> Result<()> {
        self.captures = Captures::analyze(body, params);
        let mut prefix = vec![];
        for (loc, ty, id) in params {
            let mut binding = Binding::plain(loc, id, Some(ty.clone()));
            if self.should_box(loc, id, &mut binding)? {
                ensure!(
                    !matches!(ty, Type::ByRef(..) | Type::Pointer(_)),
                    "{loc}: error CSXX2025: cannot capture a ref, out or pointer parameter"
                );
                let alias = format!("#cell{}", self.next());
                let (ty, value) = self.cell(loc, ty.clone(), name(loc, id), binding.shared);
                prefix.push(Stmt {
                    loc: loc.clone(),
                    kind: S::Local(Some(ty), alias.clone(), value),
                });
                binding.storage = name(loc, &alias);
                binding.cell = true;
            }
            self.vars.insert(id.clone(), binding);
        }
        self.stmt(body)?;
        if !prefix.is_empty() {
            let old = std::mem::replace(&mut body.kind, S::Empty);
            prefix.push(Stmt {
                loc: body.loc.clone(),
                kind: old,
            });
            body.kind = S::Block(prefix);
        }
        Ok(())
    }

    // Closures and workers are moved to a synthetic method after parsing.
    // Preserve the enclosing lexical overflow context in that method only.
    fn closure_body(&self, body: Stmt) -> Stmt {
        match self.overflow {
            Some(mode) => Stmt {
                loc: body.loc.clone(),
                kind: S::Overflow(mode, Box::new(body)),
            },
            None => body,
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt) -> Result<()> {
        let loc = &stmt.loc;
        let using = matches!(stmt.kind, S::Using(..));
        match &mut stmt.kind {
            S::Block(body) => {
                let saved = self.vars.clone();
                for s in body {
                    self.stmt(s)?;
                }
                self.vars = saved;
            }
            S::Unsafe(body) | S::Scoped(body) => self.stmt(body)?,
            S::Overflow(mode, body) => {
                let saved = self.overflow.replace(*mode);
                self.stmt(body)?;
                self.overflow = saved;
            }
            S::Local(ty, id, rhs) | S::Using(ty, id, rhs, _) => {
                let callable = matches!(rhs.kind, E::Lambda(_))
                    || matches!(&rhs.kind, E::NewInstance(t, ..) if self.catalog.signature(t).is_some());
                let worker = (matches!(rhs.kind, E::Lambda(_))
                    && self.captures.get(loc, id).worker())
                .then(|| rhs.clone());
                let iteration = matches!(rhs.qualifier, Some(Qualifier::IterationElement));
                let inferred = self.expr(rhs, ty.as_ref())?;
                // Resolving the hidden out local replaces the name expression.
                // Preserve the foreach write restriction through type checking.
                if iteration {
                    rhs.qualifier = Some(Qualifier::IterationElement);
                }
                if ty.is_none() && (callable || self.in_iterator) {
                    *ty = inferred.clone();
                }
                let actual = ty.clone().or(inferred);
                let mut binding = Binding::plain(loc, id, actual.clone());
                // A using binding cannot be reassigned. Local delegates can
                // retain the reference directly. The cleanup still needs the
                // original disposable type and the worker rules still apply.
                binding.readonly = using || iteration;
                if let Some(worker) = worker
                    && let Some(t) = &actual
                {
                    binding.launch = Some(Box::new(self.local_worker(loc, worker, t)?));
                }
                if !binding.readonly && self.should_box(loc, id, &mut binding)? {
                    let inner = actual.ok_or_else(|| {
                        anyhow!("{loc}: error CSXX2025: specify the type of captured local '{id}'")
                    })?;
                    ensure!(
                        !matches!(
                            inner,
                            Type::ByRef(..) | Type::Pointer(_) | Type::Void | Type::Null
                        ),
                        "{loc}: error CSXX2025: cannot capture '{id}' of type '{inner}'"
                    );
                    let init = std::mem::replace(rhs, expr(loc, E::Null));
                    let (boxed, value) = self.cell(loc, inner, init, binding.shared);
                    *ty = Some(boxed);
                    *rhs = value;
                    binding.cell = true;
                }
                self.vars.insert(id.clone(), binding);
            }
            S::Uninitialized(ty, id) => {
                let mut b = Binding::plain(loc, id, Some(ty.clone()));
                b.uninitialized = true;
                self.vars.insert(id.clone(), b);
            }
            S::Const(ty, id, rhs) => {
                self.expr(rhs, Some(ty))?;
                let mut b = Binding::plain(loc, id, Some(ty.clone()));
                b.readonly = true;
                let inline =
                    if matches!(ty, Type::String | Type::Bool) || matches!(rhs.kind, E::Null) {
                        rhs.clone()
                    } else {
                        expr(loc, E::Cast(ty.clone(), Box::new(rhs.clone())))
                    };
                b.const_expr = Some(inline);
                self.vars.insert(id.clone(), b);
            }
            S::For(init, test, step, body) => {
                let saved = self.vars.clone();
                if let Some(s) = init {
                    match &mut s.kind {
                        S::Block(items) => {
                            for item in items {
                                self.stmt(item)?;
                            }
                        }
                        _ => self.stmt(s)?,
                    }
                }
                if let Some(e) = test {
                    self.expr(e, None)?;
                }
                if let Some(e) = step {
                    self.expr(e, None)?;
                }
                self.stmt(body)?;
                self.vars = saved;
            }
            S::ForEach(ty, id, source, body) => {
                let src = self.expr(source, None)?;
                let item = ty.clone().or_else(|| match src.as_ref()? {
                    t if t.span_view() => t.view_element(),
                    t => self.catalog.sequence_element(t),
                });
                if ty.is_none() && self.in_iterator {
                    *ty = item.clone();
                }
                let saved = self.vars.clone();
                let mut b = Binding::plain(loc, id, item);
                b.readonly = true;
                self.vars.insert(id.clone(), b);
                self.stmt(body)?;
                self.vars = saved;
            }
            S::If(cond, body, otherwise) => {
                let saved =
                    matches!(cond.qualifier, Some(Qualifier::CaseGuard)).then(|| self.vars.clone());
                self.expr(cond, None)?;
                self.stmt(body)?;
                if let Some(vars) = saved {
                    self.vars = vars;
                }
                if let Some(s) = otherwise {
                    self.stmt(s)?;
                }
            }
            S::While(test, body) | S::Do(test, body) => {
                self.expr(test, None)?;
                self.stmt(body)?;
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                self.stmt(body)?;
                for catch in catches {
                    let saved = self.vars.clone();
                    if let Some(id) = &catch.name {
                        self.vars
                            .insert(id.clone(), Binding::plain(&catch.loc, id, catch.ty.clone()));
                    }
                    self.stmt(&mut catch.body)?;
                    self.vars = saved;
                }
                if let Some(s) = finally {
                    self.stmt(s)?;
                }
            }
            S::Expr(e) | S::Throw(Some(e)) => {
                self.expr(e, None)?;
            }
            S::Return(Some(e)) => {
                let ty = self.expr(e, self.result.clone().as_ref())?;
                self.observed = common(self.observed.take(), ty);
            }
            S::YieldReturn(e) => {
                self.expr(e, self.iterator_item.clone().as_ref())?;
            }
            _ => {}
        }
        Ok(())
    }
}
