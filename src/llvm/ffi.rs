//! Target-aware C ABI lowering for [DllImport] imports and [UnmanagedCallersOnly] callbacks.
use super::{Emitter, Expr, Function, Label, Program, Type, escape, ty};
use crate::ast::{FfiAttr, Struct};
use std::{collections::HashMap, fmt::Write};
mod delegates;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetArch {
    AArch64,
    X86_64SysV,
    X86_64Win64,
    AArch64Win64,
    Wasm32,
    RiscV64,
}

impl Default for TargetArch {
    fn default() -> Self {
        Self::host()
    }
}

impl TargetArch {
    pub fn host() -> Self {
        if cfg!(target_arch = "wasm32") {
            Self::Wasm32
        } else if cfg!(all(target_arch = "aarch64", windows)) {
            Self::AArch64Win64
        } else if cfg!(target_arch = "aarch64") {
            Self::AArch64
        } else if cfg!(windows) {
            Self::X86_64Win64
        } else {
            Self::X86_64SysV
        }
    }

    #[allow(dead_code)]
    pub fn from_triple(triple: &str) -> Self {
        if triple.starts_with("wasm32") {
            Self::Wasm32
        } else if triple.starts_with("riscv64") {
            Self::RiscV64
        } else if triple.starts_with("aarch64") && triple.contains("windows") {
            Self::AArch64Win64
        } else if triple.starts_with("aarch64") || triple.starts_with("arm64") {
            Self::AArch64
        } else if triple.starts_with("x86_64")
            && (triple.contains("windows") || triple.contains("uefi"))
        {
            Self::X86_64Win64
        } else {
            Self::X86_64SysV
        }
    }

