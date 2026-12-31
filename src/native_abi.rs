//! C declarations come from bound signatures. Layout probes use two separate
//! type systems and run no user code, including the project's native files.
use crate::{
    ast::{Struct, Type},
    hir::Program,
    llvm, tools,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

// Escaping a keyword with @ is legal in C#. The escape disappears when
// we bind the symbol, so check the actual C spelling before generating it.
pub fn valid_symbol(name: &str) -> bool {
    const RESERVED: &str = "auto break case char const continue default do double else enum extern \
        float for goto if inline int long register restrict return short signed sizeof static struct \
        switch typedef union unsigned void volatile while _Alignas _Alignof _Atomic _Bool _Complex \
        _Generic _Imaginary _Noreturn _Static_assert _Thread_local";
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && bytes.all(|b| b == b'_' || b.is_ascii_alphanumeric())
        && !RESERVED.split_ascii_whitespace().any(|kw| kw == name)
        && !name.starts_with("csxx_")
        && name != "main"
}

fn scalar(ty: &Type) -> Option<&'static str> {
    Some(match ty {
        Type::SByte => "int8_t",
        Type::Byte => "uint8_t",
        Type::Short => "int16_t",
        Type::UShort | Type::Char | Type::Half | Type::BFloat16 => "uint16_t",
        Type::Int => "int32_t",
        Type::UInt => "uint32_t",
        Type::Long => "int64_t",
        Type::ULong => "uint64_t",
        Type::Float => "float",
        Type::Double => "double",
        _ => return None,
    })
}

pub(crate) fn unmanaged_scalar(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::Char
            | Type::SByte
            | Type::Byte
            | Type::Short
            | Type::UShort
            | Type::Half
            | Type::BFloat16
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::Float
            | Type::Double
            | Type::Enum(_)
    )
}

pub(crate) fn is_unmanaged_value(
    ty: &Type,
    layouts: &HashMap<&str, &Struct>,
    visited: &mut HashSet<String>,
) -> bool {
    match ty {
        _ if unmanaged_scalar(ty) => true,
        Type::Pointer(inner) => {
            **inner == Type::Void || is_unmanaged_value(inner, layouts, visited)
        }
        Type::Struct(name) => {
            if Type::span_layout(name) || ty.byte_memory() || name.starts_with("System.Nullable<") {
                return false;
            }
            if crate::stdlib::is_simd_vector(name) {
                return true;
            }
            let Some(s) = layouts.get(name.as_str()) else {
                return false;
            };
            if ty.validation_witness() {
                return s.unmanaged_witness;
            }
            if s.is_ref || (s.fields.is_empty() && s.layout.and_then(|l| l.size).unwrap_or(0) == 0)
            {
                return false;
            }
            if !visited.insert(name.clone()) {
                return true;
            }
            let ok = s
                .fields
                .iter()
                .all(|(_, ft, _)| is_unmanaged_value(ft, layouts, visited));
            visited.remove(name);
            ok
        }
        _ => false,
    }
}

pub(crate) fn is_ffi_type(
    ty: &Type,
    allow_void: bool,
    allow_byref: bool,
    layouts: &HashMap<&str, &Struct>,
) -> bool {
    match ty {
        Type::Void if allow_void => true,
        Type::ByRef(inner, _) if allow_byref => {
            is_unmanaged_value(inner, layouts, &mut HashSet::new())
        }
        other => is_unmanaged_value(other, layouts, &mut HashSet::new()),
    }
}

fn c_header_type(ty: &Type, uses_bool: &mut bool) -> Option<String> {
    if let Some(s) = scalar(ty) {
        return Some(s.to_owned());
    }
    Some(match ty {
        Type::Void => "void".to_owned(),
        Type::Bool => {
            *uses_bool = true;
            "bool".to_owned()
        }
        Type::Enum(def) => {
            if def.wide {
                "int64_t".to_owned()
            } else {
                "int32_t".to_owned()
            }
        }
        Type::Struct(n) if n == crate::stdlib::INT_PTR => "intptr_t".to_owned(),
        Type::Struct(n) if n == crate::stdlib::UINT_PTR => "uintptr_t".to_owned(),
        Type::Pointer(inner) | Type::ByRef(inner, _) => {
            let inner_c = c_header_type(inner, uses_bool)?;
            format!("{inner_c}*")
        }
        Type::Struct(n) => {
            let short = n.rsplit('.').next().unwrap_or(n);
            if !valid_symbol(short) {
                return None;
            }
            format!("struct {short}")
        }
        _ => return None,
    })
}

