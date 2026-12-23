//! Bind source spellings before generic expansion. A using directive belongs
//! to its lexical scope, so sibling namespace blocks cannot leak imports.
use crate::ast::{
    self, Expr, ExprKind as E, File, Import, Loc, Qualifier, Stmt, StmtKind as S, Type,
};
use crate::stdlib;
use anyhow::{Result, bail, ensure};
use std::collections::{HashMap, HashSet};

fn is_builtin_type_prefix(name: &str) -> bool {
    name.starts_with("System.") || name.starts_with("Microsoft.Win32.")
}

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
    let builtin_values = stdlib::value_types();
    let mut types = builtin_types.clone();
    let mut value_types = builtin_values.clone();
    let mut namespaces = HashSet::from([
        "System.Buffers".to_owned(),
        "System.Buffers.Binary".to_owned(),
        "System.Buffers.Text".to_owned(),
        "System.IO.Hashing".to_owned(),
        "System.IO.Pipes".to_owned(),
        "System.IO.MemoryMappedFiles".to_owned(),
        "System.Linq".to_owned(),
        "System.Data".to_owned(),
        "System.Data.Sqlite".to_owned(),
        "System.Data.Postgres".to_owned(),
        "System.Diagnostics".to_owned(),
        "System.Threading".to_owned(),
        "System.Threading.Tasks".to_owned(),
        "System.Threading.Channels".to_owned(),
        "System.Net".to_owned(),
        "System.Net.Http".to_owned(),
        "System.Net.Sockets".to_owned(),
        "System.Text".to_owned(),
        "System.Text.Json".to_owned(),
        "System.Text.RegularExpressions".to_owned(),
        "System.Collections".to_owned(),
        "System.Collections.Generic".to_owned(),
        "System.Collections.Concurrent".to_owned(),
        "System.Runtime".to_owned(),
        "System.Runtime.InteropServices".to_owned(),
        "System.Numerics".to_owned(),
        "Microsoft".to_owned(),
        "Microsoft.Win32".to_owned(),
    ]);
    for file in units.iter_mut() {
        ensure!(
            file.namespace != "System"
                && !file.namespace.starts_with("System.")
                && file.namespace != "Microsoft.Win32"
                && !file.namespace.starts_with("Microsoft.Win32."),
            "{}: error CSXX2016: the System namespace is reserved for built-ins",
            file.loc
        );
        namespaces.extend(ancestors(&file.namespace).map(str::to_owned));
        for c in &mut file.classes {
            if !c.name.is_empty() {
                c.name = qualify(&file.namespace, &c.name);
                types.insert(c.name.clone());
            }
        }
        for s in &mut file.structs {
            s.name = qualify(&file.namespace, &s.name);
            types.insert(s.name.clone());
            value_types.insert(s.name.clone());
        }
    }
    let mut enums = HashMap::new();
    for file in units.iter_mut() {
        for decl in &mut file.enums {
            decl.name = qualify(&file.namespace, &decl.name);
            ensure!(
                !matches!(decl.name.as_str(), "System" | "Console" | "var")
                    && !namespaces.contains(&decl.name)
                    && types.insert(decl.name.clone()),
                "{}: error CSXX2002: conflicting type '{}'",
                decl.loc,
                decl.name
            );
            enums.insert(decl.name.clone(), crate::sema::enums::define(decl)?);
        }
    }
    for file in units.iter_mut() {
        for (name, loc) in file
            .classes
            .iter()
            .filter(|c| !c.name.is_empty())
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
                "System" | "System.IO" | "System.Buffers" | "System.Runtime.InteropServices"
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
            if path == "System.Linq" && !import.implicit {
                required.insert(stdlib::LINQ.into());
            }
            import.path = path;
        }
        resolve_file(
            file,
            &mut required,
            &types,
            &value_types,
            &enums,
            &namespaces,
        )?;
    }
    let first_builtin = units.len();
    stdlib::append(units, &required)?;
    // Resolve the library in isolation. User declarations must never
    // intercept references between types in the System namespace.
    for file in &mut units[first_builtin..] {
        resolve_file(
            file,
            &mut required,
            &builtin_types,
            &builtin_values,
            &HashMap::new(),
            &namespaces,
        )?;
    }
    crate::functional::builtin_types(units, &required);
    Ok(())
}

