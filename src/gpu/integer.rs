//! Scalar CUDA integer intrinsics and bit-preserving conversions.
//! The symbol carries the result type to disambiguate signed packed dots.
use super::Backend;
use anyhow::{Context, Result, ensure};
use std::fmt::Write;

const INTEGER: &[(&str, &str, &str)] = &[
    ("uint", "uint x", "brev"),
    ("ulong", "ulong x", "brevll"),
    ("int", "int x", "clz ffs"),
    ("int", "long x", "clzll ffsll"),
    ("int", "uint x", "popc"),
    ("int", "ulong x", "popcll"),
    ("uint", "uint x, uint y, uint s", "byte_perm"),
    ("uint", "uint mask, uint @base, int offset", "fns"),
    (
        "uint",
        "uint lo, uint hi, uint shift",
        "funnelshift_l funnelshift_lc funnelshift_r funnelshift_rc",
    ),
    ("int", "int x, int y", "hadd rhadd mul24 mulhi"),
    ("uint", "uint x, uint y", "uhadd urhadd umul24 umulhi"),
    ("long", "long x, long y", "mul64hi"),
    ("ulong", "ulong x, ulong y", "umul64hi"),
    ("uint", "int x, int y, uint z", "sad"),
    ("uint", "uint x, uint y, uint z", "usad"),
    ("int", "int srcA, int srcB, int c", "dp2a_lo dp2a_hi dp4a"),
    (
        "uint",
        "uint srcA, uint srcB, uint c",
        "dp2a_lo dp2a_hi dp4a",
    ),
    ("int", "float x", "float_as_int"),
    ("uint", "float x", "float_as_uint"),
    ("float", "int x", "int_as_float"),
    ("float", "uint x", "uint_as_float"),
    ("double", "int hi, int lo", "hiloint2double"),
    ("int", "double x", "double2hiint double2loint"),
    ("long", "double x", "double_as_longlong"),
    ("double", "long x", "longlong_as_double"),
];

pub(super) fn declare(out: &mut String) -> Result<()> {
    for &(result, args, names) in INTEGER {
        for name in names.split_ascii_whitespace() {
            writeln!(
                out,
                r#"[DllImport("__Internal", EntryPoint = "gpu_int_{name}__{result}")]
    static extern {result} __{name}({args});"#
            )?;
        }
    }
    Ok(())
}

pub(super) fn lower(symbol: &str, backend: Backend) -> Result<String> {
    let (name, result) = symbol["gpu_int_".len()..]
        .split_once("__")
        .context("invalid integer intrinsic")?;
    ensure!(
        !matches!(backend, Backend::Ascend | Backend::AscendA2) || !name.contains("double"),
        "FP64 is unavailable on this Ascend target, including bit conversion __{name}"
    );
    if matches!(name, "dp4a" | "dp2a_lo" | "dp2a_hi") {
        // Clang CUDA and nvcc differ in scalar dot declarations. Emit the
        // same PTX instruction for both and use the portable code on SM < 61.
        return Ok(format!("csxx_i_{name}_{result}"));
    }
    Ok(if backend == Backend::Nvidia {
        format!("__{name}")
    } else {
        format!("csxx_i_{name}")
    })
}
