//! Independent serialization of checked scalar HIR for kernel reduction.
//! No symbolic expression node or solver result is used in this evaluator.
use super::{engine::Plan, logic::Sort};
use crate::{
    ast,
    hir::{Builtin, Expr, ExprKind as E, Program, Stmt, Type},
};
use anyhow::{Context, Result, bail, ensure};
use std::fmt::Write;

pub(super) fn check_declarations(files: &[ast::File]) -> Result<Vec<(String, ast::Loc)>> {
    let mut declarations = Vec::new();
    for file in files {
        ensure!(
            file.structs.is_empty() && file.enums.is_empty() && file.top_level.is_empty(),
            "{}: whole-program checks accept only classes containing ordinary static methods",
            file.loc
        );
        for class in &file.classes {
            ensure!(
                class.type_params.is_empty()
                    && class.fields.is_empty()
                    && !class.record
                    && !class.delegate
                    && !class.interface
                    && class.interfaces.is_empty(),
                "{}: {} is not a closed scalar class",
                class.loc,
                class.name
            );
            for method in &class.methods {
                ensure!(
                    method.type_params.is_empty()
                        && !method.instance
                        && !method.external
                        && !method.is_async,
                    "{}: unsupported method {}.{} in whole-program mode",
                    method.loc,
                    class.name,
                    method.name
                );
                declarations.push((
                    format!("{}.{}", class.name, method.name),
                    method.loc.clone(),
                ));
            }
        }
    }
    Ok(declarations)
}

fn ty(t: &Type) -> Result<&'static str> {
    Ok(match t {
        Type::Bool => ".boolean",
        Type::SByte => ".i8",
        Type::Byte => ".u8",
        Type::Short => ".i16",
        Type::UShort | Type::Char => ".u16",
        Type::Int => ".i32",
        Type::UInt => ".u32",
        Type::Long => ".i64",
        Type::ULong => ".u64",
        _ => bail!("unsupported closed-program type {t:?}"),
    })
}

fn number(t: &Type, n: i64) -> Result<u64> {
    let width = match Sort::of(t)? {
        Sort::Bool => 1,
        Sort::Bits(w, _) => w,
    };
    Ok((n as u64) & (u64::MAX >> (64 - width)))
}

fn binary(op: &str, a: String, b: String, strict: bool) -> Result<String> {
    let checked = strict || op.starts_with("checked");
    let tag = match op.strip_prefix("checked").unwrap_or(op) {
        "+" => "add",
        "-" => "sub",
        "*" => "mul",
        "/" => "div",
        "%" => "rem",
        "<<" => "shl",
        ">>" => "shr",
        ">>>" => "ushr",
        "&" => "band",
        "|" => "bor",
        "^" => "bxor",
        "==" => "eq",
        "!=" => "ne",
        "<" => "lt",
        "<=" => "le",
        ">" => "gt",
        ">=" => "ge",
        "&&" => "both",
        "||" => "either",
        _ => bail!("unsupported closed-program operator {op}"),
    };
    Ok(format!("(.bin .{tag} {checked} {a} {b})"))
}

fn expr(x: &Expr, strict: bool) -> Result<String> {
    let sub = |x: &Expr| expr(x, strict);
    let word = ty(&x.ty)?;
    Ok(match &x.kind {
        E::Const(n) => format!("(.lit {word} {})", number(&x.ty, *n)?),
        E::Load(i) => format!("(.load {i})"),
        E::Unary(op, a) => {
            let tag = match op.as_str() {
                "!" => "boolNot",
                "~" => "complement",
                "-" | "checked-" => "neg",
                _ => bail!("unsupported unary expression"),
            };
            let check = strict || op == "checked-";
            format!("(.un .{tag} {check} {})", sub(a)?)
        }
        E::Widen(a) => format!("(.un (.convert {word}) {strict} {})", sub(a)?),
        E::Builtin(op @ (Builtin::NumericCast | Builtin::CheckedNumericCast), args)
            if args.len() == 1 =>
        {
            let check = strict || matches!(op, Builtin::CheckedNumericCast);
            format!("(.un (.convert {word}) {check} {})", sub(&args[0])?)
        }
        E::Binary(op, a, b) => binary(op, sub(a)?, sub(b)?, strict)?,
        E::Choice(c, a, Some(b)) if matches!(b.kind, E::Builtin(Builtin::UnreachableValue, _)) => {
            let _ = sub(c)?;
            sub(a)?
        }
        E::Choice(c, a, Some(b)) => format!("(.choose {} {} {})", sub(c)?, sub(a)?, sub(b)?),
        E::Call(id, args) => {
            let args = args.iter().map(sub).collect::<Result<Vec<_>>>()?;
            format!("(.call {id} [{}])", args.join(", "))
        }
        _ => bail!("unsupported whole-program expression"),
    })
}

