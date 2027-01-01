//! Resolve the whole project's signatures before checking method bodies.
use crate::{
    ast::{
        self, ExprKind as A, Loc, Method, StmtKind as S, Type,
        Type::{
            Bool, Byte, Char, Decimal, Double, Float, Int, Long, Null, SByte, Short, UInt, ULong,
            UShort, Void,
        },
    },
    hir::{Expr, ExprKind as E, Function, Program, Stmt},
};
use anyhow::{Result, anyhow, bail, ensure};
use std::collections::{HashMap, HashSet};

mod aggregates;
mod discovery;
pub(crate) use discovery::Discovery;
mod boxing;
mod callbacks;
mod choices;
mod collections;
mod com;
mod consts;
mod conversions;
pub(crate) mod enums;
mod exceptions;
mod extensions;
mod field_visitor;
mod flow;
mod freestanding;
mod hierarchy;
mod incremental;
mod indexers;
mod interfaces;
mod library;
pub(crate) mod linq;
mod memory;
pub(crate) mod numbers;
use numbers::Overflow;
mod objects;
mod overloads;
mod pointers;
pub(crate) use overloads::effective_param_name;
mod record_equality;
mod references;
pub(crate) mod simd;
mod spans;
mod tasks;
mod test_runner;
use overloads::Receiver;

// Qualified type names cannot also be namespace names (see namespaces::resolve).
// Private access is lexical and directional. An outer class cannot use the
// private members of its children, nor can a sibling or a string-prefix match.
fn inside_declaration(current: &str, owner: &str) -> bool {
    let current = current.split('<').next().unwrap();
    let owner = owner.split('<').next().unwrap();
    // A generated iterator or closure is a declaration in its own right.
    // It can access both its private helpers and its lexical ancestors.
    current.strip_prefix(owner).is_some_and(|tail| {
        tail.is_empty()
            || tail.starts_with("#lambda")
            || (!owner.is_empty() && tail.starts_with('.'))
    })
}

impl Type {
    pub(crate) fn numeric(&self) -> bool {
        self.integral() || self.floating() || *self == Decimal
    }
    pub(crate) fn integral(&self) -> bool {
        matches!(
            self,
            SByte | Byte | Short | UShort | Int | UInt | Long | ULong
        )
    }
    pub fn floating(&self) -> bool {
        matches!(self, Float | Double)
    }
    pub fn reference(&self) -> bool {
        matches!(
            self,
            Type::Matrix(_, _)
                | Type::ArrayBase
                | Type::Array(_)
                | Type::String
                | Type::Class(_)
                | Type::Task(_)
        )
    }
    fn value_pattern_subject(&self) -> bool {
        self.numeric()
            || self.reduced_float()
            || matches!(self, Bool | Char | Type::Enum(_) | Type::Struct(_))
    }
    fn printable(&self) -> bool {
        self.numeric()
            || self.reduced_float()
            || matches!(self, Bool | Char | Type::String | Null | Type::Enum(_))
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Type::Task(result) if **result == Void => "Task",
            Type::Task(result) => return write!(f, "Task<{result}>"),
            Void => "void",
            Bool => "bool",
            Char => "char",
            SByte => "sbyte",
            Byte => "byte",
            Short => "short",
            UShort => "ushort",
            Int => "int",
            Long => "long",
            UInt => "uint",
            ULong => "ulong",
            Type::String => "string",
            Float => "float",
            Type::Half => "System.Half",
            Type::BFloat16 => "CSharpX.BFloat16",
            Double => "double",
            Decimal => "decimal",
            Null => "null",
            Type::Struct(name) if name == crate::stdlib::VALUE_TASK_VOID => {
                crate::stdlib::VALUE_TASK
            }
            Type::Struct(name) | Type::Class(name) => name,
            Type::Enum(def) => &def.name,
            Type::Generic(name, args) => {
                return write!(
                    f,
                    "{name}<{}>",
                    args.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            Type::Annotated(inner) => return write!(f, "{inner}?"),
            Type::Matrix(element, rank) => return write!(f, "{element}[{}]", ",".repeat(rank - 1)),
            Type::ArrayBase => "System.Array",
            Type::Array(element) => return write!(f, "{element}[]"),
            Type::Pointer(element) => return write!(f, "{element}*"),
            Type::ByRef(element, out) => {
                return write!(f, "{} {element}", if *out { "out" } else { "ref" });
            }
        })
    }
}

struct Definition {
    class: String,
    method: Method,
}

#[derive(Clone, Copy)]
pub enum Mode<'a> {
    Application,
    Validation,
    Library,
    Tests(&'a [std::path::PathBuf]),
}

#[allow(dead_code)]
pub fn check(
    files: Vec<ast::File>,
    mode: Mode,
    expansion: &crate::generics::Expansion,
) -> Result<Program> {
    check_with_profile(files, mode, expansion, ast::MemoryProfile::Managed)
}

pub fn check_with_profile(
    files: Vec<ast::File>,
    mode: Mode,
    expansion: &crate::generics::Expansion,
    memory_profile: ast::MemoryProfile,
) -> Result<Program> {
    check_round(
        files,
        mode,
        expansion,
        memory_profile,
        &mut Discovery::default(),
    )
}

pub(crate) fn check_round(
    mut files: Vec<ast::File>,
    mode: Mode,
    expansion: &crate::generics::Expansion,
    memory_profile: ast::MemoryProfile,
    progress: &mut Discovery,
) -> Result<Program> {
    let mut bodies = incremental::Bodies::open(&mut files, mode, expansion, memory_profile);
    let mut definitions = Vec::new();
    let mut classes = HashSet::new();
    let mut objects = objects::Members::new();
    let mut statics = objects::StaticTable::new();
    let mut static_entries = Vec::new();
    let mut const_table = consts::ConstTable::new();
    let mut const_entries = Vec::new();
    let mut contracts = interfaces::Contracts::collect(&mut files)?;
    contracts.variance(expansion)?;
    let mut structs = vec![];
    let mut entry = None;
    let mut panic_handler = None;
    let mut top_level = false;
    if memory_profile.is_no_gc() && !matches!(mode, Mode::Validation) {
        freestanding::validate_classes(&files, memory_profile)?;
    }
    for file in files {
        for decl in file.structs {
            ensure!(
                classes.insert(decl.name.clone())
                    && !matches!(decl.name.as_str(), "System" | "Console" | "var"),
                "{}: error CSXX2002: conflicting type '{}'",
                decl.loc,
                decl.name
            );
            structs.push(decl);
        }
        if !file.top_level.is_empty() {
            ensure!(
                entry.is_none(),
                "{}: error CSXX2001: multiple entry points",
                file.loc
            );
            entry = Some(definitions.len());
            top_level = true;
            let ret = if file.top_level.iter().any(returns_value) {
                Int
            } else {
                Void
            };
            let top_class = if file.classes.iter().any(|c| c.name == ast::TOP_LEVEL_CLASS) {
                ast::TOP_LEVEL_CLASS.into()
            } else {
                String::new()
            };
            definitions.push(Definition {
                class: top_class,
                method: Method {
                    hides_base: false,
                    overload_priority: 0,
                    contracts: vec![],
                    is_async: false,
                    loc: file.loc.clone(),
                    name: "<entry>".into(),
                    dispatch: ast::Dispatch::Normal,
                    base_args: None,
                    this_init: false,
                    type_params: vec![],
                    rules: vec![],
                    instance: false,
                    external: false,
                    ffi: None,
                    access: ast::Access::Private,
                    ret,
                    params: if memory_profile.is_no_gc() {
                        vec![]
                    } else {
                        vec![(
                            file.loc.clone(),
                            Type::Array(Box::new(Type::String)),
                            "args".into(),
                        )]
                    },
                    param_defaults: vec![],
                    param_in: vec![],
                    is_params: false,
                    body: ast::Stmt {
                        loc: file.loc,
                        kind: S::Block(file.top_level),
                    },
                    ..Default::default()
                },
            });
        }
        for class in file.classes {
            tasks::validate_cell(&class)?;
            objects::register(
                &class,
                &mut objects,
                &mut statics,
                &mut static_entries,
                &mut structs,
            )?;
            consts::register_class_consts(&class, &mut const_table, &mut const_entries);
            if class.record {
                contracts.records.insert(class.name.clone());
            }
            let name = class.name;
            ensure!(
                !matches!(name.as_str(), "Console" | "System" | "var"),
                "{}: error CSXX2002: shadowing '{name}' is unsupported",
                class.loc
            );
            ensure!(
                classes.insert(name.clone()),
                "{}: error CSXX2002: duplicate class '{name}'",
                class.loc
            );
            for method in class.methods {
                ensure!(
                    method.name != name.split('<').next().unwrap().rsplit('.').next().unwrap(),
                    "{}: error CSXX2002: method cannot have the enclosing type's name",
                    method.loc
                );
                definitions.push(Definition {
                    class: name.clone(),
                    method,
                });
            }
        }
    }
    ensure!(
        !top_level || !classes.contains("Program"),
        "error CSXX2002: 'Program' conflicts with the top-level entry point"
    );
    let layouts = aggregates::validate_layouts(&structs)?;
    for entry in &static_entries {
        ensure!(
            !entry.thread_local || !memory_profile.is_no_gc(),
            "{}: error CSXX2027: [ThreadStatic] requires a hosted thread runtime",
            entry.loc
        );
        ensure!(
            !spans::is_ref_like_type(&entry.ty, &layouts)
                && !spans::contains_ref_like_type(&entry.ty, &layouts),
            "{}: error CSXX2028: a field cannot store or capture '{}'",
            entry.loc,
            entry.ty
        );
        ensure!(
            !matches!(entry.ty, Type::ByRef(..)),
            "{}: error CSXX2003: invalid value type '{}'",
            entry.loc,
            entry.ty
        );
        aggregates::validate_field_type(&entry.loc, &entry.ty, &layouts)?;
        ensure!(
            valid_static_type(&entry.ty, &layouts, &mut HashSet::new(), entry.thread_local),
            "{}: error CSXX2027: static field '{}.{}' of type '{}' cannot store managed heap references across thread-isolated heaps",
            entry.loc,
            ast::struct_owner(&entry.owner)
                .as_deref()
                .unwrap_or(&entry.owner),
            entry.name,
            entry.ty
        );
    }
    let mut symbols = Symbols::new();
    let mut signatures = HashSet::new();
    let mut externals = HashSet::new();
    for (index, def) in definitions.iter().enumerate() {
        let m = &def.method;
        spans::validate_signature(def, &layouts, contracts.is_interface(&def.class))?;
        let key = (def.class.as_str(), m.name.as_str());
        let params = m
            .params
            .iter()
            .map(|p| match &p.1 {
                Type::ByRef(inner, _) => (true, inner.as_ref()),
                ty => (false, ty),
            })
            .collect::<Vec<_>>();
        // The result participates in conversion signatures. Conversions
        // with the same endpoints cannot differ only by implicit/explicit.
        let result = if ast::conversion_operator(&m.name) {
            let source = m.conversion_source();
            let interface = |ty: &Type| matches!(ty, Type::Class(n) if contracts.is_interface(n));
            ensure!(
                !interface(source)
                    && !interface(&m.ret)
                    && !contracts.accepts(&m.ret, source)
                    && !contracts.accepts(source, &m.ret),
                "{}: error CSXX1003: conversion operators cannot convert interfaces or related base and derived types",
                m.loc
            );
            let owner = ast::struct_owner(&def.class).unwrap_or_else(|| def.class.clone());
            contracts.conversions.entry(owner).or_default().push(index);
            Some(&m.ret)
        } else {
            None
        };
        let signature_key = if result.is_some() {
            (key.0, ast::IMPLICIT_CONVERSION)
        } else {
            key
        };
        ensure!(
            signatures.insert((signature_key, params, result)),
            "{}: error CSXX2002: duplicate method signature '{}'",
            m.loc,
            overloads::signature(&def.class, m)
        );
        symbols.entry(key).or_default().push((index, m));
        if let Some(ffi) = &m.ffi {
            match ffi {
                ast::FfiAttr::Import {
                    library,
                    entry_point,
                    ..
                } => {
                    let sym = entry_point.as_deref().unwrap_or(&m.name);
                    if library == "__Internal" {
                        ensure!(
                            crate::native_abi::valid_symbol(sym)
                                && externals.insert(("__Internal", sym)),
                            "{}: error CSXX2011: invalid, reserved or duplicate native symbol '{sym}'",
                            m.loc
                        );
                    } else {
                        ensure!(
                            !library.contains('\0')
                                && !sym.contains('\0')
                                && externals.insert((library.as_str(), sym)),
                            "{}: error CSXX2011: invalid or duplicate dynamic native import '{library}:{sym}'",
                            m.loc
                        );
                    }
                    ensure!(
                        crate::native_abi::is_ffi_type(&m.ret, true, false, &layouts)
                            && m.params.iter().all(|(_, ty, _)| {
                                crate::native_abi::is_ffi_type(ty, false, true, &layouts)
                            }),
                        "{}: error CSXX2011: native method '{}' requires unmanaged C-compatible types",
                        m.loc,
                        m.name
                    );
                }
                ast::FfiAttr::Export { entry_point } => {
                    if let Some(sym) = entry_point.as_deref() {
                        ensure!(
                            crate::native_abi::valid_symbol(sym)
                                && externals.insert(("__Internal", sym)),
                            "{}: error CSXX2011: invalid, reserved or duplicate native export symbol '{sym}'",
                            m.loc
                        );
                    }
                    ensure!(
                        crate::native_abi::is_ffi_type(&m.ret, true, false, &layouts)
                            && m.params.iter().enumerate().all(|(i, (_, ty, _))| {
                                crate::native_abi::is_ffi_type(ty, false, true, &layouts)
                                    && !matches!(ty, Type::ByRef(_, true))
                                    && !m.is_in_param(i)
                            }),
                        "{}: error CSXX2011: [UnmanagedCallersOnly] method '{}' requires unmanaged C-compatible types",
                        m.loc,
                        m.name
                    );
                }
                ast::FfiAttr::ComMethod(_) => {
                    ensure!(
                        contracts.is_com_interface(&def.class),
                        "{}: error CSXX2032: COM method attributes require a [ComImport] interface",
                        m.loc
                    );
                }
            }
        }
        if m.linker_section.is_some() && def.class.contains('<') {
            bail!(
                "{}: error CSXX1003: [LinkerSection] cannot be placed on members of a generic type",
                m.loc
            );
        }
        if m.is_panic_handler {
            ensure!(
                !def.class.contains('<')
                    && m.type_params.is_empty()
                    && !m.instance
                    && !m.is_async
                    && m.ret == Void,
                "{}: error CSXX1003: [PanicHandler] method '{}' must be a non-generic static void method",
                m.loc,
                m.name
            );
            let takes_span = match m.params.as_slice() {
                [] => false,
                [(_, Type::Struct(s), _)] if s == crate::stdlib::BYTE_VIEW => true,
                _ => bail!(
                    "{}: error CSXX1003: [PanicHandler] method '{}' must take either () or (ReadOnlySpan<byte>)",
                    m.loc,
                    m.name
                ),
            };
            ensure!(
                panic_handler.is_none(),
                "{}: error CSXX2001: multiple [PanicHandler] methods declared",
                m.loc
            );
            panic_handler = Some((index, takes_span));
        }
        if m.entry_point() && !def.class.contains('<') {
            ensure!(
                entry.is_none(),
                "{}: error CSXX2001: multiple entry points",
                m.loc
            );
            entry = Some(index);
        }
    }
    contracts.bind_com_methods(&definitions, &layouts)?;
    let wrappers = contracts.bind(
        &definitions,
        &symbols,
        &statics,
        &const_table,
        &const_entries,
    )?;
    let const_values = consts::validate_and_evaluate_all(
        &const_entries,
        &const_table,
        &contracts,
        &layouts,
        &objects,
        &statics,
        &symbols,
        expansion,
    )?;
    for def in &definitions {
        for (p_idx, def_opt) in def.method.param_defaults.iter().enumerate() {
            let Some(def_expr) = def_opt else {
                continue;
            };
            let formal = &def.method.params[p_idx].1;
            let value_ty = if def.method.is_in_param(p_idx)
                && let Type::ByRef(inner, false) = formal
            {
                inner.as_ref()
            } else {
                formal
            };
            let mut env = consts::ConstEnv {
                current_class: def.class.clone(),
                entries: &const_entries,
                table: &const_table,
                evaluated: Some(&const_values),
                cache: None,
                visiting: None,
                local_consts: None,
                fn_locals: Vec::new(),
                fuel: 10_000,
                contracts: &contracts,
                layouts: &layouts,
                objects: &objects,
                statics: &statics,
                symbols: &symbols,
                expansion,
            };
            env.parameter_default(def_expr, value_ty)?;
        }
    }
    let mut cctors = Vec::new();
    for (index, def) in definitions.iter().enumerate() {
        if def.method.name == "#cctor" && !def.class.contains('<') {
            cctors.push(index);
        } else if def.method.name == "#cctor" {
            // Concrete closed generic types also have specialized #cctors.
            cctors.push(index);
        }
    }
    let hir_statics: Vec<crate::hir::StaticField> = static_entries
        .iter()
        .map(|entry| crate::hir::StaticField {
            ty: entry.ty.clone(),
            cctor: symbols
                .get(&(entry.owner.as_str(), "#cctor"))
                .and_then(|g| g.first().map(|&(id, _)| id)),
            linker_section: entry.linker_section.clone(),
            thread_local: entry.thread_local,
        })
        .collect();
    let task_env = tasks::TaskEnv {
        layouts: &layouts,
        objects: &objects,
        contracts: &contracts,
        expansion,
    };
    for def in &definitions {
        tasks::validate_method(&task_env, &def.method, &def.class)?;
    }
    let bind = |def| {
        Checker::check_function(
            def,
            &definitions,
            &symbols,
            &layouts,
            &objects,
            &statics,
            &static_entries,
            &const_table,
            &const_entries,
            &const_values,
            &contracts,
            expansion,
        )
    };
    progress.probe(&definitions, &bind)?;
    if let Some(b) = bodies.as_mut() {
        b.prepare(&definitions, &contracts.virtuals);
    }
    let mut functions = progress.complete(&definitions, bodies.as_mut(), bind)?;
    hierarchy::check_delegations(&definitions, &functions)?;
    if let Some(bodies) = bodies {
        bodies.save(&definitions, &functions);
    }
    functions.extend(wrappers);
    // Pointer-backed stackalloc does not load Span<T>. The outline pass
    // must still inspect suspension points in async methods and the entry.
    for (i, def) in definitions.iter().enumerate() {
        let id = functions.len();
        if let Some(helper) = spans::prefix::outline(def, &mut functions[i], id, &layouts)? {
            functions.push(helper);
        }
    }
    match mode {
        Mode::Validation => {}
        Mode::Tests(files) => {
            entry = Some(functions.len());
            functions.push(test_runner::harness(&definitions, files)?);
        }
        Mode::Application => ensure!(
            entry.is_some(),
            "error CSXX2001: expected top-level statements or a static void/int Main or async Task/Task<int> Main with zero arguments or string[]"
        ),
        Mode::Library => ensure!(
            entry.is_none(),
            "error CSXX2012: libraries cannot define an entry point"
        ),
    }
    if classes.contains(crate::stdlib::OBJECT) {
        boxing::lower(&definitions, &mut functions, &contracts, expansion);
    }
    record_equality::lower(&mut functions, &symbols, &layouts, &contracts.records)?;
    if memory_profile.is_no_gc() && !matches!(mode, Mode::Validation) {
        freestanding::validate(
            memory_profile,
            &structs,
            &definitions,
            &functions,
            entry,
            panic_handler.map(|(id, _)| id),
            &cctors,
            &contracts,
        )?;
    }
    if let Some(entry_id) = entry
        && !cctors.is_empty()
        && !matches!(mode, Mode::Validation)
    {
        let entry_line = functions[entry_id]
            .source
            .as_ref()
            .map_or(1, |(_, loc)| loc.line.max(1));
        let mut init_stmts: Vec<Stmt> = cctors
            .iter()
            .map(|&id| {
                Stmt::Located(
                    entry_line,
                    Box::new(Stmt::Expr(Expr {
                        ty: Void,
                        kind: E::Call(id, vec![]),
                    })),
                )
            })
            .collect();
        let prev_body = std::mem::replace(&mut functions[entry_id].body, Stmt::Block(vec![]));
        init_stmts.push(prev_body);
        functions[entry_id].body = Stmt::Block(init_stmts);
    }
    // A flat view uses the same backing allocation as an array worker
    // proxy. Derive the layout from typed bodies, including cached ones.
    let array_views = definitions
        .iter()
        .zip(&mut functions)
        .filter(|(definition, _)| definition.class == crate::stdlib::ARRAY_CLASS)
        .any(|(_, function)| {
            let mut found = false;
            crate::hir::walk::walk(&mut function.body, &mut |expr, _| {
                found |= matches!(expr.kind, E::Builtin(crate::hir::Builtin::FlatArrayView, _));
            });
            found
        });
    Ok(Program {
        array_views,
        memory_profile,
        array_bounds: Vec::new(),
        stream_classes: classes
            .iter()
            .filter(|name| contracts.derives(name, crate::stdlib::STREAM))
            .cloned()
            .collect(),
        com_calls: contracts.com_calls,
        records: contracts.records,
        tasks: classes.contains(crate::stdlib::TASK),
        entry,
        panic_handler,
        cctors,
        statics: hir_statics,
        functions,
        structs,
    })
}