pub fn header(program: &Program) -> Result<String> {
    let mut uses_bool = false;
    let mut lines = String::new();
    // Parameters are positional. C# parameter names can be C keywords.
    for f in &program.functions {
        let Some(name) = &f.external else { continue };
        let ret = c_header_type(&f.ret, &mut uses_bool).context("unsupported C return type")?;
        let args = f.locals[..f.param_count]
            .iter()
            .map(|ty| c_header_type(ty, &mut uses_bool).context("unsupported C parameter type"))
            .collect::<Result<Vec<_>>>()?;
        let params = if args.is_empty() {
            "void".to_owned()
        } else {
            args.join(", ")
        };
        writeln!(lines, "{ret} {name}({params});")?;
    }
    let bool_inc = if uses_bool {
        "#include <stdbool.h>\n"
    } else {
        ""
    };
    Ok(format!(
        "/* Generated by CSharpX. Include this header in native definitions. */\n\
         #pragma once\n#include <stdint.h>\n{bool_inc}\n{lines}"
    ))
}

// GEP constants are evaluated by LLVM for the selected target. The offset of
// the second member in { i8, T } is the ABI alignment of T. No probe address
// is dereferenced, no offsets are computed using Rust sizes or host pointers.
fn record_ir(record: &Struct) -> String {
    // Only numeric field types reach here. All symbols and field names used
    // in generated C and LLVM are private constants or numeric ordinals.
    let mut probe = record.clone();
    probe.name = "Probe".to_owned();
    let mut structs_map = HashMap::new();
    structs_map.insert(probe.name.clone(), probe.clone());
    let name = llvm::ty(&Type::Struct(probe.name.clone()));
    let element = |ty: &str, indices: &str| {
        format!("i64 ptrtoint (ptr getelementptr ({ty}, ptr null, {indices}) to i64)")
    };
    let mut values = vec![
        element(&name, "i32 1"),
        element(&format!("{{ i8, {name} }}"), "i32 0, i32 1"),
    ];
    if llvm::has_custom_layout(&probe) {
        let computed =
            llvm::ffi::compute_struct_layout(&probe, &structs_map, llvm::ffi::TargetArch::host());
        for off in &computed.field_offsets {
            values.push(format!("i64 {off}"));
        }
    } else {
        for i in 0..probe.fields.len() {
            values.push(element(&name, &format!("i32 0, i32 {i}")));
        }
    }
    format!(
        "{}\n@csxx_layout = constant [{} x i64] [\n  {}\n]\n",
        llvm::struct_declaration_with_map(&probe, &structs_map, llvm::ffi::TargetArch::host()),
        values.len(),
        values.join(",\n  ")
    )
}

