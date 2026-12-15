//! Bind source spellings before generic expansion. A using directive belongs
//! to its lexical scope, so sibling namespace blocks cannot leak imports.
use crate::ast::{
    self, Expr, ExprKind as E, File, Import, Loc, Qualifier, Stmt, StmtKind as S, Type,
};
use crate::stdlib;
use anyhow::{Result, bail, ensure};
use std::collections::HashSet;

fn path(expr: &Expr) -> Option<String> {
    match &expr.kind {
        E::Name(n) => Some(n.clone()),
        E::Member(base, member) => Some(format!("{}.{}", path(base)?, member)),
        _ => None,
    }
}

fn qualify(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}.{name}")
    }
}

fn ancestors(scope: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(scope), |s| {
        (!s.is_empty()).then(|| s.rsplit_once('.').map_or("", |(parent, _)| parent))
    })
}

pub fn resolve(units: &mut Vec<File>) -> Result<()> {
    let mut required = HashSet::new();
    let builtin_types = stdlib::types();
    let mut types = builtin_types.clone();
    let mut namespaces = HashSet::from([
        "System.Threading".to_owned(),
        "System.Threading.Tasks".to_owned(),
        "System.Net".to_owned(),
        "System.Net.Http".to_owned(),
        "System.Text".to_owned(),
        "System.Text.Json".to_owned(),
        "System.Collections".to_owned(),
        "System.Collections.Generic".to_owned(),
    ]);
    for file in units.iter_mut() {
        ensure!(
            file.namespace != "System" && !file.namespace.starts_with("System."),
            "{}: error CSXX2016: the System namespace is reserved for built-ins",
            file.loc
        );
        namespaces.extend(ancestors(&file.namespace).map(str::to_owned));
        for name in file
            .classes
            .iter_mut()
            .map(|c| &mut c.name)
            .chain(file.structs.iter_mut().map(|s| &mut s.name))
        {
            *name = qualify(&file.namespace, name);
            types.insert(name.clone());
        }
    }
    for file in units.iter_mut() {
        for (name, loc) in file
            .classes
            .iter()
            .map(|c| (&c.name, &c.loc))
            .chain(file.structs.iter().map(|s| (&s.name, &s.loc)))
        {
            ensure!(
                !namespaces.contains(name),
                "{loc}: error CSXX2016: '{name}' is both a namespace and a type"
            );
        }
        for import in &mut file.imports {
            if matches!(
                import.path.as_str(),
                "System" | "System.IO" | "System.Runtime.InteropServices"
            ) {
                continue;
            }
            let Some(path) = ancestors(&import.scope)
                .map(|scope| qualify(scope, &import.path))
                .find(|candidate| namespaces.contains(candidate))
            else {
                bail!(
                    "{}: error CSXX2016: unknown namespace '{}'",
                    import.loc,
                    import.path
                );
            };
            import.path = path;
        }
        resolve_file(file, &mut required, &types)?;
    }
    let first_builtin = units.len();
    stdlib::append(units, &required)?;
    // Resolve the library in isolation. User declarations must never
    // intercept references between types in the System namespace.
    for file in &mut units[first_builtin..] {
        resolve_file(file, &mut required, &builtin_types)?;
    }
    Ok(())
}

fn resolve_file(
    file: &mut File,
    required: &mut HashSet<String>,
    types: &HashSet<String>,
) -> Result<()> {
    let mut resolver = Resolver {
        required,
        types,
        namespace: &file.namespace,
        imports: &file.imports,
        parameters: &[],
        values: vec![HashSet::from(["args".to_owned()])],
    };
    resolver.block(&mut file.top_level)?;
    resolver.values.clear();
    for s in &mut file.structs {
        resolver.parameters = &s.type_params;
        for (loc, ty, _) in &mut s.fields {
            resolver.ty(loc, ty)?;
        }
    }
    for class in &mut file.classes {
        resolver.parameters = &class.type_params;
        for (loc, ty) in &mut class.interfaces {
            resolver.ty(loc, ty)?;
        }
        for field in &mut class.fields {
            resolver.ty(&field.loc, &mut field.ty)?;
        }
        resolver
            .values
            .push(class.fields.iter().map(|f| f.name.clone()).collect());
        for method in &mut class.methods {
            ensure!(
                class.type_params.is_empty() || method.type_params.is_empty(),
                "{}: error CSXX2014: generic methods inside generic classes are unsupported",
                method.loc
            );
            resolver.parameters = if class.type_params.is_empty() {
                &method.type_params
            } else {
                &class.type_params
            };
            resolver.ty(&method.loc, &mut method.ret)?;
            for (loc, ty, _) in &mut method.params {
                resolver.ty(loc, ty)?;
            }
            resolver
                .values
                .push(method.params.iter().map(|p| p.2.clone()).collect());
            if let Some(args) = &mut method.base_args {
                for arg in args {
                    resolver.expr(arg)?;
                }
            }
            resolver.stmt(&mut method.body)?;
            resolver.values.pop();
        }
        resolver.values.pop();
    }
    Ok(())
}