fn valid_static_type(
    ty: &Type,
    layouts: &aggregates::Layouts,
    visited: &mut HashSet<String>,
    rooted: bool,
) -> bool {
    match ty {
        Bool
        | Char
        | SByte
        | Byte
        | Short
        | UShort
        | Int
        | UInt
        | Long
        | ULong
        | Float
        | Type::Half
        | Type::BFloat16
        | Double
        | Decimal
        | Type::Enum(_) => true,
        Type::Pointer(inner) => {
            **inner == Void || valid_static_type(inner, layouts, visited, false)
        }
        Type::Class(_)
        | Type::String
        | Type::Array(_)
        | Type::Matrix(_, _)
        | Type::ArrayBase
        | Type::Task(_) => rooted,
        Type::Struct(name) => {
            if Type::span_layout(name)
                || ty.byte_memory()
                || layouts.get(name.as_str()).is_some_and(|s| s.is_ref)
            {
                return false;
            }
            if ty.validation_witness() {
                return true;
            }
            let Some(s) = layouts.get(name.as_str()) else {
                return false;
            };
            if !visited.insert(name.clone()) {
                return true;
            }
            let ok = s
                .fields
                .iter()
                .all(|(_, ft, _)| valid_static_type(ft, layouts, visited, rooted));
            visited.remove(name);
            ok
        }
        _ => false,
    }
}

fn returns_value(stmt: &ast::Stmt) -> bool {
    match &stmt.kind {
        S::Return(Some(_)) => true,
        S::Try { body, catches, .. } => {
            returns_value(body) || catches.iter().any(|c| returns_value(&c.body))
        }
        S::Block(body) => body.iter().any(returns_value),
        S::If(_, yes, no) => returns_value(yes) || no.as_deref().is_some_and(returns_value),
        S::Overflow(_, body)
        | S::Unsafe(body)
        | S::Scoped(body)
        | S::Do(_, body)
        | S::While(_, body)
        | S::For(_, _, _, body)
        | S::ForEach(_, _, _, body) => returns_value(body),
        _ => false,
    }
}

type Candidate<'a> = (usize, &'a Method);
type Symbols<'a> = HashMap<(&'a str, &'a str), Vec<Candidate<'a>>>;

#[derive(Clone, Default)]
struct Scope {
    slots: HashMap<String, usize>,
    consts: HashMap<String, Expr>,
    // C# name lookup sees a local throughout its block, even before it is assigned.
    declared: HashSet<String>,
}

#[derive(Clone)]
struct Checker<'a> {
    expansion: &'a crate::generics::Expansion,
    definition: &'a Definition,
    definitions: &'a [Definition],
    symbols: &'a Symbols<'a>,
    layouts: &'a aggregates::Layouts<'a>,
    objects: &'a objects::Members,
    statics: &'a objects::StaticTable,
    static_entries: &'a [objects::StaticEntry],
    consts: &'a consts::ConstTable,
    const_entries: &'a [consts::ConstEntry],
    const_values: &'a [Expr],
    contracts: &'a interfaces::Contracts,
    readonly: HashMap<usize, &'static str>,
    pointer_flow: pointers::PointerFlow,
    locals: Vec<Type>,
    local_names: Vec<(usize, String, usize)>,
    scopes: Vec<Scope>,
    loop_depth: usize,
    stack_budget: spans::StackBudget,
    unsafe_depth: usize,
    overflow: Overflow,
    tracked: Vec<(usize, Loc, String)>,
    using_slots: HashSet<usize>,
    in_scoped_decl: bool,
    switch_subject: Option<(String, usize, Type)>,
    catch_slot: Option<usize>,
    finally_loop: Option<usize>,
    in_initializer: bool,
}

impl<'a> Checker<'a> {
    #[allow(clippy::too_many_arguments)]
    fn check_function(
        def: &'a Definition,
        definitions: &'a [Definition],
        symbols: &'a Symbols<'a>,
        layouts: &'a aggregates::Layouts<'a>,
        objects: &'a objects::Members,
        statics: &'a objects::StaticTable,
        static_entries: &'a [objects::StaticEntry],
        consts: &'a consts::ConstTable,
        const_entries: &'a [consts::ConstEntry],
        const_values: &'a [Expr],
        contracts: &'a interfaces::Contracts,
        expansion: &'a crate::generics::Expansion,
    ) -> Result<Function> {
        let mut checker = Self {
            expansion,
            definition: def,
            definitions,
            symbols,
            layouts,
            objects,
            statics,
            static_entries,
            consts,
            const_entries,
            const_values,
            contracts,
            readonly: HashMap::new(),
            pointer_flow: pointers::PointerFlow::default(),
            locals: vec![],
            local_names: vec![],
            scopes: vec![Scope::default()],
            loop_depth: 0,
            stack_budget: spans::StackBudget::default(),
            unsafe_depth: 0,
            overflow: Overflow::Default,
            tracked: vec![],
            using_slots: HashSet::new(),
            in_scoped_decl: false,
            switch_subject: None,
            catch_slot: None,
            finally_loop: None,
            in_initializer: false,
        };
        let method = &def.method;
        if method.instance {
            // The receiver occupies slot zero, outside the namespace of user locals.
            let receiver = if let Some(owner) = ast::struct_owner(&def.class) {
                Type::ByRef(Box::new(Type::Struct(owner)), false)
            } else {
                Type::Class(def.class.clone())
            };
            checker.locals.push(receiver);
            checker
                .local_names
                .push((0, "this".to_owned(), method.loc.line));
            checker.readonly.insert(0, "this");
        }
        if method.ret != Void {
            checker.validate_type(&method.loc, &method.ret)?;
        }
        for (idx, (loc, ty, name)) in method.params.iter().enumerate() {
            let slot = checker.declare(loc, name, ty.clone())?;
            if method.is_scoped_param(idx) {
                ensure!(
                    spans::is_ref_like_type(ty, layouts),
                    "{loc}: error CSXX2028: 'scoped' modifier requires a span or ref struct parameter, found '{ty}'"
                );
                checker.stack_budget.mark_scoped(slot, loc);
            }
            if method.is_in_param(idx) {
                checker.readonly.insert(slot, "in parameter");
            } else if matches!(ty, Type::ByRef(_, true)) {
                checker.tracked.push((slot, loc.clone(), name.clone()));
            }
        }
        if contracts.is_interface(&def.class) {
            if method.instance {
                return checker.dispatcher();
            }
            if method.dispatch == ast::Dispatch::Abstract {
                let name = format!("{}.{}", def.class, method.name);
                return Ok(Function {
                    source: Some((name, method.loc.clone())),
                    external: None,
                    ffi: None,
                    linker_section: None,
                    separate_frame: false,
                    ret: method.result().clone(),
                    param_count: method.params.len(),
                    locals: checker.locals,
                    local_names: checker.local_names,
                    body: Stmt::Unreachable,
                });
            }
        }
        let prefix = checker.ctor_prefix()?;
        let (mut body, terminated) = if method.dispatch == ast::Dispatch::Abstract {
            (Stmt::Unreachable, true)
        } else {
            checker.stmt(&method.body)?
        };
        if let Some(prefix) = prefix {
            body = Stmt::Block(vec![Stmt::Located(method.loc.line, Box::new(prefix)), body]);
        }
        checker.pointer_flow.validate(checker.locals.len())?;
        let name = if def.class.is_empty() || def.class == ast::TOP_LEVEL_CLASS {
            if method.name == "<entry>" {
                "Program.Main".to_owned()
            } else {
                format!("Program.{}", method.name)
            }
        } else {
            format!("{}.{}", def.class, method.name)
        };
        let function = Function {
            source: Some((name, method.loc.clone())),
            external: match &method.ffi {
                Some(ast::FfiAttr::Import {
                    library,
                    entry_point,
                    ..
                }) if library == "__Internal" => {
                    Some(entry_point.clone().unwrap_or_else(|| method.name.clone()))
                }
                _ => None,
            },
            ffi: method.ffi.clone(),
            linker_section: method.linker_section.clone(),
            separate_frame: false,
            ret: method.result().clone(),
            param_count: method.params.len() + usize::from(method.instance),
            locals: checker.locals,
            local_names: checker.local_names,
            body,
        };
        let check_exit = !terminated && !method.external && method.result() != &Void;
        if (check_exit || !checker.tracked.is_empty())
            && !method.external
            && method.dispatch != ast::Dispatch::Abstract
        {
            flow::check(&function, method, &checker.tracked)?;
        }
        flow::check_linear(&function, def, definitions, layouts, &checker.using_slots)?;
        Ok(function)
    }

    fn declare(&mut self, loc: &Loc, name: &str, ty: Type) -> Result<usize> {
        self.validate_type(loc, &ty)?;
        ensure!(
            self.find(name).is_none()
                && self.find_const(name).is_none()
                && !self
                    .scopes
                    .iter()
                    .rev()
                    .skip(1)
                    .any(|s| s.declared.contains(name)),
            "{loc}: error CSXX2002: duplicate or shadowed local '{name}'"
        );
        let id = self.locals.len();
        self.locals.push(ty);
        self.local_names.push((id, name.to_owned(), loc.line));
        self.scopes
            .last_mut()
            .unwrap()
            .slots
            .insert(name.to_owned(), id);
        Ok(id)
    }

    fn declare_const(&mut self, loc: &Loc, name: &str, ty: &Type, value: Expr) -> Result<()> {
        self.validate_type(loc, ty)?;
        ensure!(
            self.find(name).is_none()
                && self.find_const(name).is_none()
                && !self
                    .scopes
                    .iter()
                    .rev()
                    .skip(1)
                    .any(|s| s.declared.contains(name)),
            "{loc}: error CSXX2002: duplicate or shadowed local '{name}'"
        );
        self.scopes
            .last_mut()
            .unwrap()
            .consts
            .insert(name.to_owned(), value);
        Ok(())
    }

