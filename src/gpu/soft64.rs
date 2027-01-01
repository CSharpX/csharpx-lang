//! Ascend stores CSharpX doubles as IEEE binary64 bits on the device.
//! Preserve typed host signatures and keep software operations visible to
//! call ordering and dead-helper elimination, even for compound assignments.
use super::Backend;
use crate::hir::{Builtin, Expr, ExprKind as E, Program, Type};
use anyhow::{Result, bail};
use std::collections::HashMap;

fn operator(op: &str) -> Option<&'static str> {
    match op {
        "+" | "-" => Some("Add"),
        "*" => Some("Mul"),
        "/" => Some("Div"),
        "%" => Some("Rem"),
        "<" | "<=" | "==" | "!=" | ">" | ">=" => Some("Cmp"),
        _ => None,
    }
}

fn conversion(from: &Type, to: &Type) -> Option<&'static str> {
    use Type::*;
    match (from, to) {
        (Double, Double) => None,
        (Double, Float) => Some("ToF32"),
        (Double, Half | BFloat16) => Some("Narrow"),
        (Double, t) if t.integral() => Some("Integer"),
        (Float | Half | BFloat16, Double) => Some("FromF32"),
        (ULong, Double) => Some("Pack"),
        (t, Double) if t.integral() => Some("FromI64"),
        _ => None,
    }
}

pub(super) struct Helpers(HashMap<String, usize>);

impl Helpers {
    pub(super) fn bind(program: &Program) -> Self {
        Self(
            program
                .functions
                .iter()
                .enumerate()
                .filter_map(|(id, f)| {
                    let (name, loc) = f.source.as_ref()?;
                    let key = name.strip_prefix("Kernels.CsxxF64")?;
                    (loc.file == std::path::Path::new("<gpu>")).then(|| (key.to_owned(), id))
                })
                .collect(),
        )
    }

    pub(super) fn called(&self, e: &Expr) -> Option<usize> {
        if self.0.is_empty() {
            return None;
        }
        let key = match &e.kind {
            E::Binary(op, a, _) if a.ty == Type::Double => operator(op),
            E::Assign {
                target,
                op: Some(op),
                ..
            } if target.ty == Type::Double => operator(op),
            E::Widen(a) => conversion(&a.ty, &e.ty),
            E::Builtin(Builtin::NumericCast, args) if args.len() == 1 => {
                conversion(&args[0].ty, &e.ty)
            }
            _ => None,
        }?;
        self.0.get(key).copied()
    }
}

fn call(backend: Backend, name: &str, args: &str) -> String {
    let lane = if backend == Backend::AscendA2 {
        ", lane"
    } else {
        ""
    };
    format!("gpu_CsxxF64{name}({args}{lane})")
}

pub(super) fn negate(value: &str) -> String {
    format!("(({value}) ^ 0x8000000000000000ull)")
}

pub(super) fn binary(backend: Backend, op: &str, a: &str, b: &str) -> Result<String> {
    let Some(name) = operator(op) else {
        bail!("unsupported binary64 operator '{op}'");
    };
    let args = if op == "-" {
        format!("{a}, {}", negate(b))
    } else {
        format!("{a}, {b}")
    };
    let expr = call(backend, name, &args);
    // Unordered returns 2. Test greater-than explicitly to exclude it.
    Ok(match op {
        "<" | "<=" | "==" | "!=" => format!("({expr} {op} 0)"),
        ">" => format!("({expr} == 1)"),
        ">=" => format!("(static_cast<uint32_t>({expr}) <= 1u)"),
        _ => expr,
    })
}

pub(super) fn cast(
    backend: Backend,
    from: &Type,
    to: &Type,
    value: &str,
    reduced: &mut bool,
) -> Result<String> {
    if from == to {
        return Ok(value.to_owned());
    }
    let Some(name) = conversion(from, to) else {
        bail!("unsupported binary64 conversion from '{from}' to '{to}'");
    };
    let args = match (from, to) {
        (Type::ULong, Type::Double) => format!("0ull, {value}, 62"),
        (t, Type::Double) if t.reduced_float() => {
            *reduced = true;
            let kind = if *t == Type::Half { "f16" } else { "bf16" };
            format!("csxx_{kind}_f32({value})")
        }
        (Type::Double, Type::Half) => format!("{value}, 10, 15"),
        (Type::Double, Type::BFloat16) => format!("{value}, 7, 127"),
        (Type::Double, t) if t.integral() => {
            let width = if matches!(t, Type::Long | Type::ULong) {
                64
            } else {
                32
            };
            let signed = !matches!(t, Type::UInt | Type::ULong);
            format!("{value}, {width}, {signed}")
        }
        _ => value.to_owned(),
    };
    let result = call(backend, name, &args);
    if to.integral() || to.reduced_float() {
        Ok(format!(
            "static_cast<{}>({result})",
            super::emit::ty(to, backend)?
        ))
    } else {
        Ok(result)
    }
}

pub(super) fn launch_arg(backend: Backend, ty: &Type, name: &str) -> Option<String> {
    if !backend.soft64() {
        return None;
    }
    match ty {
        Type::Double => Some(format!("__builtin_bit_cast(uint64_t, {name})")),
        Type::Pointer(t) if **t == Type::Double => {
            Some(format!("reinterpret_cast<uint64_t*>({name})"))
        }
        _ => None,
    }
}
