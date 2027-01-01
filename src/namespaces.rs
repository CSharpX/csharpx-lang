//! Bind source spellings before generic expansion. A using directive belongs
//! to its lexical scope, so sibling namespace blocks cannot leak imports.
mod access;
mod aliases;
mod nested;
use crate::ast::{
    self, Expr, ExprKind as E, File, Import, Loc, Qualifier, Stmt, StmtKind as S, Type,
};
use crate::stdlib;
use aliases::Use as AliasUse;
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
    // Before namespace qualification, only nested types have dotted names.
    let nested_owners: HashSet<String> = units
        .iter()
        .flat_map(|file| {
            file.classes
                .iter()
                .map(|c| &c.name)
                .chain(file.enums.iter().map(|e| &e.name))
                .chain(file.structs.iter().map(|s| &s.name))
                .filter_map(|name| {
                    name.rsplit_once('.')
                        .map(|(owner, _)| qualify(&file.namespace, owner))
                })
        })
        .collect();
    let mut static_members = SourceSymbols::default();
    static_members.generic_owners.extend(
        nested_owners
            .iter()
            .filter(|n| n.contains("#arity"))
            .cloned(),
    );
    // Namespace binding still works with source spellings. Give overloaded
    // generic types distinct internal owners before collecting their fields,
    // inherited members or partial declarations.
    for file in units.iter() {
        let definitions = file
            .classes
            .iter()
            .filter(|c| !c.name.is_empty() && ast::struct_owner(&c.name).is_none())
            .map(|c| (&c.name, c.type_params.len()))
            .chain(file.structs.iter().map(|s| (&s.name, s.type_params.len())));
        for (name, arity) in definitions {
            let set = static_members
                .arities
                .entry(qualify(&file.namespace, name))
                .or_default();
            if !set.contains(&arity) {
                set.push(arity);
            }
        }
    }
    // An enum occupies arity zero and cannot have multiple declarations.
    for file in units.iter() {
        for e in &file.enums {
            let name = qualify(&file.namespace, &e.name);
            let set = static_members.arities.entry(name.clone()).or_default();
            ensure!(
                !set.contains(&0),
                "{}: error CSXX2002: conflicting type '{name}'",
                e.loc
            );
            set.push(0);
        }
    }
    let mut required = HashSet::new();
    let builtin_types = stdlib::types();
    let builtin_values = stdlib::value_types();
    let mut types = builtin_types.clone();
    let mut value_types = builtin_values.clone();
    let mut ref_structs = HashSet::new();
    let mut namespaces = HashSet::from([
        "CSharpX".to_owned(),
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
        "System.Text.Json.Serialization".to_owned(),
        "System.Text.RegularExpressions".to_owned(),
        "System.Collections".to_owned(),
        "System.Collections.Generic".to_owned(),
        "System.Collections.Concurrent".to_owned(),
        "System.Collections.Immutable".to_owned(),
        "System.Runtime".to_owned(),
        "System.Runtime.CompilerServices".to_owned(),
        "System.Runtime.InteropServices".to_owned(),
        "System.Runtime.Intrinsics".to_owned(),
        "System.Runtime.Intrinsics.X86".to_owned(),
        "System.Runtime.Intrinsics.Arm".to_owned(),
        "System.Numerics".to_owned(),
        "Microsoft".to_owned(),
        "Microsoft.Win32".to_owned(),
    ]);
    if !nested_owners.is_empty() {
        static_members.collect_access(units)?;
    }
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
                let full = qualify(&file.namespace, &c.name);
                c.name = if let Some(owner) = ast::struct_owner(&full) {
                    ast::struct_members(&static_members.symbol(owner, c.type_params.len()))
                } else {
                    static_members.symbol(full.clone(), c.type_params.len())
                };
                types.insert(full);
            }
        }
        for s in &mut file.structs {
            let full = qualify(&file.namespace, &s.name);
            s.name = static_members.symbol(full.clone(), s.type_params.len());
            types.insert(full);
            value_types.insert(s.name.clone());
            if s.is_ref {
                ref_structs.insert(s.name.clone());
            }
        }
    }
    let mut enums = HashMap::new();
    for file in units.iter_mut() {
        for decl in &mut file.enums {
            decl.name = qualify(&file.namespace, &decl.name);
            ensure!(
                !matches!(decl.name.as_str(), "System" | "Console" | "var")
                    && !namespaces.contains(&decl.name)
                    && !builtin_types.contains(&decl.name),
                "{}: error CSXX2002: conflicting type '{}'",
                decl.loc,
                decl.name
            );
            types.insert(decl.name.clone());
            enums.insert(decl.name.clone(), crate::sema::enums::define(decl)?);
        }
    }
    // Imported members are collected from source declarations before resolving
    // any calls, including partial declarations and referenced projects.
    let has_static_imports = units
        .iter()
        .any(|file| file.imports.iter().any(|i| i.is_static));
    if has_static_imports {
        for (name, ty) in &enums {
            if let Type::Enum(def) = ty {
                static_members.values.insert(
                    name.clone(),
                    def.members.iter().map(|(key, _)| key.clone()).collect(),
                );
            }
        }
    }
    let mut partial_members: HashMap<String, Vec<String>> = HashMap::new();
    for file in units.iter() {
        for s in &file.structs {
            let entry = partial_members.entry(s.name.clone()).or_default();
            for (_, _, f_name) in &s.fields {
                if !entry.contains(f_name) {
                    entry.push(f_name.clone());
                }
            }
        }
        for c in &file.classes {
            if c.name.is_empty() {
                continue;
            }
            if nested_owners.contains(&c.name) {
                // Lexical access from a nested class also includes private
                // members. Never expose these through a using-static import.
                let lexical = static_members
                    .outer_values
                    .entry(c.name.clone())
                    .or_default();
                lexical.extend(c.fields.iter().map(|f| f.name.clone()));
                lexical.extend(
                    c.methods
                        .iter()
                        .filter_map(|m| m.computed_property().map(str::to_owned)),
                );
                for member in c.fields.iter().map(|f| f.name.as_str()).chain(
                    c.methods
                        .iter()
                        .map(|m| m.computed_property().unwrap_or(&m.name)),
                ) {
                    ensure!(
                        !types.contains(&qualify(&c.name, member)),
                        "{}: error CSXX2002: '{}' conflicts with a nested type",
                        c.loc,
                        member
                    );
                }
            }
            for m in c.methods.iter().filter(|m| m.extension) {
                let owners = static_members.extensions.entry(m.name.clone()).or_default();
                if !owners.contains(&c.name) {
                    owners.push(c.name.clone());
                }
            }
            if has_static_imports && c.type_params.is_empty() {
                let names = static_members.methods.entry(c.name.clone()).or_default();
                names.extend(
                    c.methods
                        .iter()
                        .filter(|m| !m.instance && !m.extension && m.access.visible())
                        .map(|m| m.name.clone()),
                );
                let values = static_members.values.entry(c.name.clone()).or_default();
                values.extend(
                    c.fields
                        .iter()
                        .filter(|f| (f.is_const || f.is_static) && f.access.visible())
                        .map(|f| f.name.clone()),
                );
                values.extend(
                    c.methods
                        .iter()
                        .filter(|m| !m.instance && m.access.visible())
                        .filter_map(|m| m.computed_property().map(str::to_owned)),
                );
            }
            let entry = partial_members.entry(c.name.clone()).or_default();
            for f in &c.fields {
                if !entry.contains(&f.name) {
                    entry.push(f.name.clone());
                }
            }
            for m in &c.methods {
                if let Some(p) = m.computed_property() {
                    let ps = p.to_owned();
                    if !entry.contains(&ps) {
                        entry.push(ps);
                    }
                }
            }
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
        aliases::prepare(
            file,
            &mut required,
            &types,
            &value_types,
            &ref_structs,
            &enums,
            &namespaces,
            &static_members,
            !nested_owners.is_empty(),
        )?;
    }
    if !nested_owners.is_empty() {
        // Build only a shadowing index here. The actual inheritance checks
        // (including cycles and access) still belong to the semantic pass.
        // Collect bases before resolving bodies so declaration order and
        // partial files do not affect the result.
        let mut bases = HashMap::<String, Vec<String>>::new();
        let mut visible = HashMap::<String, HashSet<String>>::new();
        let mut lexical_methods = HashMap::<String, HashSet<String>>::new();
        let mut inherited_methods = HashMap::<String, HashSet<String>>::new();
        for file in units.iter() {
            let mut resolver = file_resolver(
                &mut required,
                &types,
                &value_types,
                &ref_structs,
                &enums,
                &namespaces,
                &file.namespace,
                &file.imports,
                &static_members,
                true,
            );
            resolver.aliases = &file.aliases;
            for c in &file.classes {
                resolver.enclosing = Some(&c.name);
                resolver.parameters = &c.type_params;
                // These names shadow outer method groups even when private.
                // Keep them out of the tables used by static imports.
                let methods = lexical_methods.entry(c.name.clone()).or_default();
                let inherited = inherited_methods.entry(c.name.clone()).or_default();
                for method in &c.methods {
                    if method.computed_property().is_none() {
                        methods.insert(method.name.clone());
                        if method.access != ast::Access::Private {
                            inherited.insert(method.name.clone());
                        }
                    }
                }
                let values = visible.entry(c.name.clone()).or_default();
                values.extend(
                    c.fields
                        .iter()
                        .filter(|f| f.access != ast::Access::Private)
                        .map(|f| f.name.clone()),
                );
                values.extend(
                    c.methods
                        .iter()
                        .filter(|m| m.access != ast::Access::Private)
                        .filter_map(|m| m.computed_property().map(str::to_owned)),
                );
                for (loc, base) in &c.interfaces {
                    if let Type::Struct(name) | Type::Generic(name, _) = base
                        && let Some(parent) = resolver.lookup_arity(
                            loc,
                            name,
                            match base {
                                Type::Generic(_, args) => args.len(),
                                _ => 0,
                            },
                        )?
                    {
                        bases.entry(c.name.clone()).or_default().push(parent);
                    }
                }
            }
        }
        static_members.lexical_methods = lexical_methods;
        for (class, direct) in &bases {
            if !nested_owners.contains(class)
                && !class
                    .rsplit_once('.')
                    .is_some_and(|(outer, _)| nested_owners.contains(outer))
            {
                continue;
            }
            let mut seen = HashSet::new();
            let mut pending = direct.iter().collect::<Vec<_>>();
            let names = partial_members.entry(class.clone()).or_default();
            while let Some(base) = pending.pop() {
                if !seen.insert(base) {
                    continue;
                }
                if let Some(values) = visible.get(base) {
                    names.extend(values.iter().cloned());
                    if let Some(outer) = static_members.outer_values.get_mut(class) {
                        outer.extend(values.iter().cloned());
                    }
                }
                if let Some(methods) = inherited_methods.get(base) {
                    static_members
                        .lexical_methods
                        .entry(class.clone())
                        .or_default()
                        .extend(methods.iter().cloned());
                }
                pending.extend(bases.get(base).into_iter().flatten());
            }
        }
    }
    for file in units.iter_mut() {
        resolve_file(
            file,
            &mut required,
            &types,
            &value_types,
            &ref_structs,
            &enums,
            &namespaces,
            &partial_members,
            &static_members,
            !nested_owners.is_empty(),
        )?;
    }
    if !static_members.private_types.is_empty() || !static_members.internal_types.is_empty() {
        static_members.check_signatures(units)?;
    }
    merge_partials(units)?;
    synthesize_json_contexts(units, &mut required)?;
    let first_builtin = units.len();
    stdlib::append(units, &required)?;
    let empty_refs = HashSet::new();
    let empty_partials = HashMap::new();
    // Resolve the library in isolation. User declarations must never
    // intercept references between types in the System namespace.
    for file in &mut units[first_builtin..] {
        resolve_file(
            file,
            &mut required,
            &builtin_types,
            &builtin_values,
            &empty_refs,
            &HashMap::new(),
            &namespaces,
            &empty_partials,
            &SourceSymbols::default(),
            false,
        )?;
    }
    if required.iter().any(|name| stdlib::list_interface(name)) {
        merge_partials(&mut units[first_builtin..])?;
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
        E::Cell(base, indices) => {
            collect_top_locals_expr(base, out);
            for index in indices {
                collect_top_locals_expr(index, out);
            }
        }
        E::Choice(a, b, c) => {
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
            if let Some(other) = other {
                collect_top_locals_expr(other, out);
            }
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
        E::NewMatrix(_, extents, values) | E::SizedInit(_, extents, values, _) => {
            for v in extents.iter().chain(values) {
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
            S::Unsafe(body) | S::Scoped(body) | S::Overflow(_, body) => {
                collect_top_locals(std::slice::from_ref(body), out);
            }
            S::Expr(e) | S::Return(Some(e)) | S::YieldReturn(e) | S::Throw(Some(e)) => {
                collect_top_locals_expr(e, out);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn file_resolver<'a>(
    required: &'a mut HashSet<String>,
    types: &'a HashSet<String>,
    value_types: &'a HashSet<String>,
    ref_structs: &'a HashSet<String>,
    enums: &'a HashMap<String, Type>,
    namespaces: &'a HashSet<String>,
    namespace: &'a str,
    imports: &'a [Import],
    static_members: &'a SourceSymbols,
    has_nested: bool,
) -> Resolver<'a> {
    Resolver {
        required,
        types,
        value_types,
        ref_structs,
        enums,
        namespaces,
        namespace,
        enclosing: None,
        has_nested,
        imports,
        aliases: &[],
        alias_rhs: false,
        linq_sites: Vec::new(),
        linq: imports
            .iter()
            .any(|i| !i.is_static && i.path == "System.Linq"),
        static_members,
        parameters: &[],
        method_params: &[],
        struct_params: HashSet::new(),
        values: vec![],
        top_fn_context: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_file(
    file: &mut File,
    required: &mut HashSet<String>,
    types: &HashSet<String>,
    value_types: &HashSet<String>,
    ref_structs: &HashSet<String>,
    enums: &HashMap<String, Type>,
    namespaces: &HashSet<String>,
    partial_members: &HashMap<String, Vec<String>>,
    static_members: &SourceSymbols,
    has_nested: bool,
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
                    ..Default::default()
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
    let mut resolver = file_resolver(
        required,
        types,
        value_types,
        ref_structs,
        enums,
        namespaces,
        &file.namespace,
        &file.imports,
        static_members,
        has_nested,
    );
    resolver.aliases = &file.aliases;
    resolver.values.push(ValueScope::new(["args".to_owned()]));
    resolver.block(&mut file.top_level)?;
    resolver.values.clear();
    let mut struct_fields_by_owner: HashMap<String, Vec<String>> = HashMap::new();
    for s in &mut file.structs {
        resolver.enclosing = has_nested.then_some(&s.name);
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
        for (loc, ty) in &mut s.interfaces {
            resolver.ty(loc, ty)?;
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
        resolver.enclosing = has_nested.then_some(&class.name);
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
            if field.storage == ast::StaticStorage::UnqualifiedThread {
                ensure!(
                    resolver.namespace == "System"
                        || resolver.namespace.starts_with("System.")
                        || resolver
                            .imports
                            .iter()
                            .any(|i| !i.is_static && i.path == "System"),
                    "{}: error CSXX1003: [ThreadStatic] requires 'using System;' or [System.ThreadStatic]",
                    field.loc
                );
                field.storage = ast::StaticStorage::Thread;
            }
            resolver.ty(&field.loc, &mut field.ty)?;
        }
        let inherited_struct_fields = ast::struct_owner(&class.name)
            .and_then(|owner| {
                struct_fields_by_owner
                    .get(&owner)
                    .or_else(|| partial_members.get(&owner))
            })
            .into_iter()
            .flatten()
            .cloned();
        let sibling_partial_fields = partial_members
            .get(&class.name)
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
                .chain(inherited_struct_fields)
                .chain(sibling_partial_fields),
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
        for (j_loc, j_ty) in &mut class.json_serializable {
            resolver.ty(j_loc, j_ty)?;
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
            if method.extension
                && let (loc, Type::ByRef(inner, _), _) = &method.params[0]
            {
                // A constraint applies to a type parameter, not to a closed
                // use such as Box<T>. Check the declaration even if unused.
                let valid = match inner.as_ref() {
                    Type::Struct(p) if method.type_params.contains(p) => {
                        !method.is_in_param(0) && resolver.struct_params.contains(p)
                    }
                    Type::Struct(n) | Type::Generic(n, _) => resolver.value_types.contains(n),
                    t => {
                        t.numeric()
                            || t.reduced_float()
                            || matches!(t, Type::Char | Type::Bool | Type::Enum(_))
                    }
                };
                ensure!(
                    valid,
                    "{loc}: error CSXX1003: by-reference extension receivers require a value type. Only ref permits a type parameter constrained to struct or unmanaged"
                );
            }
            if method.name.starts_with("#op_") {
                let owner = ast::struct_owner(&class.name);
                let owner = owner.as_deref().unwrap_or(&class.name);
                ensure!(
                    !class.static_class || ast::struct_owner(&class.name).is_some(),
                    "{}: error CSXX1003: static classes cannot declare operators",
                    method.loc
                );
                let declaring = |ty: &Type| match ty {
                    Type::Struct(n) | Type::Class(n) => n == owner && class.type_params.is_empty(),
                    Type::Generic(n, args) => {
                        n == owner
                            && args.len() == class.type_params.len()
                            && args
                                .iter()
                                .zip(&class.type_params)
                                .all(|(arg, p)| matches!(arg, Type::Struct(n) if n == p))
                    }
                    _ => false,
                };
                if ast::conversion_operator(&method.name) {
                    fn underlying(ty: &Type) -> &Type {
                        if let Type::Generic(n, args) = ty
                            && n == stdlib::NULLABLE
                            && let [inner] = args.as_slice()
                        {
                            inner
                        } else {
                            ty
                        }
                    }
                    let source = underlying(method.conversion_source());
                    let target = underlying(&method.ret);
                    ensure!(
                        source != target && (declaring(source) || declaring(target)),
                        "{}: error CSXX1003: conversion must be between '{owner}' and a different type",
                        method.loc
                    );
                } else {
                    ensure!(
                        method.params.iter().any(|(_, ty, _)| declaring(ty)),
                        "{}: error CSXX1003: an operand must be the declaring type '{owner}'",
                        method.loc
                    );
                }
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
    file.linq_sites = resolver.linq_sites;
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

#[derive(Default)]
struct SourceSymbols {
    private_types: HashSet<String>,
    internal_types: HashSet<String>,
    internal_roots: HashSet<String>,
    generic_owners: HashSet<String>,
    arities: HashMap<String, Vec<usize>>,
    extensions: HashMap<String, Vec<String>>,
    methods: HashMap<String, HashSet<String>>,
    values: HashMap<String, HashSet<String>>,
    outer_values: HashMap<String, HashSet<String>>,
    lexical_methods: HashMap<String, HashSet<String>>,
}

impl SourceSymbols {
    fn symbol(&self, mut name: String, arity: usize) -> String {
        // '#' cannot be typed as part of a source identifier. Preserve all
        // existing identities where no disambiguation is needed.
        if arity != 0
            && (self.arities.get(&name).is_some_and(|set| set.len() > 1)
                || (!self.generic_owners.is_empty()
                    && self.generic_owners.contains(&ast::type_owner(&name, arity))))
        {
            name = ast::type_owner(&name, arity);
        }
        name
    }
}

struct Resolver<'a> {
    required: &'a mut HashSet<String>,
    types: &'a HashSet<String>,
    value_types: &'a HashSet<String>,
    ref_structs: &'a HashSet<String>,
    enums: &'a HashMap<String, Type>,
    namespaces: &'a HashSet<String>,
    namespace: &'a str,
    enclosing: Option<&'a str>,
    has_nested: bool,
    imports: &'a [Import],
    aliases: &'a [ast::UsingAlias],
    alias_rhs: bool,
    linq_sites: Vec<(usize, usize)>,
    linq: bool,
    static_members: &'a SourceSymbols,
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

    // Keep all declaring types in the nearest scope. The ordinary overload
    // binder chooses between them once the argument types are known.
    fn static_owners(
        &self,
        name: &str,
        members: &HashMap<String, HashSet<String>>,
    ) -> Option<Vec<String>> {
        if members.is_empty()
            || self.values.iter().any(|s| s.names.contains(name))
            || self.is_type_param(name)
        {
            return None;
        }
        for scope in ancestors(self.namespace) {
            let mut owners = vec![];
            for i in self
                .imports
                .iter()
                .filter(|i| i.is_static && i.scope == scope)
            {
                if members
                    .get(&i.path)
                    .is_some_and(|names| names.contains(name))
                    && !owners.contains(&i.path)
                {
                    owners.push(i.path.clone());
                }
            }
            if !owners.is_empty() {
                return Some(owners);
            }
        }
        None
    }

    fn static_value_owner(&self, loc: &Loc, name: &str, groups: bool) -> Result<Option<String>> {
        if let Some(class) = self.enclosing
            && !self.is_type_param(name)
            && !self.values.iter().any(|s| s.names.contains(name))
        {
            let has_group = |scope: &str| {
                groups
                    && self
                        .static_members
                        .lexical_methods
                        .get(scope)
                        .is_some_and(|methods| methods.contains(name))
            };
            if has_group(class) {
                return Ok(None);
            }
            for outer in ancestors(class)
                .skip(1)
                .take_while(|s| *s != self.namespace)
            {
                if self
                    .static_members
                    .outer_values
                    .get(outer)
                    .is_some_and(|values| values.contains(name))
                    || has_group(outer)
                {
                    return Ok(Some(outer.to_owned()));
                }
            }
        }
        let Some(mut owners) = self.static_owners(name, &self.static_members.values) else {
            return Ok(None);
        };
        ensure!(
            owners.len() == 1,
            "{loc}: error CSXX2016: ambiguous imported member '{name}' from {}",
            owners.join(", ")
        );
        Ok(owners.pop())
    }

    fn static_value(&self, loc: &Loc, name: &str) -> Result<Option<E>> {
        let Some(declaring) = self.static_value_owner(loc, name, true)? else {
            return Ok(None);
        };
        if self.enums.contains_key(&declaring) {
            return self.enum_constant(loc, &declaring, name);
        }
        // Qualify before delegate conversion so argument probing and lowering
        // see the same receiver, including a generic owner's captured prefix.
        let owner = Expr {
            loc: loc.clone(),
            label: None,
            qualifier: None,
            kind: E::TypeName(self.declaring_type(declaring)),
        };
        Ok(Some(E::Member(Box::new(owner), name.into())))
    }

    fn lookup(&self, loc: &Loc, name: &str) -> Result<Option<String>> {
        self.lookup_arity(loc, name, 0)
    }

    fn lookup_arity(&self, loc: &Loc, name: &str, arity: usize) -> Result<Option<String>> {
        let found = self.lookup_unchecked(loc, name, arity)?;
        if let Some(symbol) = &found {
            self.static_members
                .check_type_access(loc, self.enclosing, symbol)?;
        }
        Ok(found)
    }

    fn lookup_unchecked(&self, loc: &Loc, name: &str, arity: usize) -> Result<Option<String>> {
        if let Some(binding) = self.alias_use(loc, name)? {
            return Ok(match binding {
                AliasUse::Type(t) => aliases::owner(t),
                AliasUse::Namespace => None,
                AliasUse::Qualified(full) => self
                    .types
                    .contains(&full)
                    .then(|| self.static_members.symbol(full, arity)),
            });
        }
        // Keep one wrong-arity candidate only to explain a missing type
        // argument. It must not shadow a later import of the right arity.
        let mut mismatch = None;
        let mut accepts = |candidate: &str| {
            if !self.types.contains(candidate) {
                return false;
            }
            if self
                .static_members
                .arities
                .get(candidate)
                .map(Vec::as_slice)
                .or_else(|| aliases::builtin_arities(candidate))
                .is_some_and(|set| !set.contains(&arity))
            {
                mismatch.get_or_insert_with(|| candidate.to_owned());
                return false;
            }
            true
        };
        if self
            .parameters
            .iter()
            .chain(self.method_params)
            .any(|p| p == name)
        {
            return Ok(None);
        }
        if let Some(owner) = self.enclosing {
            for scope in ancestors(owner).take_while(|s| *s != self.namespace) {
                let nested = qualify(scope, name);
                if accepts(&nested) {
                    return Ok(Some(self.static_members.symbol(nested, arity)));
                }
            }
        }
        for scope in ancestors(self.namespace) {
            let local = qualify(scope, name);
            if accepts(&local) {
                return Ok(Some(self.static_members.symbol(local, arity)));
            }
            if !self.has_nested && name.contains('.') {
                continue;
            }
            let mut explicit_found = None;
            let mut implicit_found = None;
            for import in self
                .imports
                .iter()
                .filter(|i| i.scope == scope && (!i.is_static || self.has_nested))
            {
                // A namespace import exposes its types, not its child namespaces.
                // A static import can expose a directly nested public type.
                if let Some((first, _)) = name.split_once('.') {
                    let owner = qualify(&import.path, first);
                    if !self.types.contains(&owner)
                        && !self.static_members.generic_owners.contains(&owner)
                    {
                        continue;
                    }
                }
                let candidate = qualify(&import.path, name);
                if accepts(&candidate) {
                    // A using static does not import inaccessible types. Skip
                    // these before considering ambiguity with another import.
                    if import.is_static
                        && !self.static_members.private_types.is_empty()
                        && !self.static_members.type_visible(
                            self.enclosing,
                            &self.static_members.symbol(candidate.clone(), arity),
                        )
                    {
                        continue;
                    }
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
                return Ok(Some(self.static_members.symbol(found, arity)));
            }
        }
        Ok(mismatch)
    }

    fn ty(&mut self, loc: &Loc, ty: &mut Type) -> Result<()> {
        if let Type::Struct(name) | Type::Generic(name, _) = &*ty
            && !self.static_members.generic_owners.is_empty()
        {
            let own = match &*ty {
                Type::Generic(_, args) => args.len(),
                _ => 0,
            };
            if let Some(Type::Generic(symbol, mut prefix)) = self.nested_type(loc, name, own)? {
                if let Type::Generic(_, args) = ty {
                    for arg in args.iter_mut() {
                        self.ty(loc, arg)?;
                    }
                    prefix.append(args);
                }
                *ty = Type::Generic(symbol, prefix);
                return Ok(());
            }
        }
        if let Type::Struct(name) | Type::Generic(name, _) = ty
            && let Some(binding) = self.alias_use(loc, name)?
        {
            match binding {
                AliasUse::Type(t) => {
                    ensure!(
                        !matches!(ty, Type::Generic(..)),
                        "{loc}: error CSXX2014: a using alias takes no type arguments"
                    );
                    *ty = t.clone();
                    return Ok(());
                }
                AliasUse::Namespace => {
                    bail!("{loc}: error CSXX2016: '{name}' is a namespace alias, not a type")
                }
                AliasUse::Qualified(full) => ensure!(
                    self.types.contains(&full) || aliases::intrinsic(&full),
                    "{loc}: error CSXX2016: unknown qualified type '{full}'"
                ),
            }
        }
        if let Type::Generic(name, args) = ty
            && crate::tuples::is_tuple(name)
        {
            self.required
                .insert(crate::tuples::storage(name).to_owned());
            for arg in args {
                self.ty(loc, arg)?;
            }
            return Ok(());
        }
        let arity = match ty {
            Type::Generic(_, args) => args.len(),
            _ => 0,
        };
        match ty {
            Type::Struct(name) | Type::Generic(name, _) => {
                if is_builtin_type_prefix(name) && self.types.contains(name) {
                    self.required.insert(name.clone());
                }
                if let Some(resolved) = self.lookup_arity(loc, name, arity)? {
                    if self.alias_rhs {
                        let arities = self
                            .static_members
                            .arities
                            .get(&resolved)
                            .map(Vec::as_slice)
                            .or_else(|| aliases::builtin_arities(&resolved));
                        ensure!(
                            arities.is_none_or(|allowed| allowed.contains(&arity)),
                            "{loc}: error CSXX2014: wrong number of type arguments for '{name}' in using alias"
                        );
                    }
                    if resolved == stdlib::ARRAY_CLASS && arity == 0 {
                        self.required.insert(resolved);
                        *ty = Type::ArrayBase;
                        return Ok(());
                    }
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
                } else if self.alias_rhs {
                    bail!(
                        "{loc}: error CSXX2016: unknown type or namespace '{name}' in using alias"
                    );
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
                let void_vt = matches!(ty, Type::Struct(n) if n == stdlib::VALUE_TASK);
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
                } else if void_vt {
                    self.required.insert(stdlib::VALUE_TASK.into());
                    *ty = Type::Struct(stdlib::VALUE_TASK_VOID.into());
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
                    !item.span_view()
                        && !item.byte_memory()
                        && !matches!(
                            item.as_ref(),
                            Type::Struct(n) | Type::Generic(n, _) if self.ref_structs.contains(n)
                        ),
                    "{loc}: error CSXX2028: '{item}' cannot be made nullable"
                );
                let is_value = item.numeric()
                    || matches!(item.as_ref(), Type::Bool | Type::Char | Type::Enum(_))
                    || matches!(
                        item.as_ref(),
                        Type::Struct(n) | Type::Generic(n, _) if self.value_types.contains(n) || crate::tuples::is_tuple(n)
                    );
                if is_value {
                    self.required.insert(stdlib::NULLABLE.into());
                    *ty = Type::Generic(stdlib::NULLABLE.into(), vec![*item.clone()]);
                }
            }
            Type::Matrix(item, _)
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
            .push(ValueScope::new(body.iter().filter_map(Self::local)));
        for child in body {
            self.stmt(child)?;
        }
        self.values.pop();
        Ok(())
    }

    fn local(stmt: &Stmt) -> Option<String> {
        match &stmt.kind {
            S::Scoped(inner) => Self::local(inner),
            S::Local(_, name, _)
            | S::Const(_, name, _)
            | S::Using(_, name, _, _)
            | S::Uninitialized(_, name) => Some(name.clone()),
            _ => None,
        }
    }

    fn is_type_param(&self, name: &str) -> bool {
        self.parameters.iter().any(|p| p == name) || self.method_params.iter().any(|p| p == name)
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
            S::YieldReturn(value) => {
                self.required.insert(stdlib::DISPOSABLE.into());
                self.expr(value)?;
            }
            S::Unsafe(body) | S::Scoped(body) | S::Overflow(_, body) => self.stmt(body)?,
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
            S::YieldBreak => {
                self.required.insert(stdlib::DISPOSABLE.into());
            }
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
            || matches!(self.alias_use(loc, owner)?, Some(AliasUse::Type(Type::Struct(n))) if n == "System.Math")
            || matches!(self.alias_use(loc, owner)?, Some(AliasUse::Qualified(n)) if n == "System.Math")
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
        self.enum_constant(loc, &name, member)
    }

    fn enum_constant(&self, loc: &Loc, name: &str, member: &str) -> Result<Option<E>> {
        let Some(ty @ Type::Enum(def)) = self.enum_type(name)? else {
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

    fn intrinsic_import(&self, owner: &str) -> bool {
        let namespace = match owner {
            "File" => "System.IO",
            "Console" | "Console.Error" | "Math" | "Boolean" | "Char" | "Byte" | "SByte"
            | "Int16" | "UInt16" | "Int32" | "UInt32" | "Int64" | "UInt64" | "Single"
            | "Double" | "Decimal" | "String" => "System",
            _ => return false,
        };
        self.imports
            .iter()
            .any(|i| !i.is_static && i.path == namespace)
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

    // Keep declaration and import scopes separate. A method in a nearer
    // namespace shadows an outer one only when it is actually applicable.
    fn extension_groups(&self, name: &str) -> Option<Qualifier> {
        let owners = self.static_members.extensions.get(name)?;
        let mut groups = vec![];
        let mut seen = HashSet::new();
        for scope in ancestors(self.namespace) {
            let mut declared = vec![];
            let mut imported = vec![];
            for owner in owners {
                let ns = owner.rsplit_once('.').map_or("", |(ns, _)| ns);
                if seen.contains(owner) {
                    continue;
                }
                if scope == ns {
                    declared.push(owner.clone());
                } else if self
                    .imports
                    .iter()
                    .any(|i| i.scope == scope && i.path == if i.is_static { owner } else { ns })
                {
                    imported.push(owner.clone());
                } else {
                    continue;
                }
                seen.insert(owner);
            }
            groups.extend([declared, imported].into_iter().filter(|g| !g.is_empty()));
        }
        (!groups.is_empty()).then(|| Qualifier::Extension(groups.into_boxed_slice()))
    }

    // Only semantic lookup can distinguish "is Container.Layer" from
    // "is Color.Red". Keep the latter available for normal constant folding.
    fn pattern_type(&mut self, loc: &Loc, rhs: &Expr) -> Result<Option<Type>> {
        let E::Member(owner, member) = &rhs.kind else {
            return Ok(None);
        };
        let mut ty = if let Some(name) = path(rhs) {
            let first = name.split('.').next().unwrap();
            if self.values.iter().any(|s| s.names.contains(first))
                || (self.nested_type(loc, &name, 0)?.is_none()
                    && self.lookup(loc, &name)?.is_none())
            {
                return Ok(None);
            }
            Type::Struct(name)
        } else if let E::TypeName(Type::Generic(base, args)) = &owner.kind {
            let name = qualify(&ast::type_owner(base, args.len()), member);
            if self.lookup_arity(loc, &name, args.len())?.is_none() {
                return Ok(None);
            }
            Type::Generic(name, args.clone())
        } else {
            return Ok(None);
        };
        self.ty(loc, &mut ty)?;
        Ok(Some(ty))
    }

    fn expr(&mut self, e: &mut Expr) -> Result<()> {
        self.resolve_expr(e)?;
        if self.linq {
            let method = match &e.kind {
                E::Invoke(_, method, _) | E::GenericInvoke(_, method, ..) => Some(method.as_str()),
                E::Call(name, _) | E::GenericCall(name, ..) => name.rsplit('.').next(),
                _ => None,
            };
            if method.is_some_and(crate::functional::is_linq_method) {
                self.linq_sites.push((e.loc.line, e.loc.column));
                self.required.insert(stdlib::LINQ.into());
            }
        }
        if self.static_members.extensions.is_empty()
            || !matches!(e.qualifier, None | Some(Qualifier::Value))
        {
            return Ok(());
        }
        match &mut e.kind {
            E::Invoke(base, method, _) | E::GenericInvoke(base, method, _, _)
                if !matches!(base.kind, E::TypeName(_) | E::Base) =>
            {
                if let Some(q) = self.extension_groups(method) {
                    e.qualifier = Some(q);
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                let Some((owner, method)) = ast::call_parts(name) else {
                    return Ok(());
                };
                let Some(q) = self.extension_groups(method) else {
                    return Ok(());
                };
                let mut parts = owner.split('.');
                let at = |kind| Expr {
                    loc: e.loc.clone(),
                    label: None,
                    qualifier: None,
                    kind,
                };
                let first = parts.next().unwrap();
                let mut base = at(match first {
                    "this" => E::This,
                    "base" => return Ok(()),
                    _ => E::Name(first.into()),
                });
                for prop in parts {
                    base = at(E::Member(Box::new(base), prop.into()));
                }
                self.expr(&mut base)?;
                let args = std::mem::take(args);
                let method = method.to_owned();
                e.qualifier = Some(q);
                e.kind = if let E::GenericCall(_, types, _) = &mut e.kind {
                    E::GenericInvoke(Box::new(base), method, std::mem::take(types), args)
                } else {
                    E::Invoke(Box::new(base), method, args)
                };
            }
            _ => {}
        }
        Ok(())
    }

    fn resolve_expr(&mut self, e: &mut Expr) -> Result<()> {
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
            E::NewMatrix(ty, extents, values) | E::SizedInit(ty, extents, values, _) => {
                self.ty(loc, ty)?;
                for v in extents.iter_mut().chain(values) {
                    self.expr(v)?;
                }
            }
            E::Cell(base, indices) => {
                self.expr(base)?;
                for index in indices {
                    self.expr(index)?;
                }
            }
            E::Choice(test, yes, no) => {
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
                        {
                            if let Some(ty) = self.nested_type(loc, &cand, 0)? {
                                owner.kind = E::TypeName(ty);
                                return Ok(());
                            } else if let Some(AliasUse::Type(
                                ty @ (Type::Generic(..) | Type::Task(_)),
                            )) = self.alias_use(loc, &cand)?
                            {
                                owner.kind = E::TypeName(ty.clone());
                                return Ok(());
                            } else if !cand.contains('.') && self.is_type_param(&cand) {
                                owner.kind = E::TypeName(Type::Struct(cand));
                            } else if let Some(resolved) = self.lookup(&owner.loc, &cand)? {
                                if is_builtin_type_prefix(&resolved) {
                                    self.required.insert(resolved.clone());
                                }
                                let mapped = match resolved.as_str() {
                                    stdlib::VECTOR128 => stdlib::VECTOR128_FACTORY.to_owned(),
                                    stdlib::VECTOR256 => stdlib::VECTOR256_FACTORY.to_owned(),
                                    stdlib::VALUE_TASK => stdlib::VALUE_TASK_VOID.to_owned(),
                                    stdlib::IMMUTABLE_ARRAY => {
                                        stdlib::IMMUTABLE_ARRAY_FACTORY.to_owned()
                                    }
                                    _ => resolved,
                                };
                                owner.kind = E::TypeName(Type::Struct(mapped));
                            } else if self.intrinsic_import(&cand) {
                                // A method group has no argument list yet. Keep its
                                // lexical owner until the delegate wrapper is built.
                                e.qualifier = Some(Qualifier::ImportedIntrinsic);
                            }
                        }
                    }
                    self.expr(owner)?;
                    if let E::TypeName(Type::Generic(name, args)) = &owner.kind
                        && let Some(child) = self.child_symbol(loc, name, args.len(), member, 0)?
                    {
                        e.kind = E::TypeName(Type::Generic(child, args.clone()));
                    } else if member == "Empty"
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
                if let Some(other) = other {
                    self.expr(other)?;
                }
            }
            E::Pattern(op, subject, rhs) if op == "==" => {
                self.expr(subject)?;
                if let Some(ty) = self.pattern_type(loc, rhs)? {
                    let E::Pattern(_, operand, _) = std::mem::replace(&mut e.kind, E::Null) else {
                        unreachable!()
                    };
                    e.kind = E::Present(Some(ty), operand);
                } else {
                    self.expr(rhs)?;
                }
            }
            E::Pattern(_, a, b) | E::Binary(_, a, b) | E::Assign(a, _, b) | E::Index(a, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            E::TypeEqual(a, b, _) => {
                self.ty(loc, a)?;
                self.ty(loc, b)?;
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
            E::GenericInvoke(base, _, parameters, args) => {
                self.expr(base)?;
                for ty in parameters {
                    self.ty(loc, ty)?;
                }
                for arg in args {
                    self.expr(arg)?;
                }
            }
            E::Invoke(receiver, method, args) => {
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
                if let Some((owner, method)) = ast::call_parts(name)
                    && !self
                        .values
                        .iter()
                        .any(|v| v.names.contains(owner.split('.').next().unwrap()))
                {
                    let alias = self.alias_use(loc, owner)?;
                    let closed = self.nested_type(loc, owner, 0)?.or_else(|| match &alias {
                        Some(AliasUse::Type(t @ (Type::Generic(..) | Type::Task(_)))) => {
                            Some((*t).clone())
                        }
                        _ => None,
                    });
                    if let Some(ty) = closed {
                        let base = Box::new(Expr {
                            kind: E::TypeName(ty),
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                        });
                        let method = method.to_owned();
                        for a in args.iter_mut() {
                            self.expr(a)?;
                        }
                        let arguments = std::mem::take(args);
                        e.kind = if let E::GenericCall(_, types, _) = &mut e.kind {
                            for t in types.iter_mut() {
                                self.ty(loc, t)?;
                            }
                            E::GenericInvoke(base, method, std::mem::take(types), arguments)
                        } else {
                            E::Invoke(base, method, arguments)
                        };
                        return Ok(());
                    }
                    let canonical = match alias {
                        Some(AliasUse::Type(Type::Struct(n))) => Some(n.clone()),
                        Some(AliasUse::Qualified(n)) => Some(n),
                        _ => None,
                    };
                    if let Some(canonical) = canonical.filter(|n| aliases::intrinsic(n)) {
                        *name = format!("{canonical}.{method}");
                    }
                }
                if !generic
                    && matches!(
                        name.as_str(),
                        "Object.ReferenceEquals" | "System.Object.ReferenceEquals"
                    )
                    && let Some((owner, _)) = ast::call_parts(name)
                    && (owner == "System.Object"
                        || self.namespace == "System"
                        || self.namespace.starts_with("System.")
                        || self
                            .imports
                            .iter()
                            .any(|i| !i.is_static && i.path == "System"))
                    && !self
                        .values
                        .iter()
                        .any(|s| s.names.contains(owner.split('.').next().unwrap()))
                    && self.lookup(loc, owner)?.is_none()
                {
                    *name = "#referenceEquals".into();
                }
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
                    } else if self.is_type_param(first) {
                        let mut receiver = Expr {
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                            kind: E::TypeName(Type::Struct(first.to_owned())),
                        };
                        if let Some((_, rest)) = owner.split_once('.') {
                            for prop in rest.split('.') {
                                receiver = Expr {
                                    loc: loc.clone(),
                                    label: None,
                                    qualifier: None,
                                    kind: E::Member(Box::new(receiver), prop.into()),
                                };
                            }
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
                    } else if let Some(resolved) = self.lookup(loc, owner)? {
                        if is_builtin_type_prefix(&resolved) {
                            self.required.insert(resolved.clone());
                        }
                        e.qualifier = Some(Qualifier::Type(owner.into()));
                        // Static factories and generic types of the same name have distinct arities.
                        let owner = match resolved.as_str() {
                            stdlib::VALUE_TASK => stdlib::VALUE_TASK_VOID,
                            other => stdlib::static_factory(other).unwrap_or(other),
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
                        // A dotted call may start with a property or field
                        // brought into scope by using static. Keep the entire
                        // value path and invoke on it exactly once.
                        if hit.is_none()
                            && let Some(resolved) = self.static_value_owner(loc, first, false)?
                        {
                            hit = Some((resolved, owner));
                        }
                        hit
                    } {
                        let mut path = rest.split('.');
                        let kind = if self.enums.contains_key(&resolved) {
                            self.enum_constant(loc, &resolved, path.next().unwrap())?
                                .expect("resolved enum")
                        } else {
                            E::TypeName(self.declaring_type(resolved))
                        };
                        let mut receiver = Expr {
                            loc: loc.clone(),
                            label: None,
                            qualifier: None,
                            kind,
                        };
                        for prop in path {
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
                } else if e.qualifier.is_none() {
                    e.qualifier = self
                        .static_owners(name, &self.static_members.methods)
                        .map(|owners| Qualifier::StaticImport(owners.into_boxed_slice()));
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
                // Intrinsic-only classes have no type declaration for lookup
                // to bind. Record their lexical import on this call, before
                // partial merging moves methods and field initializers.
                if e.qualifier.is_none()
                    && let Some((owner, _)) = ast::call_parts(name)
                    && self.intrinsic_import(owner)
                {
                    e.qualifier = Some(Qualifier::ImportedIntrinsic);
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
                if let Some(member) = self.static_value(loc, name)? {
                    e.kind = member;
                    return Ok(());
                }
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
        if self.known_namespace_exact(cand)
            || self.aliases.iter().any(|a| a.name == cand && a.namespace)
        {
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
                if let Some(resolved) = self.lookup_arity(&loc, name, args.len())? {
                    if is_builtin_type_prefix(&resolved) {
                        self.required.insert(resolved.clone());
                    }
                    *name = resolved;
                }
                return Ok(());
            }
            E::TypeName(ty) => return self.ty(&loc, ty),
            E::Name(id) => {
                if let Some(member) = self.static_value(&loc, id)? {
                    target.kind = member;
                    return Ok(());
                }
                if !self.values.iter().any(|scope| scope.names.contains(id))
                    && !self
                        .parameters
                        .iter()
                        .chain(self.method_params)
                        .any(|p| p == id)
                {
                    if let Some(AliasUse::Type(t)) = self.alias_use(&loc, id)? {
                        if matches!(t, Type::Struct(n) if aliases::intrinsic(n) && !self.types.contains(n))
                        {
                            target.qualifier = Some(Qualifier::Predefined);
                        } else {
                            target.kind = E::TypeName(t.clone());
                        }
                    } else if let Some(resolved) = self.lookup(&loc, id)? {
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

fn merge_partial_methods(methods: &mut Vec<ast::Method>) -> Result<()> {
    let mut indices_to_remove = HashSet::new();
    let len = methods.len();
    for i in 0..len {
        if !methods[i].is_partial || indices_to_remove.contains(&i) {
            continue;
        }
        let i_empty = matches!(methods[i].body.kind, S::Empty);
        let mut partner = None;
        for j in (i + 1)..len {
            if !methods[j].is_partial || indices_to_remove.contains(&j) {
                continue;
            }
            if methods[i].name == methods[j].name
                && methods[i].instance == methods[j].instance
                && methods[i].type_params.len() == methods[j].type_params.len()
                && methods[i].params.len() == methods[j].params.len()
                && methods[i]
                    .params
                    .iter()
                    .zip(&methods[j].params)
                    .all(|((_, t1, _), (_, t2, _))| t1 == t2)
            {
                ensure!(
                    partner.is_none(),
                    "{}: error CSXX2002: multiple partial declarations for method '{}'",
                    methods[j].loc,
                    methods[j].name
                );
                partner = Some(j);
            }
        }
        if let Some(j) = partner {
            let j_empty = matches!(methods[j].body.kind, S::Empty);
            ensure!(
                i_empty != j_empty,
                "{}: error CSXX2002: partial method '{}' must have one defining declaration and one implementing declaration",
                methods[j].loc,
                methods[j].name
            );
            if i_empty {
                let impl_method = methods[j].clone();
                methods[i].body = impl_method.body;
                methods[i].params = impl_method.params;
                methods[i].is_async = impl_method.is_async;
                indices_to_remove.insert(j);
            } else {
                indices_to_remove.insert(j);
            }
        } else if i_empty {
            // Unimplemented partial void method becomes a no-op empty body.
            methods[i].body.kind = S::Block(vec![]);
        }
    }
    if !indices_to_remove.is_empty() {
        let mut idx = 0;
        methods.retain(|_| {
            let keep = !indices_to_remove.contains(&idx);
            idx += 1;
            keep
        });
    }
    Ok(())
}

fn merge_partials(units: &mut [File]) -> Result<()> {
    // 1. Merge partial structs across files into the first declaration.
    let mut primary_structs: HashMap<(String, usize), (usize, usize)> = HashMap::new();
    for fi in 0..units.len() {
        let mut si = 0;
        while si < units[fi].structs.len() {
            let key = (
                units[fi].structs[si].name.clone(),
                units[fi].structs[si].type_params.len(),
            );
            if let Some(&(p_fi, p_si)) = primary_structs.get(&key) {
                let other = units[fi].structs.remove(si);
                let primary = &mut units[p_fi].structs[p_si];
                ensure!(
                    primary.is_partial && other.is_partial,
                    "{}: error CSXX2002: missing 'partial' modifier on another declaration of type '{}'",
                    other.loc,
                    other.name
                );
                ensure!(
                    primary.is_ref == other.is_ref && primary.record == other.record,
                    "{}: error CSXX2002: partial declarations of '{}' must agree on ref/record modifiers",
                    other.loc,
                    other.name
                );
                ensure!(
                    primary.type_params == other.type_params,
                    "{}: error CSXX2002: partial declarations of '{}' must agree on type parameter names and order",
                    other.loc,
                    other.name
                );
                primary.readonly |= other.readonly;
                primary.must_dispose |= other.must_dispose;
                if primary.layout.is_none() {
                    primary.layout = other.layout;
                }
                if primary.inline_array.is_none() {
                    primary.inline_array = other.inline_array;
                }
                primary.contracts.extend(other.contracts);
                for iface in other.interfaces {
                    if !primary.interfaces.iter().any(|(_, t)| *t == iface.1) {
                        primary.interfaces.push(iface);
                    }
                }
                if primary.record.is_none()
                    && (!primary.stored_fields.is_empty() || !other.stored_fields.is_empty())
                {
                    if primary.stored_fields.is_empty() {
                        primary.stored_fields =
                            vec![(ast::Access::Public, ast::Setter::Public); primary.fields.len()];
                    }
                    let other_stored = if other.stored_fields.is_empty() {
                        vec![(ast::Access::Public, ast::Setter::Public); other.fields.len()]
                    } else {
                        other.stored_fields
                    };
                    primary.stored_fields.extend(other_stored);
                } else {
                    primary.stored_fields.extend(other.stored_fields);
                }
                primary.fields.extend(other.fields);
                primary.field_offsets.extend(other.field_offsets);
                primary.auto_properties.extend(other.auto_properties);
            } else {
                primary_structs.insert(key, (fi, si));
                si += 1;
            }
        }
    }

    // 2. Merge partial classes, interfaces, records, and `#members` struct method tables!
    let mut primary_classes: HashMap<(String, usize), (usize, usize)> = HashMap::new();
    for fi in 0..units.len() {
        let mut ci = 0;
        while ci < units[fi].classes.len() {
            let name = units[fi].classes[ci].name.clone();
            if name.is_empty() || name == ast::TOP_LEVEL_CLASS {
                ci += 1;
                continue;
            }
            let is_struct_table = ast::struct_owner(&name).is_some();
            let key = (name.clone(), units[fi].classes[ci].type_params.len());
            if let Some(&(p_fi, p_ci)) = primary_classes.get(&key) {
                let other = units[fi].classes.remove(ci);
                let primary = &mut units[p_fi].classes[p_ci];
                ensure!(
                    is_struct_table || (primary.is_partial && other.is_partial),
                    "{}: error CSXX2002: missing 'partial' modifier on another declaration of type '{}'",
                    other.loc,
                    other.name
                );
                ensure!(
                    primary.interface == other.interface && primary.record == other.record,
                    "{}: error CSXX2002: partial declarations of '{}' have conflicting type kinds",
                    other.loc,
                    other.name
                );
                ensure!(
                    primary.type_params == other.type_params,
                    "{}: error CSXX2002: partial declarations of '{}' must agree on type parameter names and order",
                    other.loc,
                    other.name
                );
                primary.static_class |= other.static_class;
                primary.abstract_class |= other.abstract_class;
                primary.sealed |= other.sealed;
                if primary.com_import.is_none() {
                    primary.com_import = other.com_import;
                }
                primary.json_serializable.extend(other.json_serializable);
                for iface in other.interfaces {
                    if !primary.interfaces.iter().any(|(_, t)| *t == iface.1) {
                        primary.interfaces.push(iface);
                    }
                }
                primary.fields.extend(other.fields);
                // Combine `#init` and `#cctor` methods if both parts had field initializers.
                for m in other.methods {
                    if (m.name == "#init" || m.name == "#cctor")
                        && let Some(existing) =
                            primary.methods.iter_mut().find(|pm| pm.name == m.name)
                    {
                        let old_body = std::mem::replace(&mut existing.body.kind, S::Empty);
                        existing.body.kind = S::Block(vec![
                            Stmt {
                                loc: existing.loc.clone(),
                                kind: old_body,
                            },
                            m.body,
                        ]);
                    } else {
                        primary.methods.push(m);
                    }
                }
            } else {
                primary_classes.insert(key, (fi, ci));
                ci += 1;
            }
        }
    }

    // 3. Finalize partial methods inside all classes & struct method tables.
    for file in units.iter_mut() {
        for class in &mut file.classes {
            merge_partial_methods(&mut class.methods)?;
            validate_operator_pairs(&class.methods)?;
        }
    }
    Ok(())
}

// Overloaded comparisons must have an exact partner, including return
// type. The two declarations can live in different partial class files.
fn validate_operator_pairs(methods: &[ast::Method]) -> Result<()> {
    for method in methods.iter().filter(|m| m.name.starts_with("#op_")) {
        for (left, right) in [("==", "!="), ("<", ">"), ("<=", ">=")] {
            let (token, partner) = if Some(method.name.as_str()) == ast::user_operator(left, 2) {
                (left, right)
            } else if Some(method.name.as_str()) == ast::user_operator(right, 2) {
                (right, left)
            } else {
                continue;
            };
            let pair = ast::user_operator(partner, 2).unwrap();
            ensure!(
                methods.iter().any(|other| other.name == pair
                    && other.ret == method.ret
                    && other
                        .params
                        .iter()
                        .map(|p| &p.1)
                        .eq(method.params.iter().map(|p| &p.1))),
                "{}: error CSXX1003: operator '{token}' requires a matching operator '{partner}' with identical parameter and return types",
                method.loc
            );
        }
    }
    Ok(())
}

fn json_type_property_name(ty: &Type) -> String {
    match ty {
        Type::Array(inner) => format!("{}Array", json_type_property_name(inner)),
        Type::Generic(base, args) => {
            let short = base.rsplit('.').next().unwrap_or(base);
            let mut out = short.to_owned();
            for a in args {
                out.push_str(&json_type_property_name(a));
            }
            out
        }
        Type::Struct(n) | Type::Class(n) => n.rsplit('.').next().unwrap_or(n).to_owned(),
        Type::String => "String".into(),
        Type::Int => "Int32".into(),
        Type::Long => "Int64".into(),
        Type::Double => "Double".into(),
        Type::Bool => "Boolean".into(),
        other => other.to_string(),
    }
}

fn synthesize_json_contexts(units: &mut [File], required: &mut HashSet<String>) -> Result<()> {
    for file in units.iter_mut() {
        for class in &mut file.classes {
            if class.json_serializable.is_empty() {
                continue;
            }
            let derives_ctx = class.interfaces.iter().any(|(_, ty)| {
                matches!(ty, Type::Class(n) | Type::Struct(n) if n == stdlib::JSON_SERIALIZER_CONTEXT)
            });
            ensure!(
                derives_ctx && class.is_partial,
                "{}: error CSXX2023: [JsonSerializable] requires a 'partial class' inheriting JsonSerializerContext",
                class.loc
            );
            required.insert(stdlib::JSON_SERIALIZER.into());
            required.insert(stdlib::JSON_TYPE_INFO.into());
            required.insert(stdlib::JSON_SERIALIZER_CONTEXT.into());
            required.insert("System.Func#2".into());

            let at = class.loc.clone();
            let self_ty = Type::Class(class.name.clone());
            // Synthesize `public static <Context> Default => new <Context>();` if not user-defined.
            let default_getter = ast::getter_name("Default");
            if !class.fields.iter().any(|f| f.name == "Default")
                && !class.methods.iter().any(|m| m.name == default_getter)
            {
                let mut m = ast::Method {
                    hides_base: false,
                    overload_priority: 0,
                    loc: at.clone(),
                    name: default_getter,
                    instance: false,
                    access: ast::Access::Public,
                    ret: self_ty.clone(),
                    body: Stmt {
                        loc: at.clone(),
                        kind: S::Return(Some(Expr {
                            loc: at.clone(),
                            label: None,
                            qualifier: None,
                            kind: E::NewInstance(self_ty, vec![], vec![]),
                        })),
                    },
                    ..Default::default()
                };
                m.dispatch = ast::Dispatch::Normal;
                class.methods.push(m);
            }

            let mut seen_props = HashSet::new();
            for (j_loc, target_ty) in class.json_serializable.clone() {
                let prop_name = json_type_property_name(&target_ty);
                if !seen_props.insert(prop_name.clone()) {
                    continue;
                }
                let info_ty = Type::Generic(stdlib::JSON_TYPE_INFO.into(), vec![target_ty.clone()]);
                let mk_expr = |kind| Expr {
                    loc: j_loc.clone(),
                    label: None,
                    qualifier: None,
                    kind,
                };
                let mut ser_call = mk_expr(E::Call(
                    format!("{}.Serialize", stdlib::JSON_SERIALIZER),
                    vec![mk_expr(E::Name("#v".into()))],
                ));
                ser_call.qualifier = Some(Qualifier::Type("JsonSerializer".into()));
                let ser_lambda = mk_expr(E::Lambda(Box::new(ast::Lambda {
                    is_static: true,
                    expression: true,
                    params: vec![(j_loc.clone(), Some(target_ty.clone()), "#v".into())],
                    body: Stmt {
                        loc: j_loc.clone(),
                        kind: S::Return(Some(ser_call)),
                    },
                })));

                let mut deser_call = mk_expr(E::GenericCall(
                    format!("{}.Deserialize", stdlib::JSON_SERIALIZER),
                    vec![target_ty.clone()],
                    vec![mk_expr(E::Name("#s".into()))],
                ));
                deser_call.qualifier = Some(Qualifier::Type("JsonSerializer".into()));
                let deser_lambda = mk_expr(E::Lambda(Box::new(ast::Lambda {
                    is_static: true,
                    expression: true,
                    params: vec![(j_loc.clone(), Some(Type::String), "#s".into())],
                    body: Stmt {
                        loc: j_loc.clone(),
                        kind: S::Return(Some(deser_call)),
                    },
                })));

                let new_info = mk_expr(E::NewInstance(
                    info_ty.clone(),
                    vec![ser_lambda, deser_lambda],
                    vec![],
                ));
                class.methods.push(ast::Method {
                    hides_base: false,
                    overload_priority: 0,
                    loc: j_loc.clone(),
                    name: ast::getter_name(&prop_name),
                    instance: true,
                    access: ast::Access::Public,
                    ret: info_ty,
                    body: Stmt {
                        loc: j_loc.clone(),
                        kind: S::Return(Some(new_info)),
                    },
                    ..Default::default()
                });
            }
        }
    }
    Ok(())
}
