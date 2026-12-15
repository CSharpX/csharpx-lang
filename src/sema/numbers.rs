//! C# integral promotion, literal classification and compile-time arithmetic.
//! HIR stores integer bits in i64. UInt is zero-extended. Decode ULong before
//! comparing, dividing or checking the range of a conversion.
use super::{Bool, Byte, Double, E, Expr, Float, Int, Loc, Long, Type, UInt, ULong, constant};
use anyhow::{Result, anyhow, bail, ensure};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Overflow {
    Default,
    Checked,
    Unchecked,
}

impl Overflow {
    pub fn explicit(checked: bool) -> Self {
        if checked {
            Self::Checked
        } else {
            Self::Unchecked
        }
    }

    pub fn operator(self, op: &str, ty: &Type) -> String {
        if self == Self::Checked
            && (ty == &Byte
                || ((ty.integral() || matches!(ty, Type::Enum(_)))
                    && matches!(op, "+" | "-" | "*")))
        {
            format!("checked{op}")
        } else {
            op.to_owned()
        }
    }
}

pub(crate) fn literal(loc: &Loc, text: &str, negative: bool) -> Result<Expr> {
    let raw = text.replace('_', "").to_ascii_lowercase();
    let digits = raw.trim_end_matches(['u', 'l']);
    let suffix = &raw[digits.len()..];
    let (radix, digits) = if let Some(d) = digits.strip_prefix("0x") {
        (16, d)
    } else if let Some(d) = digits.strip_prefix("0b") {
        (2, d)
    } else {
        (10, digits)
    };
    let n = u64::from_str_radix(digits, radix).map_err(|_| {
        anyhow!("{loc}: error CSXX2009: integer literal '{text}' exceeds the ulong range")
    })?;
    // The two signed minima require unary minus directly on the literal.
    if negative && suffix.is_empty() && n == 1 << 31 {
        return Ok(constant(Int, i32::MIN.into()));
    }
    if negative && matches!(suffix, "" | "l") && n == 1 << 63 {
        return Ok(constant(Long, i64::MIN));
    }
    let ty = match suffix {
        "" if n <= i32::MAX as u64 => Int,
        "" | "u" if n <= u32::MAX as u64 => UInt,
        "" | "l" if n <= i64::MAX as u64 => Long,
        "" | "l" | "u" | "ul" | "lu" => ULong,
        _ => bail!("{loc}: error CSXX2009: invalid integer suffix in '{text}'"),
    };
    if negative {
        ensure!(
            ty != ULong,
            "{loc}: error CSXX2007: cannot apply '-' to 'ulong'"
        );
        return Ok(constant(if ty == UInt { Long } else { ty }, -(n as i64)));
    }
    Ok(constant(ty, n as i64))
}

pub(super) fn decode(ty: &Type, bits: i64) -> i128 {
    if ty == &ULong {
        i128::from(bits as u64)
    } else {
        i128::from(bits)
    }
}

// Sign extend, or retain the low bits for an unsigned result.
fn normalize(ty: &Type, n: i128) -> i128 {
    let width = ty.integer_width();
    let shift = 128 - width;
    if ty.unsigned() || ty == &Bool {
        n & ((1i128 << width) - 1)
    } else {
        (n << shift) >> shift
    }
}

pub(super) fn narrow(loc: &Loc, ty: Type, n: i128, mode: Overflow) -> Result<Expr> {
    let value = normalize(&ty, n);
    ensure!(
        mode == Overflow::Unchecked || n == value,
        "{loc}: error CSXX2009: constant '{n}' overflows '{ty}'"
    );
    Ok(constant(ty, value as i64))
}