    pub fn pointer_bytes(self) -> usize {
        if self == Self::Wasm32 { 4 } else { 8 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeafKind {
    Int,
    Float32,
    Float64,
}

#[derive(Clone, Copy, Debug)]
struct LeafField {
    offset: usize,
    size: usize,
    kind: LeafKind,
}

#[derive(Clone, Debug)]
struct CLayout {
    size: usize,
    align: usize,
    leaves: Vec<LeafField>,
}

#[derive(Clone, Debug)]
pub(crate) struct ComputedStructLayout {
    pub size: usize,
    pub align: usize,
    pub field_offsets: Vec<usize>,
    pub field_aligns: Vec<usize>,
}

fn align_to(offset: usize, align: usize) -> usize {
    offset.saturating_add(align - 1) & !(align - 1)
}

fn effective_offset_align(offset: usize, cap_align: usize) -> usize {
    if offset == 0 {
        return cap_align.max(1);
    }
    let pow2 = 1usize << offset.trailing_zeros();
    pow2.min(cap_align).max(1)
}

pub(crate) fn compute_struct_layout(
    s: &Struct,
    structs: &HashMap<String, Struct>,
    arch: TargetArch,
) -> ComputedStructLayout {
    let layout = compute_struct_c_layout(s, &|name| &structs[name], arch);
    layout.0
}

fn compute_struct_c_layout<'a>(
    s: &Struct,
    structs: &impl Fn(&str) -> &'a Struct,
    arch: TargetArch,
) -> (ComputedStructLayout, CLayout) {
    if crate::stdlib::is_vector128(&s.name) {
        let info = ComputedStructLayout {
            size: 16,
            align: 16,
            field_offsets: vec![0],
            field_aligns: vec![16],
        };
        return (
            info,
            CLayout {
                size: 16,
                align: 16,
                leaves: vec![
                    LeafField {
                        offset: 0,
                        size: 8,
                        kind: LeafKind::Int,
                    },
                    LeafField {
                        offset: 8,
                        size: 8,
                        kind: LeafKind::Int,
                    },
                ],
            },
        );
    }
    if crate::stdlib::is_vector256(&s.name) {
        let info = ComputedStructLayout {
            size: 32,
            align: 32,
            field_offsets: vec![0],
            field_aligns: vec![32],
        };
        return (
            info,
            CLayout {
                size: 32,
                align: 32,
                leaves: (0..4)
                    .map(|i| LeafField {
                        offset: i * 8,
                        size: 8,
                        kind: LeafKind::Int,
                    })
                    .collect(),
            },
        );
    }
    if let Some(count) = s.inline_array {
        let n = (count as usize).max(1);
        let sub = compute_layout(&s.fields[0].1, structs, arch);
        let stride = align_to(sub.size.max(1), sub.align);
        let size = stride.saturating_mul(n);
        let mut leaves = Vec::with_capacity(sub.leaves.len() * n.min(8));
        if n <= 8 {
            for idx in 0..n {
                for mut leaf in sub.leaves.clone() {
                    leaf.offset = leaf.offset.saturating_add(idx.saturating_mul(stride));
                    leaves.push(leaf);
                }
            }
        }
        let info = ComputedStructLayout {
            size,
            align: sub.align,
            field_offsets: vec![0],
            field_aligns: vec![sub.align],
        };
        return (
            info,
            CLayout {
                size,
                align: sub.align,
                leaves,
            },
        );
    }
    let pack = s
        .layout
        .and_then(|l| l.pack)
        .filter(|&p| p > 0)
        .map(|p| p as usize);
    let min_size = s.layout.and_then(|l| l.size).unwrap_or(0) as usize;
    let is_explicit = s
        .layout
        .is_some_and(|l| l.kind == crate::ast::StructLayoutKind::Explicit);
    let mut offset = 0usize;
    let mut max_end = 0usize;
    let mut max_align = 1usize;
    let mut leaves = Vec::new();
    let mut field_offsets = Vec::with_capacity(s.fields.len());
    let mut field_aligns = Vec::with_capacity(s.fields.len());

    for (idx, (_, ft, _)) in s.fields.iter().enumerate() {
        let sub = compute_layout(ft, structs, arch);
        let capped_align = pack.map_or(sub.align, |p| sub.align.min(p)).max(1);
        let field_off = if is_explicit {
            s.field_offsets.get(idx).and_then(|o| *o).unwrap_or(0) as usize
        } else {
            align_to(offset, capped_align)
        };
        let eff_align = effective_offset_align(field_off, capped_align);
        field_offsets.push(field_off);
        field_aligns.push(eff_align);
        for mut leaf in sub.leaves {
            leaf.offset = leaf.offset.saturating_add(field_off);
            leaves.push(leaf);
        }
        let end = field_off.saturating_add(sub.size);
        if end > max_end {
            max_end = end;
        }
        if !is_explicit {
            offset = end;
        }
        max_align = max_align.max(capped_align);
    }
    let raw_size = if is_explicit { max_end } else { offset };
    let size = align_to(raw_size.max(min_size).max(1), max_align);
    let info = ComputedStructLayout {
        size,
        align: max_align,
        field_offsets,
        field_aligns,
    };
    (
        info,
        CLayout {
            size,
            align: max_align,
            leaves,
        },
    )
}

// Lookup is shared with the front end, whose type table borrows source
// declarations. Computing a stack stride must not clone the entire program.
pub(crate) fn stack_stride(ty: &Type, structs: &HashMap<&str, &Struct>) -> u32 {
    // Semantic checks precede target selection. All supported 64-bit ABIs
    // have the same field layout and bound their 32-bit counterparts.
    let layout = compute_layout(ty, &|n| structs[n], TargetArch::X86_64SysV);
    u32::try_from(layout.size).unwrap_or(u32::MAX)
}

fn compute_layout<'a>(
    t: &Type,
    structs: &impl Fn(&str) -> &'a Struct,
    arch: TargetArch,
) -> CLayout {
    let ptr_size = arch.pointer_bytes();
    match t {
        Type::Bool | Type::Byte | Type::SByte => CLayout {
            size: 1,
            align: 1,
            leaves: vec![LeafField {
                offset: 0,
                size: 1,
                kind: LeafKind::Int,
            }],
        },
        Type::Short | Type::UShort | Type::Char | Type::Half | Type::BFloat16 => CLayout {
            size: 2,
            align: 2,
            leaves: vec![LeafField {
                offset: 0,
                size: 2,
                kind: LeafKind::Int,
            }],
        },
        Type::Int | Type::UInt => CLayout {
            size: 4,
            align: 4,
            leaves: vec![LeafField {
                offset: 0,
                size: 4,
                kind: LeafKind::Int,
            }],
        },
        Type::Long | Type::ULong => CLayout {
            size: 8,
            align: 8,
            leaves: vec![LeafField {
                offset: 0,
                size: 8,
                kind: LeafKind::Int,
            }],
        },
        Type::Enum(def) => compute_layout(&def.underlying(), structs, arch),
        Type::Float => CLayout {
            size: 4,
            align: 4,
            leaves: vec![LeafField {
                offset: 0,
                size: 4,
                kind: LeafKind::Float32,
            }],
        },
        Type::Double => CLayout {
            size: 8,
            align: 8,
            leaves: vec![LeafField {
                offset: 0,
                size: 8,
                kind: LeafKind::Float64,
            }],
        },
        Type::Pointer(_) | Type::ByRef(..) => CLayout {
            size: ptr_size,
            align: ptr_size,
            leaves: vec![LeafField {
                offset: 0,
                size: ptr_size,
                kind: LeafKind::Int,
            }],
        },
        Type::Struct(name)
            if matches!(
                name.as_str(),
                crate::stdlib::INT_PTR | crate::stdlib::UINT_PTR
            ) =>
        {
            CLayout {
                size: ptr_size,
                align: ptr_size,
                leaves: vec![LeafField {
                    offset: 0,
                    size: ptr_size,
                    kind: LeafKind::Int,
                }],
            }
        }
        Type::Struct(name) => compute_struct_c_layout(structs(name), structs, arch).1,
        _ => unreachable!("unexpected non-FFI layout type {t}"),
    }
}

#[derive(Clone, Debug)]
pub(super) enum AbiLowering {
    Void,
    Direct {
        ir_ty: String,
        attr: &'static str,
    },
    NativeInt {
        csxx_ty: String,
        unsigned: bool,
        narrow_32: bool,
    },
    CoercedStruct {
        csxx_ty: String,
        abi_ty: String,
        struct_size: usize,
        abi_size: usize,
        align: usize,
    },
    IndirectStruct {
        csxx_ty: String,
        align: usize,
        byval: bool,
    },
}

pub(super) fn classify_type(
    t: &Type,
    structs: &HashMap<String, Struct>,
    arch: TargetArch,
) -> AbiLowering {
    match t {
        Type::Void => AbiLowering::Void,
        Type::Bool => AbiLowering::Direct {
            ir_ty: "i1".into(),
            attr: " zeroext",
        },
        Type::SByte => AbiLowering::Direct {
            ir_ty: "i8".into(),
            attr: " signext",
        },
        Type::Byte => AbiLowering::Direct {
            ir_ty: "i8".into(),
            attr: " zeroext",
        },
        Type::Short => AbiLowering::Direct {
            ir_ty: "i16".into(),
            attr: " signext",
        },
        Type::UShort | Type::Char | Type::Half | Type::BFloat16 => AbiLowering::Direct {
            ir_ty: "i16".into(),
            attr: " zeroext",
        },
        Type::Int | Type::UInt => AbiLowering::Direct {
            ir_ty: "i32".into(),
            attr: "",
        },
        Type::Long | Type::ULong => AbiLowering::Direct {
            ir_ty: "i64".into(),
            attr: "",
        },
        Type::Enum(def) => classify_type(&def.underlying(), structs, arch),
        Type::Float => AbiLowering::Direct {
            ir_ty: "float".into(),
            attr: "",
        },
        Type::Double => AbiLowering::Direct {
            ir_ty: "double".into(),
            attr: "",
        },
        Type::Pointer(_) | Type::ByRef(..) => AbiLowering::Direct {
            ir_ty: "ptr".into(),
            attr: "",
        },
        Type::Struct(name)
            if matches!(
                name.as_str(),
                crate::stdlib::INT_PTR | crate::stdlib::UINT_PTR
            ) =>
        {
            AbiLowering::NativeInt {
                csxx_ty: ty(t),
                unsigned: name == crate::stdlib::UINT_PTR,
                narrow_32: arch == TargetArch::Wasm32,
            }
        }
        Type::Struct(_) => {
            let csxx_ty = ty(t);
            let layout = compute_layout(t, &|name| &structs[name], arch);
            match arch {
                TargetArch::AArch64 | TargetArch::AArch64Win64 => {
                    let n = layout.leaves.len();
                    if (1..=4).contains(&n)
                        && layout.leaves.iter().all(|l| l.kind == LeafKind::Float32)
                        && layout.size == n * 4
                    {
                        return AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: format!("[{n} x float]"),
                            struct_size: layout.size,
                            abi_size: n * 4,
                            align: layout.align.max(4),
                        };
                    }
                    if (1..=4).contains(&n)
                        && layout.leaves.iter().all(|l| l.kind == LeafKind::Float64)
                        && layout.size == n * 8
                    {
                        return AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: format!("[{n} x double]"),
                            struct_size: layout.size,
                            abi_size: n * 8,
                            align: layout.align.max(8),
                        };
                    }
                    if layout.size <= 8 {
                        let (abi_ty, abi_size) = if layout.size <= 1 {
                            ("i8", 1)
                        } else if layout.size <= 2 {
                            ("i16", 2)
                        } else if layout.size <= 4 {
                            ("i32", 4)
                        } else {
                            ("i64", 8)
                        };
                        AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: abi_ty.into(),
                            struct_size: layout.size,
                            abi_size,
                            align: layout.align.max(abi_size),
                        }
                    } else if layout.size <= 16 {
                        AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: "[2 x i64]".into(),
                            struct_size: layout.size,
                            abi_size: 16,
                            align: layout.align.max(8),
                        }
                    } else {
                        AbiLowering::IndirectStruct {
                            csxx_ty,
                            align: layout.align,
                            byval: false,
                        }
                    }
                }
                TargetArch::X86_64SysV => {
                    if layout.size > 16 {
                        return AbiLowering::IndirectStruct {
                            csxx_ty,
                            align: layout.align,
                            byval: true,
                        };
                    }
                    let classify_eightbyte =
                        |lo: usize, hi: usize| -> Option<(&'static str, usize)> {
                            let overlapping: Vec<_> = layout
                                .leaves
                                .iter()
                                .filter(|l| l.offset < hi && l.offset + l.size > lo)
                                .collect();
                            if overlapping.is_empty() {
                                return None;
                            }
                            let all_sse = overlapping
                                .iter()
                                .all(|l| matches!(l.kind, LeafKind::Float32 | LeafKind::Float64));
                            let span_end = overlapping
                                .iter()
                                .map(|l| (l.offset + l.size).min(hi) - lo)
                                .max()
                                .unwrap_or(8);
                            if all_sse {
                                if span_end <= 4 {
                                    Some(("float", 4))
                                } else {
                                    Some(("double", 8))
                                }
                            } else if span_end <= 1 {
                                Some(("i8", 1))
                            } else if span_end <= 2 {
                                Some(("i16", 2))
                            } else if span_end <= 4 {
                                Some(("i32", 4))
                            } else {
                                Some(("i64", 8))
                            }
                        };
                    let eb0 = classify_eightbyte(0, 8).unwrap_or(("i64", 8));
                    if let Some(eb1) = classify_eightbyte(8, 16) {
                        // When a second eightbyte exists, eightbyte 0 occupies full 8 bytes.
                        let t0 = if eb0.0 == "float" {
                            "double"
                        } else if eb0.0.starts_with('i') {
                            "i64"
                        } else {
                            eb0.0
                        };
                        AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: format!("{{ {t0}, {} }}", eb1.0),
                            struct_size: layout.size,
                            abi_size: 8 + eb1.1,
                            align: layout.align.max(8),
                        }
                    } else {
                        AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: eb0.0.into(),
                            struct_size: layout.size,
                            abi_size: eb0.1,
                            align: layout.align.max(eb0.1),
                        }
                    }
                }
                TargetArch::X86_64Win64 => match layout.size {
                    1 => AbiLowering::CoercedStruct {
                        csxx_ty,
                        abi_ty: "i8".into(),
                        struct_size: 1,
                        abi_size: 1,
                        align: layout.align,
                    },
                    2 => AbiLowering::CoercedStruct {
                        csxx_ty,
                        abi_ty: "i16".into(),
                        struct_size: 2,
                        abi_size: 2,
                        align: layout.align.max(2),
                    },
                    4 => AbiLowering::CoercedStruct {
                        csxx_ty,
                        abi_ty: "i32".into(),
                        struct_size: 4,
                        abi_size: 4,
                        align: layout.align.max(4),
                    },
                    8 => AbiLowering::CoercedStruct {
                        csxx_ty,
                        abi_ty: "i64".into(),
                        struct_size: 8,
                        abi_size: 8,
                        align: layout.align.max(8),
                    },
                    _ => AbiLowering::IndirectStruct {
                        csxx_ty,
                        align: layout.align,
                        byval: false,
                    },
                },
                TargetArch::RiscV64 => {
                    if layout.size <= 8 {
                        let (abi_ty, abi_size) = if layout.leaves.len() == 1
                            && layout.leaves[0].kind == LeafKind::Float32
                            && layout.size == 4
                        {
                            ("float", 4)
                        } else if layout.leaves.len() == 1
                            && layout.leaves[0].kind == LeafKind::Float64
                            && layout.size == 8
                        {
                            ("double", 8)
                        } else {
                            ("i64", 8)
                        };
                        AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: abi_ty.into(),
                            struct_size: layout.size,
                            abi_size,
                            align: layout.align.max(abi_size),
                        }
                    } else if layout.size <= 16 {
                        AbiLowering::CoercedStruct {
                            csxx_ty,
                            abi_ty: "[2 x i64]".into(),
                            struct_size: layout.size,
                            abi_size: 16,
                            align: layout.align.max(8),
                        }
                    } else {
                        AbiLowering::IndirectStruct {
                            csxx_ty,
                            align: layout.align,
                            byval: false,
                        }
                    }
                }
                TargetArch::Wasm32 => {
                    if layout.leaves.len() == 1 {
                        let only = &structs[match t {
                            Type::Struct(n) => n,
                            _ => unreachable!(),
                        }]
                        .fields[0]
                            .1;
                        if !matches!(only, Type::Struct(_)) {
                            let inner_ir = ty(only);
                            return AbiLowering::CoercedStruct {
                                csxx_ty,
                                abi_ty: inner_ir,
                                struct_size: layout.size,
                                abi_size: layout.size,
                                align: layout.align,
                            };
                        }
                    }
                    AbiLowering::IndirectStruct {
                        csxx_ty,
                        align: layout.align,
                        byval: false,
                    }
                }
            }
        }
        _ => unreachable!("unsupported FFI type {t}"),
    }
}

