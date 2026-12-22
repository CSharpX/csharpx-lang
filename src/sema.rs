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
mod choices;
mod collections;
pub(crate) mod enums;
mod exceptions;
mod flow;
mod hierarchy;
mod incremental;
mod interfaces;
mod library;
pub(crate) mod linq;
mod memory;
pub(crate) mod numbers;
use numbers::Overflow;
mod objects;
mod overloads;
mod record_equality;
mod references;
mod spans;
mod tasks;
mod test_runner;
use overloads::Receiver;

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
            Type::Matrix(_) | Type::Array(_) | Type::String | Type::Class(_) | Type::Task(_)
        )
    }
    fn printable(&self) -> bool {
        self.numeric() || matches!(self, Bool | Char | Type::String | Null | Type::Enum(_))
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
            Double => "double",
            Decimal => "decimal",
            Null => "null",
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
            Type::Matrix(element) => return write!(f, "{element}[,]"),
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
    using_system: bool,
    using_io: bool,
    method: Method,
}

#[derive(Clone, Copy)]
pub enum Mode<'a> {
    Application,
    Validation,
    Library,
    Tests(&'a [std::path::PathBuf]),
}

pub fn check(
    mut files: Vec<ast::File>,
    mode: Mode,
    expansion: &crate::generics::Expansion,
) -> Result<Program> {
    let mut bodies = incremental::Bodies::open(&mut files, mode, expansion);
    let mut definitions = Vec::new();
    let mut classes = HashSet::new();
    let mut objects = objects::Members::new();
    let mut contracts = interfaces::Contracts::collect(&mut files)?;
    contracts.variance(expansion)?;
    let mut structs = vec![];
    let mut entry = None;
    let mut top_level = false;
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
                using_system: file.using_system,
                using_io: file.using_io,
                method: Method {
                    contracts: vec![],
                    is_async: false,
                    loc: file.loc.clone(),
                    name: "<entry>".into(),
                    dispatch: ast::Dispatch::Normal,
                    base_args: None,
                    type_params: vec![],
                    rules: vec![],
                    instance: false,
                    external: false,
                    ffi: None,
                    access: ast::Access::Private,
                    ret,
                    params: vec![(
                        file.loc.clone(),
                        Type::Array(Box::new(Type::String)),
                        "args".into(),
                    )],
                    body: ast::Stmt {
                        loc: file.loc,
                        kind: S::Block(file.top_level),
                    },
                },
            });
        }
        for class in file.classes {
            tasks::validate_cell(&class)?;
            objects::register(&class, &mut objects, &mut structs)?;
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
                    using_system: file.using_system,
                    using_io: file.using_io,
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
    let mut symbols = Symbols::new();
    let mut signatures = HashSet::new();
    let mut externals = HashSet::new();
    for (index, def) in definitions.iter().enumerate() {
        let m = &def.method;
        spans::validate_signature(def)?;
        let key = (def.class.as_str(), m.name.as_str());
        let params = m
            .params
            .iter()
            .map(|p| match &p.1 {
                Type::ByRef(inner, _) => (true, inner.as_ref()),
                ty => (false, ty),
            })
            .collect::<Vec<_>>();
        ensure!(
            signatures.insert((key, params)),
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
                            && m.params.iter().all(|(_, ty, _)| {
                                crate::native_abi::is_ffi_type(ty, false, true, &layouts)
                                    && !matches!(ty, Type::ByRef(_, true))
                            }),
                        "{}: error CSXX2011: [UnmanagedCallersOnly] method '{}' requires unmanaged C-compatible types",
                        m.loc,
                        m.name
                    );
                }
            }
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
    let wrappers = contracts.bind(&definitions, &symbols)?;
    let task_env = tasks::TaskEnv {
        layouts: &layouts,
        objects: &objects,
        contracts: &contracts,
        expansion,
    };
    for def in &definitions {
        tasks::validate_method(&task_env, &def.method, &def.class)?;
    }
    // A failed call blocks its enclosing body, but other methods can request
    // their own specializations in this round. Discard incomplete rounds.
    // A later round will have a different ordered symbol table.
    let mut functions = Vec::with_capacity(definitions.len());
    let mut pending = crate::generics::Required::default();
    for def in &definitions {
        if let Some(function) = bodies.as_mut().and_then(|b| b.lookup(def)) {
            functions.push(function);
            continue;
        }
        match Checker::check_function(def, &symbols, &layouts, &objects, &contracts, expansion) {
            Ok(f) => functions.push(f),
            Err(error) => match error.downcast::<crate::generics::Required>() {
                Ok(needed) => pending.0.extend(needed.0),
                Err(error) if pending.0.is_empty() => return Err(error),
                Err(_) => break, // Preserve diagnostic order on the next round.
            },
        }
    }
    if !pending.0.is_empty() {
        return Err(pending.into());
    }
    hierarchy::check_delegations(&definitions, &functions)?;
    if let Some(bodies) = bodies {
        bodies.save(&functions);
    }
    functions.extend(wrappers);
    if layouts.keys().any(|name| Type::span_layout(name)) {
        for (i, def) in definitions.iter().enumerate() {
            let id = functions.len();
            if let Some(helper) = spans::prefix::outline(def, &mut functions[i], id)? {
                functions.push(helper);
            }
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
    record_equality::lower(&mut functions, &symbols, &layouts, &contracts.records)?;
    Ok(Program {
        array_bounds: Vec::new(),
        stream_classes: classes
            .iter()
            .filter(|name| contracts.derives(name, crate::stdlib::STREAM))
            .cloned()
            .collect(),
        records: contracts.records,
        tasks: classes.contains(crate::stdlib::TASK),
        entry,
        functions,
        structs,
    })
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
        | S::Do(_, body)
        | S::While(_, body)
        | S::For(_, _, _, body)
        | S::ForEach(_, _, _, body) => returns_value(body),
        _ => false,
    }
}

