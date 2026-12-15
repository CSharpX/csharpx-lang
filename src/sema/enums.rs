//! Native enums are nominal scalars. Members are evaluated in the underlying
//! integral type so existing constant overflow and promotion rules apply.
use super::*;
use crate::{
    ast::{EnumDecl, EnumType},
    hir::Builtin,
};

impl EnumType {
    pub(crate) fn underlying(&self) -> Type {
        if self.wide { Long } else { Int }
    }
}

struct Constants<'a> {
    decl: &'a EnumDecl,
    names: HashMap<&'a str, usize>,
    values: Vec<Option<i64>>,
    visiting: Vec<bool>,
}

pub(crate) fn define(decl: &EnumDecl) -> Result<Type> {
    let mut names = HashMap::new();
    for (i, (loc, name, _)) in decl.members.iter().enumerate() {
        ensure!(
            name != "value__" && names.insert(name.as_str(), i).is_none(),
            "{loc}: error CSXX2002: conflicting enum member '{name}'"
        );
    }
    let count = decl.members.len();
    let mut constants = Constants {
        decl,
        names,
        values: vec![None; count],
        visiting: vec![false; count],
    };
    let mut members = Vec::with_capacity(count);
    for (i, (_, name, _)) in decl.members.iter().enumerate() {
        members.push((name.clone(), constants.member(i, 0)?));
    }
    Ok(Type::Enum(std::sync::Arc::new(EnumType {
        name: decl.name.clone(),
        wide: decl.wide,
        flags: decl.flags,
        members,
    })))
}

impl Constants<'_> {
    fn member(&mut self, i: usize, depth: usize) -> Result<i64> {
        if let Some(n) = self.values[i] {
            return Ok(n);
        }
        let (loc, name, expr) = &self.decl.members[i];
        ensure!(
            !self.visiting[i],
            "{loc}: error CSXX2009: cyclic enum constant '{name}'"
        );
        ensure!(
            depth < 128,
            "{loc}: error CSXX2009: enum constant nesting exceeds 128 levels"
        );
        self.visiting[i] = true;
        let n = if let Some(expr) = expr {
            let result = Self::eval(Some(self), expr, depth + 1)?;
            ensure!(
                self.decl.wide || matches!(result.ty, Byte | Int),
                "{}: error CSXX2003: cannot convert '{}' to 'int' in enum member '{name}'",
                expr.loc,
                result.ty
            );
            scalar(result)
        } else if i == 0 {
            0
        } else {
            self.member(i - 1, depth + 1)?
                .checked_add(1)
                .ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2009: enum member '{name}' overflows long")
                })?
        };
        ensure!(
            self.decl.wide || i32::try_from(n).is_ok(),
            "{loc}: error CSXX2009: enum member '{name}' overflows int"
        );
        self.visiting[i] = false;
        self.values[i] = Some(n);
        Ok(n)
    }

    fn eval(mut scope: Option<&mut Self>, node: &ast::Expr, depth: usize) -> Result<Expr> {
        let loc = &node.loc;
        ensure!(
            depth < 128,
            "{loc}: error CSXX2009: enum constant nesting exceeds 128 levels"
        );
        match &node.kind {
            A::Integer(text) => numbers::literal(loc, text, false),
            A::Group(inner) => Self::eval(scope, inner, depth + 1),
            A::Name(name) | A::Member(_, name) => {
                let context =
                    scope.ok_or_else(|| anyhow!("{loc}: expected an integral constant"))?;
                if let A::Member(owner, _) = &node.kind {
                    ensure!(
                        matches!(&owner.kind,A::Name(ty) if context.decl.name.rsplit('.').next()==Some(ty.as_str())),
                        "{loc}: error CSXX1002: use a member of the current enum in an initializer"
                    );
                }
                let i = context.names.get(name.as_str()).copied().ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2005: unknown enum constant '{name}'")
                })?;
                let n = context.member(i, depth + 1)?;
                Ok(constant(if context.decl.wide { Long } else { Int }, n))
            }
            A::Unary(op, inner) if op == "+" => Self::eval(scope, inner, depth + 1),
            A::Unary(op, inner) if matches!(op.as_str(), "-" | "~") => {
                if op == "-"
                    && let A::Integer(text) = &inner.kind
                {
                    return numbers::literal(loc, text, true);
                }
                let value = promote_byte(loc, Self::eval(scope, inner, depth + 1)?)?;
                numbers::unary(loc, value.ty.clone(), op, scalar(value))
            }
            A::Binary(op, a, b)
                if matches!(
                    op.as_str(),
                    "+" | "-" | "*" | "/" | "%" | "<<" | ">>" | ">>>" | "|" | "&" | "^"
                ) =>
            {
                let a = Self::eval(scope.as_deref_mut(), a, depth + 1)?;
                let b = Self::eval(scope, b, depth + 1)?;
                super::binary(loc, op, a, b)
            }
            A::Cast(ty @ (Byte | Int | Long), value) => {
                cast(loc, Self::eval(scope, value, depth + 1)?, ty.clone())
            }
            _ => bail!("{loc}: error CSXX2009: expected an integral constant enum initializer"),
        }
    }
}