#[derive(Clone, Debug)]
pub(super) struct FfiSignature {
    pub ret: AbiLowering,
    pub params: Vec<AbiLowering>,
}

impl FfiSignature {
    fn of(f: &Function, structs: &HashMap<String, Struct>, arch: TargetArch) -> Self {
        Self {
            ret: classify_type(&f.ret, structs, arch),
            params: f.locals[..f.param_count]
                .iter()
                .map(|t| classify_type(t, structs, arch))
                .collect(),
        }
    }

    fn llvm_parts(&self) -> (String, Vec<String>) {
        let mut params = Vec::new();
        let ret_ty = match &self.ret {
            AbiLowering::Void => "void".to_owned(),
            AbiLowering::Direct { ir_ty, attr } => format!("{attr} {ir_ty}").trim().to_owned(),
            AbiLowering::NativeInt { narrow_32, .. } => {
                if *narrow_32 { "i32" } else { "i64" }.to_owned()
            }
            AbiLowering::CoercedStruct { abi_ty, .. } => abi_ty.clone(),
            AbiLowering::IndirectStruct { csxx_ty, align, .. } => {
                params.push(format!("ptr noalias sret({csxx_ty}) align {align}"));
                "void".to_owned()
            }
        };
        for p in &self.params {
            match p {
                AbiLowering::Void => unreachable!(),
                AbiLowering::Direct { ir_ty, attr } => {
                    params.push(format!("{ir_ty}{attr}"));
                }
                AbiLowering::NativeInt { narrow_32, .. } => {
                    params.push(if *narrow_32 { "i32" } else { "i64" }.to_owned());
                }
                AbiLowering::CoercedStruct { abi_ty, .. } => {
                    params.push(abi_ty.clone());
                }
                AbiLowering::IndirectStruct {
                    csxx_ty,
                    align,
                    byval,
                } => {
                    if *byval {
                        params.push(format!("ptr byval({csxx_ty}) align {align}"));
                    } else {
                        params.push("ptr".to_owned());
                    }
                }
            }
        }
        (ret_ty, params)
    }