fn record_c(record: &Struct) -> Result<String> {
    ensure!(
        !record.fields.is_empty(),
        "{}: error CSXX2011: the C ABI probe requires at least one numeric field",
        record.loc
    );
    let is_explicit = record
        .layout
        .is_some_and(|l| l.kind == crate::ast::StructLayoutKind::Explicit);
    let pack = record.layout.and_then(|l| l.pack).filter(|&p| p > 0);
    let min_size = record.layout.and_then(|l| l.size).unwrap_or(0);
    let mut c = String::from(
        "#include <stddef.h>\n#include <stdint.h>\n#include <stdio.h>\n\
         extern const uint64_t csxx_layout[];\n",
    );
    if let Some(p) = pack {
        writeln!(c, "#pragma pack(push, {p})").unwrap();
    }
    if is_explicit {
        c.push_str("struct Probe {\n    union {\n");
        if min_size > 0 {
            writeln!(c, "        uint8_t _min_size[{min_size}];").unwrap();
        }
        for (i, (loc, ty, field)) in record.fields.iter().enumerate() {
            let scalar = scalar(ty).with_context(|| format!(
                "{loc}: error CSXX2011: unsupported C layout of field '{field}' ({ty}). Use a flat struct with numeric fields"
            ))?;
            let off = record.field_offsets.get(i).and_then(|o| *o).unwrap_or(0);
            if off == 0 {
                writeln!(c, "        struct {{ {scalar} f{i}; }};").unwrap();
            } else {
                writeln!(
                    c,
                    "        struct {{ uint8_t _pad{i}[{off}]; {scalar} f{i}; }};"
                )
                .unwrap();
            }
        }
        c.push_str("    };\n};\n");
    } else {
        c.push_str("struct Probe {\n");
        if let Some(count) = record.inline_array {
            let (loc, ty, field) = &record.fields[0];
            let scalar = scalar(ty).with_context(|| format!(
                "{loc}: error CSXX2011: unsupported C layout of field '{field}' ({ty}). Use a flat struct with numeric fields"
            ))?;
            writeln!(c, "    {scalar} f0[{}];", count.max(1)).unwrap();
        } else {
            for (i, (loc, ty, field)) in record.fields.iter().enumerate() {
                let scalar = scalar(ty).with_context(|| format!(
                    "{loc}: error CSXX2011: unsupported C layout of field '{field}' ({ty}). Use a flat struct with numeric fields"
                ))?;
                writeln!(c, "    {scalar} f{i};").unwrap();
            }
        }
        c.push_str("};\n");
    }
    if pack.is_some() {
        c.push_str("#pragma pack(pop)\n");
    }
    let mut expressions = if !is_explicit && min_size > 0 {
        format!(
            "(sizeof(struct Probe) < {min_size} ? (({min_size} + _Alignof(struct Probe) - 1) & ~(_Alignof(struct Probe) - 1)) : sizeof(struct Probe)), _Alignof(struct Probe)"
        )
    } else {
        "sizeof(struct Probe), _Alignof(struct Probe)".to_owned()
    };
    for i in 0..record.fields.len() {
        write!(expressions, ",\n    offsetof(struct Probe, f{i})").unwrap();
    }
    writeln!(
        c,
        "static const size_t c_layout[] = {{\n    {expressions}\n}};"
    )
    .unwrap();
    c.push_str(
        r#"int main(void) {
    for (size_t i = 0; i < sizeof c_layout / sizeof *c_layout; ++i)
        printf("%llu %llu\n", (unsigned long long)c_layout[i], (unsigned long long)csxx_layout[i]);
    return 0;
}
"#,
    );
    Ok(c)
}

fn verify(record: &Struct, report: &str) -> Result<Value> {
    let mut rows = report.lines();
    let mut metric = |key: &str| -> Result<u64> {
        let (a, b) = rows
            .next()
            .and_then(|row| row.split_once(' '))
            .context("missing ABI probe measurement")?;
        let c = a.parse::<u64>()?;
        let llvm = b.parse::<u64>()?;
        ensure!(
            c == llvm,
            "{}: error CSXX2011: ABI mismatch for '{}', {key} is {c} in C and {llvm} in LLVM",
            record.loc,
            record.name
        );
        Ok(c)
    };
    let size = metric("sizeof")?;
    let alignment = metric("alignment")?;
    let mut fields = vec![];
    for (_, ty, name) in &record.fields {
        let offset = metric(&format!("offsetof({name})"))?;
        fields.push(json!({ "name": name, "type": ty.to_string(), "offset": offset }));
    }
    ensure!(rows.next().is_none(), "unexpected ABI probe output");
    Ok(json!({ "name": record.name, "size": size, "alignment": alignment, "fields": fields }))
}

pub fn layout(record: &Struct) -> Result<Value> {
    let c = record_c(record)?;
    let llvm = record_ir(record);
    verify(record, &tools::probe_layout(&llvm, &c)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Loc;

    #[test]
    fn malformed_or_divergent_measurements_are_not_a_successful_layout() {
        let loc = Loc {
            file: "Probe.csxx".into(),
            line: 1,
            column: 1,
        };
        let record = Struct {
            loc: loc.clone(),
            name: "Probe".into(),
            readonly: false,
            record: None,
            stored_fields: vec![],
            type_params: vec![],
            rules: vec![],
            fields: vec![(loc, Type::Int, "Id".into())],
            ..Default::default()
        };
        for (report, key) in [
            ("4 8\n4 4\n0 0", "sizeof"),
            ("4 4\n4 8\n0 0", "alignment"),
            ("4 4\n4 4\n0 1", "offsetof(Id)"),
            ("4 4\n4 4", "missing ABI probe measurement"),
            ("4 4\n4 4\n0 0\n8 8", "unexpected ABI probe output"),
        ] {
            let error = verify(&record, report).unwrap_err();
            assert!(error.to_string().contains(key), "{error}");
        }
    }
}