    fn enter_scope<'s>(&mut self, statements: impl Iterator<Item = &'s ast::Stmt>) {
        fn declared_name(s: &ast::Stmt) -> Option<String> {
            match &s.kind {
                S::Local(_, name, _)
                | S::Const(_, name, _)
                | S::Using(_, name, _, _)
                | S::Uninitialized(_, name) => Some(name.clone()),
                S::Scoped(inner) => declared_name(inner),
                _ => None,
            }
        }
        let declared = statements.filter_map(declared_name).collect();
        self.scopes.push(Scope {
            declared,
            ..Scope::default()
        });
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.slots.get(name).copied())
    }

    fn find_const(&self, name: &str) -> Option<Expr> {
        self.scopes
            .iter()
            .rev()
            .find_map(|s| s.consts.get(name).cloned())
    }

    fn embedded(&mut self, stmt: &ast::Stmt) -> Result<(Stmt, bool)> {
        ensure!(
            !matches!(
                stmt.kind,
                S::Local(..) | S::Const(..) | S::Using(..) | S::Uninitialized(..) | S::Scoped(..)
            ),
            "{}: error CSXX2006: local declarations require a block here",
            stmt.loc
        );
        self.stmt(stmt)
    }

    fn loop_body(&mut self, body: &ast::Stmt) -> Result<Box<Stmt>> {
        self.loop_depth += 1;
        let (stmt, _) = self.embedded(body)?;
        self.loop_depth -= 1;
        Ok(Box::new(stmt))
    }

    // The flag indicates that control cannot fall through this statement.
    fn stmt(&mut self, node: &ast::Stmt) -> Result<(Stmt, bool)> {
        let loc = &node.loc;
        let mut terminated = false;
        let stmt = match &node.kind {
            S::Overflow(checked, body) => {
                let outer = self.overflow;
                self.overflow = Overflow::explicit(*checked);
                let result = self.stmt(body);
                self.overflow = outer;
                return result;
            }
            S::Unsafe(body) => {
                self.unsafe_depth += 1;
                let result = self.stmt(body);
                self.unsafe_depth -= 1;
                return result;
            }
            S::Scoped(body) => {
                let prev = self.in_scoped_decl;
                self.in_scoped_decl = true;
                let result = self.stmt(body);
                self.in_scoped_decl = prev;
                return result;
            }
            S::Block(body) => {
                self.enter_scope(body.iter());
                let mut statements = Vec::new();
                for child in body {
                    let (result, exits) = self.stmt(child)?;
                    if !terminated {
                        statements.push(result);
                    }
                    terminated |= exits;
                }
                self.scopes.pop();
                Stmt::Block(statements)
            }
            S::Uninitialized(ty, name) => {
                ensure!(
                    !matches!(ty, Type::ByRef(..)),
                    "{loc}: error CSXX2015: by-reference locals require an initializer"
                );
                ensure!(
                    !matches!(ty, Type::Pointer(_)) || self.unsafe_depth > 0,
                    "{loc}: error CSXX2015: a pointer local requires an explicit pointer type in unsafe code"
                );
                // A typed pointer is tracked like any other local. Writing
                // through the pointer reads its current address first.
                self.uninitialized(loc, name, ty.clone())?;
                Stmt::Block(vec![])
            }
            S::Const(ty, name, init) => {
                let folded = self.local_constant(init, ty)?;
                self.declare_const(loc, name, ty, folded)?;
                Stmt::Block(vec![])
            }
            S::Throw(value) => {
                terminated = true;
                self.throw_statement(loc, value.as_ref())?
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                let (block, exits) = self.try_statement(body, catches, finally.as_deref())?;
                terminated = exits;
                block
            }
            S::Local(ty, name, value) | S::Using(ty, name, value, _) => {
                let iteration = matches!(value.qualifier, Some(ast::Qualifier::IterationElement));
                let initializer = &value.loc;
                let value = match ty {
                    Some(ty)
                        if (ty.span_view() || matches!(ty, Type::Pointer(_)))
                            && matches!(value.kind, A::StackAlloc(..)) =>
                    {
                        self.stack_bytes(value, ty.clone())?
                    }
                    Some(ty)
                        if matches!(value.kind, A::Default(None) | A::TargetNew(..))
                            || matches!(value.qualifier, Some(ast::Qualifier::Collection))
                            || (matches!(value.kind, A::Choice(..) | A::Group(_))
                                && self.tuple_operand(ty))
                            || matches!(&value.kind, A::Choice(_, y, n) if matches!(y.kind, A::Throw(_)) && matches!(n.kind, A::Throw(_)))
                            || matches!(&value.kind, A::Switch(arms, o) if arms.iter().all(|(_, v)| matches!(v.kind, A::Throw(_))) && o.as_deref().is_none_or(|o| matches!(o.kind, A::Throw(_))))
                            || matches!(&value.kind, A::Bind(_, _, b, _) if matches!(&b.kind, A::Switch(arms, o) if arms.iter().all(|(_, v)| matches!(v.kind, A::Throw(_))) && o.as_deref().is_none_or(|o| matches!(o.kind, A::Throw(_))))) =>
                    {
                        self.value_as(value, ty.clone())?
                    }
                    _ => self.expr(value)?,
                };
                let value = match ty {
                    Some(Type::Pointer(elem_ty))
                        if self
                            .inline_array_info(&value.ty)
                            .is_some_and(|(et, _, is_fixed)| is_fixed && et == **elem_ty) =>
                    {
                        self.convert(initializer, value, Type::Pointer(elem_ty.clone()))?
                    }
                    _ => value,
                };
                if matches!(value.ty, Type::Pointer(_)) || matches!(ty, Some(Type::Pointer(_))) {
                    ensure!(
                        self.unsafe_depth > 0 && matches!(ty, Some(Type::Pointer(_))),
                        "{loc}: error CSXX2015: a pointer local requires an explicit pointer type in unsafe code"
                    );
                }
                let ty = ty.as_ref().unwrap_or(&value.ty).clone();
                let id = self.declare(loc, name, ty.clone())?;
                if iteration {
                    self.readonly.insert(id, "foreach iteration variable");
                }
                if let S::Using(_, _, _, mode) = node.kind {
                    let (syntax, contract) = match mode {
                        ast::Disposal::Sync => ("using", crate::stdlib::DISPOSABLE),
                        ast::Disposal::Async => {
                            ensure!(
                                self.definition.method.is_async
                                    || self.definition.method.name == "<entry>",
                                "{loc}: error CSXX2024: await using requires an async method or top-level statements"
                            );
                            ("await using", crate::stdlib::ASYNC_DISPOSABLE)
                        }
                    };
                    let valid_using = matches!(
                        &ty,
                        Type::Class(class)
                            if self.contracts.derives(class, contract)
                                || (matches!(mode, ast::Disposal::Sync)
                                    && self.contracts.is_com_type(class))
                    ) || (matches!(mode, ast::Disposal::Sync)
                        && (ty.native_buffer()
                            || ty.native_arena()
                            || matches!(&ty, Type::Struct(s_name) if {
                                self.contracts
                                    .struct_interfaces
                                    .get(s_name)
                                    .is_some_and(|ifs| ifs.contains(contract))
                                    || self
                                        .symbols
                                        .get(&(ast::struct_members(s_name).as_str(), "Dispose"))
                                        .is_some_and(|group| {
                                            group.iter().any(|(_, m)| {
                                                m.instance
                                                    && m.access == ast::Access::Public
                                                    && m.params.is_empty()
                                                    && m.ret == Void
                                            })
                                        })
                            })));
                    ensure!(
                        valid_using,
                        "{loc}: error CSXX2003: {syntax} requires a type implementing {contract} or a struct with public void Dispose(), got '{ty}'"
                    );
                    self.readonly.insert(id, "using resource");
                    self.using_slots.insert(id);
                }
                if self.in_scoped_decl {
                    ensure!(
                        spans::is_ref_like_type(&ty, self.layouts),
                        "{loc}: error CSXX2028: 'scoped' modifier requires a span or ref struct local, found '{ty}'"
                    );
                    self.stack_budget.mark_scoped(id, loc);
                }
                let value = self.convert(loc, value, ty)?;
                self.pointer_store(loc, Some(id), &value);
                if spans::is_ref_like_type(&value.ty, self.layouts) {
                    self.stack_budget.initialize(
                        id,
                        initializer,
                        &value,
                        self.definitions,
                        self.layouts,
                    );
                }
                Stmt::Expr(store(id, value))
            }
            S::Expr(expr) => Stmt::Expr(self.statement_expr(expr)?),
            S::If(cond, yes, no) => {
                let section = matches!(cond.qualifier, Some(ast::Qualifier::CaseGuard));
                if section {
                    self.scopes.push(Scope::default());
                }
                let cond = self.condition(cond)?;
                let (yes, yes_exits) = self.embedded(yes)?;
                if section {
                    self.scopes.pop();
                }
                let no = if let Some(alt) = no {
                    let (stmt, no_exits) = self.embedded(alt)?;
                    terminated = yes_exits && no_exits;
                    Some(Box::new(stmt))
                } else {
                    None
                };
                Stmt::If(cond, Box::new(yes), no)
            }
            S::Do(cond, body) => {
                let body = self.loop_body(body)?;
                Stmt::Do(self.condition(cond)?, body)
            }
            S::While(cond, body) => Stmt::While(self.condition(cond)?, self.loop_body(body)?),
            S::For(init, cond, update, body) => {
                let init_slice: &[ast::Stmt] = match init.as_deref() {
                    Some(ast::Stmt {
                        kind: S::Block(items),
                        ..
                    }) => items,
                    Some(s) => std::slice::from_ref(s),
                    None => &[],
                };
                self.enter_scope(init_slice.iter());
                let init = match init.as_deref() {
                    None => None,
                    Some(ast::Stmt {
                        kind: S::Block(items),
                        ..
                    }) => {
                        let mut checked = Vec::with_capacity(items.len());
                        for item in items {
                            checked.push(self.stmt(item)?.0);
                        }
                        Some(Box::new(Stmt::Block(checked)))
                    }
                    Some(s) => Some(Box::new(self.stmt(s)?.0)),
                };
                let cond = cond.as_ref().map(|v| self.condition(v)).transpose()?;
                let update = update
                    .as_ref()
                    .map(|v| self.statement_expr(v))
                    .transpose()?;
                let body = self.loop_body(body)?;
                self.scopes.pop();
                Stmt::For(init, cond, update, body)
            }
            S::YieldReturn(_) | S::YieldBreak => {
                bail!(
                    "{loc}: error CSXX2004: yield statements are only valid inside an iterator method"
                );
            }
            S::ForEach(ty, name, source, body) => {
                self.for_each(loc, ty.as_ref(), name, source, body)?
            }
            S::Return(value) => {
                ensure!(
                    self.finally_loop.is_none(),
                    "{loc}: error CSXX2022: control cannot leave a finally block"
                );
                terminated = true;
                let ret = self.definition.method.result().clone();
                ensure!(
                    value.is_some() == (ret != Void),
                    "{loc}: error CSXX2004: return does not match '{ret}'"
                );
                if spans::is_ref_like_type(&ret, self.layouts)
                    && !matches!(
                        self.definition.class.as_str(),
                        crate::stdlib::BYTE_VIEW_OPS
                            | crate::stdlib::MEMORY_OPS
                            | crate::stdlib::MMF_VIEW_ACCESSOR
                    )
                    && !ast::struct_owner(&self.definition.class).is_some_and(|n| {
                        crate::stdlib::is_native_buffer(&n) || n == crate::stdlib::NATIVE_ARENA
                    })
                    && let Some(v) = value
                {
                    if matches!(v.kind, A::StackAlloc(..)) {
                        bail!(
                            "{loc}: error CSXX2028: returning a stack-backed span would escape the method\n  origin: stackalloc at {}\n  help: pass a destination buffer from the caller",
                            v.loc
                        );
                    }
                    let result = self.value_as(v, ret.clone())?;
                    self.stack_budget.can_return(
                        &v.loc,
                        &result,
                        self.definitions,
                        self.layouts,
                    )?;
                    return Ok((
                        Stmt::Located(loc.line, Box::new(Stmt::Return(Some(result)))),
                        true,
                    ));
                }
                let ret_expr = value.as_ref().map(|v| self.value_as(v, ret)).transpose()?;
                if let Some(ref expr) = ret_expr {
                    self.pointer_store(loc, None, expr);
                }
                Stmt::Return(ret_expr)
            }
            S::Break | S::Continue => {
                ensure!(
                    self.finally_loop
                        .is_none_or(|depth| self.loop_depth > depth),
                    "{loc}: error CSXX2022: control cannot leave a finally block"
                );
                ensure!(
                    self.loop_depth > 0,
                    "{loc}: error CSXX2006: break and continue require a loop"
                );
                terminated = true;
                if matches!(node.kind, S::Break) {
                    Stmt::Break
                } else {
                    Stmt::Continue
                }
            }
            S::Empty => Stmt::Block(vec![]),
        };
        let stmt = if matches!(node.kind, S::Block(_) | S::Unsafe(_) | S::Empty) {
            stmt
        } else {
            Stmt::Located(loc.line, Box::new(stmt))
        };
        Ok((stmt, terminated))
    }

    fn statement_expr(&mut self, expr: &ast::Expr) -> Result<Expr> {
        if let A::Sequence(items) = &expr.kind {
            let mut iter = items.iter();
            let first = iter
                .next()
                .ok_or_else(|| anyhow!("{}: error CSXX2006: empty statement sequence", expr.loc))?;
            let mut acc = self.statement_expr(first)?;
            for next in iter {
                let step = self.statement_expr(next)?;
                acc = Expr {
                    ty: step.ty.clone(),
                    kind: E::Sequence(Box::new(acc), Box::new(step)),
                };
            }
            return Ok(acc);
        }
        if let A::Guard(name, source, access) = &expr.kind {
            ensure!(
                matches!(
                    access.kind,
                    A::Invoke(..) | A::GenericInvoke(..) | A::Assign(..)
                ),
                "{}: error CSXX2006: expected a conditional call or assignment",
                expr.loc
            );
            return self.guard(&expr.loc, name, source, access, None, true);
        }
        ensure!(
            matches!(&expr.kind, A::Unary(op, _) if op == "await")
                || matches!(
                    &expr.kind,
                    A::Assign(..)
                        | A::Increment(..)
                        | A::Call(..)
                        | A::GenericCall(..)
                        | A::Invoke(..)
                        | A::GenericInvoke(..)
                        | A::NewInstance(..)
                        | A::CollectionInit(..)
                ),
            "{}: error CSXX2006: expected an assignment, increment, decrement or call",
            expr.loc
        );
        self.expr(expr)
    }

    fn condition(&mut self, expr: &ast::Expr) -> Result<Expr> {
        self.value_as(expr, Bool)
    }

    fn expr(&mut self, node: &ast::Expr) -> Result<Expr> {
        let loc = &node.loc;
        match &node.kind {
            A::StackAlloc(..) => bail!(
                "{loc}: error CSXX2029: stackalloc requires an explicitly typed Span<T>, ReadOnlySpan<T> or unsafe T* local initializer"
            ),
            A::ScalarConstant(ty, n) => {
                if ty.floating() {
                    Ok(Expr {
                        ty: ty.clone(),
                        kind: E::Float(f64::from_bits(*n as u64)),
                    })
                } else {
                    Ok(constant(ty.clone(), *n))
                }
            }
            A::As(value, ty) => {
                self.validate_type(loc, ty)?;
                let mut v = self.expr(value)?;
                if let Some(ok) = array_pattern(node, &v.ty, ty) {
                    if ok {
                        v.ty = ty.clone();
                        return Ok(v);
                    }
                    // An unsuccessful 'as' still evaluates its source once.
                    let null = Expr {
                        ty: ty.clone(),
                        kind: E::Null,
                    };
                    return Ok(Expr {
                        ty: ty.clone(),
                        kind: E::Sequence(Box::new(v), Box::new(null)),
                    });
                }
                self.reference_cast_or_as(loc, v, ty, true)?.ok_or_else(|| {
                    anyhow!(
                        "{loc}: error CSXX2003: cannot convert '{}' to '{ty}' via 'as'",
                        value.loc
                    )
                })
            }
            A::Cast(ty, value) if ty.span_view() || ty.byte_memory() => {
                self.value_as(value, ty.clone())
            }
            A::Cast(ty, value) => {
                self.validate_type(loc, ty)?;
                let v = self.expr(value)?;
                if v.ty == *ty {
                    return Ok(v);
                }
                if let Some(plan) = self.user_conversion(loc, &v, ty, true)? {
                    return self.apply_conversion(loc, v, ty.clone(), plan);
                }
                if let Some(casted) = self.reference_cast_or_as(loc, v.clone(), ty, false)? {
                    return Ok(casted);
                }
                if matches!(ty, Type::Pointer(_)) || matches!(v.ty, Type::Pointer(_)) {
                    ensure!(
                        self.unsafe_depth > 0,
                        "{loc}: error CSXX2015: pointer casts require an unsafe block"
                    );
                    let valid_ptr_int =
                        |t: &Type| t.is_native_int() || matches!(t, Int | UInt | Long | ULong);
                    ensure!(
                        (matches!(ty, Type::Pointer(_))
                            && (matches!(v.ty, Type::Pointer(_)) || valid_ptr_int(&v.ty)))
                            || (matches!(v.ty, Type::Pointer(_)) && valid_ptr_int(ty)),
                        "{loc}: error CSXX2015: cannot cast '{}' to '{ty}'",
                        v.ty
                    );
                    return Ok(Expr {
                        ty: ty.clone(),
                        kind: E::Builtin(crate::hir::Builtin::PtrCast, vec![v]),
                    });
                }
                if ty.is_native_int() {
                    let is_uint = matches!(ty, Type::Struct(n) if n == crate::stdlib::UINT_PTR);
                    let raw = if v.ty.is_native_int() {
                        let inner_ty = if matches!(&v.ty, Type::Struct(n) if n == crate::stdlib::UINT_PTR)
                        {
                            ULong
                        } else {
                            Long
                        };
                        Expr {
                            ty: inner_ty,
                            kind: E::Field(Box::new(v), 0),
                        }
                    } else {
                        v
                    };
                    let target_int = if is_uint { ULong } else { Long };
                    let casted = enums::cast(loc, raw, target_int, self.overflow)?;
                    return Ok(Expr {
                        ty: ty.clone(),
                        kind: E::Struct(None, vec![(0, casted)]),
                    });
                }
                if v.ty.is_native_int()
                    && (ty.numeric() || *ty == Char || matches!(ty, Type::Enum(_)))
                {
                    let inner_ty = if matches!(&v.ty, Type::Struct(n) if n == crate::stdlib::UINT_PTR)
                    {
                        ULong
                    } else {
                        Long
                    };
                    let raw = Expr {
                        ty: inner_ty,
                        kind: E::Field(Box::new(v), 0),
                    };
                    return enums::cast(loc, raw, ty.clone(), self.overflow);
                }
                if let Some(target_inner) = self.nullable_inner(ty) {
                    if v.ty == Null || self.implicit(&v.ty, ty) {
                        return self.convert(loc, v, ty.clone());
                    }
                    if let Some(src_inner) = self.nullable_inner(&v.ty) {
                        let slot = self.locals.len();
                        self.locals.push(v.ty.clone());
                        let has = Expr {
                            ty: Bool,
                            kind: E::Field(Box::new(local(slot, v.ty.clone())), 1),
                        };
                        let raw = Expr {
                            ty: src_inner,
                            kind: E::Field(Box::new(local(slot, v.ty.clone())), 0),
                        };
                        let casted = enums::cast(loc, raw, target_inner, self.overflow)?;
                        let wrapped = Expr {
                            ty: ty.clone(),
                            kind: E::Struct(None, vec![(0, casted), (1, constant(Bool, 1))]),
                        };
                        let empty = Expr {
                            ty: ty.clone(),
                            kind: E::Struct(None, vec![]),
                        };
                        return Ok(choices::sequence(
                            slot,
                            v,
                            Expr {
                                ty: ty.clone(),
                                kind: E::Choice(
                                    Box::new(has),
                                    Box::new(wrapped),
                                    Some(Box::new(empty)),
                                ),
                            },
                        ));
                    }
                    let casted = enums::cast(loc, v, target_inner, self.overflow)?;
                    return Ok(Expr {
                        ty: ty.clone(),
                        kind: E::Struct(None, vec![(0, casted), (1, constant(Bool, 1))]),
                    });
                }
                if self.nullable_inner(&v.ty).is_some() {
                    let unwrapped = self.member(loc, v, "Value")?;
                    if unwrapped.ty == *ty {
                        return Ok(unwrapped);
                    }
                    return enums::cast(loc, unwrapped, ty.clone(), self.overflow);
                }
                enums::cast(loc, v, ty.clone(), self.overflow)
            }
            A::Unary(op, value) if matches!(op.as_str(), "checked" | "unchecked") => {
                let outer = self.overflow;
                self.overflow = Overflow::explicit(op == "checked");
                let result = self.expr(value);
                self.overflow = outer;
                result
            }
            A::Present(expected, subject) => {
                let value = self.expr(subject)?;
                if let Some(target) = expected {
                    if target.object_root()
                        && (self.boxable(&value.ty) || self.contracts.accepts(target, &value.ty))
                    {
                        if self.nullable_inner(&value.ty).is_some() {
                            return Ok(Expr {
                                ty: Bool,
                                kind: E::Field(Box::new(value), 1),
                            });
                        }
                        return Ok(if value.ty.reference() {
                            null_test(value, false)
                        } else {
                            constant(Bool, 1)
                        });
                    }
                    if value.ty.object_root() {
                        self.validate_type(loc, target)?;
                        if let Some(test) = self.object_pattern(value.clone(), target) {
                            return Ok(test);
                        }
                    }
                }
                if let Some(inner) = self.nullable_inner(&value.ty) {
                    if let Some(ty) = expected {
                        self.validate_type(loc, ty)?;
                        ensure!(
                            *ty == inner,
                            "{loc}: error CSXX2007: pattern type '{ty}' must match the underlying type '{inner}' of '{}'",
                            value.ty
                        );
                    }
                    return Ok(Expr {
                        ty: Bool,
                        kind: E::Field(Box::new(value), 1),
                    });
                }
                if let Some(ty) = expected {
                    self.validate_type(loc, ty)?;
                    if let Some(ok) = array_pattern(node, &value.ty, ty) {
                        return Ok(if ok {
                            null_test(value, false)
                        } else {
                            constant(Bool, 0)
                        });
                    }
                    if matches!(node.qualifier, Some(ast::Qualifier::OpenTypePattern))
                        && value.ty.value_pattern_subject()
                        && !spans::is_ref_like_type(&value.ty, self.layouts)
                    {
                        // The enclosing Bind evaluates the subject exactly once.
                        // Value identity is known here, including a mismatch.
                        return Ok(constant(Bool, i64::from(*ty == value.ty)));
                    }
                    if value.ty == Type::ArrayBase
                        && matches!(ty, Type::Array(_) | Type::Matrix(..))
                    {
                        return Ok(null_test(
                            Expr {
                                ty: ty.clone(),
                                kind: E::Builtin(crate::hir::Builtin::TryArrayCast, vec![value]),
                            },
                            false,
                        ));
                    }
                    if *ty == Type::ArrayBase
                        && matches!(value.ty, Type::Array(_) | Type::Matrix(..))
                    {
                        return Ok(null_test(value, false));
                    }
                    if open_disjoint_pattern(node, &value.ty, ty) {
                        return Ok(constant(Bool, 0));
                    }
                    if let (Type::Class(src), Type::Class(dst)) = (&value.ty, ty)
                        && src != dst
                        && !self.contracts.is_com_type(src)
                        && !self.contracts.is_com_type(dst)
                    {
                        if self.contracts.accepts(ty, &value.ty) {
                            return Ok(null_test(value, false));
                        }
                        let slot = self.locals.len();
                        let open = matches!(node.qualifier, Some(ast::Qualifier::OpenTypePattern));
                        let matches = self.instance_matches(loc, &value.ty, ty, slot, open)
                            .map_err(|_| anyhow!(
                                "{loc}: error CSXX2007: pattern type '{ty}' must match the static input type '{}' or a possible runtime subtype", value.ty
                            ))?;
                        self.locals.push(value.ty.clone());
                        return Ok(choices::sequence(slot, value, matches));
                    }
                    ensure!(
                        *ty == value.ty,
                        "{loc}: error CSXX2007: pattern type '{ty}' must match the static input type '{}'",
                        value.ty
                    );
                }
                if value.ty.reference() {
                    Ok(null_test(value, false))
                } else {
                    Ok(constant(Bool, 1))
                }
            }
            A::Position(subject, index, count, label) => {
                self.pattern_position(loc, subject, *index, *count, label.as_deref())
            }
            A::Capture(expected_ty, name, subject) => {
                let mut value = self.expr(subject)?;
                if let Some(expected) = expected_ty {
                    self.validate_type(loc, expected)?;
                    if expected.object_root()
                        && (self.boxable(&value.ty) || self.contracts.accepts(expected, &value.ty))
                    {
                        value = self.convert_scalar(loc, value, expected.clone())?;
                    } else if value.ty.object_root() && self.boxable(expected) {
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::Builtin(crate::hir::Builtin::UnboxValue, vec![value]),
                        };
                    } else if value.ty.object_root()
                        && matches!(
                            expected,
                            Type::Array(_) | Type::Matrix(..) | Type::ArrayBase | Type::String
                        )
                    {
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::AsInterface(Box::new(value)),
                        };
                    } else if value.ty == Type::ArrayBase
                        && matches!(expected, Type::Array(_) | Type::Matrix(..))
                    {
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::Builtin(crate::hir::Builtin::TryArrayCast, vec![value]),
                        };
                    } else if *expected == Type::ArrayBase
                        && matches!(value.ty, Type::Array(_) | Type::Matrix(..))
                    {
                        value = self.convert_scalar(loc, value, expected.clone())?;
                    } else if let (Type::Class(_), Type::Class(_)) = (&value.ty, expected)
                        && value.ty != *expected
                    {
                        // finish_pattern publishes bindings only on the successful
                        // edge of Present. Class and interface values share a pointer.
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::AsInterface(Box::new(value)),
                        };
                    } else if let Some(ok) = array_pattern(node, &value.ty, expected) {
                        value.ty = expected.clone();
                        if !ok {
                            value.kind = E::Null;
                        }
                    } else if open_disjoint_pattern(node, &value.ty, expected)
                        || (matches!(node.qualifier, Some(ast::Qualifier::OpenTypePattern))
                            && value.ty.value_pattern_subject()
                            && !spans::is_ref_like_type(&value.ty, self.layouts)
                            && value.ty != *expected)
                    {
                        // The preceding Present guard is false. Type-check the
                        // unreachable binding as T without a cast or a bitcopy.
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::Builtin(crate::hir::Builtin::DefaultValue, vec![]),
                        };
                    }
                    if self.nullable_inner(&value.ty).as_ref() == Some(expected) {
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::Field(Box::new(value), 0),
                        };
                    }
                }
                ensure!(
                    !spans::is_ref_like_type(&value.ty, self.layouts),
                    "{loc}: error CSXX2029: a pattern cannot bind a span or ref struct"
                );
                let slot = self.uninitialized(loc, name, value.ty.clone())?;
                Ok(choices::sequence(slot, value, constant(Bool, 1)))
            }
            A::Property(path, body, needed) => self.property_test(path, body, *needed),
            A::Bind(name, init, body, flags) => self.bind_pattern(loc, name, init, body, flags),
            A::Switch(arms, other) => self.switch_value(loc, arms, other.as_deref()),
            A::Pattern(op, input, literal) => {
                let input = self.expr(input)?;
                if let Some(inner) = self.nullable_inner(&input.ty) {
                    if matches!(literal.kind, A::Null) {
                        ensure!(
                            op == "==",
                            "{loc}: error CSXX2007: cannot use '{op} null' in a relational pattern"
                        );
                        let has = Expr {
                            ty: Bool,
                            kind: E::Field(Box::new(input), 1),
                        };
                        return Ok(Expr {
                            ty: Bool,
                            kind: E::Unary("!".into(), Box::new(has)),
                        });
                    }
                    let literal = self.value_as(literal, inner.clone())?;
                    let mut value = &literal;
                    while let E::Widen(inner) | E::Unary(_, inner) = &value.kind {
                        value = inner;
                    }
                    ensure!(
                        matches!(
                            value.kind,
                            E::String(_) | E::Float(_) | E::Decimal(_) | E::Const(_)
                        ),
                        "{loc}: error CSXX1002: patterns require a literal constant or enum member"
                    );
                    let slot = self.locals.len();
                    self.locals.push(input.ty.clone());
                    let has = Expr {
                        ty: Bool,
                        kind: E::Field(Box::new(local(slot, input.ty.clone())), 1),
                    };
                    let raw = Expr {
                        ty: inner,
                        kind: E::Field(Box::new(local(slot, input.ty.clone())), 0),
                    };
                    let cmp = self.binary(loc, op, raw, literal)?;
                    return Ok(choices::sequence(
                        slot,
                        input,
                        Expr {
                            ty: Bool,
                            kind: E::Binary("&&".into(), Box::new(has), Box::new(cmp)),
                        },
                    ));
                }
                let literal = self.value_as(literal, input.ty.clone())?;
                let mut value = &literal;
                while let E::Widen(inner) | E::Unary(_, inner) = &value.kind {
                    value = inner;
                }
                ensure!(
                    matches!(
                        value.kind,
                        E::Null | E::String(_) | E::Float(_) | E::Decimal(_) | E::Const(_)
                    ),
                    "{loc}: error CSXX1002: patterns require a literal constant or enum member"
                );
                if matches!(literal.kind, E::Null) && input.ty.reference() {
                    // "not null" negates the constant pattern. A relational
                    // operator must never lower to the same identity check.
                    ensure!(
                        op == "==",
                        "{loc}: error CSXX2007: cannot use '{op} null' in a relational pattern"
                    );
                    return Ok(null_test(input, true));
                }
                self.binary(loc, op, input, literal)
            }
            A::Choice(test, yes, no) => {
                let test = self.condition(test)?;
                match (&yes.kind, &no.kind) {
                    (A::Throw(_), A::Throw(_)) => {
                        bail!(
                            "{loc}: error CSXX2003: cannot determine the type of conditional expression when both branches throw"
                        )
                    }
                    (A::Throw(ye), _) => {
                        let no_expr = self.expr(no)?;
                        ensure!(
                            !matches!(no_expr.ty, Void | Null | Type::ByRef(..) | Type::Pointer(_)),
                            "{loc}: error CSXX2003: conditional expression needs a concrete non-null partner type for throw"
                        );
                        let yes_expr = self.throw_expr_as(&yes.loc, ye, no_expr.ty.clone())?;
                        self.choice(loc, test, yes_expr, no_expr)
                    }
                    (_, A::Throw(ne)) => {
                        let yes_expr = self.expr(yes)?;
                        ensure!(
                            !matches!(
                                yes_expr.ty,
                                Void | Null | Type::ByRef(..) | Type::Pointer(_)
                            ),
                            "{loc}: error CSXX2003: conditional expression needs a concrete non-null partner type for throw"
                        );
                        let no_expr = self.throw_expr_as(&no.loc, ne, yes_expr.ty.clone())?;
                        self.choice(loc, test, yes_expr, no_expr)
                    }
                    (A::TargetNew(..) | A::Default(None), _)
                        if !matches!(no.kind, A::TargetNew(..) | A::Default(None)) =>
                    {
                        let no_expr = self.expr(no)?;
                        let yes_expr = self.value_as(yes, no_expr.ty.clone())?;
                        self.choice(loc, test, yes_expr, no_expr)
                    }
                    (_, A::TargetNew(..) | A::Default(None))
                        if !matches!(yes.kind, A::TargetNew(..) | A::Default(None)) =>
                    {
                        let yes_expr = self.expr(yes)?;
                        let no_expr = self.value_as(no, yes_expr.ty.clone())?;
                        self.choice(loc, test, yes_expr, no_expr)
                    }
                    _ => {
                        let yes = self.expr(yes)?;
                        let no = self.expr(no)?;
                        self.choice(loc, test, yes, no)
                    }
                }
            }
            A::Guard(name, source, access) => self.guard(loc, name, source, access, None, false),
            A::Binary(op, lhs, rhs) if op == "??" => {
                if let A::Guard(name, source, access) = &lhs.kind {
                    return self.guard(loc, name, source, access, Some(rhs), false);
                }
                ensure!(
                    !matches!(lhs.kind, A::Throw(_)),
                    "{loc}: error CSXX2007: throw expression is not valid on the left-hand side of '??'"
                );
                let lhs = self.expr(lhs)?;
                let target_ty = self
                    .nullable_inner(&lhs.ty)
                    .unwrap_or_else(|| lhs.ty.clone());
                let rhs = match &rhs.kind {
                    A::Throw(exc) => {
                        ensure!(
                            lhs.ty.reference() || self.nullable_inner(&lhs.ty).is_some(),
                            "{loc}: error CSXX2007: ?? requires a nullable or reference left operand"
                        );
                        self.throw_expr_as(&rhs.loc, exc, target_ty)?
                    }
                    A::TargetNew(..) | A::Default(None) if target_ty != Null => {
                        self.value_as(rhs, target_ty)?
                    }
                    _ => self.expr(rhs)?,
                };
                self.coalesce(loc, lhs, rhs)
            }
            A::Integer(text) => numbers::literal(loc, text, false),
            A::Group(inner) => self.expr(inner),
            A::Bool(value) => Ok(constant(Bool, i64::from(*value))),
            A::Float(text) => numbers::real(loc, text),
            A::Decimal(text) => numbers::decimal(loc, text),
            A::Default(Some(ty)) => {
                self.validate_type(loc, ty)?;
                Ok(Expr {
                    ty: ty.clone(),
                    kind: E::Builtin(crate::hir::Builtin::DefaultValue, vec![]),
                })
            }
            A::Default(None) => {
                bail!("{loc}: error CSXX1002: default needs a target type here. Use default(T)")
            }
            A::Null => Ok(Expr {
                ty: Null,
                kind: E::Null,
            }),
            A::String(text) => Ok(Expr {
                ty: Type::String,
                kind: E::String(text.clone()),
            }),
            A::Member(base, name) => {
                if let A::TypeName(ty) = &base.kind {
                    if let Some(simd_prop) = self.simd_static_property(loc, ty, name)? {
                        return Ok(simd_prop);
                    }
                    let table;
                    let owner = match ty {
                        Type::Class(owner) => Some(owner.as_str()),
                        Type::Task(inner) if **inner == Void => Some(crate::stdlib::TASK),
                        Type::Struct(owner) => {
                            if self.contracts.witness_interfaces.contains_key(owner) {
                                Some(owner.as_str())
                            } else {
                                table = ast::struct_members(owner);
                                (self.objects.contains_key(&table)
                                    || self.statics.contains_key(&table)
                                    || self.consts.contains_key(&table)
                                    || self.contracts.struct_interfaces.contains_key(owner))
                                .then_some(table.as_str())
                            }
                        }
                        _ => None,
                    };
                    if let Some(owner) = owner {
                        if let Some(val) = self.const_field(loc, owner, name)? {
                            return Ok(val);
                        }
                        match self.method_call(
                            loc,
                            (owner, &ast::getter_name(name)),
                            Receiver::Static,
                            &[],
                            None,
                        ) {
                            Ok(call) => return Ok(call),
                            Err(err) if !err.to_string().contains("unknown method") => {
                                return Err(err);
                            }
                            Err(_) => {}
                        }
                        if let Some(entry) = self.static_field(loc, owner, name)? {
                            return Ok(Expr {
                                ty: entry.ty.clone(),
                                kind: E::Static(entry.id),
                            });
                        }
                        let is_instance_member = self
                            .objects
                            .get(owner)
                            .is_some_and(|fs| fs.iter().any(|f| f.name == *name))
                            || self
                                .symbols
                                .get(&(owner, ast::getter_name(name).as_str()))
                                .is_some_and(|g| g.iter().any(|(_, m)| m.instance))
                            || matches!(ty, Type::Struct(s) if self.layouts.get(s.as_str()).is_some_and(|l| l.fields.iter().any(|(_, _, f)| f == name)));
                        if is_instance_member {
                            bail!(
                                "{loc}: error CSXX2017: an instance member '{ty}.{name}' requires an object"
                            );
                        }
                    } else if let Type::Struct(s) = ty
                        && self
                            .layouts
                            .get(s.as_str())
                            .is_some_and(|l| l.fields.iter().any(|(_, _, f)| f == name))
                    {
                        bail!(
                            "{loc}: error CSXX2017: an instance member '{ty}.{name}' requires an object"
                        );
                    }
                    bail!("{loc}: error CSXX2003: '{ty}' has no static field or property '{name}'");
                }
                let receiver = self.expr(base)?;
                self.member_access(loc, receiver, name, matches!(base.kind, A::Base))
            }
            A::NewMatrix(item, dims, values) | A::SizedInit(item, dims, values, _) => {
                let dims = dims.iter().enumerate().map(|(i, dim)| {
                    let A::SizedInit(_, _, _, observed) = &node.kind else {
                        return self.array_operand(dim, true);
                    };
                    let size = self.local_constant(dim, &Int)?;
                    let E::Const(n) = size.kind else {
                        bail!("{}: error CSXX2010: expected a constant int array length", dim.loc);
                    };
                    ensure!(n >= 0, "{}: error CSXX2010: negative array length", dim.loc);
                    if let Some(actual) = observed[i] {
                        ensure!(actual as i64 == n,
                            "{}: error CSXX2010: expected {n} elements on axis {}, found {actual}", dim.loc, i + 1);
                    }
                    Ok(size)
                }).collect::<Result<Vec<_>>>()?;
                if dims.len() == 1 {
                    return self.array(loc, Some(item), None, values);
                }
                let ty = Type::Matrix(Box::new(item.clone()), dims.len());
                self.validate_type(loc, &ty)?;
                let values = values
                    .iter()
                    .map(|v| self.value_as(v, item.clone()))
                    .collect::<Result<_>>()?;
                Ok(Expr {
                    ty,
                    kind: E::Matrix(dims, values),
                })
            }
            A::Cell(base, indices) => {
                let array = self.expr(base)?;
                if self.has_indexer(&array.ty) {
                    return self.invoke(loc, array, ast::INDEX_GET, indices, false, None);
                }
                let Type::Matrix(item, rank) = &array.ty else {
                    bail!(
                        "{loc}: error CSXX2010: {} indices require a rectangular array",
                        indices.len()
                    );
                };
                if indices.len() != *rank {
                    bail!(
                        "{loc}: error CSXX2010: expected {rank} array indices, got {} indices",
                        indices.len()
                    );
                }
                let ty = *item.clone();
                let indices = indices
                    .iter()
                    .map(|i| self.array_operand(i, false))
                    .collect::<Result<_>>()?;
                Ok(Expr {
                    ty,
                    kind: E::Cell(Box::new(array), indices),
                })
            }
            A::Index(base, index) => self.index(loc, base, index),
            A::NewArray(element, length, values) => {
                ensure!(
                    !matches!(node.qualifier, Some(ast::Qualifier::Collection)),
                    "{loc}: error CSXX1002: a collection argument requires a supported target type"
                );
                self.array(loc, element.as_ref(), length.as_deref(), values)
            }
            A::NewInstance(Type::Struct(name), args, fields) => {
                self.construct(loc, name, args, fields)
            }
            A::NewInstance(ty @ Type::Class(name), _, _)
                if crate::stdlib::is_pool(name)
                    && matches!(node.qualifier, Some(ast::Qualifier::SharedPool)) =>
            {
                Ok(Expr {
                    ty: ty.clone(),
                    kind: E::Builtin(crate::hir::Builtin::PoolShared, vec![]),
                })
            }
            A::NewInstance(Type::Class(name), args, fields) => {
                if self.contracts.is_com_type(name) {
                    return self.new_com_instance(loc, name, args, fields);
                }
                ensure!(
                    name != crate::stdlib::BYTE_MEMORY_OWNER
                        || self.definition.class == crate::stdlib::BYTE_MEMORY_POOL,
                    "{loc}: error CSXX2030: acquire an IMemoryOwner<byte> with MemoryPool<byte>.Shared.Rent()"
                );
                self.new_object(loc, name, args, fields)
            }
            A::NewInstance(ty @ Type::Enum(_), args, fields)
                if args.is_empty() && fields.is_empty() =>
            {
                Ok(constant(ty.clone(), 0))
            }
            A::NewInstance(Type::String, args, fields) => {
                ensure!(
                    fields.is_empty(),
                    "{loc}: error CSXX1002: 'string' has no writable members for an object initializer"
                );
                self.new_string(loc, args)
            }
            A::NewInstance(ty, ..) => bail!("{loc}: error CSXX2014: cannot construct '{ty}'"),
            A::CollectionInit(base, elements) => self.collection_init(loc, base, elements),
            A::With(base, fields) => self.copy_with(loc, base, fields),
            A::This => self.this(loc),
            A::Base => self.base(loc),
            A::ByRef(..) | A::OutVar(..) => {
                bail!("{loc}: error CSXX2021: ref and out require a matching parameter")
            }
            A::InRef(..) => {
                bail!("{loc}: error CSXX2021: 'in' requires a matching parameter")
            }
            A::Throw(exc) => {
                if let Some(target_ty) = self.in_throw_context() {
                    return self.throw_expr_as(loc, exc, target_ty);
                }
                bail!(
                    "{loc}: error CSXX1002: throw expressions are only valid in '??', '?:', switch expressions, and '=>' bodies"
                )
            }
            A::TargetNew(..) => {
                bail!("{loc}: error CSXX1002: target-typed 'new' requires a known target type here")
            }
            A::Lambda(_) => bail!("{loc}: error CSXX2025: a lambda needs a delegate target"),
            A::Name(name) => self.variable(loc, name),
            A::TypeName(_) => bail!("{loc}: error CSXX2003: expected a value"),
            A::Sequence(_) => {
                bail!("{loc}: error CSXX2003: comma sequence is only valid in a for update")
            }
            A::NameOf(target, simple) => self.check_nameof(loc, target, simple),
            A::SizeOf(ty) => self.check_sizeof(loc, ty),
            A::TypeEqual(a, b, equal) => {
                for ty in [a, b] {
                    if *ty != Void {
                        self.validate_type(loc, ty)?;
                    }
                }
                Ok(constant(Bool, i64::from((a == b) == *equal)))
            }
            A::Invoke(base, name, args) | A::GenericInvoke(base, name, _, args) => {
                let explicit = if let A::GenericInvoke(_, _, types, _) = &node.kind {
                    Some(types.as_slice())
                } else {
                    None
                };
                if let A::TypeName(ty) = &base.kind {
                    if matches!(ty, Type::Class(owner) if owner == crate::stdlib::MARSHAL)
                        && let Some(res) = self.marshal_com_helper(loc, name, explicit, args)?
                    {
                        return Ok(res);
                    }
                    if let Type::Class(owner) | Type::Struct(owner) = ty
                        && let Some(simd_res) =
                            self.simd_static_call(loc, owner, name, explicit, args)?
                    {
                        return Ok(simd_res);
                    }
                    let table;
                    let owner = match ty {
                        Type::Class(owner) => owner,
                        Type::Struct(owner)
                            if self.contracts.witness_interfaces.contains_key(owner) =>
                        {
                            owner
                        }
                        Type::Struct(owner)
                            if self.objects.contains_key(&ast::struct_members(owner))
                                || self.contracts.struct_interfaces.contains_key(owner) =>
                        {
                            table = ast::struct_members(owner);
                            &table
                        }
                        _ => bail!(
                            "{loc}: error CSXX2008: expected a class or struct with static methods as a static receiver"
                        ),
                    };
                    return self.method_call(loc, (owner, name), Receiver::Static, args, explicit);
                }
                let receiver = self.expr(base)?;
                ensure!(
                    name != ast::INDEX_GET || self.has_indexer(&receiver.ty),
                    "{loc}: error CSXX2010: '{}' does not support {} indices",
                    receiver.ty,
                    args.len()
                );
                self.check_receiver(loc, &receiver, name, args, node.qualifier.as_ref())?;
                if let Some(ast::Qualifier::Extension(groups)) = &node.qualifier {
                    return self
                        .invoke_with_extensions(loc, receiver, name, args, explicit, groups);
                }
                let call = self.invoke(
                    loc,
                    receiver,
                    name,
                    args,
                    matches!(base.kind, A::Base),
                    explicit,
                )?;
                ensure!(
                    !matches!(node.qualifier, Some(ast::Qualifier::Deconstruction))
                        || call.ty == Void,
                    "{loc}: error CSXX2017: the Deconstruct method must return void"
                );
                Ok(call)
            }
            A::Unary(op, arg) if op == "await" => {
                ensure!(
                    self.definition.method.is_async || self.definition.method.name == "<entry>",
                    "{loc}: error CSXX2024: await requires an async method or top-level statements"
                );
                let inner = self.expr(arg)?;
                tasks::await_task(self, loc, inner)
            }
            A::Unary(op, arg) => {
                if matches!(op.as_str(), "&" | "*") {
                    ensure!(
                        self.unsafe_depth > 0,
                        "{loc}: error CSXX2015: pointer operations require an unsafe block"
                    );
                    if op == "&"
                        && let Some(id) = self.resolve_unmanaged_callback(loc, arg)?
                    {
                        return Ok(Expr {
                            ty: Type::Pointer(Box::new(Void)),
                            kind: E::Builtin(crate::hir::Builtin::CallbackPtr(id), vec![]),
                        });
                    }
                    let value = self.expr(arg)?;
                    if op == "&" {
                        // Pointer indexing is already *(p + i). Taking its
                        // address must neither load memory nor evaluate i twice.
                        // ByRef, managed array and span elements stay excluded.
                        if let E::Deref(pointer) = &value.kind
                            && matches!(pointer.ty, Type::Pointer(_))
                        {
                            return Ok(*pointer.clone());
                        }
                        if matches!(value.kind, E::Field(..) | E::Index(..)) {
                            self.check_unmanaged_address(loc, &value, false)?;
                            return Ok(Expr {
                                ty: Type::Pointer(Box::new(value.ty.clone())),
                                kind: E::Borrow(Box::new(value)),
                            });
                        }
                        let E::Load(slot) = value.kind else {
                            bail!("{loc}: error CSXX2015: expected an unmanaged local variable");
                        };
                        ensure!(
                            crate::native_abi::is_unmanaged_value(
                                &value.ty,
                                self.layouts,
                                &mut HashSet::new(),
                            ) && !self.readonly.contains_key(&slot),
                            "{loc}: error CSXX2015: expected a mutable unmanaged local variable"
                        );
                        return Ok(Expr {
                            ty: Type::Pointer(Box::new(value.ty)),
                            kind: E::Address(slot),
                        });
                    }
                    let Type::Pointer(inner) = &value.ty else {
                        bail!("{loc}: error CSXX2015: expected a pointer");
                    };
                    ensure!(
                        **inner != Void,
                        "{loc}: error CSXX2015: cannot dereference a 'void*' pointer"
                    );
                    return Ok(Expr {
                        ty: *inner.clone(),
                        kind: E::Deref(Box::new(value)),
                    });
                }
                if op == "-"
                    && let A::Integer(text) = &arg.kind
                {
                    return numbers::literal(loc, text, true);
                }
                if op == "-"
                    && let A::Decimal(text) = &arg.kind
                    && !text.starts_with('-')
                {
                    return numbers::decimal(loc, &format!("-{text}"));
                }
                let mut value = promote_narrow(loc, self.expr(arg)?)?;
                if let Some(candidate) = self.operator_candidate(loc, op, &[&value])? {
                    return self.operator_call(loc, candidate, vec![value]);
                }
                if let Some(simd_val) = self.simd_unary(loc, op, value.clone())? {
                    return Ok(simd_val);
                }
                if matches!(op.as_str(), "+" | "-")
                    && value.ty == Type::Struct(crate::stdlib::TIME_SPAN.into())
                {
                    return if op == "+" {
                        Ok(value)
                    } else {
                        self.invoke(loc, value, "Negate", &[], false, None)
                    };
                }
                if op == "-" && value.ty == UInt {
                    value = convert(loc, value, Long)?;
                }
                let ty = value.ty.clone();
                if ty.reduced_float() && matches!(op.as_str(), "-" | "+") {
                    if op == "+" {
                        return Ok(value);
                    }
                    let operand = enums::cast(loc, value, Float, self.overflow)?;
                    let neg = Expr {
                        ty: Float,
                        kind: E::Unary("-".into(), Box::new(operand)),
                    };
                    return enums::cast(loc, neg, ty, self.overflow);
                }
                ensure!(
                    matches!(op.as_str(), "-" | "+") && ty.numeric() && (op != "-" || ty != ULong)
                        || op == "~" && (ty.integral() || matches!(ty, Type::Enum(_)))
                        || op == "!" && ty == Bool,
                    "{loc}: error CSXX2007: cannot apply '{op}' to '{ty}'"
                );
                if op == "+" {
                    return Ok(value);
                }
                if let E::Const(n) = value.kind {
                    return numbers::unary(loc, ty, op, n, self.overflow);
                }
                if op == "-"
                    && let E::Float(n) = value.kind
                {
                    return Ok(Expr {
                        ty,
                        kind: E::Float(-n),
                    });
                }
                if op == "-"
                    && let E::Decimal([lo, hi]) = value.kind
                {
                    return Ok(Expr {
                        ty,
                        kind: E::Decimal([lo, hi ^ (1u64 << 63)]),
                    });
                }
                Ok(Expr {
                    kind: E::Unary(self.overflow.operator(op, &ty), Box::new(value)),
                    ty,
                })
            }
            A::Binary(op, lhs, rhs) => {
                if matches!(node.qualifier, Some(ast::Qualifier::UsingGuard))
                    && op == "!="
                    && matches!(rhs.kind, A::Null)
                {
                    let left = self.expr(lhs)?;
                    if !left.ty.reference() && self.nullable_inner(&left.ty).is_none() {
                        return Ok(constant(Bool, 1));
                    }
                    let right = self.expr(rhs)?;
                    return self.binary(loc, op, left, right);
                }
                if matches!(op.as_str(), "==" | "!=") && matches!(lhs.kind, A::Default(None)) {
                    let rhs = self.expr(rhs)?;
                    if self.record_struct(&rhs.ty).is_some()
                        || self.nullable_inner(&rhs.ty).is_some()
                        || self.expansion.option_inner(&rhs.ty).is_some()
                        || self.expansion.result_args(&rhs.ty).is_some()
                    {
                        let lhs = self.value_as(lhs, rhs.ty.clone())?;
                        return self.binary(loc, op, lhs, rhs);
                    }
                }
                let mut lhs = self.expr(lhs)?;
                let mut rhs = if matches!(op.as_str(), "==" | "!=")
                    && (self.record_struct(&lhs.ty).is_some()
                        || self.nullable_inner(&lhs.ty).is_some()
                        || self.expansion.option_inner(&lhs.ty).is_some()
                        || self.expansion.result_args(&lhs.ty).is_some()
                        || simd::parse_simd_vector(&lhs.ty).is_some()
                        || matches!(
                            &lhs.ty,
                            Type::Struct(n)
                                if matches!(
                                    n.as_str(),
                                    crate::stdlib::TIME_SPAN
                                        | crate::stdlib::DATE_TIME
                                        | crate::stdlib::DATE_TIME_OFFSET
                                        | crate::stdlib::GUID
                                )
                        ))
                    && matches!(rhs.kind, A::Default(None))
                {
                    self.value_as(rhs, lhs.ty.clone())?
                } else {
                    self.expr(rhs)?
                };
                if matches!(op.as_str(), "==" | "!=")
                    && self.tuple_operand(&lhs.ty)
                    && self.tuple_operand(&rhs.ty)
                {
                    return self.compare_tuples(loc, op, lhs, rhs);
                }
                if let Some(candidate) = self.operator_candidate(loc, op, &[&lhs, &rhs])? {
                    return self.operator_call(loc, candidate, vec![lhs, rhs]);
                }
                if let Some(simd_val) = self.simd_binary(loc, op, lhs.clone(), rhs.clone())? {
                    return Ok(simd_val);
                }
                if matches!(op.as_str(), "+" | "-") {
                    if matches!(lhs.ty, Type::Pointer(_)) || matches!(rhs.ty, Type::Pointer(_)) {
                        return self.pointer_binary(loc, op, lhs, rhs);
                    }
                    if lhs.ty.is_native_int() && (rhs.ty.integral() || rhs.ty == lhs.ty) {
                        let res_ty = lhs.ty.clone();
                        let is_uint =
                            matches!(&res_ty, Type::Struct(n) if n == crate::stdlib::UINT_PTR);
                        let raw_ty = if is_uint { ULong } else { Long };
                        let l = Expr {
                            ty: raw_ty.clone(),
                            kind: E::Field(Box::new(lhs), 0),
                        };
                        let r = if rhs.ty == res_ty {
                            Expr {
                                ty: raw_ty.clone(),
                                kind: E::Field(Box::new(rhs), 0),
                            }
                        } else {
                            enums::cast(loc, rhs, raw_ty, self.overflow)?
                        };
                        let res = binary_with(loc, op, l, r, self.overflow)?;
                        return Ok(Expr {
                            ty: res_ty,
                            kind: E::Struct(None, vec![(0, res)]),
                        });
                    }
                }
                if matches!(op.as_str(), "+" | "-")
                    && let (Type::Struct(left), Type::Struct(right)) = (&lhs.ty, &rhs.ty)
                {
                    let method = if op == "+" { "Add" } else { "Subtract" };
                    if (right == crate::stdlib::TIME_SPAN
                        && matches!(
                            left.as_str(),
                            crate::stdlib::TIME_SPAN
                                | crate::stdlib::DATE_TIME
                                | crate::stdlib::DATE_TIME_OFFSET
                        ))
                        || (op == "-"
                            && left == right
                            && matches!(
                                left.as_str(),
                                crate::stdlib::DATE_TIME | crate::stdlib::DATE_TIME_OFFSET
                            ))
                    {
                        let table = ast::struct_members(left);
                        if let Some(group) = self.symbols.get(&(table.as_str(), method))
                            && let Some(&(id, m)) = group
                                .iter()
                                .find(|(_, m)| m.params.len() == 1 && m.params[0].1 == rhs.ty)
                        {
                            return Ok(self.instance_call(lhs, id, m, vec![rhs]));
                        }
                    }
                }
                if op == "+" && (lhs.ty == Type::String || rhs.ty == Type::String) {
                    if lhs.ty != Type::String {
                        lhs = match self.format_to_string(loc, lhs)? {
                            Ok(formatted) => formatted,
                            Err(raw) => raw,
                        };
                    }
                    if rhs.ty != Type::String {
                        rhs = match self.format_to_string(loc, rhs)? {
                            Ok(formatted) => formatted,
                            Err(raw) => raw,
                        };
                    }
                }
                self.binary(loc, op, lhs, rhs)
            }
            A::Assign(target, op, rhs) => {
                // In a deconstruction assignment a bare '_' can name an
                // existing variable. A declared discard always bypasses it.
                let iteration = matches!(node.qualifier, Some(ast::Qualifier::IterationDiscard));
                if (iteration || matches!(node.qualifier, Some(ast::Qualifier::Deconstruction)))
                    && matches!(&target.kind, A::Name(id) if id == "_")
                    && self.find("_").is_none()
                    && !self.has_field("_")
                    && !self.has_method("_")
                    && !self.scopes.iter().any(|s| s.declared.contains("_"))
                {
                    return self.expr(rhs);
                }
                ensure!(
                    !iteration,
                    "{loc}: error CSXX1003: a foreach deconstruction must declare new iteration variables"
                );
                if let Some(expr) = self.try_property_setter(loc, target, op, Some(rhs), false)? {
                    return Ok(expr);
                }
                let target = self.assignment_target(target, true)?;
                if self.is_index_read(&target) {
                    return self.store_index(loc, target, op, Some(rhs), false);
                }
                if op == "=" || op == "??=" {
                    let target_nullable = self.nullable_inner(&target.ty);
                    ensure!(
                        op == "=" || target.ty.reference() || target_nullable.is_some(),
                        "{loc}: error CSXX2007: ??= requires nullable or reference storage"
                    );
                    // A field initializer can use primary constructor parameters,
                    // but never an implicit or explicit instance receiver.
                    let previous = self.in_initializer;
                    self.in_initializer |= self.definition.method.name == "#init"
                        || (self.record_ctor() && self.definition.method.base_args.is_none());
                    let raw_rhs = if op == "??=" && target_nullable.is_some() {
                        if let A::Throw(exc) = &rhs.kind {
                            let inner = target_nullable.clone().unwrap();
                            Some(self.throw_expr_as(&rhs.loc, exc, inner)?)
                        } else if matches!(rhs.kind, A::TargetNew(..) | A::Default(None)) {
                            let inner = target_nullable.clone().unwrap();
                            Some(self.value_as(rhs, inner)?)
                        } else {
                            Some(self.expr(rhs)?)
                        }
                    } else if op == "??=" && matches!(rhs.kind, A::Throw(_)) {
                        let A::Throw(exc) = &rhs.kind else {
                            unreachable!()
                        };
                        Some(self.throw_expr_as(&rhs.loc, exc, target.ty.clone())?)
                    } else {
                        None
                    };
                    let unwrap_result = raw_rhs
                        .as_ref()
                        .is_some_and(|r| r.ty != Null && self.nullable_inner(&r.ty).is_none());
                    let value = match raw_rhs {
                        Some(r) => self.convert(&rhs.loc, r, target.ty.clone())?,
                        None => self.value_as(rhs, target.ty.clone())?,
                    };
                    self.in_initializer = previous;
                    if spans::is_ref_like_type(&target.ty, self.layouts) {
                        self.stack_budget.check_store(
                            loc,
                            &target,
                            &value,
                            self.definitions,
                            self.layouts,
                        )?;
                    }
                    if let E::Load(slot) = target.kind {
                        self.pointer_store(loc, Some(slot), &value);
                    }
                    let assigned = assign(target, (op == "??=").then(|| "??".into()), value, false);
                    if unwrap_result && let Some(inner) = target_nullable {
                        return Ok(Expr {
                            ty: inner,
                            kind: E::Field(Box::new(assigned), 0),
                        });
                    }
                    Ok(assigned)
                } else {
                    let value = self.expr(rhs)?;
                    let trimmed = op.trim_end_matches('=');
                    if matches!(target.ty, Type::Pointer(_)) {
                        return self.pointer_update(loc, target, trimmed, value, false);
                    }
                    if let Some(candidate) =
                        self.operator_candidate(loc, trimmed, &[&target, &value])?
                    {
                        let mut steps = vec![];
                        let target = self.hoist_lvalue(loc, target, &mut steps);
                        let computed =
                            self.operator_call(loc, candidate, vec![target.clone(), value])?;
                        let stored = self.convert(loc, computed, target.ty.clone())?;
                        return Ok(Self::with_prefix(
                            Self::chain_steps(steps),
                            assign(target, None, stored, false),
                        ));
                    }
                    if matches!(trimmed, "+" | "-")
                        && let E::Load(slot) = target.kind
                        && let (Type::Struct(left), Type::Struct(right)) = (&target.ty, &value.ty)
                        && right == crate::stdlib::TIME_SPAN
                        && matches!(
                            left.as_str(),
                            crate::stdlib::TIME_SPAN
                                | crate::stdlib::DATE_TIME
                                | crate::stdlib::DATE_TIME_OFFSET
                        )
                    {
                        let method = if trimmed == "+" { "Add" } else { "Subtract" };
                        let table = ast::struct_members(left);
                        if let Some(group) = self.symbols.get(&(table.as_str(), method))
                            && let Some(&(id, m)) = group
                                .iter()
                                .find(|(_, m)| m.params.len() == 1 && m.params[0].1 == value.ty)
                        {
                            let read_target = local(slot, target.ty.clone());
                            let computed = self.instance_call(read_target, id, m, vec![value]);
                            return Ok(assign(target, None, computed, false));
                        }
                    }
                    update(loc, target, trimmed, value, false, self.overflow)
                }
            }
            A::Increment(target, inc, prefix) => {
                if let Some(expr) = self.try_property_setter(
                    loc,
                    target,
                    if *inc { "+" } else { "-" },
                    None,
                    !*prefix,
                )? {
                    return Ok(expr);
                }
                let target = self.assignment_target(target, true)?;
                if matches!(target.ty, Type::Pointer(_)) {
                    return self.pointer_update(
                        loc,
                        target,
                        if *inc { "+" } else { "-" },
                        constant(Long, 1),
                        !*prefix,
                    );
                }
                ensure!(
                    target.ty.numeric()
                        || target.ty.reduced_float()
                        || target.ty == Char
                        || matches!(target.ty, Type::Enum(_)),
                    "{loc}: error CSXX2007: increment requires a numeric variable"
                );
                if self.is_index_read(&target) {
                    return self.store_index(
                        loc,
                        target,
                        if *inc { "+" } else { "-" },
                        None,
                        !*prefix,
                    );
                }
                let step = increment_step(&target.ty);
                update(
                    loc,
                    target,
                    if *inc { "+" } else { "-" },
                    step,
                    !*prefix,
                    self.overflow,
                )
            }
            A::GenericCall(name, types, args) => {
                self.call(loc, name, args, node.qualifier.as_ref(), Some(types))
            }
            A::Call(name, args) => self.call(loc, name, args, node.qualifier.as_ref(), None),
        }
    }

    // Both a dotted name and a parenthesized receiver can denote a using
    // variable. Only the compiler's own cleanup may explicitly dispose it.
    fn check_receiver(
        &self,
        loc: &Loc,
        receiver: &Expr,
        name: &str,
        args: &[ast::Expr],
        qualifier: Option<&ast::Qualifier>,
    ) -> Result<()> {
        if name == "Dispose"
            && args.is_empty()
            && !matches!(qualifier, Some(ast::Qualifier::UsingGuard))
            && let E::Load(slot) = receiver.kind
            && self.using_slots.contains(&slot)
            && flow::is_must_dispose(&receiver.ty, self.layouts)
        {
            bail!(
                "{loc}: error CSXX2035: cannot dispose a 'using' variable explicitly because it is disposed at scope exit"
            );
        }
        spans::check_extension(loc, &receiver.ty, name, qualifier)
    }

    fn call(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
        qualifier: Option<&ast::Qualifier>,
        type_args: Option<&[Type]>,
    ) -> Result<Expr> {
        let spelling = match qualifier {
            Some(ast::Qualifier::Predefined) => {
                return self
                    .builtin(loc, name, args, false)?
                    .ok_or_else(|| anyhow!("{loc}: error CSXX2008: unknown method '{name}'"));
            }
            Some(ast::Qualifier::Type(original)) => original.as_ref(),
            _ => name,
        };
        let first = spelling.split(['.', '<']).next().unwrap();
        let class = self.definition.class.as_str();
        let explicit = ast::call_parts(name);
        if let Some((owner, method)) = explicit
            && (self.find(first).is_some() || self.has_field(first))
        {
            let mut receiver = self.variable(loc, first)?;
            for part in owner.split('.').skip(1) {
                receiver = self.member(loc, receiver, part)?;
            }
            ensure!(
                receiver.ty.span_view()
                    || receiver.ty.byte_memory()
                    || matches!(receiver.ty, Type::Struct(_))
                    || (receiver.ty.numeric()
                        || receiver.ty.reduced_float()
                        || matches!(receiver.ty, Bool | Char))
                        && matches!(method, "ToString" | "GetHashCode" | "Equals")
                    || matches!(
                        receiver.ty,
                        Type::Class(_)
                            | Type::Enum(_)
                            | Type::String
                            | Type::Task(_)
                            | Type::Matrix(_, _)
                            | Type::ArrayBase
                            | Type::Array(_)
                    ),
                "{loc}: error CSXX2008: '{first}' refers to a local variable or member of type '{}' with no callable method '{method}'",
                receiver.ty
            );
            self.check_receiver(loc, &receiver, method, args, qualifier)?;
            return self.invoke(loc, receiver, method, args, false, type_args);
        }
        ensure!(
            self.find(first).is_none()
                && !self.scopes.iter().any(|s| s.declared.contains(first))
                && !(self.definition.method.name == "<entry>" && first == "args"),
            "{loc}: error CSXX2008: '{first}' refers to a local variable"
        );
        ensure!(
            explicit.is_none() || !self.has_method(first),
            "{loc}: error CSXX2008: '{first}' refers to a method"
        );
        let imported = matches!(qualifier, Some(ast::Qualifier::ImportedIntrinsic));
        if type_args.is_none()
            && (qualifier.is_none()
                || imported
                || matches!(
                    explicit,
                    Some((
                        "System.Boolean"
                            | "System.Char"
                            | "System.SByte"
                            | "System.Byte"
                            | "System.Int16"
                            | "System.UInt16"
                            | "System.Int32"
                            | "System.Int64"
                            | "System.UInt32"
                            | "System.UInt64"
                            | "System.Single"
                            | "System.Double"
                            | "System.Decimal"
                            | "System.String",
                        _
                    ))
                ))
            && let Some(result) = self.builtin(loc, name, args, imported)?
        {
            return Ok(result);
        }
        if let Some((owner, method)) = explicit
            && matches!(qualifier, Some(ast::Qualifier::Type(_)))
            && let Some(simd_res) = self.simd_static_call(loc, owner, method, type_args, args)?
        {
            return Ok(simd_res);
        }
        if matches!(qualifier, Some(ast::Qualifier::Type(_)))
            && let Some((crate::stdlib::TASK, method @ ("WhenAll" | "WhenAny"))) = explicit
        {
            return self.task_group(loc, method, type_args, args);
        }
        if type_args.is_none() && matches!(qualifier, Some(ast::Qualifier::Type(_))) {
            if let Some(op) = name.strip_prefix("System.Threading.Interlocked.") {
                return self.interlocked(loc, op, args);
            }
            match name {
                "System.Threading.Tasks.Task.Run" => return self.task_run(loc, args),
                "System.Threading.Thread.Sleep" => return self.sleep(loc, args),
                _ => {}
            }
        }
        if let Some(marshal_method) = name.strip_prefix("System.Runtime.InteropServices.Marshal.")
            && let Some(res) = self.marshal_com_helper(loc, marshal_method, type_args, args)?
        {
            return Ok(res);
        }
        if name == "System.GC.KeepAlive" {
            ensure!(
                args.len() == 1 && type_args.is_none(),
                "{loc}: error CSXX2008: GC.KeepAlive expects one reference"
            );
            let value = self.expr(&args[0])?;
            ensure!(
                value.ty.reference() || value.ty == Null,
                "{loc}: error CSXX2003: GC.KeepAlive requires a reference"
            );
            return Ok(Expr {
                ty: Void,
                kind: E::Builtin(crate::hir::Builtin::KeepAlive, vec![value]),
            });
        }
        if name == "System.Runtime.InteropServices.Marshal.IsLocalDelegatePointer" {
            ensure!(
                args.len() == 1 && type_args.is_none(),
                "{loc}: error CSXX2011: expected one native entry point"
            );
            let value = self.expr(&args[0])?;
            ensure!(
                matches!(&value.ty,Type::Struct(t) if t == crate::stdlib::INT_PTR),
                "{loc}: error CSXX2011: expected an IntPtr"
            );
            return Ok(Expr {
                ty: Bool,
                kind: E::Builtin(crate::hir::Builtin::IsLocalDelegatePointer, vec![value]),
            });
        }
        if name == "System.Runtime.InteropServices.Marshal.GetFunctionPointerForDelegate" {
            return self.delegate_pointer(loc, args, type_args);
        }
        if name == "System.Runtime.InteropServices.Marshal.GetFunctionPointer" {
            ensure!(
                type_args.is_none() && args.len() == 1,
                "{loc}: error CSXX2011: Marshal.GetFunctionPointer expects one [UnmanagedCallersOnly] method group"
            );
            let Some(id) = self.resolve_unmanaged_callback(loc, &args[0])? else {
                bail!(
                    "{loc}: error CSXX2011: Marshal.GetFunctionPointer expects a static [UnmanagedCallersOnly] method"
                );
            };
            return Ok(Expr {
                ty: Type::Struct(crate::stdlib::INT_PTR.into()),
                kind: E::Builtin(crate::hir::Builtin::CallbackPtr(id), vec![]),
            });
        }
        if explicit.is_none()
            && self.definition.method.instance
            && ast::struct_owner(class).is_some()
            && matches!(name, "Equals" | "GetHashCode" | "Deconstruct" | "ToString")
        {
            return self.invoke(loc, self.this(loc)?, name, args, false, type_args);
        }
        if explicit.is_none()
            && (class.contains('.') || matches!(qualifier, Some(ast::Qualifier::StaticImport(_))))
            && !self.has_method(name)
            && !self.has_field(name)
            && !self
                .contracts
                .chain(class)
                .any(|owner| self.expansion.methods(owner, name).next().is_some())
        {
            // Search the nearest enclosing type after the current hierarchy
            // and before imported groups. A nested type has no outer "this".
            let mut scope = class.split('<').next().unwrap();
            while let Some((outer, _)) = scope.rsplit_once('.') {
                let parent = self.expansion.enclosing_instance(class, outer);
                if self.contracts.chain(parent).any(|owner| {
                    self.symbols.contains_key(&(owner, name))
                        || self.expansion.methods(owner, name).next().is_some()
                }) {
                    return self.method_call(
                        loc,
                        (parent, name),
                        Receiver::Static,
                        args,
                        type_args,
                    );
                }
                scope = outer;
            }
            if let Some(ast::Qualifier::StaticImport(owners)) = qualifier {
                return self.method_call(
                    loc,
                    ("", name),
                    Receiver::Imported(owners),
                    args,
                    type_args,
                );
            }
        }
        let mut key = explicit.unwrap_or((class, name));
        let table;
        if explicit.is_some()
            && self.layouts.contains_key(key.0)
            && self.objects.contains_key(&ast::struct_members(key.0))
        {
            table = ast::struct_members(key.0);
            key.0 = &table;
        }
        let receiver = if explicit.is_none() && self.definition.method.instance {
            Receiver::Either
        } else {
            Receiver::Static
        };
        self.method_call(loc, key, receiver, args, type_args)
    }

    pub(super) fn task_env(&self) -> tasks::TaskEnv<'a> {
        tasks::TaskEnv {
            layouts: self.layouts,
            objects: self.objects,
            contracts: self.contracts,
            expansion: self.expansion,
        }
    }

    fn method_call(
        &mut self,
        loc: &Loc,
        key: (&str, &str),
        receiver: Receiver<'_>,
        args: &[ast::Expr],
        type_args: Option<&[Type]>,
    ) -> Result<Expr> {
        let imported = matches!(receiver, Receiver::Imported(_) | Receiver::Extension(..));
        let (index, method, mut args, prefix) =
            self.resolve_generic_call_ordered(loc, key, receiver, args, type_args)?;
        if method.is_async {
            if method.instance {
                args.insert(0, self.this(loc)?);
            }
            let call = tasks::spawn(
                &self.task_env(),
                loc,
                index,
                method.instance,
                method.result().clone(),
                args,
                (
                    if imported {
                        &self.definitions[index].class
                    } else {
                        key.0
                    },
                    &method.name,
                ),
            )?;
            return Ok(Self::with_prefix(prefix, call));
        }
        let call = if method.instance {
            self.instance_call(self.this(loc)?, index, method, args)
        } else {
            Expr {
                ty: method.ret.clone(),
                kind: E::Call(index, args),
            }
        };
        Ok(Self::with_prefix(prefix, call))
    }

    pub(crate) fn predefined_sizeof(ty: &Type) -> Option<i64> {
        Some(match ty {
            Bool | Byte | SByte => 1,
            Char | Short | UShort | Type::Half | Type::BFloat16 => 2,
            Int | UInt | Float => 4,
            Long | ULong | Double => 8,
            Decimal => 16,
            _ => return None,
        })
    }

    fn check_sizeof(&mut self, loc: &Loc, ty: &Type) -> Result<Expr> {
        if let Some(bytes) = Self::predefined_sizeof(ty) {
            return Ok(constant(Int, bytes));
        }
        self.validate_type(loc, ty)?;
        let unmanaged = matches!(ty, Type::Pointer(_))
            || crate::native_abi::is_unmanaged_value(ty, self.layouts, &mut HashSet::new());
        ensure!(
            unmanaged,
            "{loc}: error CSXX2015: cannot take the size of managed type '{ty}'"
        );
        ensure!(
            self.unsafe_depth > 0,
            "{loc}: error CSXX2015: sizeof('{ty}') requires an unsafe context"
        );
        if matches!(ty, Type::Pointer(_)) || ty.is_native_int() {
            return Ok(Expr {
                ty: Int,
                kind: E::Builtin(crate::hir::Builtin::PointerSize, vec![]),
            });
        }
        if let Type::Enum(def) = ty {
            return Ok(constant(Int, i64::from(def.repr.bytes())));
        }
        let sample = Expr {
            ty: ty.clone(),
            kind: E::Builtin(crate::hir::Builtin::DefaultValue, vec![]),
        };
        Ok(Expr {
            ty: Int,
            kind: E::Builtin(crate::hir::Builtin::SizeOf, vec![sample]),
        })
    }

    fn check_nameof(&mut self, loc: &Loc, target: &ast::Expr, simple: &str) -> Result<Expr> {
        if self.find("nameof").is_some() || self.has_field("nameof") || self.has_method("nameof") {
            return self.call(loc, "nameof", std::slice::from_ref(target), None, None);
        }
        self.validate_nameof_entity(loc, target)?;
        Ok(Expr {
            ty: Type::String,
            kind: E::String(simple.to_owned()),
        })
    }

    fn type_has_named_member(&self, ty: &Type, member: &str) -> bool {
        match ty {
            Bool | Byte | SByte | Short | UShort | Char | Int | UInt | Long | ULong => {
                matches!(
                    member,
                    "MinValue"
                        | "MaxValue"
                        | "Parse"
                        | "TryParse"
                        | "ToString"
                        | "Equals"
                        | "GetHashCode"
                ) || (*ty == Char
                    && matches!(
                        member,
                        "IsDigit"
                            | "IsLetter"
                            | "IsLetterOrDigit"
                            | "IsWhiteSpace"
                            | "IsUpper"
                            | "IsLower"
                            | "ToUpper"
                            | "ToLower"
                            | "ToUpperInvariant"
                            | "ToLowerInvariant"
                    ))
            }
            Type::Half | Type::BFloat16 => matches!(member, "ToString" | "Equals" | "GetHashCode"),
            Float | Double => matches!(
                member,
                "Parse"
                    | "TryParse"
                    | "ToString"
                    | "Equals"
                    | "GetHashCode"
                    | "NaN"
                    | "PositiveInfinity"
                    | "NegativeInfinity"
                    | "Epsilon"
                    | "MinValue"
                    | "MaxValue"
                    | "IsNaN"
                    | "IsInfinity"
                    | "IsPositiveInfinity"
                    | "IsNegativeInfinity"
                    | "IsFinite"
                    | "IsNormal"
                    | "IsSubnormal"
            ),
            Decimal => matches!(
                member,
                "Zero"
                    | "One"
                    | "MinusOne"
                    | "MinValue"
                    | "MaxValue"
                    | "Parse"
                    | "TryParse"
                    | "ToString"
                    | "Equals"
                    | "GetHashCode"
            ),
            Type::String => matches!(
                member,
                "Length"
                    | "Empty"
                    | "StartsWith"
                    | "EndsWith"
                    | "Contains"
                    | "IndexOf"
                    | "LastIndexOf"
                    | "Substring"
                    | "Replace"
                    | "Insert"
                    | "Remove"
                    | "PadLeft"
                    | "PadRight"
                    | "Trim"
                    | "TrimStart"
                    | "TrimEnd"
                    | "ToUpper"
                    | "ToUpperInvariant"
                    | "ToLower"
                    | "ToLowerInvariant"
                    | "Split"
                    | "ToCharArray"
                    | "IsNullOrEmpty"
                    | "IsNullOrWhiteSpace"
                    | "Join"
                    | "Concat"
                    | "Compare"
                    | "CompareOrdinal"
                    | "Equals"
                    | "GetHashCode"
                    | "ToString"
            ),
            Type::Array(_) if matches!(member, "AsSpan" | "AsMemory") => true,
            Type::Matrix(_, _) | Type::ArrayBase | Type::Array(_) => matches!(
                member,
                "Length"
                    | "LongLength"
                    | "Rank"
                    | "GetLength"
                    | "GetLongLength"
                    | "GetLowerBound"
                    | "GetUpperBound"
            ),
            Type::Task(_) => matches!(
                member,
                "IsCompleted"
                    | "Run"
                    | "RunScoped"
                    | "Delay"
                    | "WhenAll"
                    | "WhenAny"
                    | "CompletedTask"
                    | "FromResult"
            ),
            Type::Enum(def) => {
                def.members.iter().any(|(m, _)| m == member)
                    || matches!(member, "HasFlag" | "ToString" | "Equals" | "GetHashCode")
            }
            Type::Generic(name, _)
                if matches!(
                    name.as_str(),
                    crate::stdlib::SPAN | crate::stdlib::READONLY_SPAN
                ) =>
            {
                matches!(
                    member,
                    "Length"
                        | "IsEmpty"
                        | "Empty"
                        | "Slice"
                        | "CopyTo"
                        | "TryCopyTo"
                        | "Fill"
                        | "Clear"
                        | "IndexOf"
                        | "SequenceEqual"
                )
            }
            Type::Struct(name) => {
                if ty.span_view() {
                    return matches!(
                        member,
                        "Length"
                            | "IsEmpty"
                            | "Empty"
                            | "Slice"
                            | "CopyTo"
                            | "TryCopyTo"
                            | "Fill"
                            | "Clear"
                            | "IndexOf"
                            | "SequenceEqual"
                    );
                }
                if ty.byte_memory() {
                    return matches!(
                        member,
                        "Length"
                            | "IsEmpty"
                            | "Empty"
                            | "Span"
                            | "Slice"
                            | "CopyTo"
                            | "TryCopyTo"
                            | "ToArray"
                    );
                }
                if name == "System.Console" || name == "Console" {
                    return matches!(member, "Write" | "WriteLine" | "ReadLine" | "Error");
                }
                if name == "System.Math" || name == "Math" {
                    return true;
                }
                if self
                    .layouts
                    .get(name.as_str())
                    .is_some_and(|s| s.fields.iter().any(|(_, _, f)| f == member))
                {
                    return true;
                }
                let table = ast::struct_members(name);
                self.class_has_named_member(&table, member)
                    || self.class_has_named_member(name, member)
            }
            Type::Class(name) => self.class_has_named_member(name, member),
            _ => false,
        }
    }

    fn class_has_named_member(&self, owner: &str, member: &str) -> bool {
        if owner.is_empty() {
            return false;
        }
        if matches!(member, "ToString" | "Equals" | "GetHashCode")
            && !self.contracts.is_interface(owner)
        {
            return true;
        }
        let getter = ast::getter_name(member);
        if self
            .objects
            .get(owner)
            .is_some_and(|fs| fs.iter().any(|f| f.name == member))
            || self
                .statics
                .get(owner)
                .is_some_and(|fs| fs.iter().any(|f| f.name == member))
            || self
                .consts
                .get(owner)
                .is_some_and(|ids| ids.iter().any(|&id| self.const_entries[id].name == member))
            || self.symbols.contains_key(&(owner, member))
            || self.symbols.contains_key(&(owner, getter.as_str()))
        {
            return true;
        }
        let base = owner.split('<').next().unwrap_or(owner);
        if self.expansion.has_open_member(base, member) {
            return true;
        }
        if let Some(parent) = self.contracts.parents.get(owner) {
            return self.class_has_named_member(parent, member);
        }
        false
    }

    fn resolve_nameof_type(&self, loc: &Loc, target: &ast::Expr) -> Result<Option<Type>> {
        if matches!(target.qualifier, Some(ast::Qualifier::Predefined)) {
            return Ok(None);
        }
        match &target.kind {
            A::TypeName(Type::Generic(_, args)) if args.iter().all(|a| *a == Void) => Ok(None),
            A::TypeName(ty) => {
                // As in validate_nameof_entity, static classes are valid
                // qualifiers even though they have no instance layout.
                if !self.expansion.static_class_exists(ty) {
                    self.validate_type(loc, ty)?;
                }
                Ok(Some(ty.clone()))
            }
            A::This => {
                let owner = ast::struct_owner(&self.definition.class)
                    .map(Type::Struct)
                    .unwrap_or_else(|| Type::Class(self.definition.class.clone()));
                ensure!(
                    !self.definition.class.is_empty()
                        && self.definition.class != ast::TOP_LEVEL_CLASS,
                    "{loc}: error CSXX2005: 'this' is not available here"
                );
                Ok(Some(owner))
            }
            A::Base => {
                let Some(parent) = self.contracts.parents.get(&self.definition.class) else {
                    bail!("{loc}: error CSXX2005: 'base' is not available here");
                };
                Ok(Some(Type::Class(parent.to_owned())))
            }
            A::Name(name) => {
                if let Some(val) = self.find_const(name) {
                    return Ok(Some(val.ty));
                }
                if let Some(slot) = self.find(name) {
                    let ty = match &self.locals[slot] {
                        Type::ByRef(inner, _) => (**inner).clone(),
                        other => other.clone(),
                    };
                    return Ok(Some(ty));
                }
                if self
                    .definition
                    .method
                    .type_params
                    .iter()
                    .any(|tp| tp == name)
                {
                    return Ok(None);
                }
                let class = self.definition.class.as_str();
                if let Some(struct_name) = ast::struct_owner(class)
                    && let Some(s) = self.layouts.get(struct_name.as_str())
                    && let Some((_, ft, _)) = s.fields.iter().find(|(_, _, f)| f == name)
                {
                    return Ok(Some(ft.clone()));
                }
                if let Some(fs) = self.objects.get(class)
                    && let Some(f) = fs.iter().find(|f| f.name == *name)
                {
                    return Ok(Some(f.ty.clone()));
                }
                if let Some(fs) = self.statics.get(class)
                    && let Some(f) = fs.iter().find(|f| f.name == *name)
                {
                    return Ok(Some(f.ty.clone()));
                }
                if let Some(ids) = self.consts.get(class)
                    && let Some(&id) = ids.iter().find(|&&i| self.const_entries[i].name == *name)
                {
                    return Ok(Some(self.const_entries[id].ty.clone()));
                }
                let getter = ast::getter_name(name);
                if let Some(group) = self.symbols.get(&(class, getter.as_str()))
                    && let Some((_, m)) = group.first()
                {
                    return Ok(Some(m.ret.clone()));
                }
                if self.class_has_named_member(class, name)
                    || self
                        .symbols
                        .contains_key(&(ast::TOP_LEVEL_CLASS, name.as_str()))
                {
                    return Ok(None);
                }
                if matches!(
                    name.as_str(),
                    "Console" | "Math" | "File" | "Directory" | "Path" | "Environment"
                ) {
                    return Ok(Some(Type::Struct(format!("System.{name}"))));
                }
                bail!("{loc}: error CSXX2005: unknown symbol '{name}' in nameof");
            }
            A::Member(base, member) => {
                if matches!(base.qualifier, Some(ast::Qualifier::Predefined)) {
                    bail!("{loc}: error CSXX2005: unknown symbol '{member}' in nameof");
                }
                let Some(owner_ty) = self.resolve_nameof_type(loc, base)? else {
                    if let A::TypeName(Type::Generic(open, _)) = &base.kind
                        && self.expansion.has_open_member(open, member)
                    {
                        return Ok(None);
                    }
                    bail!(
                        "{loc}: error CSXX2005: '{member}' cannot be accessed on a method group or namespace in nameof"
                    );
                };
                if let Type::Class(c) = &owner_ty {
                    if let Some(fs) = self.objects.get(c.as_str())
                        && let Some(f) = fs.iter().find(|f| f.name == *member)
                    {
                        return Ok(Some(f.ty.clone()));
                    }
                    if let Some(fs) = self.statics.get(c.as_str())
                        && let Some(f) = fs.iter().find(|f| f.name == *member)
                    {
                        return Ok(Some(f.ty.clone()));
                    }
                    if let Some(ids) = self.consts.get(c.as_str())
                        && let Some(&id) =
                            ids.iter().find(|&&i| self.const_entries[i].name == *member)
                    {
                        return Ok(Some(self.const_entries[id].ty.clone()));
                    }
                    let getter = ast::getter_name(member);
                    if let Some(group) = self.symbols.get(&(c.as_str(), getter.as_str()))
                        && let Some((_, m)) = group.first()
                    {
                        return Ok(Some(m.ret.clone()));
                    }
                } else if let Type::Struct(s) = &owner_ty
                    && let Some(layout) = self.layouts.get(s.as_str())
                    && let Some((_, ft, _)) = layout.fields.iter().find(|(_, _, f)| f == member)
                {
                    return Ok(Some(ft.clone()));
                }
                ensure!(
                    self.type_has_named_member(&owner_ty, member),
                    "{loc}: error CSXX2005: '{owner_ty}' has no member '{member}' in nameof"
                );
                Ok(None)
            }
            _ => bail!("{loc}: error CSXX1003: invalid nameof operand"),
        }
    }

    fn validate_nameof_entity(&self, loc: &Loc, target: &ast::Expr) -> Result<()> {
        if matches!(target.qualifier, Some(ast::Qualifier::Predefined)) {
            return Ok(());
        }
        if let A::TypeName(ty) = &target.kind
            && !matches!(ty, Type::Generic(_, args) if args.iter().all(|a| *a == Void))
        {
            if self.expansion.static_class_exists(ty) {
                return Ok(());
            }
            self.validate_type(loc, ty)?;
            return Ok(());
        }
        self.resolve_nameof_type(loc, target).map(|_| ())
    }

    fn local_constant(&mut self, init: &ast::Expr, ty: &Type) -> Result<Expr> {
        self.validate_nameofs_in_expr(init)?;
        let mut env = consts::ConstEnv {
            current_class: self.definition.class.clone(),
            entries: self.const_entries,
            table: self.consts,
            evaluated: Some(self.const_values),
            cache: None,
            visiting: None,
            local_consts: Some(&self.scopes),
            fn_locals: Vec::new(),
            fuel: 10_000,
            contracts: self.contracts,
            layouts: self.layouts,
            objects: self.objects,
            statics: self.statics,
            symbols: self.symbols,
            expansion: self.expansion,
        };
        env.eval_as(init, ty, 0, self.overflow)
    }

    fn validate_nameofs_in_expr(&mut self, expr: &ast::Expr) -> Result<()> {
        match &expr.kind {
            A::NameOf(target, simple) => {
                let _ = self.check_nameof(&expr.loc, target, simple)?;
            }
            A::Group(inner) | A::Cast(_, inner) | A::As(inner, _) | A::Unary(_, inner) => {
                self.validate_nameofs_in_expr(inner)?;
            }
            A::Binary(_, a, b) => {
                self.validate_nameofs_in_expr(a)?;
                self.validate_nameofs_in_expr(b)?;
            }
            A::Choice(a, b, c) => {
                self.validate_nameofs_in_expr(a)?;
                self.validate_nameofs_in_expr(b)?;
                self.validate_nameofs_in_expr(c)?;
            }
            A::Switch(arms, other) => {
                for (g, v) in arms {
                    self.validate_nameofs_in_expr(g)?;
                    self.validate_nameofs_in_expr(v)?;
                }
                if let Some(o) = other {
                    self.validate_nameofs_in_expr(o)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn in_throw_context(&self) -> Option<Type> {
        None
    }
}

fn constant(ty: Type, n: i64) -> Expr {
    Expr {
        ty,
        kind: E::Const(n),
    }
}

fn local(index: usize, ty: Type) -> Expr {
    Expr {
        ty,
        kind: E::Load(index),
    }
}

fn open_disjoint_pattern(node: &ast::Expr, source: &Type, target: &Type) -> bool {
    // String is a dedicated reference representation. No class or
    // primitive scalar can become a string by testing its runtime type.
    matches!(node.qualifier, Some(ast::Qualifier::OpenTypePattern))
        && (matches!(
            (source, target),
            (Type::Class(_), Type::String) | (Type::String, Type::Class(_))
        ) || (matches!(source, Type::Class(_) | Type::String)
            && (target.numeric() || matches!(target, Bool | Char | Type::Enum(_)))))
}

// A closed generic value array has a known runtime element layout. The
// CLR treats signed/unsigned integer array pairs as the same storage for
// is/as. This does not grant an implicit conversion for assignment.
fn array_pattern(node: &ast::Expr, source: &Type, target: &Type) -> Option<bool> {
    if !matches!(node.qualifier, Some(ast::Qualifier::ArrayTypePattern)) {
        return None;
    }
    let (Type::Array(a), Type::Array(b)) = (source, target) else {
        return None;
    };
    if a == b {
        return Some(true);
    }
    if a.reference() && b.reference() && !a.validation_witness() && !b.validation_witness() {
        // Covariant reference arrays need runtime type checks.
        return None;
    }
    Some(matches!(
        (a.as_ref(), b.as_ref()),
        (Byte, SByte)
            | (SByte, Byte)
            | (Short, UShort)
            | (UShort, Short)
            | (Int, UInt)
            | (UInt, Int)
            | (Long, ULong)
            | (ULong, Long)
    ))
}

// Compiler-generated null tests, patterns and conditional access must not
// invoke a record's user-defined equality operator.
fn null_test(value: Expr, equal: bool) -> Expr {
    debug_assert!(value.ty.reference());
    Expr {
        ty: Bool,
        kind: E::Binary(
            if equal { "ref==" } else { "ref!=" }.into(),
            Box::new(value),
            Box::new(Expr {
                ty: Null,
                kind: E::Null,
            }),
        ),
    }
}

fn store(index: usize, value: Expr) -> Expr {
    assign(local(index, value.ty.clone()), None, value, false)
}

fn assign(target: Expr, op: Option<String>, value: Expr, postfix: bool) -> Expr {
    Expr {
        ty: target.ty.clone(),
        kind: E::Assign {
            target: Box::new(target),
            op,
            value: Box::new(value),
            postfix,
        },
    }
}

fn increment_step(ty: &Type) -> Expr {
    match ty {
        Char => constant(Char, 1),
        Type::Half => constant(Type::Half, 0x3c00),
        Type::BFloat16 => constant(Type::BFloat16, 0x3f80),
        _ => constant(Int, 1),
    }
}

// Use the ordinary binary promotion rules, but retain the target as an address.
// In particular, a[i++] += f() must evaluate the index only once and before f().
fn update(
    loc: &Loc,
    target: Expr,
    op: &str,
    value: Expr,
    postfix: bool,
    mode: Overflow,
) -> Result<Expr> {
    let ty = target.ty.clone();
    if ty.reduced_float() {
        ensure!(
            value.ty == ty && matches!(op, "+" | "-" | "*" | "/" | "%"),
            "{loc}: error CSXX2007: cannot update '{ty}' with '{op}' and '{}'",
            value.ty
        );
        let rhs = enums::cast(loc, value, Float, mode)?;
        return Ok(assign(target, Some(op.to_owned()), rhs, postfix));
    }
    // Compound narrow integer/char updates use promoted int arithmetic. Keep the
    // lvalue intact for a single address evaluation and narrow only at the store.
    if ty.narrow_promoted() {
        let shift = matches!(op, "<<" | ">>" | ">>>");
        ensure!(
            shift || matches!(op, "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^"),
            "{loc}: error CSXX2007: invalid {ty} operator '{op}'"
        );
        let value = if shift {
            convert(loc, value, Int)?
        } else {
            let narrowed = convert(loc, value, ty.clone())?;
            convert(loc, narrowed, Int)?
        };
        return Ok(assign(target, Some(mode.operator(op, &ty)), value, postfix));
    }
    let result = binary_with(loc, op, target, value, mode)?;
    ensure!(
        result.ty == ty,
        "{loc}: error CSXX2003: cannot store '{}' in '{ty}'",
        result.ty
    );
    let E::Binary(op, target, value) = result.kind else {
        unreachable!("an assignment target is never constant")
    };
    Ok(assign(*target, Some(op), *value, postfix))
}

pub(crate) fn widens(source: &Type, target: &Type) -> bool {
    matches!(
        (source, target),
        (Byte | SByte, Type::Half)
            | (SByte, Short | Int | Long | Float | Double | Decimal)
            | (
                Byte,
                Short | UShort | Int | UInt | Long | ULong | Float | Double | Decimal
            )
            | (Short, Int | Long | Float | Double | Decimal)
            | (UShort, Int | UInt | Long | ULong | Float | Double | Decimal)
            | (
                Char,
                UShort | Int | UInt | Long | ULong | Float | Double | Decimal
            )
            | (Int, Long | Float | Double | Decimal)
            | (UInt, Long | ULong | Float | Double | Decimal)
            | (Long | ULong, Float | Double | Decimal)
            | (Float, Double)
    )
}

fn byte_constant(value: &Expr) -> bool {
    value.ty == Int && matches!(value.kind, E::Const(0..=255))
}

fn promote_narrow(loc: &Loc, value: Expr) -> Result<Expr> {
    if value.ty.narrow_promoted() {
        convert(loc, value, Int)
    } else {
        Ok(value)
    }
}

impl Checker<'_> {
    fn resolve_unmanaged_callback(&self, loc: &Loc, arg: &ast::Expr) -> Result<Option<usize>> {
        let mut cur = arg;
        while let A::Group(inner) = &cur.kind {
            cur = inner;
        }
        let (table, owner_str, method_name) = match &cur.kind {
            A::Name(name) if self.find(name).is_none() && !self.has_field(name) => {
                (String::new(), self.definition.class.as_str(), name.as_str())
            }
            A::Member(base, name) => match &base.kind {
                A::TypeName(Type::Class(c)) | A::TypeName(Type::Struct(c)) | A::Name(c) => {
                    if self.layouts.contains_key(c.as_str()) {
                        (ast::struct_members(c), "", name.as_str())
                    } else {
                        (String::new(), c.as_str(), name.as_str())
                    }
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let owner = if table.is_empty() {
            owner_str
        } else {
            table.as_str()
        };
        let Some(group) = self.symbols.get(&(owner, method_name)) else {
            return Ok(None);
        };
        let mut matches_found = group
            .iter()
            .filter(|(_, m)| !m.instance && matches!(m.ffi, Some(ast::FfiAttr::Export { .. })));
        let Some(&(id, m)) = matches_found.next() else {
            return Ok(None);
        };
        ensure!(
            matches_found.next().is_none(),
            "{loc}: error CSXX2011: ambiguous [UnmanagedCallersOnly] callback '{method_name}'"
        );
        ensure!(
            self.accessible(m.access, owner, owner, false),
            "{loc}: error CSXX2017: callback '{owner}.{method_name}' is inaccessible"
        );
        Ok(Some(id))
    }

    pub(super) fn format_to_string(
        &mut self,
        loc: &Loc,
        value: Expr,
    ) -> Result<std::result::Result<Expr, Expr>> {
        if value.ty.printable() {
            return Ok(Err(value));
        }
        if self.nullable_inner(&value.ty).is_some()
            || self.record_struct(&value.ty).is_some()
            || crate::tuples::value(&value.ty)
        {
            return self
                .invoke(loc, value, "ToString", &[], false, None)
                .map(Ok);
        }
        match &value.ty {
            Type::Struct(owner) => {
                let table = ast::struct_members(owner);
                let has_to_string =
                    self.symbols
                        .get(&(table.as_str(), "ToString"))
                        .is_some_and(|group| {
                            group.iter().any(|(_, m)| {
                                m.instance
                                    && m.access == ast::Access::Public
                                    && m.params.is_empty()
                                    && m.ret == Type::String
                            })
                        });
                if has_to_string {
                    self.invoke(loc, value, "ToString", &[], false, None)
                        .map(Ok)
                } else {
                    Ok(Err(value))
                }
            }
            Type::Class(class) => {
                let has_to_string = self.contracts.chain(class).any(|owner| {
                    self.symbols.get(&(owner, "ToString")).is_some_and(|group| {
                        group.iter().any(|(_, m)| {
                            m.instance
                                && m.access == ast::Access::Public
                                && m.params.is_empty()
                                && m.ret == Type::String
                        })
                    })
                });
                if !has_to_string {
                    return Ok(Err(value));
                }
                let slot = self.locals.len();
                let ty = value.ty.clone();
                self.locals.push(ty.clone());
                let test = null_test(local(slot, ty.clone()), false);
                let call = self.invoke(loc, local(slot, ty), "ToString", &[], false, None)?;
                let empty = || Expr {
                    ty: Type::String,
                    kind: E::String(String::new()),
                };
                let non_null = self.coalesce(loc, call, empty())?;
                let guarded = self.choice(loc, test, non_null, empty())?;
                Ok(Ok(choices::sequence(slot, value, guarded)))
            }
            _ => Ok(Err(value)),
        }
    }

    fn try_property_setter(
        &mut self,
        loc: &Loc,
        target: &ast::Expr,
        op: &str,
        rhs: Option<&ast::Expr>,
        postfix: bool,
    ) -> Result<Option<Expr>> {
        let is_base = matches!(&target.kind, A::Member(base, _) if matches!(base.kind, A::Base));
        let wrap_setter_value = |this: &mut Self,
                                 setter_owner: &str,
                                 setter_name: &str,
                                 recv: Option<Expr>|
         -> Result<Option<Expr>> {
            let found = this.contracts.chain(setter_owner).find_map(|cand| {
                let group = this.symbols.get(&(cand, setter_name))?;
                let &(id, m) = group
                    .iter()
                    .find(|(_, m)| m.instance == recv.is_some() && m.params.len() == 1)?;
                Some((cand, id, m))
            });
            let Some((decl_owner, id, m)) = found else {
                return Ok(None);
            };
            ensure!(
                this.accessible(m.access, decl_owner, setter_owner, is_base),
                "{loc}: error CSXX2017: setter on '{setter_owner}' is inaccessible"
            );
            let id = this.accessor_dispatch(loc, id, m, is_base)?;
            let param_ty = m.params[0].1.clone();
            if op != "=" {
                let prop = m.computed_setter().expect("property setter");
                let read = match recv {
                    Some(r) => this.member_access(loc, r, prop, is_base)?,
                    None => this.method_call(
                        loc,
                        (setter_owner, &ast::getter_name(prop)),
                        Receiver::Static,
                        &[],
                        None,
                    )?,
                };
                ensure!(
                    read.ty == param_ty
                        && (rhs.is_some()
                            || read.ty.numeric()
                            || read.ty.reduced_float()
                            || read.ty == Char
                            || matches!(read.ty, Type::Enum(_))),
                    "{loc}: error CSXX2007: invalid property update"
                );
                return this
                    .store_accessor(loc, read, id, op, rhs, postfix)
                    .map(Some);
            }
            // The receiver is evaluated before the RHS, even when the RHS
            // is itself an assignment that changes the receiver variable.
            let mut steps = Vec::new();
            let recv = recv.map(|r| {
                if matches!(r.ty, Type::Struct(_)) {
                    this.hoist_lvalue(loc, r, &mut steps)
                } else {
                    this.hoist_value(loc, r, &mut steps)
                }
            });
            let val = this.value_as(rhs.unwrap(), param_ty)?;
            let saved = this.hoist_value(loc, val, &mut steps);
            let call = match recv {
                Some(r) => this.instance_call(r, id, m, vec![saved.clone()]),
                None => Expr {
                    ty: Void,
                    kind: E::Call(id, vec![saved.clone()]),
                },
            };
            steps.push(call);
            Ok(Some(Self::with_prefix(Self::chain_steps(steps), saved)))
        };
        match &target.kind {
            A::Member(base, name) => {
                let setter = ast::setter_name(name);
                if let A::TypeName(ty) = &base.kind {
                    let table;
                    let owner = match ty {
                        Type::Class(owner) => owner.as_str(),
                        Type::Task(inner) if **inner == Void => crate::stdlib::TASK,
                        Type::Struct(owner)
                            if self.objects.contains_key(&ast::struct_members(owner)) =>
                        {
                            table = ast::struct_members(owner);
                            &table
                        }
                        _ => return Ok(None),
                    };
                    return wrap_setter_value(self, owner, &setter, None);
                }
                if !self.symbols.keys().any(|&(_, m)| m == setter) {
                    return Ok(None);
                }
                let saved = self.locals.len();
                if self.target(target).is_ok() {
                    self.locals.truncate(saved);
                    return Ok(None);
                }
                self.locals.truncate(saved);
                let recv = self.expr(base)?;
                let owner = match &recv.ty {
                    Type::Class(c) => c.clone(),
                    Type::Struct(s) if self.objects.contains_key(&ast::struct_members(s)) => {
                        ast::struct_members(s)
                    }
                    _ => return Ok(None),
                };
                wrap_setter_value(self, &owner, &setter, Some(recv))
            }
            A::Name(name)
                if self.find(name).is_none()
                    && !self.scopes.iter().any(|s| s.declared.contains(name)) =>
            {
                let setter = ast::setter_name(name);
                if !self.symbols.keys().any(|&(_, m)| m == setter) {
                    return Ok(None);
                }
                let class = self.definition.class.clone();
                if let Some(res) = wrap_setter_value(self, &class, &setter, None)? {
                    return Ok(Some(res));
                }
                if self.definition.method.instance && !self.in_initializer {
                    let this = self.this(loc)?;
                    return wrap_setter_value(self, &class, &setter, Some(this));
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}

fn convert(loc: &Loc, mut value: Expr, ty: Type) -> Result<Expr> {
    if value.ty == ty {
        return Ok(value);
    }
    if ty == Type::Half && matches!(value.ty, Byte | SByte) {
        return enums::cast(loc, value, ty, Overflow::Default);
    }
    if enums::zero(&value, &ty) {
        return Ok(constant(ty, 0));
    }
    if matches!(
        (&value.ty, &ty),
        (Int, SByte | Byte | Short | UShort | UInt | ULong) | (Long, ULong)
    ) && let E::Const(n) = value.kind
    {
        return numbers::narrow(loc, ty, n.into(), Overflow::Checked);
    }
    if value.ty == Null && ty.reference() {
        value.ty = ty;
        return Ok(value);
    }
    ensure!(
        widens(&value.ty, &ty),
        "{loc}: error CSXX2003: cannot convert '{}' to '{ty}'",
        value.ty
    );
    if ty.integral()
        && let E::Const(n) = value.kind
    {
        return Ok(constant(ty, n));
    }
    Ok(Expr {
        ty,
        kind: E::Widen(Box::new(value)),
    })
}

fn common_type(a: &Type, b: &Type) -> Option<Type> {
    if a == b {
        return Some(a.clone());
    }
    if widens(a, b) {
        return Some(b.clone());
    }
    if widens(b, a) {
        return Some(a.clone());
    }
    if a == &Null && b.reference() {
        return Some(b.clone());
    }
    if b == &Null && a.reference() {
        return Some(a.clone());
    }
    None
}

// Contextual inference can inspect primitive operators before generic classes
// have layouts. Placeholder locals carry only types and never enter the IR.
pub(crate) fn primitive_binary(
    loc: &Loc,
    op: &str,
    a: (&Type, &ast::Expr),
    b: (&Type, &ast::Expr),
) -> Option<Result<Type>> {
    let primitive = |ty: &Type| ty.printable() && !matches!(ty, Type::Enum(_));
    if !primitive(a.0) || !primitive(b.0) {
        return None;
    }
    // Only the signed operand can require a constant conversion to the
    // other operand's unsigned type. Leave one operand nonconstant so a
    // contextual type query cannot accidentally fold checked arithmetic.
    let operand = |slot, (ty, node): (&Type, &ast::Expr), other: &Type| {
        if matches!(other, UInt | ULong)
            && matches!(ty, Int | Long)
            && let Some(n) = enums::constant_operand(node)
        {
            return n;
        }
        local(slot, ty.clone())
    };
    Some(binary(loc, op, operand(0, a, b.0), operand(1, b, a.0)).map(|e| e.ty))
}

fn binary(loc: &Loc, op: &str, lhs: Expr, rhs: Expr) -> Result<Expr> {
    binary_with(loc, op, lhs, rhs, Overflow::Default)
}

fn binary_with(loc: &Loc, op: &str, mut lhs: Expr, mut rhs: Expr, mode: Overflow) -> Result<Expr> {
    if lhs.ty == rhs.ty && lhs.ty.reduced_float() {
        let result = lhs.ty.clone();
        let lhs = enums::cast(loc, lhs, Float, mode)?;
        let rhs = enums::cast(loc, rhs, Float, mode)?;
        let value = binary_with(loc, op, lhs, rhs, mode)?;
        return if value.ty == Bool {
            Ok(value)
        } else {
            enums::cast(loc, value, result, mode)
        };
    }
    if (matches!(lhs.ty, Type::Enum(_)) || matches!(rhs.ty, Type::Enum(_)))
        && lhs.ty != Type::String
        && rhs.ty != Type::String
    {
        return enums::binary(loc, op, lhs, rhs, mode);
    }
    let ty = if (lhs.ty.numeric() || lhs.ty == Char) && (rhs.ty.numeric() || rhs.ty == Char) {
        if matches!(op, "<<" | ">>" | ">>>") {
            lhs = promote_narrow(loc, lhs)?;
            rhs = promote_narrow(loc, rhs)?;
            ensure!(
                lhs.ty.integral() && rhs.ty == Int,
                "{loc}: error CSXX2007: shifts require an integer and an int count"
            );
            lhs.ty.clone()
        } else {
            let common = numbers::promotion(&lhs, &rhs).ok_or_else(|| {
                anyhow!(
                    "{loc}: error CSXX2007: cannot apply '{op}' to '{}' and '{}'",
                    lhs.ty,
                    rhs.ty
                )
            })?;
            lhs = convert(loc, lhs, common.clone())?;
            rhs = convert(loc, rhs, common.clone())?;
            match op {
                "==" | "!=" | "<" | "<=" | ">" | ">=" => Bool,
                "+" | "-" | "*" | "/" | "%" => common,
                "&" | "|" | "^" if common.integral() => common,
                _ => bail!("{loc}: error CSXX2007: invalid numeric operator '{op}'"),
            }
        }
    } else if lhs.ty == Bool
        && rhs.ty == Bool
        && matches!(op, "&&" | "||" | "==" | "!=" | "&" | "|" | "^")
    {
        Bool
    } else if op == "+"
        && (lhs.ty == Type::String || rhs.ty == Type::String)
        && lhs.ty.printable()
        && rhs.ty.printable()
    {
        Type::String
    } else if matches!(op, "==" | "!=")
        && let Some(common) = common_type(&lhs.ty, &rhs.ty)
        && (common.reference() || common == Null)
    {
        lhs = convert(loc, lhs, common.clone())?;
        rhs = convert(loc, rhs, common)?;
        Bool
    } else {
        bail!(
            "{loc}: error CSXX2007: cannot apply '{op}' to '{}' and '{}'",
            lhs.ty,
            rhs.ty
        );
    };
    if let (E::Const(a), E::Const(b)) = (&lhs.kind, &rhs.kind) {
        return numbers::fold(loc, &lhs.ty, op, *a, *b, mode);
    }
    Ok(Expr {
        kind: E::Binary(mode.operator(op, &ty), Box::new(lhs), Box::new(rhs)),
        ty,
    })
}
