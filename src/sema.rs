//! Resolve the whole project's signatures before checking method bodies.
use crate::{
    ast::{
        self, ExprKind as A, Loc, Method, StmtKind as S, Type,
        Type::{Bool, Int, Long, Void},
    },
    hir::{Expr, ExprKind as E, Function, Program, Stmt},
};
use anyhow::{Result, anyhow, bail, ensure};
use std::collections::{HashMap, HashSet};

mod numbers;

impl Type {
    fn numeric(self) -> bool {
        matches!(self, Int | Long)
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Void => "void",
            Bool => "bool",
            Int => "int",
            Long => "long",
            Type::String => "string",
        })
    }
}

struct Definition {
    class: String,
    using_system: bool,
    method: Method,
}

pub fn check(files: Vec<ast::File>) -> Result<Program> {
    let mut definitions = Vec::new();
    let mut classes = HashSet::new();
    let mut entry = None;
    let mut top_level = false;
    for file in files {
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
            definitions.push(Definition {
                class: Default::default(),
                using_system: file.using_system,
                method: Method {
                    loc: file.loc.clone(),
                    name: "<entry>".into(),
                    public: false,
                    ret,
                    params: vec![],
                    body: ast::Stmt {
                        loc: file.loc,
                        kind: S::Block(file.top_level),
                    },
                },
            });
        }
        for class in file.classes {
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
                    method.name != name,
                    "{}: error CSXX2002: method cannot have the enclosing type's name",
                    method.loc
                );
                ensure!(
                    method.ret != Type::String,
                    "{}: error CSXX2003: string return values are unsupported",
                    method.loc
                );
                if method.name == "Main"
                    && method.params.is_empty()
                    && matches!(method.ret, Int | Void)
                {
                    ensure!(
                        entry.is_none(),
                        "{}: error CSXX2001: multiple entry points",
                        method.loc
                    );
                    entry = Some(definitions.len());
                }
                definitions.push(Definition {
                    class: name.clone(),
                    using_system: file.using_system,
                    method,
                });
            }
        }
    }
    ensure!(
        !top_level || !classes.contains("Program"),
        "error CSXX2002: 'Program' conflicts with the top-level entry point"
    );
    let entry = entry.ok_or_else(|| {
        anyhow!("error CSXX2001: expected top-level statements or a static void/int Main()")
    })?;
    let mut symbols = HashMap::new();
    for (index, def) in definitions.iter().enumerate() {
        let key = (def.class.as_str(), def.method.name.as_str());
        ensure!(
            symbols.insert(key, (index, &def.method)).is_none(),
            "{}: error CSXX2002: duplicate method '{}.{}' (overloading is unsupported)",
            def.method.loc,
            def.class,
            def.method.name
        );
    }
    let functions = definitions
        .iter()
        .map(|def| Checker::check_function(def, &symbols))
        .collect::<Result<_>>()?;
    Ok(Program { entry, functions })
}

fn returns_value(stmt: &ast::Stmt) -> bool {
    match &stmt.kind {
        S::Return(Some(_)) => true,
        S::Block(body) => body.iter().any(returns_value),
        S::If(_, yes, no) => returns_value(yes) || no.as_deref().is_some_and(returns_value),
        S::While(_, body) | S::For(_, _, _, body) => returns_value(body),
        _ => false,
    }
}

type Symbols<'a> = HashMap<(&'a str, &'a str), (usize, &'a Method)>;

#[derive(Default)]
struct Scope {
    slots: HashMap<String, usize>,
    // C# name lookup sees a local throughout its block, even before it is assigned.
    declared: HashSet<String>,
}

struct Checker<'a> {
    definition: &'a Definition,
    symbols: &'a Symbols<'a>,
    locals: Vec<Type>,
    scopes: Vec<Scope>,
    loop_depth: usize,
}

impl<'a> Checker<'a> {
    fn check_function(def: &'a Definition, symbols: &'a Symbols<'a>) -> Result<Function> {
        let mut checker = Self {
            definition: def,
            symbols,
            locals: vec![],
            scopes: vec![Scope::default()],
            loop_depth: 0,
        };
        let method = &def.method;
        for (loc, ty, name) in &method.params {
            checker.declare(loc, name, *ty)?;
        }
        let (body, terminated) = checker.stmt(&method.body)?;
        ensure!(
            method.ret == Void || terminated,
            "{}: error CSXX2004: not all paths in '{}' return a value",
            method.loc,
            method.name
        );
        Ok(Function {
            ret: method.ret,
            param_count: method.params.len(),
            locals: checker.locals,
            body,
        })
    }

