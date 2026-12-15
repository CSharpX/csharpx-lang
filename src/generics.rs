//! Specialize explicitly typed static methods before ordinary semantic checks.
use crate::{
    ast::{Expr, ExprKind as E, File, Loc, Method, Stmt, StmtKind as S, Struct, Type},
    sema,
};
use anyhow::{Result, anyhow, ensure};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem,
};

struct Template {
    file: usize,
    class: usize,
    method: Method,
}

#[derive(Default)]
struct Expansion {
    templates: Vec<Template>,
    lookup: HashMap<String, usize>,
    structs: HashSet<String>,
    instances: HashMap<(usize, Vec<Type>), String>,
    pending: VecDeque<(usize, Vec<Type>, String)>,
}

pub fn expand(files: &mut [File]) -> Result<()> {
    let mut expansion = Expansion::default();
    for (i, file) in files.iter_mut().enumerate() {
        expansion
            .structs
            .extend(file.structs.iter().map(|s| s.name.clone()));
        for (j, class) in file.classes.iter_mut().enumerate() {
            if class.methods.iter().all(|m| m.type_params.is_empty()) {
                continue;
            }
            let mut names = HashSet::new();
            for method in mem::take(&mut class.methods) {
                let name = &method.name;
                let loc = &method.loc;
                ensure!(
                    names.insert(name.clone()) && *name != class.name,
                    "{loc}: error CSXX2002: conflicting method '{name}'"
                );
                if method.type_params.is_empty() {
                    class.methods.push(method);
                    continue;
                }
                let mut seen = HashSet::new();
                for p in &method.type_params {
                    ensure!(
                        seen.insert(p) && p != "var",
                        "{loc}: error CSXX2014: duplicate or unsupported type parameter '{p}'"
                    );
                }
                expansion
                    .lookup
                    .insert(format!("{}.{name}", class.name), expansion.templates.len());
                expansion.templates.push(Template {
                    file: i,
                    class: j,
                    method,
                });
            }
        }
    }

    for file in files.iter_mut() {
        for stmt in &mut file.top_level {
            Rewrite::new(&mut expansion, "", &[], &[]).stmt(stmt)?;
        }
        for class in &mut file.classes {
            for method in &mut class.methods {
                Rewrite::new(&mut expansion, &class.name, &[], &[]).stmt(&mut method.body)?;
            }
        }
    }
    if expansion.templates.is_empty() {
        return Ok(());
    }
    expansion.emit(files)?;
    expansion.validate(files.to_vec())
}

impl Expansion {
    // Record the signature before visiting its body. Both direct recursion and
    // mutual recursion then reuse the same instance, without a recursive walk.
    fn request(&mut self, id: usize, types: Vec<Type>, loc: &Loc) -> Result<String> {
        let method = &self.templates[id].method;
        ensure!(
            method.type_params.len() == types.len(),
            "{loc}: error CSXX2014: '{}' expects {} type arguments",
            method.name,
            method.type_params.len()
        );
        for ty in &types {
            let supported = match ty {
                Type::Struct(name) => self.structs.contains(name),
                Type::Void | Type::Null | Type::Array(_) | Type::Pointer(_) => false,
                _ => true,
            };
            ensure!(
                supported,
                "{loc}: error CSXX2014: unknown or unsupported type argument '{ty}'"
            );
        }
        let key = (id, types);
        if let Some(name) = self.instances.get(&key) {
            return Ok(name.clone());
        }
        // Type arguments cannot grow (e.g. F<T[]>), but permutations of many
        // parameters can still explode in size. Bound the entire work queue.
        ensure!(
            self.instances.len() < 4096,
            "{loc}: error CSXX2014: generic specialization limit exceeded"
        );
        // Keep names readable in diagnostics. Escape struct identifiers to
        // distinguish a user-defined @int from the built-in int, for example.
        let labels = key
            .1
            .iter()
            .map(|ty| match ty {
                Type::Struct(name) if !name.starts_with('<') => format!("@{name}"),
                _ => ty.to_string(),
            })
            .collect::<Vec<_>>();
        let name = format!("{}<{}>", method.name, labels.join(", "));
        self.pending.push_back((id, key.1.clone(), name.clone()));
        self.instances.insert(key, name.clone());
        Ok(name)
    }

    fn emit(&mut self, files: &mut [File]) -> Result<()> {
        while let Some((id, types, name)) = self.pending.pop_front() {
            let t = &self.templates[id];
            let class = &mut files[t.file].classes[t.class];
            let mut method = t.method.clone();
            method.name = name;
            let params = mem::take(&mut method.type_params);
            let mut rewrite = Rewrite::new(self, &class.name, &params, &types);
            rewrite.ty(&mut method.ret);
            for (loc, ty, param) in &mut method.params {
                rewrite.binding(loc, param)?;
                rewrite.ty(ty);
            }
            rewrite.stmt(&mut method.body)?;
            class.methods.push(method);
        }
        Ok(())
    }