// Only evaluate pure floating expressions here. Keep their normal LLVM
// lowering for other uses and honor single precision at every intermediate.
pub(super) fn real_constant(value: &Expr) -> Option<f64> {
    use crate::hir::Builtin;
    let n = match &value.kind {
        E::Float(n) => *n,
        E::Widen(v) if v.ty.integral() => {
            let E::Const(bits) = v.kind else { return None };
            let n = decode(&v.ty, bits);
            return Some(if value.ty == Float {
                (n as f32).into()
            } else {
                n as f64
            });
        }
        E::Widen(v) => real_constant(v)?,
        E::Builtin(Builtin::NumericCast, args) => real_constant(args.first()?)?,
        E::Unary(op, v) if op == "-" => -real_constant(v)?,
        E::Binary(op, a, b) => {
            let (a, b) = (real_constant(a)?, real_constant(b)?);
            match op.as_str() {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" if value.ty == Float => f64::from((a as f32) / (b as f32)),
                "/" => a / b,
                "%" => a % b,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(if value.ty == Float {
        (n as f32).into()
    } else {
        n
    })
}

pub(super) fn float_cast(loc: &Loc, ty: Type, n: f64, mode: Overflow) -> Result<Expr> {
    ensure!(
        mode == Overflow::Unchecked || n.is_finite(),
        "{loc}: error CSXX2009: constant '{n}' overflows '{ty}'"
    );
    let int = n.trunc() as i128;
    if mode == Overflow::Unchecked && normalize(&ty, int) != int {
        // Roslyn folds out-of-range unchecked floating constants to zero.
        return Ok(constant(ty, 0));
    }
    narrow(loc, ty, int, mode)
}

pub(crate) fn implicit_constant(value: &Expr, ty: &Type) -> bool {
    matches!((&value.ty, ty), (Int, Byte | UInt | ULong) | (Long, ULong))
        && matches!(value.kind, E::Const(n) if normalize(ty, n.into()) == i128::from(n))
}

pub(super) fn promotion(a: &Expr, b: &Expr) -> Option<Type> {
    for ty in [Double, Float, ULong, Long, UInt] {
        let other = if a.ty == ty {
            b
        } else if b.ty == ty {
            a
        } else {
            continue;
        };
        return match (ty, &other.ty) {
            (ULong, Int | Long) if !implicit_constant(other, &ULong) => None,
            (UInt, Int) if !implicit_constant(other, &UInt) => Some(Long),
            (ty, _) => Some(ty),
        };
    }
    Some(Int)
}

pub(super) fn unary(loc: &Loc, ty: Type, op: &str, n: i64, mode: Overflow) -> Result<Expr> {
    let n = decode(&ty, n);
    match op {
        "-" => narrow(loc, ty, -n, mode),
        "~" => narrow(loc, ty, !n, Overflow::Unchecked),
        "!" => Ok(constant(Bool, i64::from(n == 0))),
        _ => unreachable!(),
    }
}

pub(super) fn fold(
    loc: &Loc,
    operand: &Type,
    op: &str,
    a: i64,
    b: i64,
    mode: Overflow,
) -> Result<Expr> {
    let a = decode(operand, a);
    let b = decode(operand, b);
    ensure!(
        !matches!(op, "/" | "%") || b != 0,
        "{loc}: error CSXX2009: division by constant zero"
    );
    let boolean = |answer: bool| Ok(constant(Bool, i64::from(answer)));
    let ty = operand.clone();
    let value = match op {
        "==" => return boolean(a == b),
        "!=" => return boolean(a != b),
        "<" => return boolean(a < b),
        "<=" => return boolean(a <= b),
        ">" => return boolean(a > b),
        ">=" => return boolean(a >= b),
        "+" => a + b,
        "-" => a - b,
        "*" => {
            // Even u64::MAX squared fits u128. Its high bit already means
            // overflow in every supported type. Unchecked keeps the low bits.
            if mode == Overflow::Unchecked {
                a.wrapping_mul(b)
            } else {
                a.checked_mul(b)
                    .ok_or_else(|| anyhow!("{loc}: error CSXX2009: constant '{ty}' overflow"))?
            }
        }
        "/" => a / b,
        "%" => a % b,
        "&" | "&&" => a & b,
        "|" | "||" => a | b,
        "^" => a ^ b,
        "<<" | ">>" | ">>>" => {
            let width = ty.integer_width();
            let shift = (b as u32) & (width - 1);
            let out = match op {
                "<<" => a << shift,
                ">>" => a >> shift,
                _ => (a & ((1i128 << width) - 1)) >> shift,
            };
            return narrow(loc, ty, out, Overflow::Unchecked);
        }
        _ => unreachable!(),
    };
    narrow(loc, ty, value, mode)
}

pub(super) fn real(loc: &Loc, text: &str) -> Result<Expr> {
    let raw = text.replace('_', "").to_ascii_lowercase();
    let invalid = || anyhow!("{loc}: error CSXX2009: unsupported floating point literal '{text}'");
    let (ty, value) = if let Some(digits) = raw.strip_suffix('f') {
        (
            Type::Float,
            f64::from(digits.parse::<f32>().map_err(|_| invalid())?),
        )
    } else {
        (
            Type::Double,
            raw.strip_suffix('d')
                .unwrap_or(&raw)
                .parse::<f64>()
                .map_err(|_| invalid())?,
        )
    };
    ensure!(
        value.is_finite(),
        "{loc}: error CSXX2009: floating point literal out of range"
    );
    Ok(Expr {
        ty,
        kind: super::E::Float(value),
    })
}