    fn declare(&mut self, loc: &Loc, name: &str, ty: Type) -> Result<usize> {
        ensure!(
            ty.numeric() || ty == Bool,
            "{loc}: error CSXX2003: unsupported local or parameter type '{ty}'"
        );
        ensure!(
            self.find(name).is_none()
                && !self
                    .scopes
                    .iter()
                    .rev()
                    .skip(1)
                    .any(|s| s.declared.contains(name))
                && !(self.definition.class.is_empty() && name == "args"),
            "{loc}: error CSXX2002: duplicate or shadowed local '{name}'"
        );
        let id = self.locals.len();
        self.locals.push(ty);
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
                S::Local(_, name, _) => Some(name.clone()),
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

    fn slot(&self, loc: &Loc, name: &str) -> Result<usize> {
        self.find(name)
            .ok_or_else(|| anyhow!("{loc}: error CSXX2005: unknown local '{name}'"))
    }

    fn embedded(&mut self, stmt: &ast::Stmt) -> Result<(Stmt, bool)> {
        ensure!(
            !matches!(stmt.kind, S::Local(..)),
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
            S::Local(ty, name, value) => {
                let value = self.expr(value)?;
                let ty = ty.unwrap_or(value.ty);
                let id = self.declare(loc, name, ty)?;
                Stmt::Expr(store(id, convert(loc, value, ty)?))
            }
            S::Expr(expr) => Stmt::Expr(self.statement_expr(expr)?),
            S::If(cond, yes, no) => {
                let cond = self.condition(cond)?;
                let (yes, yes_exits) = self.embedded(yes)?;
                let no = if let Some(alt) = no {
                    let (stmt, no_exits) = self.embedded(alt)?;
                    terminated = yes_exits && no_exits;
                    Some(Box::new(stmt))
                } else {
                    None
                };
                Stmt::If(cond, Box::new(yes), no)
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
            S::Return(value) => {
                terminated = true;
                let ret = self.definition.method.ret;
                ensure!(
                    value.is_some() == (ret != Void),
                    "{loc}: error CSXX2004: return does not match '{ret}'"
                );
                Stmt::Return(
                    value
                        .as_ref()
                        .map(|v| convert(loc, self.expr(v)?, ret))
                        .transpose()?,
                )
            }
            S::Break | S::Continue => {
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
        Ok((stmt, terminated))
    }

    fn statement_expr(&self, expr: &ast::Expr) -> Result<Expr> {
        ensure!(
            matches!(&expr.kind, A::Assign(..) | A::Increment(..) | A::Call(..)),
            "{}: error CSXX2006: expected an assignment, increment, decrement or call",
            expr.loc
        );
        self.expr(expr)
    }

    fn condition(&self, expr: &ast::Expr) -> Result<Expr> {
        convert(&expr.loc, self.expr(expr)?, Bool)
    }

    fn expr(&self, node: &ast::Expr) -> Result<Expr> {
        let loc = &node.loc;
        match &node.kind {
            A::Integer(text) => numbers::literal(loc, text, false),
            A::Group(inner) => self.expr(inner),
            A::Bool(value) => Ok(constant(Bool, i64::from(*value))),
            A::String(text) => {
                ensure!(
                    !text.contains('\0'),
                    "{loc}: error CSXX2003: embedded NUL is unsupported"
                );
                Ok(Expr {
                    ty: Type::String,
                    kind: E::String(text.clone()),
                })
            }
            A::Name(name) => {
                let index = self.slot(loc, name)?;
                Ok(Expr {
                    ty: self.locals[index],
                    kind: E::Load(index),
                })
            }
            A::Unary(op, arg) => {
                if op == "-"
                    && let A::Integer(text) = &arg.kind
                {
                    return numbers::literal(loc, text, true);
                }
                let value = self.expr(arg)?;
                let ty = value.ty;
                ensure!(
                    matches!(op.as_str(), "-" | "+" | "~") && ty.numeric()
                        || op == "!" && ty == Bool,
                    "{loc}: error CSXX2007: cannot apply '{op}' to '{ty}'"
                );
                if op == "+" {
                    return Ok(value);
                }
                if let E::Const(n) = value.kind {
                    return numbers::unary(loc, ty, op, n);
                }
                Ok(Expr {
                    ty,
                    kind: E::Unary(op.clone(), Box::new(value)),
                })
            }
            A::Binary(op, lhs, rhs) => binary(loc, op, self.expr(lhs)?, self.expr(rhs)?),
            A::Assign(name, op, rhs) => {
                let index = self.slot(loc, name)?;
                let ty = self.locals[index];
                let mut value = self.expr(rhs)?;
                if op != "=" {
                    let lhs = Expr {
                        ty,
                        kind: E::Load(index),
                    };
                    value = binary(loc, op.trim_end_matches('='), lhs, value)?;
                }
                Ok(store(index, convert(loc, value, ty)?))
            }
            A::Increment(name, inc, prefix) => {
                let index = self.slot(loc, name)?;
                let ty = self.locals[index];
                ensure!(
                    ty.numeric(),
                    "{loc}: error CSXX2007: increment requires a numeric variable"
                );
                if *prefix {
                    let lhs = Expr {
                        ty,
                        kind: E::Load(index),
                    };
                    Ok(store(
                        index,
                        binary(loc, if *inc { "+" } else { "-" }, lhs, constant(ty, 1))?,
                    ))
                } else {
                    Ok(Expr {
                        ty,
                        kind: E::PostStep(index, *inc),
                    })
                }
            }
            A::Call(name, args) => self.call(loc, name, args),
        }
    }

    fn call(&self, loc: &Loc, name: &str, args: &[ast::Expr]) -> Result<Expr> {
        let first = name.split('.').next().unwrap();
        let class = self.definition.class.as_str();
        ensure!(
            self.find(first).is_none()
                && !self.scopes.iter().any(|s| s.declared.contains(first))
                && !(class.is_empty() && first == "args"),
            "{loc}: error CSXX2008: '{first}' refers to a local variable"
        );
        ensure!(
            !name.contains('.') || !self.symbols.contains_key(&(class, first)),
            "{loc}: error CSXX2008: '{first}' refers to a method"
        );
        if name == "System.Console.WriteLine"
            || (name == "Console.WriteLine" && self.definition.using_system)
        {
            ensure!(
                args.len() <= 1,
                "{loc}: error CSXX2008: WriteLine accepts zero or one argument"
            );
            let arg = args.first().map(|a| self.expr(a)).transpose()?;
            ensure!(
                !arg.as_ref().is_some_and(|v| v.ty == Void),
                "{loc}: error CSXX2003: cannot print void"
            );
            return Ok(Expr {
                ty: Void,
                kind: E::WriteLine(arg.map(Box::new)),
            });
        }
        let key = name.split_once('.').unwrap_or((class, name));
        let &(index, method) = self
            .symbols
            .get(&key)
            .ok_or_else(|| anyhow!("{loc}: error CSXX2008: unknown method '{name}'"))?;
        ensure!(
            key.0 == class || method.public,
            "{loc}: error CSXX2008: '{name}' is private"
        );
        ensure!(
            args.len() == method.params.len(),
            "{loc}: error CSXX2008: '{name}' expects {} arguments",
            method.params.len()
        );
        let args = args
            .iter()
            .zip(&method.params)
            .map(|(arg, (_, ty, _))| convert(&arg.loc, self.expr(arg)?, *ty))
            .collect::<Result<_>>()?;
        Ok(Expr {
            ty: method.ret,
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

fn store(index: usize, value: Expr) -> Expr {
    Expr {
        ty: value.ty,
        kind: E::Store(index, Box::new(value)),
    }
}

fn convert(loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
    if value.ty == ty {
        return Ok(value);
    }
    ensure!(
        value.ty == Int && ty == Long,
        "{loc}: error CSXX2003: cannot convert '{}' to '{ty}'",
        value.ty
    );
    match value.kind {
        E::Const(n) => Ok(constant(Long, n)),
        _ => Ok(Expr {
            ty: Long,
            kind: E::Widen(Box::new(value)),
        }),
    }
}

fn binary(loc: &Loc, op: &str, mut lhs: Expr, mut rhs: Expr) -> Result<Expr> {
    let ty = if lhs.ty.numeric() && rhs.ty.numeric() {
        if matches!(op, "<<" | ">>" | ">>>") {
            ensure!(
                rhs.ty == Int,
                "{loc}: error CSXX2007: shift count must be int"
            );
            lhs.ty
        } else {
            let common = if lhs.ty == Long || rhs.ty == Long {
                Long
            } else {
                Int
            };
            lhs = convert(loc, lhs, common)?;
            rhs = convert(loc, rhs, common)?;
            match op {
                "==" | "!=" | "<" | "<=" | ">" | ">=" => Bool,
                "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" => common,
                _ => bail!("{loc}: error CSXX2007: invalid numeric operator '{op}'"),
            }
        }
    } else if lhs.ty == Bool
        && rhs.ty == Bool
        && matches!(op, "&&" | "||" | "==" | "!=" | "&" | "|" | "^")
    {
        Bool
    } else {
        bail!(
            "{loc}: error CSXX2007: cannot apply '{op}' to '{}' and '{}'",
            lhs.ty,
            rhs.ty
        );
    };
    if let (E::Const(a), E::Const(b)) = (&lhs.kind, &rhs.kind) {
        return numbers::fold(loc, ty, op, *a, *b);
    }
    Ok(Expr {
        ty,
        kind: E::Binary(op.into(), Box::new(lhs), Box::new(rhs)),
    })
}