// Collection overloads need the binder's folding and overflow rules before
// choosing a byte target. Names here have no enclosing enum to resolve.
pub(crate) fn fits_byte(expr: &ast::Expr) -> bool {
    matches!(expr.kind, A::Default(_))
        || Constants::eval(None, expr, 0).is_ok_and(|value| byte_constant(&value))
}

fn scalar(value: Expr) -> i64 {
    let E::Const(n) = value.kind else {
        unreachable!("enum constants fold during evaluation")
    };
    n
}

pub(super) fn zero(value: &Expr, target: &Type) -> bool {
    matches!(target, Type::Enum(_)) && value.ty.integral() && matches!(value.kind, E::Const(0))
}

fn underlying(ty: &Type) -> Option<Type> {
    match ty {
        Byte | Int | Long => Some(ty.clone()),
        Type::Enum(def) => Some(def.underlying()),
        _ => None,
    }
}

pub(super) fn cast(loc: &Loc, value: Expr, ty: Type) -> Result<Expr> {
    if ty.floating() && value.ty.numeric() {
        if ty == Float && value.ty == Double {
            return Ok(Expr {
                ty,
                kind: E::Builtin(Builtin::NumericCast, vec![value]),
            });
        }
        return convert(loc, value, ty);
    }
    let (Some(_), Some(target)) = (underlying(&value.ty), underlying(&ty)) else {
        bail!(
            "{loc}: error CSXX1002: casts support byte, int, long and enums, or numeric values to float and double, found '{}' to '{ty}'",
            value.ty
        )
    };
    if let E::Const(n) = value.kind {
        ensure!(
            target == Long
                || (target == Int && i32::try_from(n).is_ok())
                || (target == Byte && u8::try_from(n).is_ok()),
            "{loc}: error CSXX2009: constant '{n}' overflows '{ty}'"
        );
        return Ok(constant(ty, n));
    }
    Ok(Expr {
        ty,
        kind: E::Builtin(Builtin::NumericCast, vec![value]),
    })
}

pub(super) fn binary(loc: &Loc, op: &str, mut lhs: Expr, mut rhs: Expr) -> Result<Expr> {
    let ty = if matches!(lhs.ty, Type::Enum(_)) {
        lhs.ty.clone()
    } else {
        rhs.ty.clone()
    };
    let Type::Enum(def) = &ty else { unreachable!() };
    let base = def.underlying();
    let result = match op {
        "&" | "|" | "^" | "==" | "!=" | "<" | ">" | "<=" | ">=" => {
            lhs = convert(loc, lhs, ty.clone())?;
            rhs = convert(loc, rhs, ty.clone())?;
            if matches!(op, "&" | "|" | "^") {
                ty
            } else {
                Bool
            }
        }
        "-" if lhs.ty == ty && rhs.ty == ty => base.clone(),
        "+" | "-" if lhs.ty == ty && rhs.ty.integral() => {
            rhs = convert(loc, rhs, base.clone())?;
            ty
        }
        "+" if lhs.ty.integral() && rhs.ty == ty => {
            lhs = convert(loc, lhs, base.clone())?;
            ty
        }
        _ => bail!(
            "{loc}: error CSXX2007: cannot apply '{op}' to '{}' and '{}'",
            lhs.ty,
            rhs.ty
        ),
    };
    if let (E::Const(a), E::Const(b)) = (&lhs.kind, &rhs.kind) {
        let mut folded = numbers::fold(loc, if result == Bool { Bool } else { base }, op, *a, *b)?;
        folded.ty = result;
        return Ok(folded);
    }
    Ok(Expr {
        ty: result,
        kind: E::Binary(op.into(), Box::new(lhs), Box::new(rhs)),
    })
}

impl Checker<'_> {
    pub(super) fn enum_method(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        match (name, args) {
            ("ToString", []) => Ok(Expr {
                ty: Type::String,
                kind: E::Builtin(Builtin::ScalarText, vec![receiver]),
            }),
            ("HasFlag", [arg]) => {
                let mask = self.value_as(arg, receiver.ty.clone())?;
                Ok(Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::HasFlag, vec![receiver, mask]),
                })
            }
            _ => bail!("{loc}: error CSXX2008: enum values support ToString() and HasFlag(mask)"),
        }
    }
}
