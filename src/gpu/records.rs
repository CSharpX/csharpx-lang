//! GPU descriptors use CSharpX value semantics, never the host's ABI for
//! by-value aggregates. Expand each argument to scalars at both boundaries.
//! Only device-local data uses the layout asserted in the generated C++.
use super::{Backend, emit};
use crate::{
    ast::{Access, Struct, StructLayoutAttr, StructLayoutKind, Type},
    hir::{self, Function},
    llvm::ffi::{TargetArch, compute_struct_layout},
    native_abi,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
};

const MAX_LEAVES: usize = 256;

pub(super) fn field_label(parent: &str, index: usize) -> String {
    format!("{parent}_{index}")
}

#[derive(Serialize)]
pub(super) struct Layout {
    #[serde(skip)]
    access: Access,
    pub(super) size: usize,
    align: usize,
    leaves: usize,
    fields: Vec<Field>,
}
#[derive(Serialize)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    spelling: String,
    offset: usize,
    #[serde(skip)]
    ty: Type,
}

#[derive(Default)]
pub(super) struct Records {
    pub layouts: BTreeMap<String, Layout>,
    order: Vec<String>,
}

pub(super) struct Parameter {
    pub ty: Type,
    pub name: String,
    pub input: usize,
    pub fields: Vec<String>,
    pub record_offset: usize,
}

