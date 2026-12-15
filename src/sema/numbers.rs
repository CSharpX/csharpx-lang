//! Integer literals and C#'s checked-by-default constant expressions.
use super::{Expr, Int, Loc, Long, Type, constant};
use anyhow::{Result, anyhow, bail, ensure};

pub(super) fn literal(loc: &Loc, text: &str, negative: bool) -> Result<Expr> {
    let raw = text.replace('_', "").to_ascii_lowercase();
    let long = raw.ends_with('l');
    let digits = raw.strip_suffix('l').unwrap_or(&raw);
    let (radix, digits) = if let Some(d) = digits.strip_prefix("0x") {
        (16, d)
    } else if let Some(d) = digits.strip_prefix("0b") {
        (2, d)
    } else {
        (10, digits)
    };
    let n = u64::from_str_radix(digits, radix)
        .map_err(|_| anyhow!("{loc}: error CSXX2009: unsupported integer literal '{text}'"))?;
    // The literal must immediately follow unary minus, without parentheses.
    if negative {
        if !long && n == 1 << 31 {
            return Ok(constant(Int, i32::MIN.into()));
        }
        if n == 1 << 63 {
            return Ok(constant(Long, i64::MIN));
        }
    }
    let ty = if !long && n <= i32::MAX as u64 {
        Int
    } else if (long || n > u32::MAX as u64) && n <= i64::MAX as u64 {
        Long
    } else {
        bail!("{loc}: error CSXX2009: unsigned integer literals are unsupported (use L for long)");
    };
    Ok(constant(ty, if negative { -(n as i64) } else { n as i64 }))
}

fn checked(loc: &Loc, ty: Type, value: Option<i64>) -> Result<Expr> {
    let valid = value.filter(|&n| ty != Int || i32::try_from(n).is_ok());
    let n = valid.ok_or_else(|| anyhow!("{loc}: error CSXX2009: constant '{ty}' overflow"))?;
    Ok(constant(ty, n))
}

pub(super) fn unary(loc: &Loc, ty: Type, op: &str, n: i64) -> Result<Expr> {
    checked(
        loc,
        ty,
        match op {
            "-" => n.checked_neg(),
            "~" => Some(!n),
            "!" => Some(i64::from(n == 0)),
            _ => unreachable!(),
        },
    )
}

pub(super) fn fold(loc: &Loc, ty: Type, op: &str, a: i64, b: i64) -> Result<Expr> {
    ensure!(
        !matches!(op, "/" | "%") || b != 0,
        "{loc}: error CSXX2009: division by constant zero"
    );
    let shift = b as u32;
    let value = match op {
        "+" => a.checked_add(b),
        "-" => a.checked_sub(b),
        "*" => a.checked_mul(b),
        "/" => a.checked_div(b),
        "%" => Some(a.wrapping_rem(b)),
        "&" | "&&" => Some(a & b),
        "|" | "||" => Some(a | b),
        "^" => Some(a ^ b),
        "==" => Some(i64::from(a == b)),
        "!=" => Some(i64::from(a != b)),
        "<" => Some(i64::from(a < b)),
        "<=" => Some(i64::from(a <= b)),
        ">" => Some(i64::from(a > b)),
        ">=" => Some(i64::from(a >= b)),
        "<<" if ty == Int => Some((a as i32).wrapping_shl(shift).into()),
        ">>" if ty == Int => Some((a as i32).wrapping_shr(shift).into()),
        ">>>" if ty == Int => Some((a as u32).wrapping_shr(shift) as i32 as i64),
        "<<" => Some(a.wrapping_shl(shift)),
        ">>" => Some(a.wrapping_shr(shift)),
        ">>>" => Some((a as u64).wrapping_shr(shift) as i64),
        _ => unreachable!(),
    };
    checked(loc, ty, value)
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