fn effect(x: &Expr, strict: bool) -> Result<String> {
    match &x.kind {
        E::Assign {
            target, op, value, ..
        } => {
            let E::Load(i) = target.kind else {
                bail!("expected local slot")
            };
            let mut rhs = expr(value, strict)?;
            if let Some(op) = op {
                let mut lhs = expr(target, strict)?;
                let byte = target.ty == Type::Byte && value.ty == Type::Int;
                if byte {
                    lhs = format!("(.un (.convert .i32) false {lhs})");
                }
                rhs = binary(op, lhs, rhs, strict)?;
                if byte {
                    let checked = strict || op.starts_with("checked");
                    rhs = format!("(.un (.convert .u8) {checked} {rhs})");
                }
            }
            Ok(format!("(.assign {i} {rhs})"))
        }
        E::Sequence(a, b) => Ok(format!(
            "(.seq {} {})",
            effect(a, strict)?,
            effect(b, strict)?
        )),
        _ => Ok(format!("(.discard {})", expr(x, strict)?)),
    }
}

fn stmt(s: &Stmt, strict: bool) -> Result<String> {
    let sub = |s: &Stmt| stmt(s, strict);
    Ok(match s {
        Stmt::Located(_, b) => sub(b)?,
        Stmt::Return(Some(e)) => format!("(.ret {})", expr(e, strict)?),
        Stmt::Expr(x) => effect(x, strict)?,
        Stmt::Block(items) => {
            // Balanced sequencing keeps kernel reduction depth logarithmic
            // in the size of straight-line blocks.
            fn seq(items: &[Stmt], strict: bool) -> Result<String> {
                match items {
                    [] => Ok(".skip".into()),
                    [s] => stmt(s, strict),
                    _ => {
                        let (left, right) = items.split_at(items.len() / 2);
                        Ok(format!(
                            "(.seq {} {})",
                            seq(left, strict)?,
                            seq(right, strict)?
                        ))
                    }
                }
            }
            seq(items, strict)?
        }
        Stmt::If(c, a, b) => {
            let no = if let Some(b) = b {
                sub(b)?
            } else {
                ".skip".into()
            };
            format!("(.branch {} {} {no})", expr(c, strict)?, sub(a)?)
        }
        _ => bail!("unsupported closed-program statement"),
    })
}

// The standalone evidence is self-contained. Strip only module declarations
// and imports, leaving definitions shared with the audited model in formal/.
fn append(out: &mut String, text: &str) {
    for line in text.lines() {
        if line != "module"
            && line != "@[expose] public section"
            && !line.starts_with("public import ")
            && !line.starts_with("import ")
        {
            writeln!(out, "{line}").unwrap();
        }
    }
}

pub(super) const NOTICE: &str = include_str!("../../formal/third_party/rattle/NOTICE");
pub(super) const LICENSE: &str = include_str!("../../formal/third_party/rattle/LICENSE");

pub(super) fn export(
    program: &Program,
    plan: &Plan,
    strict: bool,
    entry_bits: u32,
    image: Option<&[u8]>,
) -> Result<(String, usize)> {
    let mut out = String::from(
        "import Std\n-- Standalone copy. Module headers flattened for Lean 4.24.0.\n-- See RATTLE-LICENSE and RATTLE-NOTICE for attribution and terms.\n",
    );
    append(
        &mut out,
        include_str!("../../formal/third_party/rattle/X86/Base/Prelude.lean"),
    );
    append(
        &mut out,
        include_str!("../../formal/third_party/rattle/X86/Base/Bits.lean"),
    );
    append(&mut out, include_str!("../../formal/Program.lean"));
    if image.is_some() {
        append(&mut out, include_str!("../../formal/Elf.lean"));
    }
    let id = program.entry.context("missing entry")?;
    out.push_str(
        "\nopen CSharpX.Closed\nset_option maxRecDepth 8192\nset_option maxHeartbeats 8000000\n",
    );
    out.push_str("def application : List Fn := [\n");
    for (index, f) in program.functions.iter().enumerate() {
        let params = f.locals[..f.param_count]
            .iter()
            .map(ty)
            .collect::<Result<Vec<_>>>()?;
        let (pre, post) = plan.predicates(index);
        let body = stmt(&f.body, strict)?;
        let comma = if index + 1 == program.functions.len() {
            ""
        } else {
            ","
        };
        writeln!(
            out,
            "  ⟨[{}], {}, {pre:?}, {post:?}, {body}⟩{comma}",
            params.join(", "),
            ty(&f.ret)?
        )
        .unwrap();
    }
    writeln!(out,"]\ntheorem csxx_0 : run application {id} = some (X86.Bits.ofNat 32 {entry_bits}) := by decide\n#print axioms csxx_0").unwrap();
    if let Some(bytes) = image {
        writeln!(out, "def image : List X86.Byte := {bytes:?}").unwrap();
        writeln!(out,"theorem csxx_1 : Elf.Matches application {id} image := by\n  apply Elf.sound (by rw [csxx_0]; rfl)\n  rw [csxx_0]\n  decide\n#print axioms csxx_1").unwrap();
    }
    Ok((out, 1 + usize::from(image.is_some())))
}