type Candidate<'a> = (usize, &'a Method);
type Symbols<'a> = HashMap<(&'a str, &'a str), Vec<Candidate<'a>>>;

#[derive(Default)]
struct Scope {
    slots: HashMap<String, usize>,
    // C# name lookup sees a local throughout its block, even before it is assigned.
    declared: HashSet<String>,
}

struct Checker<'a> {
    expansion: &'a crate::generics::Expansion,
    definition: &'a Definition,
    symbols: &'a Symbols<'a>,
    layouts: &'a aggregates::Layouts<'a>,
    objects: &'a objects::Members,
    contracts: &'a interfaces::Contracts,
    readonly: HashMap<usize, &'static str>,
    locals: Vec<Type>,
    local_names: Vec<(usize, String, usize)>,
    scopes: Vec<Scope>,
    loop_depth: usize,
    stack_budget: spans::StackBudget,
    unsafe_depth: usize,
    overflow: Overflow,
    tracked: Vec<(usize, Loc, String)>,
    catch_slot: Option<usize>,
    finally_loop: Option<usize>,
    in_initializer: bool,
}

impl<'a> Checker<'a> {
    fn check_function(
        def: &'a Definition,
        symbols: &'a Symbols<'a>,
        layouts: &'a aggregates::Layouts<'a>,
        objects: &'a objects::Members,
        contracts: &'a interfaces::Contracts,
        expansion: &'a crate::generics::Expansion,
    ) -> Result<Function> {
        let mut checker = Self {
            expansion,
            definition: def,
            symbols,
            layouts,
            objects,
            contracts,
            readonly: HashMap::new(),
            locals: vec![],
            local_names: vec![],
            scopes: vec![Scope::default()],
            loop_depth: 0,
            stack_budget: spans::StackBudget::default(),
            unsafe_depth: 0,
            overflow: Overflow::Default,
            tracked: vec![],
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
        for (loc, ty, name) in &method.params {
            let slot = checker.declare(loc, name, ty.clone())?;
            if matches!(ty, Type::ByRef(_, true)) {
                checker.tracked.push((slot, loc.clone(), name.clone()));
            }
        }
        if contracts.is_interface(&def.class) {
            return checker.dispatcher();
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
                }) if library == "__Internal" => {
                    Some(entry_point.clone().unwrap_or_else(|| method.name.clone()))
                }
                _ => None,
            },
            ffi: method.ffi.clone(),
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
        Ok(function)
    }

    fn declare(&mut self, loc: &Loc, name: &str, ty: Type) -> Result<usize> {
        self.validate_type(loc, &ty)?;
        ensure!(
            self.find(name).is_none()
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

    fn enter_scope<'s>(&mut self, statements: impl Iterator<Item = &'s ast::Stmt>) {
        let declared = statements
            .filter_map(|s| match &s.kind {
                S::Local(_, name, _) | S::Using(_, name, _, _) | S::Uninitialized(_, name) => {
                    Some(name.clone())
                }
                _ => None,
            })
            .collect();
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

    fn embedded(&mut self, stmt: &ast::Stmt) -> Result<(Stmt, bool)> {
        ensure!(
            !matches!(
                stmt.kind,
                S::Local(..) | S::Using(..) | S::Uninitialized(..)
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
                    !matches!(ty, Type::Pointer(_) | Type::ByRef(..)),
                    "{loc}: error CSXX2015: pointers require an initializer"
                );
                self.uninitialized(loc, name, ty.clone())?;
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
                    Some(ty) if ty.span_view() && matches!(value.kind, A::StackAlloc(..)) => {
                        self.stack_bytes(value, ty.clone())?
                    }
                    Some(ty) if matches!(value.kind, A::Default(None)) => {
                        self.value_as(value, ty.clone())?
                    }
                    _ => self.expr(value)?,
                };
                // A pointer always designates a scalar with at least the same
                // lexical lifetime. Rebinding and storing it elsewhere are forbidden.
                if matches!(value.ty, Type::Pointer(_)) || matches!(ty, Some(Type::Pointer(_))) {
                    ensure!(
                        self.unsafe_depth > 0
                            && ty.as_ref() == Some(&value.ty)
                            && !matches!(value.kind, E::Null),
                        "{loc}: error CSXX2015: a pointer local requires an explicit type and a valid pointer initializer"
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
                    ensure!(
                        matches!(&ty, Type::Class(class) if self.contracts.derives(class, contract)),
                        "{loc}: error CSXX2003: {syntax} requires a reference type implementing {contract}, got '{ty}'"
                    );
                    self.readonly.insert(id, "using resource");
                }
                let value = self.convert(loc, value, ty)?;
                if value.ty.span_view() {
                    self.stack_budget.initialize(id, initializer, &value);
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
                self.enter_scope(init.as_deref().into_iter());
                let init = init
                    .as_ref()
                    .map(|s| self.stmt(s).map(|(v, _)| Box::new(v)))
                    .transpose()?;
                let cond = cond.as_ref().map(|v| self.condition(v)).transpose()?;
                let update = update
                    .as_ref()
                    .map(|v| self.statement_expr(v))
                    .transpose()?;
                let body = self.loop_body(body)?;
                self.scopes.pop();
                Stmt::For(init, cond, update, body)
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
                if ret.span_view()
                    && !matches!(
                        self.definition.class.as_str(),
                        crate::stdlib::BYTE_VIEW_OPS | crate::stdlib::MEMORY_OPS
                    )
                    && let Some(v) = value
                {
                    if matches!(v.kind, A::StackAlloc(..)) {
                        bail!(
                            "{loc}: error CSXX2028: returning a stack-backed span would escape the method\n  origin: stackalloc at {}\n  help: pass a destination buffer from the caller",
                            v.loc
                        );
                    }
                    let result = self.value_as(v, ret.clone())?;
                    return Err(self.stack_budget.return_error(&v.loc, &result));
                }
                let ret_expr = value.as_ref().map(|v| self.value_as(v, ret)).transpose()?;
                if let Some(ref expr) = ret_expr {
                    ensure!(
                        !matches!(expr.kind, E::Address(_)),
                        "{loc}: error CSXX2015: cannot return the address of a local variable"
                    );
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
                "{loc}: error CSXX2029: stackalloc requires an explicitly typed Span<T> or ReadOnlySpan<T> local initializer"
            ),
            A::ScalarConstant(ty, n) => Ok(constant(ty.clone(), *n)),
            A::Cast(ty, value) if ty.span_view() || ty.byte_memory() => {
                self.value_as(value, ty.clone())
            }
            A::Cast(ty, value) => {
                self.validate_type(loc, ty)?;
                let v = self.expr(value)?;
                if v.ty == *ty {
                    return Ok(v);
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
                    ensure!(
                        *ty == value.ty,
                        "{loc}: error CSXX2007: pattern type '{ty}' must match the static input type '{}'. Runtime type narrowing is unsupported",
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
                    if self.nullable_inner(&value.ty).as_ref() == Some(expected) {
                        value = Expr {
                            ty: expected.clone(),
                            kind: E::Field(Box::new(value), 0),
                        };
                    }
                }
                ensure!(
                    !value.ty.span_view(),
                    "{loc}: error CSXX2029: a pattern cannot bind a span"
                );
                let slot = self.uninitialized(loc, name, value.ty.clone())?;
                Ok(choices::sequence(slot, value, constant(Bool, 1)))
            }
            A::Property(path, body, needed) => self.property_test(path, body, *needed),
            A::Bind(name, init, body, flags) => self.bind_pattern(loc, name, init, body, flags),
            A::Switch(arms, other) => self.switch_value(loc, arms, other),
            A::Pattern(op, input, literal) => {
                let input = self.expr(input)?;
                if matches!(literal.kind, A::Member(..)) {
                    bail!(
                        "{loc}: error CSXX1002: patterns require a literal constant or enum member"
                    );
                }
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
                let yes = self.expr(yes)?;
                let no = self.expr(no)?;
                self.choice(loc, test, yes, no)
            }
            A::Guard(name, source, access) => self.guard(loc, name, source, access, None, false),
            A::Binary(op, lhs, rhs) if op == "??" => {
                if let A::Guard(name, source, access) = &lhs.kind {
                    return self.guard(loc, name, source, access, Some(rhs), false);
                }
                let lhs = self.expr(lhs)?;
                let rhs = self.expr(rhs)?;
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
                    let table;
                    let owner = match ty {
                        Type::Class(owner) => Some(owner.as_str()),
                        Type::Task(inner) if **inner == Void => Some(crate::stdlib::TASK),
                        Type::Struct(owner)
                            if self.objects.contains_key(&ast::struct_members(owner)) =>
                        {
                            table = ast::struct_members(owner);
                            Some(table.as_str())
                        }
                        _ => None,
                    };
                    if let Some(owner) = owner {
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
                    }
                    bail!("{loc}: error CSXX2003: '{ty}' has no static property '{name}'");
                }
                let receiver = self.expr(base)?;
                self.member(loc, receiver, name)
            }
            A::NewMatrix(item, rows, cols, values) => {
                let ty = Type::Matrix(Box::new(item.clone()));
                self.validate_type(loc, &ty)?;
                let rows = self.value_as(rows, Int)?;
                let cols = self.value_as(cols, Int)?;
                ensure!(
                    !matches!(rows.kind,E::Const(n) if n<0)
                        && !matches!(cols.kind,E::Const(n) if n<0),
                    "{loc}: error CSXX2010: negative array length"
                );
                let values = values
                    .iter()
                    .map(|v| self.value_as(v, item.clone()))
                    .collect::<Result<_>>()?;
                Ok(Expr {
                    ty,
                    kind: E::Matrix(Box::new(rows), Box::new(cols), values),
                })
            }
            A::Cell(base, row, col) => {
                let array = self.expr(base)?;
                let Type::Matrix(item) = &array.ty else {
                    bail!("{loc}: error CSXX2010: two indices require a rectangular array");
                };
                let ty = *item.clone();
                Ok(Expr {
                    ty,
                    kind: E::Cell(
                        Box::new(array),
                        Box::new(self.value_as(row, Int)?),
                        Box::new(self.value_as(col, Int)?),
                    ),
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
            A::NewInstance(ty, ..) => bail!("{loc}: error CSXX2014: cannot construct '{ty}'"),
            A::CollectionInit(base, elements) => self.collection_init(loc, base, elements),
            A::With(base, fields) => self.copy_with(loc, base, fields),
            A::This => self.this(loc),
            A::Base => self.base(loc),
            A::ByRef(..) | A::OutVar(..) => {
                bail!("{loc}: error CSXX2021: ref and out require a matching parameter")
            }
            A::Lambda(_) => bail!("{loc}: error CSXX2025: a lambda needs a delegate target"),
            A::Name(name) => self.variable(loc, name),
            A::TypeName(_) => bail!("{loc}: error CSXX2003: expected a value"),
            A::Invoke(base, name, args) | A::GenericInvoke(base, name, _, args) => {
                let explicit = if let A::GenericInvoke(_, _, types, _) = &node.kind {
                    Some(types.as_slice())
                } else {
                    None
                };
                if let A::TypeName(ty) = &base.kind {
                    let table;
                    let owner = match ty {
                        Type::Class(owner) => owner,
                        Type::Struct(owner)
                            if self.objects.contains_key(&ast::struct_members(owner)) =>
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
                spans::check_extension(loc, &receiver.ty, name, node.qualifier.as_ref())?;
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
                tasks::await_task(loc, self.expr(arg)?)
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
                if matches!(op.as_str(), "==" | "!=") && matches!(lhs.kind, A::Default(None)) {
                    let rhs = self.expr(rhs)?;
                    if self.record_struct(&rhs.ty).is_some()
                        || self.nullable_inner(&rhs.ty).is_some()
                    {
                        let lhs = self.value_as(lhs, rhs.ty.clone())?;
                        return self.binary(loc, op, lhs, rhs);
                    }
                }
                let mut lhs = self.expr(lhs)?;
                let mut rhs = if matches!(op.as_str(), "==" | "!=")
                    && (self.record_struct(&lhs.ty).is_some()
                        || self.nullable_inner(&lhs.ty).is_some()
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
                if matches!(op.as_str(), "+" | "-") {
                    if let Type::Pointer(elem) = &lhs.ty {
                        ensure!(
                            self.unsafe_depth > 0,
                            "{loc}: error CSXX2015: pointer arithmetic requires an unsafe block"
                        );
                        ensure!(
                            **elem != Void,
                            "{loc}: error CSXX2015: pointer arithmetic requires a typed non-void pointer"
                        );
                        let step = promote_narrow(loc, rhs)?;
                        ensure!(
                            step.ty.integral(),
                            "{loc}: error CSXX2007: pointer arithmetic requires an integer offset"
                        );
                        let offset = enums::cast(loc, step, Long, Overflow::Unchecked)?;
                        let ptr_ty = lhs.ty.clone();
                        return Ok(Expr {
                            ty: ptr_ty,
                            kind: E::Binary(
                                if op == "+" { "ptr+" } else { "ptr-" }.into(),
                                Box::new(lhs),
                                Box::new(offset),
                            ),
                        });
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
                if op == "="
                    && let Some(expr) = self.try_property_setter(loc, target, rhs)?
                {
                    return Ok(expr);
                }
                let target = self.target(target)?;
                if op == "=" || op == "??=" {
                    let target_nullable = self.nullable_inner(&target.ty);
                    ensure!(
                        op == "=" || target.ty.reference() || target_nullable.is_some(),
                        "{loc}: error CSXX2007: ??= requires nullable or reference storage"
                    );
                    // A field initializer can use primary constructor parameters,
                    // but never an implicit or explicit instance receiver.
                    let previous = self.in_initializer;
                    self.in_initializer |=
                        self.record_ctor() && self.definition.method.base_args.is_none();
                    let raw_rhs = if op == "??=" && target_nullable.is_some() {
                        Some(self.expr(rhs)?)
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
                    if target.ty.span_view() {
                        self.stack_budget.check_store(loc, &target, &value)?;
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
                let target = self.target(target)?;
                ensure!(
                    target.ty.numeric() || target.ty == Char || matches!(target.ty, Type::Enum(_)),
                    "{loc}: error CSXX2007: increment requires a numeric variable"
                );
                let step = if target.ty == Char {
                    constant(Char, 1)
                } else {
                    constant(Int, 1)
                };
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
                    .builtin(loc, name, args)?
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
                    || (receiver.ty.numeric() || matches!(receiver.ty, Bool | Char))
                        && matches!(method, "ToString" | "GetHashCode" | "Equals")
                    || matches!(
                        receiver.ty,
                        Type::Class(_)
                            | Type::Enum(_)
                            | Type::String
                            | Type::Task(_)
                            | Type::Matrix(_)
                            | Type::Array(_)
                    ),
                "{loc}: error CSXX2008: '{first}' refers to a local variable or member of type '{}' with no callable method '{method}'",
                receiver.ty
            );
            spans::check_extension(loc, &receiver.ty, method, qualifier)?;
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
        if type_args.is_none()
            && (qualifier.is_none()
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
            && let Some(result) = self.builtin(loc, name, args)?
        {
            return Ok(result);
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
        receiver: Receiver,
        args: &[ast::Expr],
        type_args: Option<&[Type]>,
    ) -> Result<Expr> {
        let (index, method, mut args) =
            self.resolve_generic_call(loc, key, receiver, args, type_args)?;
        if method.is_async {
            if method.instance {
                args.insert(0, self.this(loc)?);
            }
            return tasks::spawn(
                &self.task_env(),
                loc,
                index,
                method.instance,
                method.result().clone(),
                args,
                (key.0, &method.name),
            );
        }
        if method.instance {
            return Ok(self.instance_call(self.this(loc)?, index, method, args));
        }
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::Call(index, args),
        })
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
        (SByte, Short | Int | Long | Float | Double | Decimal)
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
        if self.nullable_inner(&value.ty).is_some() || self.record_struct(&value.ty).is_some() {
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
        rhs: &ast::Expr,
    ) -> Result<Option<Expr>> {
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
                this.accessible(m.access, decl_owner, setter_owner, false),
                "{loc}: error CSXX2017: setter on '{setter_owner}' is inaccessible"
            );
            let param_ty = m.params[0].1.clone();
            let val = this.value_as(rhs, param_ty.clone())?;
            let slot = this.locals.len();
            this.locals.push(param_ty.clone());
            let call = match recv {
                Some(r) => this.instance_call(r, id, m, vec![local(slot, param_ty.clone())]),
                None => Expr {
                    ty: Void,
                    kind: E::Call(id, vec![local(slot, param_ty.clone())]),
                },
            };
            Ok(Some(choices::sequence(
                slot,
                val,
                Expr {
                    ty: param_ty.clone(),
                    kind: E::Sequence(Box::new(call), Box::new(local(slot, param_ty))),
                },
            )))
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