    // Check every declaration, including unused ones, against distinct opaque
    // value types. They have no members, operators, conversions or null value.
    // These checking-only structs and methods never reach LLVM.
    fn validate(mut self, mut files: Vec<File>) -> Result<()> {
        for id in 0..self.templates.len() {
            let t = &self.templates[id];
            let loc = t.method.loc.clone();
            let mut types = vec![];
            for param in &t.method.type_params {
                let name = format!("<{param}>");
                if self.structs.insert(name.clone()) {
                    files[t.file].structs.push(Struct {
                        loc: loc.clone(),
                        name: name.clone(),
                        fields: vec![],
                    });
                }
                types.push(Type::Struct(name));
            }
            self.request(id, types, &loc)?;
        }
        self.emit(&mut files)?;
        sema::check(files, sema::Mode::Validation)?;
        Ok(())
    }
}

struct Rewrite<'a> {
    expansion: &'a mut Expansion,
    class: &'a str,
    params: &'a [String],
    types: &'a [Type],
}

impl<'a> Rewrite<'a> {
    fn new(
        expansion: &'a mut Expansion,
        class: &'a str,
        params: &'a [String],
        types: &'a [Type],
    ) -> Self {
        Self {
            expansion,
            class,
            params,
            types,
        }
    }

    fn binding(&self, loc: &Loc, name: &str) -> Result<()> {
        ensure!(
            !self.params.iter().any(|p| p == name),
            "{loc}: error CSXX2014: '{name}' is a type parameter"
        );
        Ok(())
    }

