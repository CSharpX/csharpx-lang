//! First-class LLVM `<N x T>` vector lowering for `Vector128<T>`, `Vector256<T>`,
//! `Sse2`, `Avx2`, `AdvSimd`, and `System.Threading.Volatile`.
use super::{Emitter, Expr, Type, ffi::TargetArch, ty};
use crate::hir::SimdIntrinsic;
use crate::sema::simd::parse_simd_vector;
use std::fmt::Write;

fn int_lane_ty(lane: &Type) -> &'static str {
    match lane {
        Type::Byte | Type::SByte => "i8",
        Type::Short | Type::UShort => "i16",
        Type::Int | Type::UInt | Type::Float => "i32",
        Type::Long | Type::ULong | Type::Double => "i64",
        _ => unreachable!("invalid SIMD lane {lane}"),
    }
}

fn lane_bits(lane: &Type) -> u32 {
    match lane {
        Type::Byte | Type::SByte => 8,
        Type::Short | Type::UShort => 16,
        Type::Int | Type::UInt | Type::Float => 32,
        Type::Long | Type::ULong | Type::Double => 64,
        _ => unreachable!("invalid SIMD lane {lane}"),
    }
}

fn volatile_align(t: &Type, ptr_bytes: usize) -> usize {
    match t {
        Type::Bool | Type::Byte | Type::SByte => 1,
        Type::Short | Type::UShort | Type::Char | Type::Half | Type::BFloat16 => 2,
        Type::Int | Type::UInt | Type::Float => 4,
        Type::Long | Type::ULong | Type::Double => 8,
        Type::Enum(def) => {
            if def.wide {
                8
            } else {
                4
            }
        }
        _ => ptr_bytes,
    }
}

impl Emitter {
    fn ensure_simd_decl(&mut self, key: &str, decl: &str) {
        if !self.simd_decls.contains(key) {
            self.simd_decls.insert(key.to_owned());
            writeln!(self.globals, "{decl}").unwrap();
        }
    }

    pub(super) fn emit_volatile_read(&mut self, result_ty: &Type, args: &[Expr]) -> String {
        let addr = self.expr(&args[0]);
        let align = volatile_align(result_ty, self.target_arch.pointer_bytes());
        match result_ty {
            Type::Bool => {
                let raw = self.value(format_args!(
                    "load atomic volatile i8, ptr {addr} acquire, align 1"
                ));
                self.value(format_args!("trunc i8 {raw} to i1"))
            }
            Type::Float => {
                let raw = self.value(format_args!(
                    "load atomic volatile i32, ptr {addr} acquire, align 4"
                ));
                self.value(format_args!("bitcast i32 {raw} to float"))
            }
            Type::Double => {
                let raw = self.value(format_args!(
                    "load atomic volatile i64, ptr {addr} acquire, align 8"
                ));
                self.value(format_args!("bitcast i64 {raw} to double"))
            }
            other if other.is_native_int() => {
                let raw = self.value(format_args!(
                    "load atomic volatile i64, ptr {addr} acquire, align 8"
                ));
                self.value(format_args!(
                    "insertvalue {} zeroinitializer, i64 {raw}, 0",
                    ty(other)
                ))
            }
            other => {
                let ir_t = ty(other);
                self.value(format_args!(
                    "load atomic volatile {ir_t}, ptr {addr} acquire, align {align}"
                ))
            }
        }
    }

    pub(super) fn emit_volatile_write(&mut self, args: &[Expr]) -> String {
        let addr = self.expr(&args[0]);
        let val_ty = &args[1].ty;
        let val = self.expr(&args[1]);
        let align = volatile_align(val_ty, self.target_arch.pointer_bytes());
        match val_ty {
            Type::Bool => {
                let raw = self.value(format_args!("zext i1 {val} to i8"));
                self.line(format_args!(
                    "store atomic volatile i8 {raw}, ptr {addr} release, align 1"
                ));
            }
            Type::Float => {
                let raw = self.value(format_args!("bitcast float {val} to i32"));
                self.line(format_args!(
                    "store atomic volatile i32 {raw}, ptr {addr} release, align 4"
                ));
            }
            Type::Double => {
                let raw = self.value(format_args!("bitcast double {val} to i64"));
                self.line(format_args!(
                    "store atomic volatile i64 {raw}, ptr {addr} release, align 8"
                ));
            }
            other if other.is_native_int() => {
                let raw = self.value(format_args!("extractvalue {} {val}, 0", ty(other)));
                self.line(format_args!(
                    "store atomic volatile i64 {raw}, ptr {addr} release, align 8"
                ));
            }
            other => {
                let ir_t = ty(other);
                self.line(format_args!(
                    "store atomic volatile {ir_t} {val}, ptr {addr} release, align {align}"
                ));
            }
        }
        String::new()
    }