impl Parameter {
    pub fn expression(&self) -> String {
        let mut result = format!("v{}", self.input);
        for field in &self.fields {
            result.push_str(".@");
            result.push_str(field);
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Entry {
    pub params: Vec<Parameter>,
    pub init: String,
}

pub(super) fn names(decls: &[Struct]) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    for s in decls {
        let valid_layout = matches!(
            s.layout,
            None | Some(StructLayoutAttr {
                kind: StructLayoutKind::Sequential,
                size: None,
                pack: None
            })
        );
        let simple = s.name.strip_prefix("Kernels.").unwrap_or(&s.name);
        ensure!(
            !matches!(
                simple,
                "Kernels" | "Dim3" | "IntPtr" | "System" | "CSharpX" | "Cuda" | "Half" | "BFloat16"
            ) && !simple.contains(['#', '.'])
                && valid_layout
                && !s.fields.is_empty()
                && s.stored_fields.is_empty()
                && !s.is_ref
                && !s.readonly
                && s.record.is_none()
                && s.type_params.is_empty()
                && s.interfaces.is_empty()
                && !s.is_partial
                && !s.must_dispose
                && s.inline_array.is_none()
                && s.fixed_buffer.is_none()
                && s.contracts.is_empty()
                && s.auto_properties.is_empty(),
            "{}: unsupported GPU struct '{}', expected a nonempty sequential value with public mutable fields and no packing overrides",
            s.loc,
            s.name
        );
        ensure!(
            names.insert(s.name.clone()),
            "{}: duplicate GPU struct '{}'",
            s.loc,
            s.name
        );
    }
    Ok(names)
}

// Encode even escaped identifiers and qualified names. Device field names
// are positional and cannot collide with a vendor macro or a C++ keyword.
pub(super) fn symbol(name: &str) -> String {
    let mut s = String::from("csxx_value_");
    for c in name.bytes() {
        write!(s, "{c:02x}").unwrap();
    }
    s
}

impl Records {
    pub fn bind(program: &mut hir::Program, names: &HashSet<String>) -> Result<Self> {
        let mut records = Self::default();
        let decls: HashMap<String, Struct> = program
            .structs
            .iter()
            .filter(|s| names.contains(&s.name))
            .map(|s| (s.name.clone(), s.clone()))
            .collect();
        ensure!(
            decls.len() == names.len(),
            "missing GPU value type after binding"
        );
        for s in program.structs.iter().filter(|s| names.contains(&s.name)) {
            for (loc, t, field) in &s.fields {
                ensure!(
                    (native_abi::unmanaged_scalar(t) && !matches!(t, Type::Char | Type::Enum(_)))
                        || matches!(t, Type::Struct(name) if names.contains(name)),
                    "{loc}: unsupported GPU field '{}.{field}' of type '{t}', expected a numeric scalar, bool or another GPU value struct",
                    s.name
                );
            }
        }
        // Acyclic dependencies are checked by sema. Visit contained types
        // first and bound aggregate expansion before computing leaf offsets.
        while records.order.len() < decls.len() {
            let before = records.order.len();
            for s in &program.structs {
                if !decls.contains_key(&s.name) || records.layouts.contains_key(&s.name) {
                    continue;
                }
                let mut leaves = 0;
                let mut ready = true;
                for (_, t, _) in &s.fields {
                    if let Type::Struct(name) = t {
                        let Some(child) = records.layouts.get(name) else {
                            ready = false;
                            break;
                        };
                        leaves += child.leaves;
                    } else {
                        leaves += 1;
                    }
                    ensure!(
                        leaves <= MAX_LEAVES,
                        "{}: GPU struct '{}' exceeds {MAX_LEAVES} scalar fields",
                        s.loc,
                        s.name
                    );
                }
                if !ready {
                    continue;
                }
                // Host bindings use a public Kernels container. Its visibility
                // may be wider than the original device-only declaration.
                let mut access = s.declared_access.unwrap_or(if s.name.contains('.') {
                    Access::Private
                } else {
                    Access::Internal
                });
                if access == Access::Public && s.fields.iter().any(|(_,ty,_)|
                    matches!(ty, Type::Struct(child) if records.layouts[child].access == Access::Internal)) {
                    access = Access::Internal;
                }
                let info = compute_struct_layout(s, &decls, TargetArch::X86_64SysV);
                let fields = s
                    .fields
                    .iter()
                    .zip(info.field_offsets)
                    .map(|((_, ty, name), offset)| Field {
                        name: name.clone(),
                        spelling: ty.to_string(),
                        ty: ty.clone(),
                        offset,
                    })
                    .collect();
                records.order.push(s.name.clone());
                records.layouts.insert(
                    s.name.clone(),
                    Layout {
                        access,
                        size: info.size,
                        align: info.align,
                        leaves,
                        fields,
                    },
                );
            }
            ensure!(records.order.len() > before, "recursive GPU value types");
        }

        // Do not let compiler-created aggregates or structured pointers enter
        // the scalar C++ emitter via locals, casts or inferred helper results.
        for f in program
            .functions
            .iter_mut()
            .filter(|f| f.external.is_none())
        {
            let valid = |t: &Type| match t {
                Type::Struct(name) => records.layouts.contains_key(name),
                Type::Pointer(inner) => !matches!(**inner, Type::Struct(_)),
                _ => true,
            };
            let mut unsupported = f.locals.iter().chain([&f.ret]).find(|t| !valid(t)).cloned();
            hir::walk::walk(&mut f.body, &mut |e, _| {
                if unsupported.is_none() && !valid(&e.ty) {
                    unsupported = Some(e.ty.clone());
                }
            });
            if let Some(t) = unsupported {
                let (name, loc) = f.source.as_ref().context("missing GPU source")?;
                anyhow::bail!("{loc}: unsupported GPU value or pointer '{t}' in {name}");
            }
        }
        Ok(records)
    }

    pub fn device(&self, out: &mut String, backend: Backend) -> Result<()> {
        if self.order.is_empty() {
            return Ok(());
        }
        out.push_str("#include <stddef.h>\n");
        for name in &self.order {
            let layout = &self.layouts[name];
            let id = symbol(name);
            writeln!(out, "struct {id} {{")?;
            for (i, f) in layout.fields.iter().enumerate() {
                let t = emit::ty(&f.ty, backend)
                    .with_context(|| format!("GPU field {name}.{}", f.name))?;
                writeln!(out, "    {t} f{i};")?;
            }
            writeln!(
                out,
                "}};\nstatic_assert(sizeof({id}) == {} && alignof({id}) == {}, \"GPU layout mismatch\");",
                layout.size, layout.align
            )?;
            for (i, f) in layout.fields.iter().enumerate() {
                writeln!(
                    out,
                    "static_assert(offsetof({id}, f{i}) == {}, \"GPU field offset mismatch\");",
                    f.offset
                )?;
            }
        }
        Ok(())
    }

    // C++ implicitly declares copy constructors and operator= for a
    // private 'this'. Crossing UB must copy the leaves explicitly.
    pub fn ub_accessors(&self, out: &mut String) -> Result<()> {
        for name in &self.order {
            let id = symbol(name);
            let mut read = Vec::new();
            let mut write = String::new();
            for (i, field) in self.layouts[name].fields.iter().enumerate() {
                if matches!(field.ty, Type::Struct(_)) {
                    read.push(format!("csxx_ub_read(&p->f{i})"));
                    writeln!(write, "    csxx_ub_write(&p->f{i}, value.f{i});")?;
                } else {
                    read.push(format!("p->f{i}"));
                    writeln!(write, "    p->f{i} = value.f{i};")?;
                }
            }
            writeln!(
                out,
                "__aicore__ inline {id} csxx_ub_read(const __ubuf__ {id}* p) {{ return {id}{{{}}}; }}",
                read.join(", ")
            )?;
            writeln!(
                out,
                "__aicore__ inline {id} csxx_ub_write(__ubuf__ {id}* p, {id} value) {{\n{write}    return value;\n}}"
            )?;
        }
        Ok(())
    }

    pub fn host_access(&self, f: &Function) -> &'static str {
        if f.locals[..f.param_count].iter().any(|ty| {
            matches!(ty,
            Type::Struct(name) if self.layouts[name].access == Access::Internal)
        }) {
            "internal"
        } else {
            "public"
        }
    }

    pub fn bindings(&self, out: &mut String, nested: bool) -> Result<()> {
        let pad = if nested { "    " } else { "" };
        for name in &self.order {
            let simple = name.strip_prefix("Kernels.");
            if nested != simple.is_some() {
                continue;
            }
            let access = match self.layouts[name].access {
                Access::Public => "public",
                Access::Internal => "internal",
                _ => continue,
            };
            writeln!(
                out,
                "{pad}{access} struct @{}\n{pad}{{",
                simple.unwrap_or(name)
            )?;
            for f in &self.layouts[name].fields {
                writeln!(
                    out,
                    "{pad}    public {} @{};",
                    emit::host_type(&f.ty),
                    f.name
                )?;
            }
            writeln!(out, "{pad}}}")?;
        }
        Ok(())
    }

    pub fn entry(&self, f: &Function) -> Result<Entry> {
        let mut entry = Entry::default();
        for (i, t) in f.locals[..f.param_count].iter().enumerate() {
            let input = self.expand(&mut entry.params, t, format!("v{i}"), i, &mut Vec::new(), 0);
            if matches!(t, Type::Struct(_)) {
                writeln!(entry.init, "    auto v{i} = {input};")?;
            }
        }
        ensure!(
            entry.init.is_empty() || entry.params.len() <= MAX_LEAVES,
            "GPU entry '{}' exceeds {MAX_LEAVES} parameters after scalar expansion",
            emit::name(f)?
        );
        Ok(entry)
    }

    fn expand(
        &self,
        params: &mut Vec<Parameter>,
        t: &Type,
        label: String,
        input: usize,
        path: &mut Vec<String>,
        offset: usize,
    ) -> String {
        if let Type::Struct(name) = t {
            let fields = self.layouts[name]
                .fields
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    path.push(f.name.clone());
                    let leaf = self.expand(
                        params,
                        &f.ty,
                        field_label(&label, i),
                        input,
                        path,
                        offset + f.offset,
                    );
                    path.pop();
                    leaf
                })
                .collect::<Vec<_>>();
            format!("{}{{{}}}", symbol(name), fields.join(", "))
        } else {
            params.push(Parameter {
                ty: t.clone(),
                name: label.clone(),
                input,
                fields: path.clone(),
                record_offset: offset,
            });
            label
        }
    }
}

impl Entry {
    pub fn declarations(&self, backend: Backend) -> Result<Vec<String>> {
        self.params
            .iter()
            .map(|p| Ok(format!("{} {}", emit::ty(&p.ty, backend)?, p.name)))
            .collect()
    }
}