    fn ty(&self, ty: &mut Type) {
        match ty {
            Type::Array(element) => self.ty(element),
            Type::Struct(name) => {
                if let Some(i) = self.params.iter().position(|p| p == name) {
                    *ty = self.types[i].clone();
                }
            }
            _ => {}
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt) -> Result<()> {
        match &mut stmt.kind {
            S::Block(items) => {
                for item in items {
                    self.stmt(item)?;
                }
            }
            S::Local(ty, name, init) | S::ForEach(ty, name, init, _) => {
                self.binding(&stmt.loc, name)?;
                if let Some(t) = ty {
                    self.ty(t);
                }
                self.expr(init)?;
                if let S::ForEach(_, _, _, body) = &mut stmt.kind {
                    self.stmt(body)?;
                }
            }
            S::Unsafe(block) => self.stmt(block)?,
            S::Expr(e) | S::Return(Some(e)) => self.expr(e)?,
            S::While(cond, body) => {
                self.expr(cond)?;
                self.stmt(body)?;
            }
            S::If(cond, yes, no) => {
                self.expr(cond)?;
                self.stmt(yes)?;
                if let Some(no) = no {
                    self.stmt(no)?;
                }
            }
            S::For(init, cond, step, body) => {
                if let Some(init) = init {
                    self.stmt(init)?;
                }
                if let Some(cond) = cond {
                    self.expr(cond)?;
                }
                if let Some(step) = step {
                    self.expr(step)?;
                }
                self.stmt(body)?;
            }
            S::Return(None) | S::Break | S::Continue | S::Empty => {}
        }
        Ok(())
    }

    fn expr(&mut self, expr: &mut Expr) -> Result<()> {
        let loc = &expr.loc;
        match &mut expr.kind {
            E::Group(e) | E::Unary(_, e) | E::Member(e, _) | E::Increment(e, ..) => self.expr(e)?,
            E::Binary(_, a, b) | E::Index(a, b) | E::Assign(a, _, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            E::NewArray(ty, size, values) => {
                if let Some(t) = ty {
                    self.ty(t);
                }
                if let Some(n) = size {
                    self.expr(n)?;
                }
                for v in values {
                    self.expr(v)?;
                }
            }
            E::NewStruct(name, fields) => {
                self.binding(loc, name)?; // new T() would require a constructor constraint.
                for (_, value) in fields {
                    self.expr(value)?;
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                for arg in args.iter_mut() {
                    self.expr(arg)?;
                }
                let (owner, method) = name.split_once('.').unwrap_or((self.class, name));
                if name.contains('.') {
                    self.binding(loc, owner)?;
                    ensure!(
                        !self
                            .expansion
                            .lookup
                            .contains_key(&format!("{}.{owner}", self.class)),
                        "{loc}: error CSXX2008: '{owner}' refers to a method"
                    );
                } else {
                    self.binding(loc, method)?;
                }
                let id = self
                    .expansion
                    .lookup
                    .get(&format!("{owner}.{method}"))
                    .copied();
                if let E::GenericCall(name, types, args) = &mut expr.kind {
                    let id = id.ok_or_else(|| {
                        anyhow!("{loc}: error CSXX2014: unknown generic method '{name}'")
                    })?;
                    for ty in types.iter_mut() {
                        self.ty(ty);
                    }
                    let mut target = self.expansion.request(id, mem::take(types), loc)?;
                    if let Some((class, _)) = name.split_once('.') {
                        target = format!("{class}.{target}");
                    }
                    expr.kind = E::Call(target, mem::take(args));
                } else {
                    ensure!(
                        id.is_none(),
                        "{loc}: error CSXX2014: explicit type arguments required"
                    );
                }
            }
            E::Integer(_) | E::Float(_) | E::Null | E::Bool(_) | E::String(_) | E::Name(_) => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser;
    use std::path::Path;

    fn expand_source(source: &str) -> Result<File> {
        let mut file = parser::parse(Path::new("Generic.csxx"), source)?;
        expand(std::slice::from_mut(&mut file))?;
        Ok(file)
    }

    #[test]
    fn recursive_instances_are_interned_and_unused_bodies_stay_out_of_codegen() {
        let file = expand_source(
            "var a = C.A<int>(1);
             var b = C.A<int>(2);
             var c = C.A<@int>(new @int());
             struct @int { public int Value; }
             class C {
                 public static T A<T>(T x) => B<T>(x);
                 static T B<T>(T x) => A<T>(x);
                 static U Unused<U>(U x) => x;
             }",
        )
        .unwrap();
        assert_eq!(file.structs.len(), 1);
        let methods = &file.classes[0].methods;
        assert_eq!(methods.len(), 4);
        assert!(methods.iter().all(|m| m.type_params.is_empty()));
        assert_eq!(methods.iter().filter(|m| m.ret == Type::Int).count(), 2);
        assert_eq!(
            methods
                .iter()
                .filter(|m| m.ret == Type::Struct("int".into()))
                .count(),
            2
        );
    }

    #[test]
    fn invalid_declarations_are_checked_even_when_unused() {
        for (decl, code) in [
            ("static T Add<T>(T a, T b) => a + b;", "CSXX2007"),
            ("static T Missing<T>(T a) => null;", "CSXX2003"),
            ("static U Bad<T, U>(T x) => x;", "CSXX2003"),
            ("static T Make<T>() => new T();", "CSXX2014"),
            ("static int Length<T>(T x) => x.Length;", "CSXX2010"),
            ("static void F<T, T>() {}", "CSXX2014"),
            ("static void F<T>(int T) {}", "CSXX2014"),
            ("static void F<T>() { int T = 1; }", "CSXX2014"),
            ("static void F<T>() => F<T[]>();", "CSXX2014"),
            ("static void F<T>() {} static void F() {}", "CSXX2002"),
            ("static void F<T>() where T : struct {}", "CSXX1002"),
        ] {
            let source = format!("class C {{ {decl} }}");
            let error = expand_source(&source).expect_err(decl).to_string();
            assert!(error.contains(code), "{decl}: {error}");
        }
    }

    #[test]
    fn calls_require_explicit_valid_arguments_and_obey_name_lookup() {
        for (call, code) in [
            ("C.Id(1);", "CSXX2014"),
            ("C.Id<>(1);", "CSXX1003"),
            ("C.Id<int, int>(1);", "CSXX2014"),
            ("C.Id<Unknown>(1);", "CSXX2014"),
            ("C.Id<int>(false);", "CSXX2003"),
            ("C.Private<int>(1);", "CSXX2008"),
            ("C.Missing<int>(1);", "CSXX2014"),
            ("int C = 0; C.Id<int>(1);", "CSXX2008"),
        ] {
            let source = format!(
                "{call} class C {{
                public static T Id<T>(T x) => x;
                static T Private<T>(T x) => x;
            }}"
            );
            let error = expand_source(&source).expect_err(call).to_string();
            assert!(error.contains(code), "{call}: {error}");
        }
        let error = expand_source(
            "class C {
                static T Id<T>(T x) => x;
                static void Run() { int Id = 0; Id<int>(1); }
            }",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("CSXX2008"), "{error}");
        let error = expand_source("C.Id<int>(1, 2); class C { public static T Id<T>(T x) => x; }")
            .unwrap_err()
            .to_string();
        assert!(error.contains("C.Id<int>"), "{error}");
    }
}