    fn as_int_vector(&mut self, vec_ty: &Type, val: &str) -> (String, String) {
        let (_, lane_ty, lanes) = parse_simd_vector(vec_ty).unwrap();
        let iv_ty = format!("<{lanes} x {}>", int_lane_ty(&lane_ty));
        let v_ty = ty(vec_ty);
        if v_ty == iv_ty {
            (iv_ty, val.to_owned())
        } else {
            let casted = self.value(format_args!("bitcast {v_ty} {val} to {iv_ty}"));
            (iv_ty, casted)
        }
    }

    #[allow(clippy::wrong_self_convention)]
    fn from_int_vector(&mut self, vec_ty: &Type, iv_ty: &str, val: String) -> String {
        let v_ty = ty(vec_ty);
        if v_ty == iv_ty {
            val
        } else {
            self.value(format_args!("bitcast {iv_ty} {val} to {v_ty}"))
        }
    }

    fn all_ones_int_vector(lanes: u32, int_elem: &str) -> String {
        let items: Vec<String> = (0..lanes).map(|_| format!("{int_elem} -1")).collect();
        format!("<{}>", items.join(", "))
    }

    fn broadcast_value(&mut self, vec_ty: &Type, scalar: &str) -> String {
        let (_, lane_ty, lanes) = parse_simd_vector(vec_ty).unwrap();
        let v_ty = ty(vec_ty);
        let elem_ty = ty(&lane_ty);
        let first = self.value(format_args!(
            "insertelement {v_ty} poison, {elem_ty} {scalar}, i64 0"
        ));
        self.value(format_args!(
            "shufflevector {v_ty} {first}, {v_ty} poison, <{lanes} x i32> zeroinitializer"
        ))
    }

    fn check_simd_lane_index(&mut self, index: &str, lanes: u32) {
        let bad = self.value(format_args!("icmp uge i32 {index}, {lanes}"));
        self.fault_if(
            &bad,
            "System.ArgumentOutOfRangeException",
            "SIMD vector lane index out of range",
        );
    }

    fn check_simd_span_length(&mut self, span_val: &str, lanes: u32) {
        let count = self.value(format_args!("extractvalue %csxx.span {span_val}, 2"));
        let bad = self.value(format_args!("icmp slt i32 {count}, {lanes}"));
        self.fault_if(
            &bad,
            "System.ArgumentOutOfRangeException",
            "span is shorter than SIMD vector width",
        );
    }

    fn horizontal_sum(&mut self, vec_ty: &Type, val: &str) -> String {
        let (_, lane_ty, lanes) = parse_simd_vector(vec_ty).unwrap();
        let v_ty = ty(vec_ty);
        let elem_ty = ty(&lane_ty);
        if lane_ty.floating() {
            // Sequential lane accumulation preserves deterministic IEEE-754 order across architectures.
            let mut acc = self.value(format_args!("extractelement {v_ty} {val}, i32 0"));
            for i in 1..lanes {
                let item = self.value(format_args!("extractelement {v_ty} {val}, i32 {i}"));
                acc = self.value(format_args!("fadd {elem_ty} {acc}, {item}"));
            }
            acc
        } else {
            let suffix = format!("v{lanes}i{}", lane_bits(&lane_ty));
            let intr = format!("llvm.vector.reduce.add.{suffix}");
            let decl = format!("declare {elem_ty} @{intr}({v_ty}) nounwind willreturn");
            self.ensure_simd_decl(&intr, &decl);
            self.value(format_args!("call {elem_ty} @{intr}({v_ty} {val})"))
        }
    }

