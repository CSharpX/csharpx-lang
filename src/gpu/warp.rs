//! CUDA warp operations. Hardware with no explicit participation mask must
//! prove convergence and a full (or current active) mask before lowering.
use super::{Backend, check::Module};
use crate::hir::{Expr, ExprKind as E};
use anyhow::{Context, Result, bail, ensure};
use std::fmt::Write;
mod masks;
pub(super) use masks::Masks;

pub(super) const SHUFFLES: &[&str] = &[
    "shfl_sync",
    "shfl_up_sync",
    "shfl_down_sync",
    "shfl_xor_sync",
];

pub(super) fn declare(out: &mut String) -> Result<()> {
    let mut id = 0;
    let mut add = |name: &str, ty: &str, args: &str| -> Result<()> {
        id += 1;
        writeln!(
            out,
            r#"[DllImport("__Internal", EntryPoint = "gpu_warp_{name}__{id}")]
    static extern {ty} __{name}({args});"#
        )?;
        Ok(())
    };
    add("activemask", "uint", "")?;
    add("syncwarp", "void", "")?;
    add("syncwarp", "void", "uint mask")?;
    for p in ["int", "bool"] {
        for (name, ty) in [
            ("ballot_sync", "uint"),
            ("all_sync", "int"),
            ("any_sync", "int"),
        ] {
            add(name, ty, &format!("uint mask, {p} predicate"))?;
        }
    }
    for &name in SHUFFLES {
        for ty in ["int", "uint", "long", "ulong", "float", "double"] {
            let deltas: &[&str] = if matches!(name, "shfl_up_sync" | "shfl_down_sync") {
                &["int", "uint"]
            } else {
                &["int"]
            };
            for delta in deltas {
                for width in ["", ", int width"] {
                    add(
                        name,
                        ty,
                        &format!("uint mask, {ty} value, {delta} selector{width}"),
                    )?;
                }
            }
        }
    }
    for ty in ["int", "uint", "long", "ulong", "float", "double"] {
        let args = format!("uint mask, {ty} value");
        add("match_any_sync", "uint", &args)?;
        add("match_all_sync", "uint", &format!("{args}, int* pred"))?;
    }
    for ty in ["int", "uint"] {
        for op in ["add", "min", "max", "and", "or", "xor"] {
            if ty == "int" && matches!(op, "and" | "or" | "xor") {
                continue;
            }
            add(
                &format!("reduce_{op}_sync"),
                ty,
                &format!("uint mask, {ty} value"),
            )?;
        }
    }
    Ok(())
}

pub(super) fn check<'a>(
    module: &Module,
    caller: usize,
    backend: Backend,
    symbol: &'a str,
    args: &[Expr],
) -> Result<&'a str> {
    let (op, _) = symbol
        .strip_prefix("gpu_warp_")
        .and_then(|s| s.split_once("__"))
        .context("invalid warp operation")?;
    if let Some(mask) = args.first() {
        ensure!(
            !matches!(mask.kind, E::Const(0)),
            "warp participation mask cannot be zero"
        );
        if backend == Backend::Ascend {
            ensure!(
                module.warp_masks.covers(caller, mask),
                "Ascend SIMT requires a converged full warp mask (0xffffffffu, __activemask() or a proven alias). Check all writes and helper arguments."
            );
        }
    }
    if let Some(width) = args.get(3)
        && let E::Const(n) = width.kind
    {
        ensure!(
            (1..=32).contains(&n) && (n as u32).is_power_of_two(),
            "shuffle width must be a power of two from 1 to 32"
        );
    }
    Ok(op)
}

pub(super) fn lower(
    module: &Module,
    caller: usize,
    backend: Backend,
    symbol: &str,
    args: &[Expr],
    values: &mut Vec<String>,
) -> Result<String> {
    let op = check(module, caller, backend, symbol, args)?;
    if op.starts_with("match_") || op.starts_with("reduce_") {
        return Ok(format!("csxx_warp_{op}"));
    }
    if backend != Backend::Ascend {
        return Ok(format!("__{op}"));
    }
    if let Some(mode) = SHUFFLES.iter().position(|&s| s == op) {
        if args.len() == 3 {
            values.push("32".into());
        }
        values.push(mode.to_string());
        return Ok("csxx_warp_shuffle".into());
    }
    Ok(match op {
        "activemask" => "asc_activemask",
        "syncwarp" => "csxx_warp_sync",
        "ballot_sync" => "csxx_warp_ballot",
        "all_sync" => "csxx_warp_all",
        "any_sync" => "csxx_warp_any",
        _ => bail!("unknown warp operation '{op}'"),
    }
    .to_owned())
}
