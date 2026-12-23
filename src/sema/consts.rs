//! Compile-time evaluation of C# `const` fields and `const` local declarations.
use super::*;
use crate::ast::{Access, Class, ExprKind as A, Loc, Type};
use crate::hir::{Builtin, Expr, ExprKind as E};
use anyhow::{Result, bail, ensure};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub(super) struct ConstEntry {
    pub owner: String,
    pub name: String,
    pub ty: Type,
    pub access: Access,
    pub loc: Loc,
    pub expr: ast::Expr,
}

pub(super) type ConstTable = HashMap<String, Vec<usize>>;

pub(super) fn register_class_consts(
    class: &Class,
    table: &mut ConstTable,
    entries: &mut Vec<ConstEntry>,
) {
    for field in &class.fields {
        if !field.is_const {
            continue;
        }
        let Some(expr) = &field.const_value else {
            continue;
        };
        let id = entries.len();
        entries.push(ConstEntry {
            owner: class.name.clone(),
            name: field.name.clone(),
            ty: field.ty.clone(),
            access: field.access,
            loc: field.loc.clone(),
            expr: expr.clone(),
        });
        table.entry(class.name.clone()).or_default().push(id);
    }
}

pub(super) fn valid_const_type(ty: &Type) -> bool {
    ty.numeric()
        || matches!(
            ty,
            Bool | Char
                | Type::String
                | Type::Enum(_)
                | Type::Class(_)
                | Type::Array(_)
                | Type::Matrix(_)
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_and_evaluate_all(
    entries: &[ConstEntry],
    table: &ConstTable,
    contracts: &interfaces::Contracts,
    layouts: &aggregates::Layouts,
    objects: &objects::Members,
    statics: &objects::StaticTable,
    symbols: &Symbols,
    expansion: &crate::generics::Expansion,
) -> Result<Vec<Expr>> {
    let mut cache: Vec<Option<Expr>> = vec![None; entries.len()];
    let mut visiting: HashSet<usize> = HashSet::new();
    for id in 0..entries.len() {
        eval_field_entry(
            id,
            0,
            entries,
            table,
            contracts,
            layouts,
            objects,
            statics,
            symbols,
            expansion,
            &mut cache,
            &mut visiting,
        )?;
    }
    Ok(cache.into_iter().map(|v| v.unwrap()).collect())
}

#[allow(clippy::too_many_arguments)]
fn eval_field_entry(
    id: usize,
    depth: usize,
    entries: &[ConstEntry],
    table: &ConstTable,
    contracts: &interfaces::Contracts,
    layouts: &aggregates::Layouts,
    objects: &objects::Members,
    statics: &objects::StaticTable,
    symbols: &Symbols,
    expansion: &crate::generics::Expansion,
    cache: &mut [Option<Expr>],
    visiting: &mut HashSet<usize>,
) -> Result<Expr> {
    if let Some(done) = &cache[id] {
        return Ok(done.clone());
    }
    let entry = &entries[id];
    let shown_owner = ast::struct_owner(&entry.owner);
    let shown_owner = shown_owner.as_deref().unwrap_or(&entry.owner);
    ensure!(
        valid_const_type(&entry.ty),
        "{}: error CSXX2009: type '{}' cannot be declared const",
        entry.loc,
        entry.ty
    );
    ensure!(
        visiting.insert(id),
        "{}: error CSXX2009: cyclic constant definition involving '{}.{}'",
        entry.loc,
        shown_owner,
        entry.name
    );
    ensure!(
        depth < 128,
        "{}: error CSXX2009: constant evaluation nesting exceeds 128 levels",
        entry.loc
    );
    let mut env = ConstEnv {
        current_class: &entry.owner,
        entries,
        table,
        evaluated: None,
        cache: Some(cache),
        visiting: Some(visiting),
        local_consts: None,
        contracts,
        layouts,
        objects,
        statics,
        symbols,
        expansion,
    };
    let raw = env.eval_as(&entry.expr, &entry.ty, depth + 1, Overflow::Default)?;
    env.visiting.as_mut().unwrap().remove(&id);
    cache[id] = Some(raw.clone());
    Ok(raw)
}

pub(super) struct ConstEnv<'a, 'b> {
    pub current_class: &'a str,
    pub entries: &'a [ConstEntry],
    pub table: &'a ConstTable,
    pub evaluated: Option<&'a [Expr]>,
    pub cache: Option<&'b mut [Option<Expr>]>,
    pub visiting: Option<&'b mut HashSet<usize>>,
    pub local_consts: Option<&'b [Scope]>,
    pub contracts: &'a interfaces::Contracts,
    pub layouts: &'a aggregates::Layouts<'a>,
    pub objects: &'a objects::Members,
    pub statics: &'a objects::StaticTable,
    pub symbols: &'a Symbols<'a>,
    pub expansion: &'a crate::generics::Expansion,
}

impl ConstEnv<'_, '_> {
    fn same_declaration(&self, class: &str) -> bool {
        let current = self.current_class.split('<').next().unwrap();
        let owner = class.split('<').next().unwrap();
        current == owner
            || current
                .split_once("#lambda")
                .is_some_and(|(context, _)| context == owner)
    }

    fn accessible(&self, access: Access, owner: &str, through: &str) -> bool {
        access.visible()
            || self.same_declaration(owner)
            || (access == Access::Protected
                && self
                    .contracts
                    .chain(self.current_class)
                    .any(|c| c.split('<').next() == owner.split('<').next())
                && self
                    .contracts
                    .chain(through)
                    .any(|c| self.same_declaration(c)))
    }

    fn lookup_const_field(&self, loc: &Loc, owner: &str, name: &str) -> Result<Option<usize>> {
        for decl in self.contracts.chain(owner) {
            if let Some(ids) = self.table.get(decl)
                && let Some(&id) = ids.iter().find(|&&i| self.entries[i].name == name)
            {
                let entry = &self.entries[id];
                let shown = ast::struct_owner(owner);
                let shown = shown.as_deref().unwrap_or(owner);
                ensure!(
                    self.accessible(entry.access, &entry.owner, owner),
                    "{loc}: error CSXX2017: '{shown}.{name}' is private or protected"
                );
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    fn read_const_field(&mut self, id: usize, depth: usize) -> Result<Expr> {
        if let Some(evaluated) = self.evaluated {
            return Ok(evaluated[id].clone());
        }
        let cache = self.cache.take().unwrap();
        let visiting = self.visiting.take().unwrap();
        let res = eval_field_entry(
            id,
            depth,
            self.entries,
            self.table,
            self.contracts,
            self.layouts,
            self.objects,
            self.statics,
            self.symbols,
            self.expansion,
            cache,
            visiting,
        );
        self.cache = Some(cache);
        self.visiting = Some(visiting);
        res
    }

    pub(super) fn eval_as(
        &mut self,
        node: &ast::Expr,
        target: &Type,
        depth: usize,
        mode: Overflow,
    ) -> Result<Expr> {
        let loc = &node.loc;
        ensure!(
            valid_const_type(target),
            "{loc}: error CSXX2009: type '{target}' cannot be declared const"
        );
        if matches!(node.kind, A::Default(None)) {
            return Self::default_const(loc, target);
        }
        let value = self.eval(node, depth, mode)?;
        Self::convert_const(loc, value, target.clone(), mode)
    }

    fn default_const(loc: &Loc, ty: &Type) -> Result<Expr> {
        Ok(match ty {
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
            | Type::Enum(_) => constant(ty.clone(), 0),
            Float | Double => Expr {
                ty: ty.clone(),
                kind: E::Float(0.0),
            },
            Decimal => Expr {
                ty: Decimal,
                kind: E::Decimal([0, 0]),
            },
            Type::String | Type::Class(_) | Type::Array(_) | Type::Matrix(_) => Expr {
                ty: ty.clone(),
                kind: E::Null,
            },
            _ => bail!("{loc}: error CSXX2009: default('{ty}') is not a compile-time constant"),
        })
    }

    fn convert_const(loc: &Loc, value: Expr, target: Type, mode: Overflow) -> Result<Expr> {
        if value.ty == target {
            if matches!(target, Type::Class(_) | Type::Array(_) | Type::Matrix(_))
                && !matches!(value.kind, E::Null)
            {
                bail!(
                    "{loc}: error CSXX2009: a const of reference type '{target}' other than string can only be initialized with null"
                );
            }
            return Ok(value);
        }
        if value.ty == Null {
            if matches!(
                target,
                Type::String | Type::Class(_) | Type::Array(_) | Type::Matrix(_)
            ) {
                return Ok(Expr {
                    ty: target,
                    kind: E::Null,
                });
            }
            bail!("{loc}: error CSXX2003: cannot convert null to '{target}'");
        }
        if enums::zero(&value, &target) {
            return Ok(constant(target, 0));
        }
        if numbers::implicit_constant(&value, &target) {
            let E::Const(n) = value.kind else {
                unreachable!()
            };
            return numbers::narrow(loc, target, numbers::decode(&value.ty, n), mode);
        }
        if widens(&value.ty, &target) {
            return Self::cast_const(loc, value, target, mode);
        }
        bail!(
            "{loc}: error CSXX2003: cannot implicitly convert constant of type '{}' to '{target}'",
            value.ty
        )
    }

    fn cast_const(loc: &Loc, value: Expr, target: Type, mode: Overflow) -> Result<Expr> {
        if value.ty == target {
            return Ok(value);
        }
        if value.ty == Null && target == Type::String {
            return Ok(Expr {
                ty: Type::String,
                kind: E::Null,
            });
        }
        match (&value.ty, &value.kind, &target) {
            (src, E::Const(n), dst)
                if (src.integral() || *src == Char || matches!(src, Type::Enum(_)))
                    && (dst.integral() || *dst == Char || matches!(dst, Type::Enum(_))) =>
            {
                let src_base = match src {
                    Type::Enum(d) => d.underlying(),
                    other => other.clone(),
                };
                let decoded = numbers::decode(&src_base, *n);
                match &target {
                    Type::Enum(d) => {
                        let narrowed = numbers::narrow(loc, d.underlying(), decoded, mode)?;
                        let E::Const(v) = narrowed.kind else {
                            unreachable!()
                        };
                        Ok(constant(target, v))
                    }
                    _ => numbers::narrow(loc, target, decoded, mode),
                }
            }
            (src, E::Const(n), Float | Double)
                if src.integral() || *src == Char || matches!(src, Type::Enum(_)) =>
            {
                let src_base = match src {
                    Type::Enum(d) => d.underlying(),
                    other => other.clone(),
                };
                let decoded = numbers::decode(&src_base, *n);
                let f = if target == Float {
                    f64::from(decoded as f32)
                } else {
                    decoded as f64
                };
                Ok(Expr {
                    ty: target,
                    kind: E::Float(f),
                })
            }
            (src, E::Const(n), Decimal)
                if src.integral() || *src == Char || matches!(src, Type::Enum(_)) =>
            {
                let src_base = match src {
                    Type::Enum(d) => d.underlying(),
                    other => other.clone(),
                };
                let decoded = numbers::decode(&src_base, *n);
                numbers::decimal(loc, &format!("{decoded}m"))
            }
            (Float | Double, E::Float(f), Float | Double) => {
                let v = if target == Float {
                    f64::from(*f as f32)
                } else {
                    *f
                };
                Ok(Expr {
                    ty: target,
                    kind: E::Float(v),
                })
            }
            (Float | Double, E::Float(f), dst)
                if dst.integral() || *dst == Char || matches!(dst, Type::Enum(_)) =>
            {
                let dst_base = match &target {
                    Type::Enum(d) => d.underlying(),
                    other => other.clone(),
                };
                let narrowed = numbers::float_cast(loc, dst_base, *f, mode)?;
                let E::Const(v) = narrowed.kind else {
                    unreachable!()
                };
                Ok(constant(target, v))
            }
            _ => bail!(
                "{loc}: error CSXX2009: unsupported compile-time constant conversion from '{}' to '{target}'",
                value.ty
            ),
        }
    }

    pub(super) fn eval(&mut self, node: &ast::Expr, depth: usize, mode: Overflow) -> Result<Expr> {
        let loc = &node.loc;
        ensure!(
            depth < 128,
            "{loc}: error CSXX2009: constant evaluation nesting exceeds 128 levels"
        );
        match &node.kind {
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
            A::Integer(text) => numbers::literal(loc, text, false),
            A::Float(text) => numbers::real(loc, text),
            A::Decimal(text) => numbers::decimal(loc, text),
            A::Bool(b) => Ok(constant(Bool, i64::from(*b))),
            A::String(s) => Ok(Expr {
                ty: Type::String,
                kind: E::String(s.clone()),
            }),
            A::Null => Ok(Expr {
                ty: Null,
                kind: E::Null,
            }),
            A::Default(Some(ty)) => Self::default_const(loc, ty),
            A::Default(None) => {
                bail!("{loc}: error CSXX1002: default needs a target type here. Use default(T)")
            }
            A::NameOf(_, simple) => Ok(Expr {
                ty: Type::String,
                kind: E::String(simple.clone()),
            }),
            A::SizeOf(ty) => {
                let Some(bytes) = Checker::predefined_sizeof(ty) else {
                    bail!(
                        "{loc}: error CSXX2009: sizeof('{ty}') is not a compile-time constant; only predefined scalar types have constant sizeof"
                    );
                };
                Ok(constant(Int, bytes))
            }
            A::Group(inner) => self.eval(inner, depth + 1, mode),
            A::Unary(op, inner) if matches!(op.as_str(), "checked" | "unchecked") => {
                self.eval(inner, depth + 1, Overflow::explicit(op == "checked"))
            }
            A::As(..) => {
                bail!("{loc}: error CSXX2009: 'as' conversions are not compile-time constants")
            }
            A::Cast(ty, inner) => {
                let v = self.eval(inner, depth + 1, mode)?;
                Self::cast_const(loc, v, ty.clone(), mode)
            }
            A::Name(name) => {
                if let Some(scopes) = self.local_consts {
                    for scope in scopes.iter().rev() {
                        if let Some(val) = scope.consts.get(name) {
                            return Ok(val.clone());
                        }
                        if scope.slots.contains_key(name) {
                            bail!(
                                "{loc}: error CSXX2009: '{name}' is a variable, not a compile-time constant"
                            );
                        }
                    }
                }
                if !self.current_class.is_empty()
                    && let Some(id) = self.lookup_const_field(loc, self.current_class, name)?
                {
                    return self.read_const_field(id, depth + 1);
                }
                bail!("{loc}: error CSXX2009: '{name}' is not a compile-time constant")
            }
            A::Member(base, member) => {
                if let A::TypeName(ty) = &base.kind {
                    if let Type::Enum(def) = ty
                        && let Some((_, v)) = def.members.iter().find(|(n, _)| n == member)
                    {
                        return Ok(constant(ty.clone(), *v));
                    }
                    if *ty == Type::String && member == "Empty" {
                        return Ok(Expr {
                            ty: Type::String,
                            kind: E::String(String::new()),
                        });
                    }
                    let table;
                    let owner = match ty {
                        Type::Class(c) => Some(c.as_str()),
                        Type::Struct(s) => {
                            table = ast::struct_members(s);
                            Some(if self.table.contains_key(&table) {
                                table.as_str()
                            } else {
                                s.as_str()
                            })
                        }
                        _ => None,
                    };
                    if let Some(owner) = owner
                        && let Some(id) = self.lookup_const_field(loc, owner, member)?
                    {
                        return self.read_const_field(id, depth + 1);
                    }
                }
                bail!("{loc}: error CSXX2009: '{member}' is not a compile-time constant")
            }
            A::Unary(op, arg) => {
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
                let mut val = self.eval(arg, depth + 1, mode)?;
                if val.ty.narrow_promoted() && matches!(op.as_str(), "+" | "-" | "~") {
                    val = Self::cast_const(loc, val, Int, mode)?;
                }
                if op == "-" && val.ty == UInt {
                    val = Self::cast_const(loc, val, Long, mode)?;
                }
                match (op.as_str(), &val.ty, &val.kind) {
                    ("+", t, _) if t.numeric() => Ok(val),
                    ("-", Float | Double, E::Float(f)) => Ok(Expr {
                        ty: val.ty,
                        kind: E::Float(-*f),
                    }),
                    ("-", Decimal, E::Decimal([lo, hi])) => Ok(Expr {
                        ty: Decimal,
                        kind: E::Decimal([*lo, *hi ^ (1u64 << 63)]),
                    }),
                    ("-" | "~", t, E::Const(n)) if t.integral() && (op != "-" || *t != ULong) => {
                        numbers::unary(loc, t.clone(), op, *n, mode)
                    }
                    ("~", Type::Enum(def), E::Const(n)) => {
                        let res =
                            numbers::unary(loc, def.underlying(), "~", *n, Overflow::Unchecked)?;
                        let E::Const(v) = res.kind else {
                            unreachable!()
                        };
                        Ok(constant(val.ty, v))
                    }
                    ("!", Bool, E::Const(n)) => Ok(constant(Bool, i64::from(*n == 0))),
                    _ => bail!("{loc}: error CSXX2009: invalid constant unary operation '{op}'"),
                }
            }
            A::Choice(cond, yes, no) => {
                let c = self.eval_as(cond, &Bool, depth + 1, mode)?;
                let E::Const(flag) = c.kind else {
                    bail!(
                        "{loc}: error CSXX2009: conditional constant test must be a bool constant"
                    );
                };
                // Evaluate both branches if possible to infer common type, or short-circuit value.
                let branch = if flag != 0 { yes } else { no };
                let chosen = self.eval(branch, depth + 1, mode)?;
                let other_node = if flag != 0 { no } else { yes };
                if let Ok(other) = self.eval(other_node, depth + 1, Overflow::Unchecked) {
                    if chosen.ty == Null && other.ty != Null {
                        return Self::convert_const(loc, chosen, other.ty, mode);
                    }
                    if widens(&chosen.ty, &other.ty) {
                        return Self::cast_const(loc, chosen, other.ty, mode);
                    }
                }
                Ok(chosen)
            }
            A::Binary(op, lhs, rhs) => {
                if op == "&&" || op == "||" {
                    let l = self.eval_as(lhs, &Bool, depth + 1, mode)?;
                    let E::Const(lv) = l.kind else { unreachable!() };
                    if op == "&&" && lv == 0 {
                        return Ok(constant(Bool, 0));
                    }
                    if op == "||" && lv != 0 {
                        return Ok(constant(Bool, 1));
                    }
                    return self.eval_as(rhs, &Bool, depth + 1, mode);
                }
                if op == "??" {
                    let l = self.eval(lhs, depth + 1, mode)?;
                    if matches!(l.kind, E::Null) {
                        return self.eval(rhs, depth + 1, mode);
                    }
                    return Ok(l);
                }
                let l = self.eval(lhs, depth + 1, mode)?;
                let r = self.eval(rhs, depth + 1, mode)?;
                if op == "+" && (l.ty == Type::String || r.ty == Type::String) {
                    ensure!(
                        matches!(l.ty, Type::String | Null) && matches!(r.ty, Type::String | Null),
                        "{loc}: error CSXX2009: constant string concatenation requires string constants"
                    );
                    let ls = match &l.kind {
                        E::String(s) => s.as_str(),
                        E::Null => "",
                        _ => bail!("{loc}: error CSXX2009: expected a constant string"),
                    };
                    let rs = match &r.kind {
                        E::String(s) => s.as_str(),
                        E::Null => "",
                        _ => bail!("{loc}: error CSXX2009: expected a constant string"),
                    };
                    return Ok(Expr {
                        ty: Type::String,
                        kind: E::String(format!("{ls}{rs}")),
                    });
                }
                if matches!(op.as_str(), "==" | "!=")
                    && matches!(l.ty, Type::String | Null)
                    && matches!(r.ty, Type::String | Null)
                {
                    let eq = match (&l.kind, &r.kind) {
                        (E::Null, E::Null) => true,
                        (E::String(a), E::String(b)) => a == b,
                        _ => false,
                    };
                    return Ok(constant(Bool, i64::from(if op == "==" { eq } else { !eq })));
                }
                if l.ty.floating() || r.ty.floating() {
                    let target_ty = if l.ty == Double || r.ty == Double {
                        Double
                    } else {
                        Float
                    };
                    let lf = match Self::cast_const(loc, l, target_ty.clone(), mode)?.kind {
                        E::Float(v) => v,
                        _ => unreachable!(),
                    };
                    let rf = match Self::cast_const(loc, r, target_ty.clone(), mode)?.kind {
                        E::Float(v) => v,
                        _ => unreachable!(),
                    };
                    return match op.as_str() {
                        "==" => Ok(constant(Bool, i64::from(lf == rf))),
                        "!=" => Ok(constant(Bool, i64::from(lf != rf))),
                        "<" => Ok(constant(Bool, i64::from(lf < rf))),
                        "<=" => Ok(constant(Bool, i64::from(lf <= rf))),
                        ">" => Ok(constant(Bool, i64::from(lf > rf))),
                        ">=" => Ok(constant(Bool, i64::from(lf >= rf))),
                        "+" | "-" | "*" | "/" | "%" => {
                            let res = match op.as_str() {
                                "+" => lf + rf,
                                "-" => lf - rf,
                                "*" => lf * rf,
                                "/" => lf / rf,
                                _ => lf % rf,
                            };
                            let v = if target_ty == Float {
                                f64::from(res as f32)
                            } else {
                                res
                            };
                            Ok(Expr {
                                ty: target_ty,
                                kind: E::Float(v),
                            })
                        }
                        _ => bail!(
                            "{loc}: error CSXX2009: invalid floating-point constant operator '{op}'"
                        ),
                    };
                }
                let folded = binary_with(loc, op, l, r, mode)?;
                ensure!(
                    matches!(
                        folded.kind,
                        E::Const(_) | E::Float(_) | E::Decimal(_) | E::String(_) | E::Null
                    ),
                    "{loc}: error CSXX2009: expression could not be folded to a compile-time constant"
                );
                Ok(folded)
            }
            _ => bail!("{loc}: error CSXX2009: expression is not a compile-time constant"),
        }
    }
}

#[allow(dead_code)]
fn _keep_builtin_import() -> Builtin {
    Builtin::DefaultValue
}