    pub(super) fn emit_simd(
        &mut self,
        op: SimdIntrinsic,
        result_ty: &Type,
        args: &[Expr],
    ) -> String {
        use SimdIntrinsic::*;
        match op {
            IsHardwareAccelerated => {
                let E::Const(selector) = args[0].kind else {
                    return "true".into();
                };
                use crate::hir::ExprKind as E;
                let supported = match selector {
                    // Sse2.IsSupported / Avx2.IsSupported
                    1 | 2 => matches!(
                        self.target_arch,
                        TargetArch::X86_64SysV | TargetArch::X86_64Win64
                    ),
                    // AdvSimd.IsSupported
                    3 => matches!(
                        self.target_arch,
                        TargetArch::AArch64 | TargetArch::AArch64Win64
                    ),
                    // Vector128.IsHardwareAccelerated
                    128 => matches!(
                        self.target_arch,
                        TargetArch::X86_64SysV
                            | TargetArch::X86_64Win64
                            | TargetArch::AArch64
                            | TargetArch::AArch64Win64
                    ),
                    // Vector256.IsHardwareAccelerated
                    256 => matches!(
                        self.target_arch,
                        TargetArch::X86_64SysV | TargetArch::X86_64Win64
                    ),
                    _ => false,
                };
                if supported { "true" } else { "false" }.into()
            }
            Zero => "zeroinitializer".into(),
            AllBitsSet => {
                let (_, lane_ty, lanes) = parse_simd_vector(result_ty).unwrap();
                let int_elem = int_lane_ty(&lane_ty);
                let iv_ty = format!("<{lanes} x {int_elem}>");
                let ones = Self::all_ones_int_vector(lanes, int_elem);
                self.from_int_vector(result_ty, &iv_ty, ones)
            }
            Count => {
                let (_, _, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                lanes.to_string()
            }
            CreateScalar => {
                let scalar = self.expr(&args[0]);
                let (_, lane_ty, _) = parse_simd_vector(result_ty).unwrap();
                let v_ty = ty(result_ty);
                let elem_ty = ty(&lane_ty);
                self.value(format_args!(
                    "insertelement {v_ty} zeroinitializer, {elem_ty} {scalar}, i32 0"
                ))
            }
            CreateBroadcast => {
                let scalar = self.expr(&args[0]);
                self.broadcast_value(result_ty, &scalar)
            }
            CreateLanes => {
                let (_, lane_ty, _) = parse_simd_vector(result_ty).unwrap();
                let v_ty = ty(result_ty);
                let elem_ty = ty(&lane_ty);
                let mut cur = "poison".to_owned();
                for (i, a) in args.iter().enumerate() {
                    let v = self.expr(a);
                    cur = self.value(format_args!(
                        "insertelement {v_ty} {cur}, {elem_ty} {v}, i32 {i}"
                    ));
                }
                cur
            }
            GetElement => {
                let vec_val = self.expr(&args[0]);
                let idx = self.expr(&args[1]);
                let (_, _, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                self.check_simd_lane_index(&idx, lanes);
                let v_ty = ty(&args[0].ty);
                self.value(format_args!("extractelement {v_ty} {vec_val}, i32 {idx}"))
            }
            WithElement => {
                let vec_val = self.expr(&args[0]);
                let idx = self.expr(&args[1]);
                let val = self.expr(&args[2]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                self.check_simd_lane_index(&idx, lanes);
                let v_ty = ty(&args[0].ty);
                let elem_ty = ty(&lane_ty);
                self.value(format_args!(
                    "insertelement {v_ty} {vec_val}, {elem_ty} {val}, i32 {idx}"
                ))
            }
            AsVector => {
                let src_val = self.expr(&args[0]);
                let src_ty = ty(&args[0].ty);
                let dst_ty = ty(result_ty);
                if src_ty == dst_ty {
                    src_val
                } else {
                    self.value(format_args!("bitcast {src_ty} {src_val} to {dst_ty}"))
                }
            }
            Load => {
                let (bits, lane_ty, lanes) = parse_simd_vector(result_ty).unwrap();
                let v_ty = ty(result_ty);
                let aligned = matches!(args[1].kind, crate::hir::ExprKind::Const(1));
                let align = if aligned { bits / 8 } else { 1 };
                let ptr = if args[0].ty.span_view() {
                    let span_val = self.expr(&args[0]);
                    self.check_simd_span_length(&span_val, lanes);
                    self.span_address(&span_val, None, &lane_ty)
                } else {
                    let p = self.expr(&args[0]);
                    self.check_null(
                        &p,
                        "System.NullReferenceException",
                        "null pointer in SIMD Load",
                    );
                    p
                };
                self.value(format_args!("load {v_ty}, ptr {ptr}, align {align}"))
            }
            Store => {
                let vec_val = self.expr(&args[0]);
                let (bits, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                let aligned = matches!(args[2].kind, crate::hir::ExprKind::Const(1));
                let align = if aligned { bits / 8 } else { 1 };
                let ptr = if args[1].ty.span_view() {
                    let span_val = self.expr(&args[1]);
                    self.check_simd_span_length(&span_val, lanes);
                    self.span_address(&span_val, None, &lane_ty)
                } else {
                    let p = self.expr(&args[1]);
                    self.check_null(
                        &p,
                        "System.NullReferenceException",
                        "null pointer in SIMD Store",
                    );
                    p
                };
                self.line(format_args!(
                    "store {v_ty} {vec_val}, ptr {ptr}, align {align}"
                ));
                String::new()
            }
            Add | Sub | Mul | Div => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let (_, lane_ty, _) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                let instr = match (op, lane_ty.floating()) {
                    (Add, true) => "fadd",
                    (Add, false) => "add",
                    (Sub, true) => "fsub",
                    (Sub, false) => "sub",
                    (Mul, true) => "fmul",
                    (Mul, false) => "mul",
                    (Div, true) => "fdiv",
                    _ => unreachable!(),
                };
                self.value(format_args!("{instr} {v_ty} {a}, {b}"))
            }
            And | Or | Xor | AndNot => {
                let a_raw = self.expr(&args[0]);
                let b_raw = self.expr(&args[1]);
                let (iv_ty, a) = self.as_int_vector(&args[0].ty, &a_raw);
                let (_, b) = self.as_int_vector(&args[1].ty, &b_raw);
                let res = match op {
                    And => self.value(format_args!("and {iv_ty} {a}, {b}")),
                    Or => self.value(format_args!("or {iv_ty} {a}, {b}")),
                    Xor => self.value(format_args!("xor {iv_ty} {a}, {b}")),
                    AndNot => {
                        let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                        let ones = Self::all_ones_int_vector(lanes, int_lane_ty(&lane_ty));
                        let not_b = self.value(format_args!("xor {iv_ty} {b}, {ones}"));
                        self.value(format_args!("and {iv_ty} {a}, {not_b}"))
                    }
                    _ => unreachable!(),
                };
                self.from_int_vector(result_ty, &iv_ty, res)
            }
            Not => {
                let a_raw = self.expr(&args[0]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let (iv_ty, a) = self.as_int_vector(&args[0].ty, &a_raw);
                let ones = Self::all_ones_int_vector(lanes, int_lane_ty(&lane_ty));
                let inv = self.value(format_args!("xor {iv_ty} {a}, {ones}"));
                self.from_int_vector(result_ty, &iv_ty, inv)
            }
            Neg => {
                let a = self.expr(&args[0]);
                let (_, lane_ty, _) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                if lane_ty.floating() {
                    self.value(format_args!("fneg {v_ty} {a}"))
                } else {
                    self.value(format_args!("sub {v_ty} zeroinitializer, {a}"))
                }
            }
            Equals => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                let mask = if lane_ty.floating() {
                    self.value(format_args!("fcmp oeq {v_ty} {a}, {b}"))
                } else {
                    self.value(format_args!("icmp eq {v_ty} {a}, {b}"))
                };
                let bits_val =
                    self.value(format_args!("bitcast <{lanes} x i1> {mask} to i{lanes}"));
                self.value(format_args!("icmp eq i{lanes} {bits_val}, -1"))
            }
            CompareEqual | GreaterThan | LessThan => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                let mask = if lane_ty.floating() {
                    let pred = match op {
                        CompareEqual => "oeq",
                        GreaterThan => "ogt",
                        LessThan => "olt",
                        _ => unreachable!(),
                    };
                    self.value(format_args!("fcmp {pred} {v_ty} {a}, {b}"))
                } else {
                    let pred = match (op, lane_ty.unsigned()) {
                        (CompareEqual, _) => "eq",
                        (GreaterThan, true) => "ugt",
                        (GreaterThan, false) => "sgt",
                        (LessThan, true) => "ult",
                        (LessThan, false) => "slt",
                        _ => unreachable!(),
                    };
                    self.value(format_args!("icmp {pred} {v_ty} {a}, {b}"))
                };
                let iv_ty = format!("<{lanes} x {}>", int_lane_ty(&lane_ty));
                let sext = self.value(format_args!("sext <{lanes} x i1> {mask} to {iv_ty}"));
                self.from_int_vector(result_ty, &iv_ty, sext)
            }
            Min | Max => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                if lane_ty.floating() {
                    let pred = if op == Min { "olt" } else { "ogt" };
                    let cond = self.value(format_args!("fcmp {pred} {v_ty} {a}, {b}"));
                    self.value(format_args!(
                        "select <{lanes} x i1> {cond}, {v_ty} {a}, {v_ty} {b}"
                    ))
                } else {
                    let base = match (op, lane_ty.unsigned()) {
                        (Min, true) => "umin",
                        (Min, false) => "smin",
                        (Max, true) => "umax",
                        (Max, false) => "smax",
                        _ => unreachable!(),
                    };
                    let suffix = format!("v{lanes}i{}", lane_bits(&lane_ty));
                    let intr = format!("llvm.{base}.{suffix}");
                    let decl =
                        format!("declare {v_ty} @{intr}({v_ty}, {v_ty}) nounwind willreturn");
                    self.ensure_simd_decl(&intr, &decl);
                    self.value(format_args!("call {v_ty} @{intr}({v_ty} {a}, {v_ty} {b})"))
                }
            }
            Abs => {
                let a = self.expr(&args[0]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                if lane_ty.unsigned() {
                    return a;
                }
                let v_ty = ty(&args[0].ty);
                if lane_ty.floating() {
                    let suffix = format!("v{lanes}f{}", lane_bits(&lane_ty));
                    let intr = format!("llvm.fabs.{suffix}");
                    let decl = format!("declare {v_ty} @{intr}({v_ty}) nounwind willreturn");
                    self.ensure_simd_decl(&intr, &decl);
                    self.value(format_args!("call {v_ty} @{intr}({v_ty} {a})"))
                } else {
                    let suffix = format!("v{lanes}i{}", lane_bits(&lane_ty));
                    let intr = format!("llvm.abs.{suffix}");
                    let decl =
                        format!("declare {v_ty} @{intr}({v_ty}, i1 immarg) nounwind willreturn");
                    self.ensure_simd_decl(&intr, &decl);
                    self.value(format_args!("call {v_ty} @{intr}({v_ty} {a}, i1 false)"))
                }
            }
            Sqrt => {
                let a = self.expr(&args[0]);
                let (_, lane_ty, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                let suffix = format!("v{lanes}f{}", lane_bits(&lane_ty));
                let intr = format!("llvm.sqrt.{suffix}");
                let decl = format!("declare {v_ty} @{intr}({v_ty}) nounwind willreturn");
                self.ensure_simd_decl(&intr, &decl);
                self.value(format_args!("call {v_ty} @{intr}({v_ty} {a})"))
            }
            Sum => {
                let a = self.expr(&args[0]);
                self.horizontal_sum(&args[0].ty, &a)
            }
            Dot => {
                let a = self.expr(&args[0]);
                let b = self.expr(&args[1]);
                let (_, lane_ty, _) = parse_simd_vector(&args[0].ty).unwrap();
                let v_ty = ty(&args[0].ty);
                let mul = if lane_ty.floating() { "fmul" } else { "mul" };
                let prod = self.value(format_args!("{mul} {v_ty} {a}, {b}"));
                self.horizontal_sum(&args[0].ty, &prod)
            }
            ShiftLeftLogical | ShiftRightLogical | ShiftRightArithmetic => {
                let a = self.expr(&args[0]);
                let count = self.expr(&args[1]);
                let (_, lane_ty, _) = parse_simd_vector(&args[0].ty).unwrap();
                let lbits = lane_bits(&lane_ty);
                let mask = lbits - 1;
                let masked = self.value(format_args!("and i32 {count}, {mask}"));
                let shift_scalar = match lbits {
                    8 => self.value(format_args!("trunc i32 {masked} to i8")),
                    16 => self.value(format_args!("trunc i32 {masked} to i16")),
                    32 => masked,
                    64 => self.value(format_args!("zext i32 {masked} to i64")),
                    _ => unreachable!(),
                };
                let shift_vec = self.broadcast_value(&args[0].ty, &shift_scalar);
                let v_ty = ty(&args[0].ty);
                let instr = match op {
                    ShiftLeftLogical => "shl",
                    ShiftRightLogical => "lshr",
                    ShiftRightArithmetic => "ashr",
                    _ => unreachable!(),
                };
                self.value(format_args!("{instr} {v_ty} {a}, {shift_vec}"))
            }
            ExtractMostSignificantBits => {
                let a_raw = self.expr(&args[0]);
                let (_, _, lanes) = parse_simd_vector(&args[0].ty).unwrap();
                let (iv_ty, a) = self.as_int_vector(&args[0].ty, &a_raw);
                let neg = self.value(format_args!("icmp slt {iv_ty} {a}, zeroinitializer"));
                let packed = self.value(format_args!("bitcast <{lanes} x i1> {neg} to i{lanes}"));
                if lanes == 32 {
                    packed
                } else {
                    self.value(format_args!("zext i{lanes} {packed} to i32"))
                }
            }
        }
    }
}
