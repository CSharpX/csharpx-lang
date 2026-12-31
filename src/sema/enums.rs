//! Native enums are nominal scalars. Members are evaluated in the underlying
//! integral type so existing constant overflow and promotion rules apply.
use super::*;
use crate::{
    ast::{EnumDecl, EnumType},
    hir::Builtin,
};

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
        repr: decl.repr,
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
        let base = self.decl.repr.ty();
        let n = if let Some(expr) = expr {
            let result = Self::eval(Some(self), expr, depth + 1, Overflow::Default)?;
            ensure!(
                result.ty == base
                    || widens(&result.ty, &base)
                    || numbers::implicit_constant(&result, &base),
                "{}: error CSXX2003: cannot convert '{}' to the underlying type '{base}' in enum member '{name}'",
                expr.loc,
                result.ty
            );
            scalar(result)
        } else if i == 0 {
            0
        } else {
            // u64 constants are stored as i64 bits. Increment the decoded
            // value so crossing the sign bit and overflowing are distinct.
            let previous = self.member(i - 1, depth + 1)?;
            let next = numbers::decode(&base, previous) + 1;
            scalar(
                numbers::narrow(loc, base.clone(), next, Overflow::Default).map_err(|_| {
                    anyhow!("{loc}: error CSXX2009: enum member '{name}' overflows {base}")
                })?,
            )
        };
        self.visiting[i] = false;
        self.values[i] = Some(n);
        Ok(n)
    }

    fn eval(
        mut scope: Option<&mut Self>,
        node: &ast::Expr,
        depth: usize,
        mode: Overflow,
    ) -> Result<Expr> {
        let loc = &node.loc;
        ensure!(
            depth < 128,
            "{loc}: error CSXX2009: enum constant nesting exceeds 128 levels"
        );
        match &node.kind {
            A::ScalarConstant(ty, n) => Ok(constant(ty.clone(), *n)),
            A::Unary(op, inner) if matches!(op.as_str(), "checked" | "unchecked") => {
                Self::eval(scope, inner, depth + 1, Overflow::explicit(op == "checked"))
            }
            A::Integer(text) => numbers::literal(loc, text, false),
            A::Group(inner) => Self::eval(scope, inner, depth + 1, mode),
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
                Ok(constant(context.decl.repr.ty(), n))
            }
            A::Unary(op, inner) if op == "+" => Self::eval(scope, inner, depth + 1, mode),
            A::Unary(op, inner) if matches!(op.as_str(), "-" | "~") => {
                if op == "-"
                    && let A::Integer(text) = &inner.kind
                {
                    return numbers::literal(loc, text, true);
                }
                let value = promote_narrow(loc, Self::eval(scope, inner, depth + 1, mode)?)?;
                let ty = if op == "-" && value.ty == UInt {
                    Long
                } else {
                    value.ty.clone()
                };
                ensure!(
                    op != "-" || ty != ULong,
                    "{loc}: error CSXX2007: cannot apply '-' to 'ulong'"
                );
                numbers::unary(loc, ty, op, scalar(value), mode)
            }
            A::Binary(op, a, b)
                if matches!(
                    op.as_str(),
                    "+" | "-" | "*" | "/" | "%" | "<<" | ">>" | ">>>" | "|" | "&" | "^"
                ) =>
            {
                let a = Self::eval(scope.as_deref_mut(), a, depth + 1, mode)?;
                let b = Self::eval(scope, b, depth + 1, mode)?;
                super::binary_with(loc, op, a, b, mode)
            }
            A::Cast(
                ty @ (Char | SByte | Byte | Short | UShort | Int | UInt | Long | ULong),
                value,
            ) => cast(
                loc,
                Self::eval(scope, value, depth + 1, mode)?,
                ty.clone(),
                mode,
            ),
            _ => bail!("{loc}: error CSXX2009: expected an integral constant enum initializer"),
        }
    }
}

