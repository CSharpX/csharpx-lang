//! Device statics use CSharpX syntax. A fixed-size array is a device buffer,
//! never a managed array crossing the device boundary.
use super::{Backend, effects, emit};
use crate::{
    ast::{self, ExprKind as A, Setter, StaticStorage, StmtKind},
    hir::{self, ExprKind as E, Type},
    native_abi,
};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashMap, fmt::Write};

pub(super) struct Symbol {
    pub name: String,
    pub ty: Type,
    pub count: usize,
    pub bytes: usize,
    pub constant: bool,
    pub scalar: bool,
    visible: bool,
}

#[derive(Default)]
pub(super) struct Globals {
    pub fields: Vec<Symbol>,
    constants: Vec<(String, i32, bool)>,
    pub uses: Vec<Vec<usize>>,
}

fn integer(e: &ast::Expr) -> Result<i32> {
    let A::Integer(n) = &e.kind else {
        bail!(
            "{}: GPU symbol lengths require an integer literal or a const int",
            e.loc
        );
    };
    let n = n.replace('_', "");
    let (digits, radix) = match n.get(..2) {
        Some("0x" | "0X") => (&n[2..], 16),
        Some("0b" | "0B") => (&n[2..], 2),
        _ => (n.as_str(), 10),
    };
    i32::from_str_radix(digits, radix)
        .with_context(|| format!("{}: invalid GPU array extent", e.loc))
}

impl Globals {
    pub fn parse(class: &mut ast::Class) -> Result<Self> {
        let mut globals = Self::default();
        if class.fields.is_empty() {
            return Ok(globals);
        }
        let mut lengths = HashMap::new();
        if let Some(at) = class.methods.iter().position(|m| m.name == "#cctor") {
            let body = class.methods.remove(at).body;
            let StmtKind::Block(code) = body.kind else {
                bail!("unsupported device constructor")
            };
            // A partial class keeps each source's initializer block. Walk
            // those blocks in order without accepting control flow or calls.
            let mut pending: Vec<_> = code.into_iter().rev().collect();
            while let Some(item) = pending.pop() {
                if let StmtKind::Block(nested) = item.kind {
                    pending.extend(nested.into_iter().rev());
                    continue;
                }
                let loc = &item.loc;
                ensure!(
                    matches!(&item.kind, StmtKind::Expr(_)),
                    "{loc}: explicit device static constructors are unsupported"
                );
                let StmtKind::Expr(e) = item.kind else {
                    unreachable!()
                };
                if let A::Assign(target, op, value) = e.kind
                    && op == "="
                    && let A::Name(key) = target.kind
                    && let A::NewArray(Some(ty), Some(len), items) = value.kind
                    && items.is_empty()
                {
                    ensure!(
                        lengths.insert(key, (ty, *len)).is_none(),
                        "{loc}: duplicate GPU symbol initializer"
                    );
                } else {
                    bail!(
                        "{loc}: GPU statics start at zero. Initialize an array with new T[capacity] and upload values with cudaMemcpyToSymbol"
                    );
                }
            }
        }
        for f in &class.fields {
            ensure!(
                f.is_static
                    && f.storage == StaticStorage::Global
                    && !f.property
                    && !f.required
                    && f.linker_section.is_none()
                    && f.fixed_buffer.is_none()
                    && f.field_offset.is_none()
                    && native_abi::valid_symbol(&f.name)
                    && !f.name.starts_with("__csxx")
                    && !f.name.starts_with("csxx_"),
                "{}: expected a plain static GPU symbol",
                f.loc
            );
            if f.is_const {
                ensure!(
                    f.ty == Type::Int,
                    "{}: only const int GPU extents are supported",
                    f.loc
                );
                let n = integer(f.const_value.as_ref().context("missing GPU constant")?)?;
                globals
                    .constants
                    .push((f.name.clone(), n, f.access.visible()));
            }
        }
        let mut constant_bytes = 0usize;
        for f in &mut class.fields {
            if f.is_const {
                continue;
            }
            let constant = f.setter == Setter::Constructor;
            let (ty, count, scalar) = if let Type::Array(element) = &f.ty {
                let (ty, len) = lengths.remove(&f.name).with_context(|| {
                    format!(
                        "{}: static GPU array '{}' requires new T[capacity]",
                        f.loc, f.name
                    )
                })?;
                ensure!(
                    ty == **element,
                    "{}: GPU array element types must match",
                    f.loc
                );
                let n = if let A::Name(id) = &len.kind {
                    globals
                        .constants
                        .iter()
                        .find(|(k, _, _)| k == id)
                        .map(|(_, v, _)| *v)
                        .with_context(|| {
                            format!("{}: expected a const int GPU capacity", len.loc)
                        })?
                } else {
                    integer(&len)?
                };
                ensure!(n > 0, "{}: GPU array capacity must be positive", len.loc);
                // A field can never be rebound to point outside its allocation.
                f.setter = Setter::Constructor;
                f.ty = Type::Pointer(Box::new(ty.clone()));
                (ty, n as usize, false)
            } else {
                (f.ty.clone(), 1, true)
            };
            ensure!(
                !matches!(ty, Type::Pointer(_)),
                "{}: expected numeric device storage",
                f.loc
            );
            let width =
                emit::width(&ty).with_context(|| format!("{}: invalid GPU symbol type", f.loc))?;
            let bytes = count
                .checked_mul(width)
                .context("GPU symbol size overflow")?;
            ensure!(
                bytes <= i32::MAX as usize,
                "{}: GPU symbol is too large",
                f.loc
            );
            if constant {
                constant_bytes = constant_bytes.next_multiple_of(width) + bytes;
                ensure!(
                    constant_bytes <= 65536,
                    "{}: GPU readonly symbols exceed 64 KiB",
                    f.loc
                );
            }
            globals.fields.push(Symbol {
                name: f.name.clone(),
                ty,
                count,
                bytes,
                constant,
                scalar,
                visible: f.access.visible(),
            });
        }
        ensure!(
            lengths.is_empty(),
            "{}: expected a static array for each GPU initializer",
            class.loc
        );
        Ok(globals)
    }