struct Resolver<'a> {
    required: &'a mut HashSet<String>,
    types: &'a HashSet<String>,
    namespace: &'a str,
    imports: &'a [Import],
    parameters: &'a [String],
    values: Vec<HashSet<String>>,
}

impl Resolver<'_> {
    fn lookup(&self, loc: &Loc, name: &str) -> Result<Option<String>> {
        if self.parameters.iter().any(|p| p == name) {
            return Ok(None);
        }
        for scope in ancestors(self.namespace) {
            let local = qualify(scope, name);
            if self.types.contains(&local) {
                return Ok(Some(local));
            }
            if name.contains('.') {
                continue;
            }
            let mut found = None;
            for import in self.imports.iter().filter(|i| i.scope == scope) {
                let candidate = qualify(&import.path, name);
                if self.types.contains(&candidate) {
                    if let Some(other) = &found
                        && other != &candidate
                    {
                        bail!(
                            "{loc}: error CSXX2016: '{name}' is ambiguous between '{other}' and '{candidate}'"
                        );
                    }
                    found = Some(candidate);
                }
            }
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    fn ty(&mut self, loc: &Loc, ty: &mut Type) -> Result<()> {
        match ty {
            Type::Struct(name) | Type::Generic(name, _) => {
                if let Some(resolved) = self.lookup(loc, name)? {
                    if resolved.starts_with("System.") {
                        self.required.insert(resolved.clone());
                    }
                    *name = resolved;
                }
                let task = name == stdlib::TASK;
                if let Type::Generic(_, args) = ty {
                    for arg in args.iter_mut() {
                        self.ty(loc, arg)?;
                    }
                    if task {
                        ensure!(
                            args.len() == 1,
                            "{loc}: error CSXX2024: Task<T> requires one type argument"
                        );
                        *ty = Type::Task(Box::new(args.pop().unwrap()));
                    }
                } else if task {
                    *ty = Type::Task(Box::new(Type::Void));
                }
            }
            Type::Annotated(item)
            | Type::Matrix(item)
            | Type::Array(item)
            | Type::Pointer(item)
            | Type::ByRef(item, _) => self.ty(loc, item)?,
            _ => {}
        }
        Ok(())
    }

    // Value receivers take precedence over imported type names. Decide this
    // before specialization can mistake an instance call for a static one.
    fn block(&mut self, body: &mut [Stmt]) -> Result<()> {
        self.values
            .push(body.iter().filter_map(Self::local).collect());
        for child in body {
            self.stmt(child)?;
        }
        self.values.pop();
        Ok(())
    }

    fn local(stmt: &Stmt) -> Option<String> {
        match &stmt.kind {
            S::Local(_, name, _) | S::Uninitialized(_, name) => Some(name.clone()),
            _ => None,
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt) -> Result<()> {
        match &mut stmt.kind {
            S::Block(body) => self.block(body)?,
            S::Uninitialized(ty, _) => self.ty(&stmt.loc, ty)?,
            S::Throw(value) => {
                self.required.insert(stdlib::EXCEPTION.into());
                if let Some(value) = value {
                    self.expr(value)?;
                }
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                self.required.insert(stdlib::EXCEPTION.into());
                self.stmt(body)?;
                for catch in catches {
                    if let Some(ty) = &mut catch.ty {
                        self.ty(&catch.loc, ty)?;
                    }
                    self.values.push(catch.name.iter().cloned().collect());
                    self.stmt(&mut catch.body)?;
                    self.values.pop();
                }
                if let Some(cleanup) = finally {
                    self.stmt(cleanup)?;
                }
            }
            S::Local(ty, _, value) | S::ForEach(ty, _, value, _) => {
                if let Some(ty) = ty {
                    self.ty(&stmt.loc, ty)?;
                }
                self.expr(value)?;
                if let S::ForEach(_, name, _, body) = &mut stmt.kind {
                    self.values.push(HashSet::from([name.clone()]));
                    self.stmt(body)?;
                    self.values.pop();
                }
            }
            S::Expr(value) | S::Return(Some(value)) => self.expr(value)?,
            S::Unsafe(body) => self.stmt(body)?,
            S::Do(test, yes) | S::While(test, yes) | S::If(test, yes, _) => {
                self.expr(test)?;
                self.stmt(yes)?;
                if let S::If(_, _, Some(no)) = &mut stmt.kind {
                    self.stmt(no)?;
                }
            }
            S::For(init, test, step, body) => {
                self.values
                    .push(init.as_deref().and_then(Self::local).into_iter().collect());
                if let Some(s) = init {
                    self.stmt(s)?;
                }
                for e in test.iter_mut().chain(step.iter_mut()) {
                    self.expr(e)?;
                }
                self.stmt(body)?;
                self.values.pop();
            }
            S::Return(None) | S::Empty | S::Break | S::Continue => {}
        }
        Ok(())
    }

    // Built-in read-only properties are immutable typed values. Respect
    // local variables and user types that shadow the imported short names.
    fn builtin_property(&mut self, loc: &Loc, owner: &Expr, name: &str) -> Result<Option<E>> {
        if !matches!(name, "Get" | "Post" | "UTF8") {
            return Ok(None);
        }
        let Some(path) = path(owner) else {
            return Ok(None);
        };
        if self
            .values
            .iter()
            .any(|scope| scope.contains(path.split('.').next().unwrap()))
        {
            return Ok(None);
        }
        let Some(ty) = self.lookup(loc, &path)? else {
            return Ok(None);
        };
        let args = match (ty.as_str(), name) {
            (stdlib::HTTP_METHOD, "Get" | "Post") => vec![Expr {
                loc: loc.clone(),
                qualifier: None,
                kind: E::String(name.to_ascii_uppercase()),
            }],
            (stdlib::ENCODING, "UTF8") => vec![],
            _ => return Ok(None),
        };
        self.required.insert(ty.clone());
        Ok(Some(E::NewInstance(Type::Struct(ty), args, vec![])))
    }

    fn expr(&mut self, e: &mut Expr) -> Result<()> {
        let loc = &e.loc;
        match &mut e.kind {
            E::Default(ty) => {
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
            }
            E::NewMatrix(ty, rows, cols, values) => {
                self.ty(loc, ty)?;
                self.expr(rows)?;
                self.expr(cols)?;
                for v in values {
                    self.expr(v)?;
                }
            }
            E::Cell(test, yes, no) | E::Choice(test, yes, no) => {
                self.expr(test)?;
                self.expr(yes)?;
                self.expr(no)?;
            }
            E::Bind(_, init, body) | E::Guard(_, init, body) => {
                self.expr(init)?;
                self.expr(body)?;
            }
            E::OutVar(ty, name) => {
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
                if let Some(scope) = self.values.last_mut() {
                    scope.insert(name.clone());
                }
            }
            E::ByRef(inner, _) | E::Group(inner) | E::Unary(_, inner) | E::Increment(inner, ..) => {
                self.expr(inner)?
            }
            E::Member(owner, member) => {
                if let Some(value) = self.builtin_property(loc, owner, member)? {
                    e.kind = value;
                } else {
                    self.expr(owner)?;
                }
            }
            E::Switch(arms, other) => {
                for (test, value) in arms {
                    self.expr(test)?;
                    self.expr(value)?;
                }
                self.expr(other)?;
            }
            E::Pattern(_, a, b) | E::Binary(_, a, b) | E::Assign(a, _, b) | E::Index(a, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            E::NewArray(ty, size, values) => {
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
                if let Some(n) = size {
                    self.expr(n)?;
                }
                for v in values {
                    self.expr(v)?;
                }
            }
            E::Invoke(receiver, _, args) => {
                self.expr(receiver)?;
                for arg in args {
                    self.expr(arg)?;
                }
            }
            E::CollectionInit(base, elements) => {
                self.expr(base)?;
                for arg in elements.entries.iter_mut().flatten() {
                    self.expr(arg)?;
                }
            }
            E::NewInstance(ty, args, fields) => {
                self.ty(loc, ty)?;
                for arg in args {
                    self.expr(arg)?;
                }
                for (_, v) in fields {
                    self.expr(v)?;
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                if let Some((owner, method)) = ast::call_parts(name) {
                    let first = owner.split('.').next().unwrap();
                    if matches!(first, "int" | "long" | "float" | "double" | "string") {
                        e.qualifier = Some(Qualifier::Predefined);
                    } else if self.values.iter().any(|scope| scope.contains(first)) {
                        e.qualifier = Some(Qualifier::Value);
                    } else if let Some(resolved) = self.lookup(loc, owner)? {
                        if resolved.starts_with("System.") {
                            self.required.insert(resolved.clone());
                        }
                        e.qualifier = Some(Qualifier::Type(owner.into()));
                        *name = format!("{resolved}.{method}");
                    }
                }
                // Preserve the distinction between a lambda body and a direct
                // call argument until the receiver has been resolved. A user
                // type or local named Task cannot opt into lambda lowering.
                let task_run = name == "System.Threading.Tasks.Task.Run"
                    && matches!(e.qualifier, Some(Qualifier::Type(_)));
                if let [target] = args.as_mut_slice()
                    && matches!(target.qualifier, Some(Qualifier::TaskLambda))
                {
                    ensure!(
                        task_run,
                        "{loc}: error CSXX1002: a worker lambda requires System.Threading.Tasks.Task.Run"
                    );
                    target.qualifier = None;
                } else if task_run {
                    let [target] = args.as_mut_slice() else {
                        bail!(
                            "{loc}: error CSXX2024: Task.Run expects one method group or worker lambda"
                        );
                    };
                    let Some(method) = path(target) else {
                        bail!(
                            "{loc}: error CSXX2024: Task.Run expects a named static method, without parentheses"
                        );
                    };
                    target.kind = E::Call(method, vec![]);
                }
                for arg in args {
                    self.expr(arg)?;
                }
                if let E::GenericCall(_, types, _) = &mut e.kind {
                    for arg in types {
                        self.ty(loc, arg)?;
                    }
                }
            }
            E::This
            | E::Base
            | E::Integer(_)
            | E::Float(_)
            | E::Null
            | E::Bool(_)
            | E::String(_)
            | E::Name(_) => {}
        }
        Ok(())
    }
}