// Collection overloads need the binder's folding and overflow rules before
// choosing a byte target. Names here have no enclosing enum to resolve.
pub(crate) fn fits_byte(expr: &ast::Expr) -> bool {
    matches!(expr.kind, A::Default(_))
        || Constants::eval(None, expr, 0, Overflow::Default)
            .is_ok_and(|value| byte_constant(&value))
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

pub(crate) fn constant_operand(expr: &ast::Expr) -> Option<Expr> {
    Constants::eval(None, expr, 0, Overflow::Default).ok()
}

fn underlying(ty: &Type) -> Option<Type> {
    match ty {
        Char | SByte | Byte | Short | UShort | Int | UInt | Long | ULong => Some(ty.clone()),
        Type::Enum(def) => Some(def.underlying()),
        _ => None,
    }
}

pub(super) fn cast(loc: &Loc, value: Expr, ty: Type, mode: Overflow) -> Result<Expr> {
    if value.ty == ty {
        return Ok(value);
    }
    if (ty.reduced_float() && value.ty == Float)
        || (value.ty.reduced_float() && ty == Float)
        || (ty == Type::Half && value.ty == Double)
    {
        return Ok(Expr {
            ty,
            kind: E::Builtin(Builtin::NumericCast, vec![value]),
        });
    }
    // System.Half uses float as an exact intermediate for every outgoing
    // scalar conversion. Reuse the existing checked/unchecked cast rules.
    // The direct double -> Half case above must round exactly once.
    if (value.ty.reduced_float() && (ty.numeric() || ty == Char || ty.reduced_float()))
        || (ty.reduced_float() && (value.ty.numeric() || value.ty == Char))
    {
        let wide = cast(loc, value, Float, mode)?;
        return cast(loc, wide, ty, mode);
    }
    if ty == Decimal {
        if widens(&value.ty, &Decimal) {
            return convert(loc, value, Decimal);
        }
        if value.ty.floating() || matches!(value.ty, Type::Enum(_)) {
            let src = if let Type::Enum(def) = &value.ty {
                Expr {
                    ty: def.underlying(),
                    kind: E::Builtin(Builtin::NumericCast, vec![value]),
                }
            } else {
                value
            };
            let op = if mode == Overflow::Unchecked {
                Builtin::NumericCast
            } else {
                Builtin::CheckedNumericCast
            };
            return Ok(Expr {
                ty: Decimal,
                kind: E::Builtin(op, vec![src]),
            });
        }
    }
    if value.ty == Decimal {
        let op = if mode == Overflow::Unchecked {
            Builtin::NumericCast
        } else {
            Builtin::CheckedNumericCast
        };
        if let Type::Enum(def) = &ty {
            let mid = Expr {
                ty: def.underlying(),
                kind: E::Builtin(op, vec![value]),
            };
            return Ok(Expr {
                ty,
                kind: E::Builtin(Builtin::NumericCast, vec![mid]),
            });
        }
        if ty.numeric() || ty == Char {
            return Ok(Expr {
                ty,
                kind: E::Builtin(op, vec![value]),
            });
        }
    }
    if ty.floating() && (value.ty.numeric() || value.ty == Char) {
        if ty == Float && value.ty == Double {
            return Ok(Expr {
                ty,
                kind: E::Builtin(Builtin::NumericCast, vec![value]),
            });
        }
        return convert(loc, value, ty);
    }
    if value.ty.floating() && (ty.integral() || ty == Char) {
        if let Some(n) = numbers::real_constant(&value) {
            return numbers::float_cast(loc, ty, n, mode);
        }
    } else {
        let (Some(source), Some(_)) = (underlying(&value.ty), underlying(&ty)) else {
            bail!(
                "{loc}: error CSXX1002: unsupported cast from '{}' to '{ty}', casts support numeric values and enum conversions",
                value.ty
            )
        };
        if let E::Const(n) = value.kind {
            return numbers::narrow(loc, ty, numbers::decode(&source, n), mode);
        }
    }
    let op = if mode == Overflow::Checked {
        Builtin::CheckedNumericCast
    } else {
        Builtin::NumericCast
    };
    Ok(Expr {
        ty,
        kind: E::Builtin(op, vec![value]),
    })
}

pub(super) fn binary(
    loc: &Loc,
    op: &str,
    mut lhs: Expr,
    mut rhs: Expr,
    mode: Overflow,
) -> Result<Expr> {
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
        let mut folded = numbers::fold(loc, &base, op, *a, *b, mode)?;
        folded.ty = result;
        return Ok(folded);
    }
    Ok(Expr {
        ty: result,
        kind: E::Binary(mode.operator(op, &base), Box::new(lhs), Box::new(rhs)),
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
                if let Some(lbl) = arg.label.as_deref() {
                    ensure!(
                        matches!(lbl, "flag" | "mask"),
                        "{}: error CSXX2008: 'Enum.HasFlag' has no parameter named '{lbl}'",
                        arg.loc
                    );
                }
                let mask = self.value_as(arg, receiver.ty.clone())?;
                Ok(Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::HasFlag, vec![receiver, mask]),
                })
            }
            _ => bail!(
                "{loc}: error CSXX2008: enum values support ToString(), Equals(value), GetHashCode() and HasFlag(mask)"
            ),
        }
    }
}