    // The freestanding binder enumerates the members of Kernels before
    // threadIdx/blockIdx/blockDim/gridDim. Keep their existing slots 0..12
    // stable and express a scalar as a load/store through a one-element array.
    pub fn lower(&self, program: &mut hir::Program) -> Result<()> {
        let n = self.fields.len();
        if n == 0 {
            return Ok(());
        }
        ensure!(
            program.statics.len() == 12 + n,
            "unexpected device static layout"
        );
        for (slot, field) in program.statics.iter_mut().zip(&self.fields) {
            let pointer = Type::Pointer(Box::new(field.ty.clone()));
            ensure!(
                slot.ty
                    == if field.scalar {
                        field.ty.clone()
                    } else {
                        pointer.clone()
                    }
                    && !slot.thread_local
                    && slot.cctor.is_none(),
                "invalid storage for GPU symbol '{}'",
                field.name
            );
            slot.ty = pointer;
        }
        program.statics.rotate_left(n);
        for f in &mut program.functions {
            hir::walk::walk(&mut f.body, &mut |expr, _| {
                if let E::Static(id) = &mut expr.kind {
                    *id = if *id >= n { *id - n } else { *id + 12 };
                }
            });
            // walk is pre-order. The new load's child is already a pointer.
            hir::walk::walk(&mut f.body, &mut |expr, _| {
                if let E::Static(id) = expr.kind
                    && id >= 12
                    && !matches!(expr.ty, Type::Pointer(_))
                {
                    expr.kind = E::Deref(Box::new(hir::Expr {
                        kind: E::Static(id),
                        ty: Type::Pointer(Box::new(expr.ty.clone())),
                    }));
                }
            });
        }
        Ok(())
    }

