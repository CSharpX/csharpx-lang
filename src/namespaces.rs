//! Bind source spellings before generic expansion. A using directive belongs
//! to its lexical scope, so sibling namespace blocks cannot leak imports.
use crate::ast::{self, Expr, ExprKind as E, File, Import, Loc, Stmt, StmtKind as S, Type};
use anyhow::{Result, bail, ensure};
use std::collections::HashSet;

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

pub fn resolve(units: &mut [File]) -> Result<()> {
    let mut types = HashSet::new();
    let mut namespaces = HashSet::new();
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
    for file in units {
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
        let mut resolver = Resolver {
            types: &types,
            namespace: &file.namespace,
            imports: &file.imports,
            parameters: &[],
        };
        for stmt in &mut file.top_level {
            resolver.stmt(stmt)?;
        }
        for s in &mut file.structs {
            resolver.parameters = &s.type_params;
            for (loc, ty, _) in &mut s.fields {
                resolver.ty(loc, ty)?;
            }
        }
        for class in &mut file.classes {
            for method in &mut class.methods {
                resolver.parameters = &method.type_params;
                resolver.ty(&method.loc, &mut method.ret)?;
                for (loc, ty, _) in &mut method.params {
                    resolver.ty(loc, ty)?;
                }
                resolver.stmt(&mut method.body)?;
            }
        }
    }
    Ok(())
}

struct Resolver<'a> {
    types: &'a HashSet<String>,
    namespace: &'a str,
    imports: &'a [Import],
    parameters: &'a [String],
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

    fn ty(&self, loc: &Loc, ty: &mut Type) -> Result<()> {
        match ty {
            Type::Struct(name) | Type::Generic(name, _) => {
                if let Some(resolved) = self.lookup(loc, name)? {
                    *name = resolved;
                }
                if let Type::Generic(_, args) = ty {
                    for arg in args {
                        self.ty(loc, arg)?;
                    }
                }
            }
            Type::Array(item) | Type::Pointer(item) => self.ty(loc, item)?,
            _ => {}
        }
        Ok(())
    }

    fn stmt(&self, stmt: &mut Stmt) -> Result<()> {
        match &mut stmt.kind {
            S::Block(body) => {
                for child in body {
                    self.stmt(child)?;
                }
            }
            S::Local(ty, _, value) | S::ForEach(ty, _, value, _) => {
                if let Some(ty) = ty {
                    self.ty(&stmt.loc, ty)?;
                }
                self.expr(value)?;
                if let S::ForEach(_, _, _, body) = &mut stmt.kind {
                    self.stmt(body)?;
                }
            }
            S::Expr(value) | S::Return(Some(value)) => self.expr(value)?,
            S::Unsafe(body) => self.stmt(body)?,
            S::While(test, yes) | S::If(test, yes, _) => {
                self.expr(test)?;
                self.stmt(yes)?;
                if let S::If(_, _, Some(no)) = &mut stmt.kind {
                    self.stmt(no)?;
                }
            }
            S::For(init, test, step, body) => {
                if let Some(s) = init {
                    self.stmt(s)?;
                }
                for e in test.iter_mut().chain(step.iter_mut()) {
                    self.expr(e)?;
                }
                self.stmt(body)?;
            }
            S::Return(None) | S::Empty | S::Break | S::Continue => {}
        }
        Ok(())
    }

    fn expr(&self, e: &mut Expr) -> Result<()> {
        let loc = &e.loc;
        match &mut e.kind {
            E::Group(inner)
            | E::Unary(_, inner)
            | E::Member(inner, _)
            | E::Increment(inner, ..) => self.expr(inner)?,
            E::Binary(_, a, b) | E::Assign(a, _, b) | E::Index(a, b) => {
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
            E::NewStruct(ty, fields) => {
                self.ty(loc, ty)?;
                for (_, v) in fields {
                    self.expr(v)?;
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                if let Some((owner, method)) = ast::call_parts(name)
                    && let Some(resolved) = self.lookup(loc, owner)?
                    && resolved != owner
                {
                    e.qualifier = Some(owner.into());
                    *name = format!("{resolved}.{method}");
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
            E::Integer(_) | E::Float(_) | E::Null | E::Bool(_) | E::String(_) | E::Name(_) => {}
        }
        Ok(())
    }
}