    fn call_ret_ty(&self) -> &str {
        match &self.ret {
            AbiLowering::Void | AbiLowering::IndirectStruct { .. } => "void",
            AbiLowering::Direct { ir_ty, .. } => ir_ty,
            AbiLowering::NativeInt { narrow_32, .. } => {
                if *narrow_32 {
                    "i32"
                } else {
                    "i64"
                }
            }
            AbiLowering::CoercedStruct { abi_ty, .. } => abi_ty,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum FfiImportKind {
    Static(String),
    Dynamic {
        slot_global: String,
        lib_global: String,
        sym_global: String,
    },
}

#[derive(Clone, Debug)]
pub(super) struct FfiImport {
    pub kind: FfiImportKind,
    pub sig: FfiSignature,
    pub set_last_error: bool,
}

#[derive(Clone, Debug)]
pub(super) struct FfiExport {
    pub wrapper_symbol: String,
    pub public_linkage: bool,
    pub sig: FfiSignature,
}

impl Emitter {
    pub(super) fn entry_alloca(&mut self, alloc_ty: &str, align: usize) -> String {
        self.next += 1;
        let slot = format!("%ffi.tmp.{}", self.next);
        writeln!(
            self.stack_slots,
            "  {slot} = alloca {alloc_ty}, align {align}"
        )
        .unwrap();
        slot
    }

    fn c_string_global(&mut self, text: &str) -> String {
        self.next += 1;
        let id = self.frames.len() + self.strings.len() + self.ffi_cstrings;
        self.ffi_cstrings += 1;
        let sym = format!("@csxx.cstr.{id}");
        let len = text.len() + 1;
        writeln!(
            self.globals,
            "{sym} = private unnamed_addr constant [{len} x i8] c\"{}\\00\"",
            escape(text.as_bytes())
        )
        .unwrap();
        sym
    }

    pub(super) fn register_ffi(&mut self, program: &Program) {
        let structs_map: HashMap<String, Struct> = program
            .structs
            .iter()
            .map(|s| (s.name.clone(), s.clone()))
            .collect();
        for (id, f) in program.functions.iter().enumerate() {
            let Some(ffi) = &f.ffi else { continue };
            if matches!(ffi, FfiAttr::ComMethod(_)) {
                continue;
            }
            let sig = FfiSignature::of(f, &structs_map, self.target_arch);
            match ffi {
                FfiAttr::ComMethod(_) => continue,
                FfiAttr::Import {
                    library,
                    entry_point,
                    set_last_error,
                } => {
                    let sym_name = entry_point.clone().unwrap_or_else(|| {
                        f.source
                            .as_ref()
                            .and_then(|(n, _)| n.rsplit('.').next())
                            .unwrap_or("extern")
                            .to_owned()
                    });
                    let kind = if library == "__Internal" {
                        let (ret_decl, params_decl) = sig.llvm_parts();
                        writeln!(
                            self.globals,
                            "declare {ret_decl} @{sym_name}({})",
                            params_decl.join(", ")
                        )
                        .unwrap();
                        FfiImportKind::Static(sym_name)
                    } else if self.target_arch == TargetArch::Wasm32 {
                        let (ret_decl, params_decl) = sig.llvm_parts();
                        writeln!(
                            self.globals,
                            "declare {ret_decl} @{sym_name}({}) #0\n; wasm import {library}.{sym_name}",
                            params_decl.join(", ")
                        )
                        .unwrap();
                        // Attach explicit WebAssembly import module/name attributes via a dedicated attribute group.
                        let attr_id = 1000 + id;
                        let decl_old = format!(
                            "declare {ret_decl} @{sym_name}({}) #0",
                            params_decl.join(", ")
                        );
                        let decl_new = format!(
                            "declare {ret_decl} @{sym_name}({}) #{attr_id}\nattributes #{attr_id} = {{ \"wasm-import-module\"=\"{}\" \"wasm-import-name\"=\"{}\" }}",
                            params_decl.join(", "),
                            escape(library.as_bytes()),
                            escape(sym_name.as_bytes())
                        );
                        self.globals = self.globals.replacen(&decl_old, &decl_new, 1);
                        FfiImportKind::Static(sym_name)
                    } else {
                        let slot_global = format!("@csxx.ffi.slot.{id}");
                        writeln!(self.globals, "{slot_global} = internal global ptr null").unwrap();
                        let lib_global = self.c_string_global(library);
                        let sym_global = self.c_string_global(&sym_name);
                        FfiImportKind::Dynamic {
                            slot_global,
                            lib_global,
                            sym_global,
                        }
                    };
                    self.ffi_imports.insert(
                        id,
                        FfiImport {
                            kind,
                            sig,
                            set_last_error: *set_last_error,
                        },
                    );
                }
                FfiAttr::Export { entry_point } => {
                    let (wrapper_symbol, public_linkage) = match entry_point {
                        Some(sym) => (sym.clone(), true),
                        None => (format!("csxx.cb.{id}"), false),
                    };
                    self.ffi_exports.insert(
                        id,
                        FfiExport {
                            wrapper_symbol,
                            public_linkage,
                            sig,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn lower_arg_to_c(&mut self, lowering: &AbiLowering, val: String) -> String {
        match lowering {
            AbiLowering::Void => unreachable!(),
            AbiLowering::Direct { ir_ty, attr } => format!("{ir_ty}{attr} {val}"),
            AbiLowering::NativeInt {
                csxx_ty, narrow_32, ..
            } => {
                let raw = self.value(format_args!("extractvalue {csxx_ty} {val}, 0"));
                if *narrow_32 {
                    let t = self.value(format_args!("trunc i64 {raw} to i32"));
                    format!("i32 {t}")
                } else {
                    format!("i64 {raw}")
                }
            }
            AbiLowering::CoercedStruct {
                csxx_ty,
                abi_ty,
                struct_size,
                abi_size,
                align,
            } => {
                let bytes = (*struct_size).max(*abi_size);
                let slot = self.entry_alloca(&format!("[{bytes} x i8]"), (*align).max(8));
                if abi_size > struct_size {
                    self.line(format_args!(
                        "call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {bytes}, i1 false)"
                    ));
                }
                self.line(format_args!(
                    "store {csxx_ty} {val}, ptr {slot}, align {align}"
                ));
                let loaded = self.value(format_args!("load {abi_ty}, ptr {slot}, align {align}"));
                format!("{abi_ty} {loaded}")
            }
            AbiLowering::IndirectStruct {
                csxx_ty,
                align,
                byval,
            } => {
                let slot = self.entry_alloca(csxx_ty, *align);
                self.line(format_args!(
                    "store {csxx_ty} {val}, ptr {slot}, align {align}"
                ));
                if *byval {
                    format!("ptr byval({csxx_ty}) align {align} {slot}")
                } else {
                    format!("ptr {slot}")
                }
            }
        }
    }

    pub(super) fn lift_c_value(&mut self, lowering: &AbiLowering, c_val: String) -> String {
        match lowering {
            AbiLowering::Void => String::new(),
            AbiLowering::Direct { .. } => c_val,
            AbiLowering::NativeInt {
                csxx_ty,
                unsigned,
                narrow_32,
            } => {
                let raw = if *narrow_32 {
                    let op = if *unsigned { "zext" } else { "sext" };
                    self.value(format_args!("{op} i32 {c_val} to i64"))
                } else {
                    c_val
                };
                self.value(format_args!(
                    "insertvalue {csxx_ty} zeroinitializer, i64 {raw}, 0"
                ))
            }
            AbiLowering::CoercedStruct {
                csxx_ty,
                abi_ty,
                struct_size,
                abi_size,
                align,
            } => {
                let bytes = (*struct_size).max(*abi_size);
                let slot = self.entry_alloca(&format!("[{bytes} x i8]"), (*align).max(8));
                self.line(format_args!(
                    "store {abi_ty} {c_val}, ptr {slot}, align {align}"
                ));
                self.value(format_args!("load {csxx_ty}, ptr {slot}, align {align}"))
            }
            AbiLowering::IndirectStruct { csxx_ty, align, .. } => {
                self.value(format_args!("load {csxx_ty}, ptr {c_val}, align {align}"))
            }
        }
    }

    pub(super) fn invoke_ffi(&mut self, id: usize, args: &[Expr]) -> String {
        let import = self.ffi_imports[&id].clone();
        let raw_vals: Vec<String> = args.iter().map(|a| self.expr(a)).collect();
        let mut c_args = Vec::new();
        let mut sret_slot = None;
        if let AbiLowering::IndirectStruct { csxx_ty, align, .. } = &import.sig.ret {
            let slot = self.entry_alloca(csxx_ty, *align);
            c_args.push(format!("ptr noalias sret({csxx_ty}) align {align} {slot}"));
            sret_slot = Some((slot, csxx_ty.clone(), *align));
        }
        for (val, param_abi) in raw_vals.into_iter().zip(&import.sig.params) {
            c_args.push(self.lower_arg_to_c(param_abi, val));
        }
        let callee = match &import.kind {
            FfiImportKind::Static(sym) => format!("@{sym}"),
            FfiImportKind::Dynamic {
                slot_global,
                lib_global,
                sym_global,
            } => {
                let fn_ptr = self.value(format_args!(
                    "call ptr @csxx_ffi_resolve(ptr {slot_global}, ptr {lib_global}, ptr {sym_global})"
                ));
                self.checked_pointer(&fn_ptr);
                fn_ptr
            }
        };
        let saved_frame = if self.gc.is_active()
            && (!self.ffi_exports.is_empty() || !self.gc.delegates.is_empty())
        {
            let frame = self.frame();
            Some(self.value(format_args!("call ptr @csxx_ffi_enter(ptr {frame})")))
        } else {
            None
        };
        let ret_ir = import.sig.call_ret_ty();
        let call_attr = match &import.sig.ret {
            AbiLowering::Direct { attr, .. } if !attr.is_empty() => *attr,
            _ => "",
        };
        let call_str = format!("call{call_attr} {ret_ir} {callee}({})", c_args.join(", "));
        let raw_ret = if ret_ir == "void" {
            self.line(call_str);
            String::new()
        } else {
            self.value(call_str)
        };
        if import.set_last_error {
            self.line("call void @csxx_capture_last_error()");
        }
        if let Some(prev) = saved_frame {
            self.line(format_args!("call void @csxx_ffi_leave(ptr {prev})"));
        }
        if self.gc.throws(id) {
            self.check_exception();
        }
        if let Some((slot, csxx_ty, align)) = sret_slot {
            return self.value(format_args!("load {csxx_ty}, ptr {slot}, align {align}"));
        }
        self.lift_c_value(&import.sig.ret, raw_ret)
    }

    pub(super) fn emit_ffi_exports(&mut self, program: &Program) {
        self.location = None;
        let mut exports: Vec<(usize, FfiExport)> = self
            .ffi_exports
            .iter()
            .map(|(&id, e)| (id, e.clone()))
            .collect();
        self.delegate_exports(program, &mut exports);
        for (id, export) in exports {
            let f = &program.functions[id];
            let delegated = self.gc.delegates.contains(&id);
            let (ret_decl, param_decls) = export.sig.llvm_parts();
            let has_sret = matches!(export.sig.ret, AbiLowering::IndirectStruct { .. });
            let mut named_params = Vec::new();
            for (idx, decl) in param_decls.iter().enumerate() {
                if idx == 0 && has_sret {
                    named_params.push(format!("{decl} %sret"));
                } else {
                    let arg_idx = idx - usize::from(has_sret);
                    named_params.push(format!("{decl} %c{arg_idx}"));
                }
            }
            let linkage = if export.public_linkage {
                ""
            } else {
                "internal "
            };
            if delegated {
                named_params.insert(0, "ptr %entry_fn".into());
            }
            let wasm_export = if export.public_linkage && self.target_arch == TargetArch::Wasm32 {
                format!(
                    " \"wasm-export-name\"=\"{}\"",
                    escape(export.wrapper_symbol.as_bytes())
                )
            } else {
                String::new()
            };
            let section_attr = if let Some(sec) = &f.linker_section {
                self.used_symbols
                    .push(format!("@{}", export.wrapper_symbol));
                format!(" section \"{}\"", escape(sec.as_bytes()))
            } else {
                String::new()
            };
            writeln!(
                self.code,
                "\ndefine {linkage}{ret_decl} @{}({}){wasm_export}{section_attr} {{",
                export.wrapper_symbol,
                named_params.join(", ")
            )
            .unwrap();
            self.next = 0;
            self.stack_slots.clear();
            self.start(Label("entry", 0));
            let entry_pos = self.code.len();
            let mut csxx_args = Vec::new();
            if delegated {
                let receiver = self.value("call ptr @csxx_ffi_delegate_target(ptr %entry_fn)");
                let missing = self.value(format_args!("icmp eq ptr {receiver}, null"));
                let unavailable = self.label("delegate.unavailable");
                let ready = self.label("delegate.ready");
                self.branch(&missing, unavailable, ready);
                self.start(unavailable);
                if f.ret == Type::Void {
                    self.end("ret void");
                } else {
                    self.end(format_args!(
                        "ret {} zeroinitializer",
                        export.sig.call_ret_ty()
                    ));
                }
                self.start(ready);
                csxx_args.push(format!("ptr {receiver}"));
            }
            for (i, param_abi) in export.sig.params.iter().enumerate() {
                let param_ty = &f.locals[i + usize::from(delegated)];
                let lifted = self.lift_c_value(param_abi, format!("%c{i}"));
                csxx_args.push(format!("{} {lifted}", ty(param_ty)));
            }
            if self.gc.polls(id) {
                let parent = self.value("call ptr @csxx_ffi_current()");
                csxx_args.push(format!("ptr {parent}"));
            }
            let call_csxx = format!("call {} @csxx.{id}({})", ty(&f.ret), csxx_args.join(", "));
            let csxx_res = if f.ret == Type::Void {
                self.line(call_csxx);
                String::new()
            } else {
                self.value(call_csxx)
            };
            // If an unhandled exception occurred inside the callback, leave csxx_pending
            // set for the enclosing CSharpX caller and return a clean zero value to C.
            let pending = if self.gc.throws(id) {
                let err = self.value("load ptr, ptr @csxx_pending");
                Some(self.value(format_args!("icmp ne ptr {err}, null")))
            } else {
                None
            };
            if let Some(failed) = pending {
                let fail_bb = self.label("cb.err");
                let ok_bb = self.label("cb.ok");
                self.branch(&failed, fail_bb, ok_bb);
                self.start(fail_bb);
                match &export.sig.ret {
                    AbiLowering::Void => self.end("ret void"),
                    AbiLowering::IndirectStruct { csxx_ty, align, .. } => {
                        self.line(format_args!(
                            "store {csxx_ty} zeroinitializer, ptr %sret, align {align}"
                        ));
                        self.end("ret void");
                    }
                    _ => {
                        let ret_ir = export.sig.call_ret_ty();
                        let zero = if matches!(ret_ir, "float" | "double") {
                            "0.0"
                        } else if ret_ir.starts_with('[') || ret_ir.starts_with('{') {
                            "zeroinitializer"
                        } else if ret_ir == "ptr" {
                            "null"
                        } else {
                            "0"
                        };
                        self.end(format_args!("ret {ret_ir} {zero}"));
                    }
                }
                self.start(ok_bb);
            }
            match &export.sig.ret {
                AbiLowering::Void => self.end("ret void"),
                AbiLowering::IndirectStruct { csxx_ty, align, .. } => {
                    self.line(format_args!(
                        "store {csxx_ty} {csxx_res}, ptr %sret, align {align}"
                    ));
                    self.end("ret void");
                }
                other => {
                    let lowered = self.lower_arg_to_c(other, csxx_res);
                    // strip optional parameter attribute from `ty attr val`
                    let ret_ir = export.sig.call_ret_ty();
                    let val_only = lowered.rsplit(' ').next().unwrap();
                    self.end(format_args!("ret {ret_ir} {val_only}"));
                }
            }
            if !self.stack_slots.is_empty() {
                self.code.insert_str(entry_pos, &self.stack_slots);
                self.stack_slots.clear();
            }
            self.code.push_str("}\n");
        }
    }

    pub(super) fn ptr_cast(&mut self, src_ty: &Type, dst_ty: &Type, val: String) -> String {
        let ptr_bits = if self.target_arch == TargetArch::Wasm32 {
            "i32"
        } else {
            "i64"
        };
        if matches!(src_ty, Type::Pointer(_)) && matches!(dst_ty, Type::Pointer(_)) {
            return val;
        }
        if matches!(src_ty, Type::Pointer(_)) {
            let addr = self.value(format_args!("ptrtoint ptr {val} to {ptr_bits}"));
            let addr64 = if ptr_bits == "i32" {
                let op = if dst_ty.unsigned()
                    || matches!(dst_ty, Type::Struct(n) if n == crate::stdlib::UINT_PTR)
                {
                    "zext"
                } else {
                    "sext"
                };
                self.value(format_args!("{op} i32 {addr} to i64"))
            } else {
                addr
            };
            if dst_ty.is_native_int() {
                return self.value(format_args!(
                    "insertvalue {} zeroinitializer, i64 {addr64}, 0",
                    ty(dst_ty)
                ));
            }
            return match dst_ty {
                Type::Long | Type::ULong => addr64,
                Type::Int | Type::UInt => self.value(format_args!("trunc i64 {addr64} to i32")),
                _ => unreachable!("unexpected PtrCast integer target {dst_ty}"),
            };
        }
        // integer or IntPtr/UIntPtr -> Pointer
        let int64_val = if src_ty.is_native_int() {
            self.value(format_args!("extractvalue {} {val}, 0", ty(src_ty)))
        } else {
            match src_ty {
                Type::Long | Type::ULong => val,
                Type::Int => self.value(format_args!("sext i32 {val} to i64")),
                Type::UInt => self.value(format_args!("zext i32 {val} to i64")),
                _ => unreachable!("unexpected PtrCast source {src_ty}"),
            }
        };
        let ptr_int = if ptr_bits == "i32" {
            self.value(format_args!("trunc i64 {int64_val} to i32"))
        } else {
            int64_val
        };
        self.value(format_args!("inttoptr {ptr_bits} {ptr_int} to ptr"))
    }
}