    pub fn collect(
        &mut self,
        program: &hir::Program,
        order: &[usize],
        effects: &[effects::Summary],
    ) -> Result<()> {
        if self.fields.is_empty() {
            return Ok(());
        }
        self.uses.resize_with(program.functions.len(), Vec::new);
        for &id in order {
            for (index, field) in self.fields.iter().enumerate() {
                let (used, written) = effects[id].global(index);
                if !used {
                    continue;
                }
                ensure!(
                    !written || !field.constant,
                    "{}: a device write reaches readonly symbol '{}'",
                    emit::name(&program.functions[id])?,
                    field.name
                );
                self.uses[id].push(index);
            }
        }
        Ok(())
    }

    pub fn used(&self, id: usize) -> &[usize] {
        self.uses.get(id).map_or(&[], Vec::as_slice)
    }
    pub fn hidden(&self, id: usize, backend: Backend) -> &[usize] {
        if backend == Backend::Nvidia {
            &[]
        } else {
            self.used(id)
        }
    }
    pub fn parameters(&self, out: &mut Vec<String>, id: usize, backend: Backend) -> Result<()> {
        for &i in self.hidden(id, backend) {
            let ty = Type::Pointer(Box::new(self.fields[i].ty.clone()));
            out.push(format!("{} csxx_data{i}", emit::ty(&ty, backend)?));
        }
        Ok(())
    }
    pub fn args(&self, args: &mut Vec<String>, id: usize, backend: Backend) {
        args.extend(
            self.hidden(id, backend)
                .iter()
                .map(|i| format!("csxx_data{i}")),
        );
    }

    pub fn declarations(&self, out: &mut String, backend: Backend) -> Result<()> {
        for (index, field) in self.fields.iter().enumerate() {
            let ty = emit::ty(&field.ty, backend)?;
            if backend == Backend::Nvidia {
                let storage = if field.constant {
                    "__constant__"
                } else {
                    "__device__"
                };
                writeln!(out, "{storage} {ty} csxx_data{index}[{}];", field.count)?;
                if !field.visible {
                    continue;
                }
                writeln!(
                    out,
                    "extern \"C\" const void* gpu_data_{index}() {{ return reinterpret_cast<const void*>(&csxx_data{index}); }}"
                )?;
            }
        }
        Ok(())
    }
    pub fn bindings(&self, out: &mut String, library: &str, backend: Backend) -> Result<()> {
        for (name, value, visible) in &self.constants {
            if !visible {
                continue;
            }
            writeln!(out, "    public const int @{name} = {value};")?;
        }
        for (index, field) in self.fields.iter().enumerate() {
            if !field.visible {
                continue;
            }
            let name = &field.name;
            if backend == Backend::Nvidia {
                writeln!(
                    out,
                    "    [DllImport(\"{library}\", EntryPoint = \"gpu_data_{index}\")]\n    private static extern nint __csxxData{index}();\n    public static nint @{name} => __csxxData{index}();"
                )?;
            } else {
                writeln!(
                    out,
                    "    public static nint @{name} => new System.IntPtr({}L);",
                    Self::token(index)
                )?;
            }
        }
        if backend != Backend::Nvidia && !self.fields.is_empty() {
            writeln!(
                out,
                "    internal static ulong __csxxSymbolBytes(nint symbol)\n    {{"
            )?;
            for (index, field) in self.fields.iter().enumerate() {
                writeln!(
                    out,
                    "        if (symbol.ToInt64() == {}L) return {}UL;",
                    Self::token(index),
                    field.bytes
                )?;
            }
            writeln!(out, "        return 0UL;\n    }}")?;
        }
        Ok(())
    }
    pub fn token(index: usize) -> i64 {
        -0x4353_5858_0000_0000_i64 + index as i64
    }
}