fn collect_top_locals_expr(expr: &Expr, out: &mut HashSet<String>) {
    match &expr.kind {
        E::OutVar(_, name) | E::Capture(_, name, _) if !name.starts_with('#') && name != "_" => {
            out.insert(name.clone());
            if let E::Capture(_, _, inner) = &expr.kind {
                collect_top_locals_expr(inner, out);
            }
        }
        E::Capture(_, _, inner)
        | E::Cast(_, inner)
        | E::As(inner, _)
        | E::Position(inner, ..)
        | E::ByRef(inner, _)
        | E::InRef(inner)
        | E::Throw(inner)
        | E::Group(inner)
        | E::Unary(_, inner)
        | E::Increment(inner, ..)
        | E::Present(_, inner)
        | E::Member(inner, _) => collect_top_locals_expr(inner, out),
        E::Pattern(_, a, b)
        | E::Binary(_, a, b)
        | E::Assign(a, _, b)
        | E::Index(a, b)
        | E::Bind(_, a, b, _)
        | E::Guard(_, a, b) => {
            collect_top_locals_expr(a, out);
            collect_top_locals_expr(b, out);
        }
        E::Cell(a, b, c) | E::Choice(a, b, c) => {
            collect_top_locals_expr(a, out);
            collect_top_locals_expr(b, out);
            collect_top_locals_expr(c, out);
        }
        E::Property(path, body, _) => {
            for (_, m) in path {
                collect_top_locals_expr(m, out);
            }
            collect_top_locals_expr(body, out);
        }
        E::Switch(arms, other) => {
            for (t, v) in arms {
                collect_top_locals_expr(t, out);
                collect_top_locals_expr(v, out);
            }
            collect_top_locals_expr(other, out);
        }
        E::StackAlloc(_, count) => collect_top_locals_expr(count, out),
        E::NewArray(_, size, values) => {
            if let Some(n) = size {
                collect_top_locals_expr(n, out);
            }
            for v in values {
                collect_top_locals_expr(v, out);
            }
        }
        E::NewMatrix(_, rows, cols, values) => {
            collect_top_locals_expr(rows, out);
            collect_top_locals_expr(cols, out);
            for v in values {
                collect_top_locals_expr(v, out);
            }
        }
        E::Invoke(recv, _, args) | E::GenericInvoke(recv, _, _, args) => {
            collect_top_locals_expr(recv, out);
            for a in args {
                collect_top_locals_expr(a, out);
            }
        }
        E::Call(_, args) | E::GenericCall(_, _, args) => {
            for a in args {
                collect_top_locals_expr(a, out);
            }
        }
        E::With(base, fields) => {
            collect_top_locals_expr(base, out);
            for (_, v) in fields {
                collect_top_locals_expr(v, out);
            }
        }
        E::CollectionInit(base, elements) => {
            collect_top_locals_expr(base, out);
            for a in elements.entries.iter().flatten() {
                collect_top_locals_expr(a, out);
            }
        }
        E::Sequence(items) => {
            for item in items {
                collect_top_locals_expr(item, out);
            }
        }
        E::NewInstance(_, args, fields) => {
            for a in args {
                collect_top_locals_expr(a, out);
            }
            for (_, v) in fields {
                collect_top_locals_expr(v, out);
            }
        }
        E::TargetNew(args, fields, inits) => {
            for a in args {
                collect_top_locals_expr(a, out);
            }
            for (_, v) in fields {
                collect_top_locals_expr(v, out);
            }
            if let Some(elements) = inits {
                for a in elements.entries.iter().flatten() {
                    collect_top_locals_expr(a, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_top_locals(stmts: &[Stmt], out: &mut HashSet<String>) {
    for stmt in stmts {
        match &stmt.kind {
            S::Block(inner) => collect_top_locals(inner, out),
            S::Local(_, name, val) | S::Using(_, name, val, _) => {
                out.insert(name.clone());
                collect_top_locals_expr(val, out);
            }
            S::Const(_, _, val) => {
                collect_top_locals_expr(val, out);
            }
            S::Uninitialized(_, name) => {
                out.insert(name.clone());
            }
            S::ForEach(_, name, val, body) => {
                out.insert(name.clone());
                collect_top_locals_expr(val, out);
                collect_top_locals(std::slice::from_ref(body), out);
            }
            S::For(init, test, step, body) => {
                if let Some(s) = init {
                    collect_top_locals(std::slice::from_ref(s), out);
                }
                for e in test.iter().chain(step.iter()) {
                    collect_top_locals_expr(e, out);
                }
                collect_top_locals(std::slice::from_ref(body), out);
            }
            S::If(cond, yes, no) => {
                collect_top_locals_expr(cond, out);
                collect_top_locals(std::slice::from_ref(yes), out);
                if let Some(n) = no {
                    collect_top_locals(std::slice::from_ref(n), out);
                }
            }
            S::While(cond, body) | S::Do(cond, body) => {
                collect_top_locals_expr(cond, out);
                collect_top_locals(std::slice::from_ref(body), out);
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                collect_top_locals(std::slice::from_ref(body), out);
                for c in catches {
                    if let Some(name) = &c.name {
                        out.insert(name.clone());
                    }
                    collect_top_locals(std::slice::from_ref(&c.body), out);
                }
                if let Some(f) = finally {
                    collect_top_locals(std::slice::from_ref(f), out);
                }
            }
            S::Unsafe(body) | S::Overflow(_, body) => {
                collect_top_locals(std::slice::from_ref(body), out);
            }
            S::Expr(e) | S::Return(Some(e)) | S::Throw(Some(e)) => {
                collect_top_locals_expr(e, out);
            }
            _ => {}
        }
    }
}

fn resolve_file(
    file: &mut File,
    required: &mut HashSet<String>,
    types: &HashSet<String>,
    value_types: &HashSet<String>,
    enums: &HashMap<String, Type>,
    namespaces: &HashSet<String>,
) -> Result<()> {
    let mut top_locals = HashSet::from(["args".to_owned()]);
    if !file.top_level.is_empty() {
        collect_top_locals(&file.top_level, &mut top_locals);
        let top_consts: Vec<ast::ClassField> = file
            .top_level
            .iter()
            .filter_map(|s| match &s.kind {
                S::Const(ty, name, val) => Some(ast::ClassField {
                    loc: s.loc.clone(),
                    name: name.clone(),
                    ty: ty.clone(),
                    access: ast::Access::Private,
                    property: false,
                    required: false,
                    is_static: true,
                    is_const: true,
                    const_value: Some(val.clone()),
                    setter: ast::Setter::Constructor,
                }),
                _ => None,
            })
            .collect();
        if !top_consts.is_empty()
            && let Some(top_class) = file
                .classes
                .iter_mut()
                .find(|c| c.name == ast::TOP_LEVEL_CLASS)
        {
            top_class.fields.extend(top_consts);
        }
    }
    let top_methods: HashSet<String> = file
        .classes
        .iter()
        .filter(|c| c.name == ast::TOP_LEVEL_CLASS)
        .flat_map(|c| c.methods.iter().map(|m| m.name.clone()))
        .collect();
    let mut resolver = Resolver {
        required,
        types,
        value_types,
        enums,
        namespaces,
        namespace: &file.namespace,
        imports: &file.imports,
        parameters: &[],
        method_params: &[],
        struct_params: HashSet::new(),
        values: vec![ValueScope::new(["args".to_owned()])],
        top_fn_context: None,
    };
    resolver.block(&mut file.top_level)?;
    resolver.values.clear();
    let mut struct_fields_by_owner: HashMap<String, Vec<String>> = HashMap::new();
    for s in &mut file.structs {
        resolver.parameters = &s.type_params;
        resolver.struct_params = s
            .rules
            .iter()
            .filter(|r| r.reference == Some(false))
            .map(|r| r.name.clone())
            .collect();
        for rule in &mut s.rules {
            for ty in &mut rule.bounds {
                resolver.ty(&s.loc, ty)?;
            }
        }
        for (loc, ty, _) in &mut s.fields {
            resolver.ty(loc, ty)?;
        }
        struct_fields_by_owner.insert(
            s.name.clone(),
            s.fields.iter().map(|(_, _, id)| id.clone()).collect(),
        );
        resolver.struct_params.clear();
    }
    for class in &mut file.classes {
        resolver.parameters = &class.type_params;
        let class_struct_params: HashSet<String> = class
            .rules
            .iter()
            .filter(|r| r.reference == Some(false))
            .map(|r| r.name.clone())
            .collect();
        resolver.struct_params.clone_from(&class_struct_params);
        for rule in &mut class.rules {
            for ty in &mut rule.bounds {
                resolver.ty(&class.loc, ty)?;
            }
        }
        for (loc, ty) in &mut class.interfaces {
            resolver.ty(loc, ty)?;
        }
        for field in &mut class.fields {
            resolver.ty(&field.loc, &mut field.ty)?;
        }
        let inherited_struct_fields = ast::struct_owner(&class.name)
            .and_then(|owner| struct_fields_by_owner.get(&owner))
            .into_iter()
            .flatten()
            .cloned();
        resolver.values.push(ValueScope::new(
            class
                .fields
                .iter()
                .map(|f| f.name.clone())
                .chain(
                    class
                        .methods
                        .iter()
                        .filter_map(|m| m.computed_property().map(str::to_owned)),
                )
                .chain(inherited_struct_fields),
        ));
        for field in &mut class.fields {
            if let Some(val) = &mut field.const_value {
                resolver.expr(val)?;
            }
        }
        if let Some(com) = &mut class.com_import {
            resolver.required.insert(stdlib::COM_EXCEPTION.into());
            resolver
                .required
                .insert(stdlib::INVALID_CAST_EXCEPTION.into());
            if let Some(cc) = &mut com.coclass {
                resolver.ty(&class.loc, cc)?;
            }
        }
        for method in &mut class.methods {
            resolver.method_params = &method.type_params;
            resolver.struct_params.clone_from(&class_struct_params);
            for rule in &method.rules {
                if rule.reference == Some(false) {
                    resolver.struct_params.insert(rule.name.clone());
                } else {
                    resolver.struct_params.remove(&rule.name);
                }
            }
            for rule in &mut method.rules {
                for ty in &mut rule.bounds {
                    resolver.ty(&method.loc, ty)?;
                }
            }
            resolver.ty(&method.loc, &mut method.ret)?;
            for (loc, ty, _) in &mut method.params {
                resolver.ty(loc, ty)?;
            }
            for e in method.param_defaults.iter_mut().flatten() {
                resolver.expr(e)?;
            }
            resolver
                .values
                .push(ValueScope::new(method.params.iter().map(|p| p.2.clone())));
            resolver.top_fn_context = (class.name == ast::TOP_LEVEL_CLASS).then_some((
                &method.name,
                &top_locals,
                &top_methods,
            ));
            if let Some(args) = &mut method.base_args {
                for arg in args {
                    resolver.expr(arg)?;
                }
            }
            resolver.stmt(&mut method.body)?;
            resolver.top_fn_context = None;
            resolver.method_params = &[];
            resolver.values.pop();
        }
        resolver.struct_params.clear();
        resolver.values.pop();
    }
    Ok(())
}

struct ValueScope {
    names: HashSet<String>,
    // An escaped out declaration can appear later in the same block,
    // even after a use inside a nested block or a lambda.
    first_underscore: Option<Box<Loc>>,
}

impl ValueScope {
    fn new(names: impl IntoIterator<Item = String>) -> Self {
        Self {
            names: names.into_iter().collect(),
            first_underscore: None,
        }
    }
}

struct Resolver<'a> {
    required: &'a mut HashSet<String>,
    types: &'a HashSet<String>,
    value_types: &'a HashSet<String>,
    enums: &'a HashMap<String, Type>,
    namespaces: &'a HashSet<String>,
    namespace: &'a str,
    imports: &'a [Import],
    parameters: &'a [String],
    method_params: &'a [String],
    struct_params: HashSet<String>,
    values: Vec<ValueScope>,
    top_fn_context: Option<(&'a str, &'a HashSet<String>, &'a HashSet<String>)>,
}

impl Resolver<'_> {
    // A later local shadows a field or an outer declaration throughout
    // its block. Remember this use up to the nearest existing binding.
    fn remember_underscore(&mut self, loc: &Loc) {
        for scope in self.values.iter_mut().rev() {
            if scope.names.contains("_") {
                break;
            }
            scope
                .first_underscore
                .get_or_insert_with(|| Box::new(loc.clone()));
        }
    }

    fn underscore_bound(&self, loc: &Loc) -> Result<bool> {
        Ok(self.values.iter().any(|scope| scope.names.contains("_"))
            || self
                .parameters
                .iter()
                .chain(self.method_params)
                .any(|p| p == "_")
            || self.lookup(loc, "_")?.is_some())
    }

    fn enum_type(&self, name: &str) -> Result<Option<&Type>> {
        if let Some(ty) = stdlib::builtin_enum(name)? {
            return Ok(Some(ty));
        }
        Ok(self.enums.get(name))
    }

    fn lookup(&self, loc: &Loc, name: &str) -> Result<Option<String>> {
        if self
            .parameters
            .iter()
            .chain(self.method_params)
            .any(|p| p == name)
        {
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
            let mut explicit_found = None;
            let mut implicit_found = None;
            for import in self.imports.iter().filter(|i| i.scope == scope) {
                let candidate = qualify(&import.path, name);
                if self.types.contains(&candidate) {
                    let slot = if import.implicit {
                        &mut implicit_found
                    } else {
                        &mut explicit_found
                    };
                    if let Some(other) = slot.as_ref()
                        && other != &candidate
                    {
                        bail!(
                            "{loc}: error CSXX2016: '{name}' is ambiguous between '{other}' and '{candidate}'"
                        );
                    }
                    *slot = Some(candidate);
                }
            }
            if let Some(found) = explicit_found.or(implicit_found) {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    fn ty(&mut self, loc: &Loc, ty: &mut Type) -> Result<()> {
        match ty {
            Type::Struct(name) | Type::Generic(name, _) => {
                if is_builtin_type_prefix(name) && self.types.contains(name) {
                    self.required.insert(name.clone());
                }
                if let Some(resolved) = self.lookup(loc, name)? {
                    if let Some(scalar) = Type::scalar_alias(&resolved) {
                        ensure!(
                            !matches!(ty, Type::Generic(..)),
                            "{loc}: error CSXX2014: {scalar} has no type parameters"
                        );
                        *ty = scalar;
                        return Ok(());
                    }
                    if is_builtin_type_prefix(&resolved) {
                        self.required.insert(resolved.clone());
                    }
                    if let Some(def) = self.enum_type(&resolved)? {
                        ensure!(
                            !matches!(ty, Type::Generic(..)),
                            "{loc}: error CSXX2014: enum types have no type parameters"
                        );
                        *ty = def.clone();
                        return Ok(());
                    }
                    *name = resolved;
                }
                if matches!(name.as_str(), stdlib::SPAN | stdlib::READONLY_SPAN) {
                    let Type::Generic(_, args) = ty else {
                        bail!("{loc}: error CSXX2028: a span requires one scalar element type");
                    };
                    let [element] = args.as_mut_slice() else {
                        bail!("{loc}: error CSXX2028: a span requires one scalar element type");
                    };
                    // Preserve open parameters until ordinary method specialization.
                    // Every concrete instantiation is checked before code generation.
                    return self.ty(loc, element);
                }
                if name == stdlib::NATIVE_BUFFER {
                    let Type::Generic(_, args) = ty else {
                        bail!(
                            "{loc}: error CSXX2028: NativeBuffer<T> requires one scalar element type"
                        );
                    };
                    let [element] = args.as_mut_slice() else {
                        bail!(
                            "{loc}: error CSXX2028: NativeBuffer<T> requires one scalar element type"
                        );
                    };
                    return self.ty(loc, element);
                }
                let closed = match name.as_str() {
                    stdlib::MEMORY => Some(stdlib::WRITABLE_MEMORY),
                    stdlib::READONLY_MEMORY => Some(stdlib::BYTE_MEMORY),
                    stdlib::ARRAY_POOL => Some(stdlib::BYTE_ARRAY_POOL),
                    stdlib::MEMORY_POOL => Some(stdlib::BYTE_MEMORY_POOL),
                    stdlib::MEMORY_OWNER => Some(stdlib::BYTE_MEMORY_OWNER),
                    _ => None,
                };
                if let Some(layout) = closed {
                    if let Type::Generic(_, args) = ty
                        && let [t] = args.as_mut_slice()
                    {
                        self.ty(loc, t)?;
                        if *t == Type::Byte {
                            *ty = Type::Struct(layout.into());
                            return Ok(());
                        }
                    }
                    bail!("{loc}: error CSXX2030: only {layout} is supported");
                }
                if matches!(
                    name.as_str(),
                    "System.Func" | "System.Action" | "System.Predicate" | "System.Comparison"
                ) {
                    let arity = match ty {
                        Type::Generic(_, args) => args.len(),
                        _ => 0,
                    };
                    let (Type::Struct(name) | Type::Generic(name, _)) = ty else {
                        unreachable!()
                    };
                    ensure!(
                        match name.as_str() {
                            "System.Func" => (1..=17).contains(&arity),
                            "System.Action" => arity <= 16,
                            _ => arity == 1,
                        },
                        "{loc}: error CSXX2025: invalid delegate arity for '{name}'"
                    );
                    name.push_str(&format!("#{arity}"));
                    self.required.insert(name.clone());
                }
                let task = matches!(ty,Type::Generic(n,_)|Type::Struct(n) if n==stdlib::TASK);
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
            Type::Annotated(item) => {
                if let Type::Struct(p) = item.as_ref()
                    && self
                        .parameters
                        .iter()
                        .chain(self.method_params)
                        .any(|tp| tp == p)
                {
                    if self.struct_params.contains(p) {
                        self.required.insert(stdlib::NULLABLE.into());
                        *ty = Type::Generic(stdlib::NULLABLE.into(), vec![*item.clone()]);
                    }
                    return Ok(());
                }
                self.ty(loc, item)?;
                ensure!(
                    !item.span_view() && !item.byte_memory(),
                    "{loc}: error CSXX2028: '{item}' cannot be made nullable"
                );
                let is_value = item.numeric()
                    || matches!(item.as_ref(), Type::Bool | Type::Char | Type::Enum(_))
                    || matches!(
                        item.as_ref(),
                        Type::Struct(n) | Type::Generic(n, _) if self.value_types.contains(n)
                    );
                if is_value {
                    self.required.insert(stdlib::NULLABLE.into());
                    *ty = Type::Generic(stdlib::NULLABLE.into(), vec![*item.clone()]);
                }
            }
            Type::Matrix(item) | Type::Array(item) | Type::Pointer(item) | Type::ByRef(item, _) => {
                self.ty(loc, item)?
            }
            _ => {}
        }
        Ok(())
    }

    // Value receivers take precedence over imported type names. Decide this
    // before specialization can mistake an instance call for a static one.
    fn block(&mut self, body: &mut [Stmt]) -> Result<()> {
        self.values
            .push(ValueScope::new(body.iter().filter_map(Self::local)));
        for child in body {
            self.stmt(child)?;
        }
        self.values.pop();
        Ok(())
    }

    fn local(stmt: &Stmt) -> Option<String> {
        match &stmt.kind {
            S::Local(_, name, _)
            | S::Const(_, name, _)
            | S::Using(_, name, _, _)
            | S::Uninitialized(_, name) => Some(name.clone()),
            _ => None,
        }
    }

    fn stmt(&mut self, stmt: &mut Stmt) -> Result<()> {
        if let S::Using(_, _, _, mode) = stmt.kind {
            self.required.insert(match mode {
                ast::Disposal::Sync => stdlib::DISPOSABLE.into(),
                ast::Disposal::Async => stdlib::ASYNC_DISPOSABLE.into(),
            });
        }
        match &mut stmt.kind {
            S::Block(body) => self.block(body)?,
            S::Uninitialized(ty, _) => self.ty(&stmt.loc, ty)?,
            S::Const(ty, _, value) => {
                self.ty(&stmt.loc, ty)?;
                self.expr(value)?;
            }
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
                    self.values
                        .push(ValueScope::new(catch.name.iter().cloned()));
                    self.stmt(&mut catch.body)?;
                    self.values.pop();
                }
                if let Some(cleanup) = finally {
                    self.stmt(cleanup)?;
                }
            }
            S::Local(ty, _, value) | S::Using(ty, _, value, _) | S::ForEach(ty, _, value, _) => {
                if let Some(ty) = ty {
                    self.ty(&stmt.loc, ty)?;
                }
                self.expr(value)?;
                if let S::ForEach(_, name, _, body) = &mut stmt.kind {
                    self.values.push(ValueScope::new([name.clone()]));
                    self.stmt(body)?;
                    self.values.pop();
                }
            }
            S::Expr(value) | S::Return(Some(value)) => self.expr(value)?,
            S::Unsafe(body) | S::Overflow(_, body) => self.stmt(body)?,
            S::Do(test, yes) | S::While(test, yes) | S::If(test, yes, _) => {
                let section = matches!(test.qualifier, Some(Qualifier::CaseGuard));
                if section {
                    self.values.push(ValueScope::new([]));
                }
                self.expr(test)?;
                self.stmt(yes)?;
                if section {
                    self.values.pop();
                }
                if let S::If(_, _, Some(no)) = &mut stmt.kind {
                    self.stmt(no)?;
                }
            }
            S::For(init, test, step, body) => {
                let init_locals: Vec<String> = match init.as_deref() {
                    Some(Stmt {
                        kind: S::Block(items),
                        ..
                    }) => items.iter().filter_map(Self::local).collect(),
                    Some(s) => Self::local(s).into_iter().collect(),
                    None => vec![],
                };
                self.values.push(ValueScope::new(init_locals));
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
        if !matches!(name, "Get" | "Post" | "Put" | "Delete" | "UTF8") {
            return Ok(None);
        }
        let Some(path) = path(owner) else {
            return Ok(None);
        };
        if self
            .values
            .iter()
            .any(|scope| scope.names.contains(path.split('.').next().unwrap()))
        {
            return Ok(None);
        }
        let Some(ty) = self.lookup(loc, &path)? else {
            return Ok(None);
        };
        let args = match (ty.as_str(), name) {
            (stdlib::HTTP_METHOD, "Get" | "Post" | "Put" | "Delete") => vec![Expr {
                loc: loc.clone(),
                label: None,
                qualifier: None,
                kind: E::String(name.to_ascii_uppercase()),
            }],
            (stdlib::ENCODING, "UTF8") => vec![],
            _ => return Ok(None),
        };
        self.required.insert(ty.clone());
        Ok(Some(E::NewInstance(Type::Struct(ty), args, vec![])))
    }

    fn scalar_constant(&self, loc: &Loc, owner: &str, member: &str) -> Result<Option<E>> {
        if !owner.contains('.') {
            if matches!(owner, "decimal" | "Decimal") {
                return Ok(E::decimal_bound(member));
            }
            if owner == "float" {
                return Ok(E::float_bound(true, member));
            }
            if owner == "double" {
                return Ok(E::float_bound(false, member));
            }
            if owner == "string" && member == "Empty" {
                return Ok(Some(E::String(String::new())));
            }
            if let Some(ty) = Type::integer_alias(owner) {
                return Ok(E::integer_bound(ty, member));
            }
        }
        if self
            .values
            .iter()
            .any(|scope| scope.names.contains(owner.split('.').next().unwrap()))
        {
            return Ok(None);
        }
        if (owner == "System.Math"
            || (owner == "Math"
                && (self.namespace == "System"
                    || self.namespace.starts_with("System.")
                    || self.imports.iter().any(|i| i.path == "System"))
                && self.lookup(loc, owner)?.is_none()))
            && let Some(c) = E::math_constant(member)
        {
            return Ok(Some(c));
        }
        let Some(name) = self.lookup(loc, owner)? else {
            return Ok(None);
        };
        if name == stdlib::STOPWATCH && member == "Frequency" {
            return Ok(Some(E::ScalarConstant(Type::Long, 1_000_000_000)));
        }
        if name == "System.Decimal" {
            return Ok(E::decimal_bound(member));
        }
        if name == "System.Single" {
            return Ok(E::float_bound(true, member));
        }
        if name == "System.Double" {
            return Ok(E::float_bound(false, member));
        }
        if name == "System.String" && member == "Empty" {
            return Ok(Some(E::String(String::new())));
        }
        if let Some(ty) = Type::integer_alias(&name) {
            return Ok(E::integer_bound(ty, member));
        }
        let Some(ty @ Type::Enum(def)) = self.enum_type(&name)? else {
            return Ok(None);
        };
        let Some((_, value)) = def.members.iter().find(|(name, _)| name == member) else {
            bail!(
                "{loc}: error CSXX2005: enum '{}' has no member '{member}'",
                def.name
            );
        };
        Ok(Some(E::ScalarConstant(ty.clone(), *value)))
    }

    fn span_extension(&mut self, method: &str) -> Option<Qualifier> {
        if matches!(method, "AsSpan" | "AsMemory")
            && (self.namespace == "System"
                || self.namespace.starts_with("System.")
                || self.imports.iter().any(|i| i.path == "System"))
        {
            self.required.insert(
                if method == "AsSpan" {
                    stdlib::SPAN
                } else {
                    stdlib::MEMORY
                }
                .into(),
            );
            Some(Qualifier::SpanExtension)
        } else {
            None
        }
    }

    fn expr(&mut self, e: &mut Expr) -> Result<()> {
        let loc = &e.loc;
        let generic = matches!(e.kind, E::GenericCall(..));
        match &mut e.kind {
            E::Lambda(lambda) => {
                for (at, ty, _) in &mut lambda.params {
                    if let Some(ty) = ty {
                        self.ty(at, ty)?;
                    }
                }
                self.values.push(ValueScope::new(
                    lambda.params.iter().map(|(_, _, name)| name.clone()),
                ));
                self.stmt(&mut lambda.body)?;
                self.values.pop();
            }
            E::ScalarConstant(..) => {}
            E::Cast(ty, value) | E::As(value, ty) => {
                self.ty(loc, ty)?;
                if matches!(ty, Type::Struct(_) | Type::Class(_)) {
                    self.required.insert(stdlib::INVALID_CAST_EXCEPTION.into());
                }
                self.expr(value)?;
            }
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
            E::Property(path, body, _) => {
                for (_, member) in path {
                    self.expr(member)?;
                }
                self.expr(body)?;
            }
            E::Bind(_, init, body, _) => {
                self.expr(init)?;
                self.expr(body)?;
            }
            E::Guard(_, init, body) => {
                self.required.insert(stdlib::NULLABLE.into());
                self.expr(init)?;
                self.expr(body)?;
            }
            E::OutVar(ty, name) => {
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
                if let Some(scope) = self.values.last_mut() {
                    if name == "_"
                        && let Some(at) = &scope.first_underscore
                    {
                        bail!("{at}: error CSXX2005: cannot use '_' before its declaration");
                    }
                    scope.names.insert(name.clone());
                }
            }
            E::ByRef(inner, true) if matches!(e.qualifier, Some(Qualifier::OutDiscard)) => {
                // An unescaped '_' only discards if name lookup fails.
                // Leave any inherited members for the ordinary checker.
                if self.underscore_bound(loc)? {
                    e.qualifier = None;
                }
                self.expr(inner)?;
            }
            E::Assign(target, _, rhs)
                if matches!(
                    e.qualifier,
                    Some(Qualifier::Deconstruction | Qualifier::IterationDiscard)
                ) =>
            {
                if self.underscore_bound(loc)? {
                    ensure!(
                        !matches!(e.qualifier, Some(Qualifier::IterationDiscard)),
                        "{loc}: error CSXX1003: a foreach deconstruction must declare new iteration variables"
                    );
                    e.qualifier = None;
                }
                self.expr(target)?;
                self.expr(rhs)?;
            }
            E::Present(ty, value) => {
                if let Some(Type::Struct(id)) = ty.as_ref()
                    && !id.contains('.')
                    && !self
                        .parameters
                        .iter()
                        .chain(self.method_params)
                        .any(|p| p == id)
                    && (self.values.iter().any(|s| s.names.contains(id))
                        || self.lookup(loc, id)?.is_none())
                {
                    let name = id.clone();
                    let mut subject = std::mem::replace(
                        value.as_mut(),
                        Expr {
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                            kind: E::Null,
                        },
                    );
                    self.expr(&mut subject)?;
                    let mut rhs = Expr {
                        loc: loc.clone(),
                        label: None,
                        qualifier: None,
                        kind: E::Name(name),
                    };
                    self.expr(&mut rhs)?;
                    e.kind = E::Pattern("==".into(), Box::new(subject), Box::new(rhs));
                    return Ok(());
                }
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
                self.expr(value)?;
            }
            E::Capture(ty, name, value) => {
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
                self.expr(value)?;
                if let Some(scope) = self.values.last_mut() {
                    scope.names.insert(name.clone());
                }
            }
            E::Position(inner, ..)
            | E::ByRef(inner, _)
            | E::InRef(inner)
            | E::Group(inner)
            | E::Unary(_, inner)
            | E::Increment(inner, ..) => self.expr(inner)?,
            E::Throw(inner) => {
                self.required.insert(stdlib::EXCEPTION.into());
                self.expr(inner)?;
            }
            E::Member(owner, member) => {
                if (!self.enums.is_empty()
                    || matches!(
                        member.as_str(),
                        "MinValue"
                            | "MaxValue"
                            | "Frequency"
                            | "Zero"
                            | "One"
                            | "MinusOne"
                            | "Empty"
                            | "NaN"
                            | "PositiveInfinity"
                            | "NegativeInfinity"
                            | "Epsilon"
                            | "PI"
                            | "E"
                            | "Tau"
                    )
                    || matches!(
                        &owner.kind,
                        E::Name(n) | E::Member(_, n)
                            if stdlib::is_builtin_enum_short_name(n.as_str())
                    ))
                    && let Some(ty) = path(owner)
                    && let Some(value) = self.scalar_constant(loc, &ty, member)?
                {
                    e.kind = value;
                } else if let Some(value) = self.builtin_property(loc, owner, member)? {
                    e.kind = value;
                } else {
                    if let Some(cand) = path(owner) {
                        let first = cand.split('.').next().unwrap();
                        if !matches!(
                            first,
                            "bool"
                                | "char"
                                | "sbyte"
                                | "byte"
                                | "short"
                                | "ushort"
                                | "int"
                                | "long"
                                | "uint"
                                | "ulong"
                                | "float"
                                | "double"
                                | "decimal"
                                | "string"
                        ) && !self.values.iter().any(|scope| scope.names.contains(first))
                            && let Some(resolved) = self.lookup(&owner.loc, &cand)?
                        {
                            owner.kind = E::TypeName(Type::Struct(resolved));
                        }
                    }
                    self.expr(owner)?;
                    if member == "Empty"
                        && let E::TypeName(t) = &owner.kind
                        && (t.span_view() || t.byte_memory())
                    {
                        e.kind = E::Default(Some(t.clone()));
                    } else if member == "Shared"
                        && let E::TypeName(t @ Type::Struct(name)) = &owner.kind
                        && stdlib::is_pool(name)
                    {
                        e.qualifier = Some(Qualifier::SharedPool);
                        e.kind = E::NewInstance(t.clone(), vec![], vec![]);
                    }
                }
            }
            E::Switch(arms, other) => {
                for (test, value) in arms {
                    self.values.push(ValueScope::new([]));
                    self.expr(test)?;
                    self.expr(value)?;
                    self.values.pop();
                }
                self.expr(other)?;
            }
            E::Pattern(_, a, b) | E::Binary(_, a, b) | E::Assign(a, _, b) | E::Index(a, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            E::StackAlloc(element, count) => {
                self.ty(loc, element)?;
                self.expr(count)?;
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
            E::TypeName(ty) | E::SizeOf(ty) => self.ty(loc, ty)?,
            E::Sequence(items) => {
                for item in items {
                    self.expr(item)?;
                }
            }
            E::NameOf(target, _) => self.resolve_nameof(target)?,
            E::GenericInvoke(base, method, parameters, args) => {
                if self.imports.iter().any(|i| i.path == "System.Linq")
                    && crate::functional::is_linq_method(method)
                {
                    self.required.insert(stdlib::LINQ.into());
                }
                self.expr(base)?;
                for ty in parameters {
                    self.ty(loc, ty)?;
                }
                for arg in args {
                    self.expr(arg)?;
                }
            }
            E::Invoke(receiver, method, args) => {
                if self.imports.iter().any(|i| i.path == "System.Linq")
                    && crate::functional::is_linq_method(method)
                {
                    self.required.insert(stdlib::LINQ.into());
                }
                if let Some(q) = self.span_extension(method) {
                    e.qualifier = Some(q);
                }
                self.expr(receiver)?;
                for arg in args {
                    self.expr(arg)?;
                }
            }
            E::With(base, fields) => {
                self.expr(base)?;
                for (_, value) in fields {
                    self.expr(value)?;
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
            E::TargetNew(args, fields, inits) => {
                for arg in args {
                    self.expr(arg)?;
                }
                for (_, v) in fields {
                    self.expr(v)?;
                }
                if let Some(elements) = inits {
                    for arg in elements.entries.iter_mut().flatten() {
                        self.expr(arg)?;
                    }
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                if name == "System.Linq.Enumerable.Pair"
                    && self.imports.iter().any(|i| i.path == "System.Linq")
                {
                    self.required.insert(stdlib::LINQ.into());
                }
                if let Some((owner, method)) = ast::call_parts(name) {
                    if let Some((ty, "UTF8")) = owner.rsplit_once('.')
                        && !generic
                        && let Some(kind) = self.builtin_property(
                            loc,
                            &Expr {
                                loc: loc.clone(),
                                label: None,
                                qualifier: None,
                                kind: E::Name(ty.into()),
                            },
                            "UTF8",
                        )?
                    {
                        for arg in args.iter_mut() {
                            self.expr(arg)?;
                        }
                        let receiver = Expr {
                            kind,
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                        };
                        e.kind = E::Invoke(Box::new(receiver), method.into(), std::mem::take(args));
                        return Ok(());
                    }
                    if let Some((ty, member)) = owner.rsplit_once('.')
                        && (!self.enums.is_empty()
                            || matches!(
                                member,
                                "MinValue"
                                    | "MaxValue"
                                    | "Frequency"
                                    | "Zero"
                                    | "One"
                                    | "MinusOne"
                                    | "Empty"
                                    | "NaN"
                                    | "PositiveInfinity"
                                    | "NegativeInfinity"
                                    | "Epsilon"
                                    | "PI"
                                    | "E"
                                    | "Tau"
                            )
                            || stdlib::is_builtin_enum_short_name(
                                ty.rsplit('.').next().unwrap_or(ty),
                            ))
                        && let Some(kind) = self.scalar_constant(loc, ty, member)?
                    {
                        ensure!(
                            !generic,
                            "{loc}: error CSXX2008: scalar methods take no type arguments"
                        );
                        for arg in args.iter_mut() {
                            self.expr(arg)?;
                        }
                        let receiver = Expr {
                            kind,
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                        };
                        e.kind = E::Invoke(Box::new(receiver), method.into(), std::mem::take(args));
                        return Ok(());
                    }
                    let first = owner.split('.').next().unwrap();
                    if matches!(
                        first,
                        "bool"
                            | "char"
                            | "sbyte"
                            | "byte"
                            | "short"
                            | "ushort"
                            | "int"
                            | "long"
                            | "uint"
                            | "ulong"
                            | "float"
                            | "double"
                            | "decimal"
                            | "string"
                    ) {
                        e.qualifier = Some(Qualifier::Predefined);
                    } else if self.values.iter().any(|scope| scope.names.contains(first)) {
                        e.qualifier = self.span_extension(method).or(Some(Qualifier::Value));
                    } else if let Some(resolved) = self.lookup(loc, owner)? {
                        if is_builtin_type_prefix(&resolved) {
                            self.required.insert(resolved.clone());
                        }
                        e.qualifier = Some(Qualifier::Type(owner.into()));
                        // The static factory and Channel<T> have distinct arities.
                        let owner = if resolved == stdlib::CHANNEL {
                            stdlib::CHANNEL_FACTORY
                        } else {
                            resolved.as_str()
                        };
                        *name = format!("{owner}.{method}");
                    } else if let Some((resolved, rest)) = {
                        let mut hit = None;
                        for (idx, _) in owner.match_indices('.').rev() {
                            if let Some(resolved) = self.lookup(loc, &owner[..idx])? {
                                hit = Some((resolved, &owner[idx + 1..]));
                                break;
                            }
                        }
                        hit
                    } {
                        let mut receiver = Expr {
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                            kind: E::TypeName(Type::Struct(resolved)),
                        };
                        for prop in rest.split('.') {
                            receiver = Expr {
                                loc: loc.clone(),
                                label: None,
                                qualifier: None,
                                kind: E::Member(Box::new(receiver), prop.into()),
                            };
                        }
                        self.expr(&mut receiver)?;
                        for arg in args.iter_mut() {
                            self.expr(arg)?;
                        }
                        let taken_args = std::mem::take(args);
                        let method = method.to_owned();
                        if let E::GenericCall(_, types, _) = &mut e.kind {
                            for ty in types.iter_mut() {
                                self.ty(loc, ty)?;
                            }
                            let types = std::mem::take(types);
                            e.kind =
                                E::GenericInvoke(Box::new(receiver), method, types, taken_args);
                        } else {
                            e.kind = E::Invoke(Box::new(receiver), method, taken_args);
                        }
                        return Ok(());
                    } else if owner != "Intrinsic"
                        && let Some(q) = self.span_extension(method)
                    {
                        e.qualifier = Some(q);
                    }
                }
                // Load the stream factories only for resolved System.IO calls.
                // A user-defined File or a local receiver retains precedence.
                if e.qualifier.is_none()
                    && let Some((owner, method @ ("Open" | "OpenRead" | "OpenWrite" | "Create"))) =
                        ast::call_parts(name)
                    && (owner == "System.IO.File"
                        || (owner == "File"
                            && self.imports.iter().any(|import| import.path == "System.IO")))
                {
                    self.required.insert(stdlib::FILE_STREAM.into());
                    e.qualifier = Some(Qualifier::Type(owner.into()));
                    *name = format!("System.IO.File.{method}");
                }
                if e.qualifier.is_none()
                    && let Some((
                        owner,
                        method @ ("GetUnixFileMode" | "SetUnixFileMode" | "CreateSymbolicLink"
                        | "ResolveLinkTarget" | "CreateHardLink"),
                    )) = ast::call_parts(name)
                    && (owner == "System.IO.File"
                        || (owner == "File"
                            && self.imports.iter().any(|import| import.path == "System.IO")))
                {
                    self.required.insert(stdlib::FILE_INFO.into());
                    e.qualifier = Some(Qualifier::Type("System.IO.FileInfo".into()));
                    *name = format!("System.IO.FileInfo.{method}Core");
                }
                // File helpers are intrinsics. They can be the sole source of
                // Task types in a program with no explicit task declaration.
                if e.qualifier.is_none()
                    && let Some((owner, method)) = ast::call_parts(name)
                    && matches!(owner, "File" | "System.IO.File")
                    && stdlib::FileOp::parse(method).is_some()
                {
                    self.required.insert(stdlib::TASK.into());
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
                } else if task_run
                    && !matches!(
                        args.as_slice(),
                        [Expr {
                            kind: E::Lambda(_),
                            ..
                        }]
                    )
                {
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
                    if !self
                        .values
                        .iter()
                        .any(|scope| scope.names.contains(&method))
                    {
                        target.kind = E::Call(method, vec![]);
                    }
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
            E::Name(name) if name == "_" => self.remember_underscore(loc),
            E::Name(name) => {
                if let Some((fn_name, top_locals, top_methods)) = self.top_fn_context
                    && !self.values.iter().any(|scope| scope.names.contains(name))
                    && !top_methods.contains(name)
                    && top_locals.contains(name)
                    && self.lookup(loc, name)?.is_none()
                {
                    bail!(
                        "{loc}: error CSXX1002: top-level function '{fn_name}' cannot capture top-level variable '{name}'; pass it as a parameter"
                    );
                }
            }
            E::This
            | E::Base
            | E::Integer(_)
            | E::Float(_)
            | E::Decimal(_)
            | E::Null
            | E::Bool(_)
            | E::String(_) => {}
        }
        Ok(())
    }

    fn known_namespace(&self, cand: &str) -> bool {
        if cand == "System" || self.namespaces.contains(cand) {
            return true;
        }
        ancestors(self.namespace)
            .filter(|s| !s.is_empty())
            .any(|scope| self.namespaces.contains(&qualify(scope, cand)))
    }

    fn resolve_nameof(&mut self, target: &mut Expr) -> Result<()> {
        let loc = target.loc.clone();
        let cand = path(target);
        match &mut target.kind {
            E::TypeName(Type::Generic(name, args)) if args.iter().all(|a| *a == Type::Void) => {
                if let Some(resolved) = self.lookup(&loc, name)? {
                    if is_builtin_type_prefix(&resolved) {
                        self.required.insert(resolved.clone());
                    }
                    *name = resolved;
                }
                return Ok(());
            }
            E::TypeName(ty) => return self.ty(&loc, ty),
            E::Name(id) => {
                if !self.values.iter().any(|scope| scope.names.contains(id))
                    && !self
                        .parameters
                        .iter()
                        .chain(self.method_params)
                        .any(|p| p == id)
                {
                    if let Some(resolved) = self.lookup(&loc, id)? {
                        if is_builtin_type_prefix(&resolved) {
                            self.required.insert(resolved.clone());
                        }
                        let ty = if let Some(scalar) = Type::scalar_alias(&resolved) {
                            scalar
                        } else if let Some(def) = self.enum_type(&resolved)? {
                            def.clone()
                        } else {
                            Type::Struct(resolved)
                        };
                        target.kind = E::TypeName(ty);
                    } else if self.known_namespace(id) {
                        target.qualifier = Some(Qualifier::Predefined);
                    }
                }
                return Ok(());
            }
            E::Member(base, _) => {
                if let Some(cand) = cand {
                    let first = cand.split('.').next().unwrap();
                    if !self.values.iter().any(|scope| scope.names.contains(first)) {
                        if let Some(resolved) = self.lookup(&loc, &cand)? {
                            if is_builtin_type_prefix(&resolved) {
                                self.required.insert(resolved.clone());
                            }
                            let ty = if let Some(scalar) = Type::scalar_alias(&resolved) {
                                scalar
                            } else if let Some(def) = self.enum_type(&resolved)? {
                                def.clone()
                            } else {
                                Type::Struct(resolved)
                            };
                            target.kind = E::TypeName(ty);
                            return Ok(());
                        }
                        if self.known_namespace(&cand) {
                            target.qualifier = Some(Qualifier::Predefined);
                            return Ok(());
                        }
                    }
                }
                self.resolve_nameof(base)?;
            }
            E::This | E::Base => {}
            _ => {}
        }
        Ok(())
    }
}
