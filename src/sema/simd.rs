//! Portable (`Vector128<T>`, `Vector256<T>`) and hardware (`Sse2`, `Avx2`, `AdvSimd`)
//! SIMD intrinsics plus `System.Threading.Volatile` binding.
use super::*;
use crate::hir::{Builtin, SimdIntrinsic};
use crate::stdlib;

pub(crate) fn parse_simd_vector(ty: &Type) -> Option<(u32, Type, u32)> {
    let Type::Struct(name) = ty else {
        return None;
    };
    let (base, rest) = name.split_once('<')?;
    let bits = match base {
        stdlib::VECTOR128 => 128u32,
        stdlib::VECTOR256 => 256u32,
        _ => return None,
    };
    let arg = rest.strip_suffix('>')?.trim();
    let (lane, lane_bits) = match arg {
        "byte" => (Byte, 8u32),
        "sbyte" => (SByte, 8u32),
        "short" => (Short, 16u32),
        "ushort" => (UShort, 16u32),
        "int" => (Int, 32u32),
        "uint" => (UInt, 32u32),
        "long" => (Long, 64u32),
        "ulong" => (ULong, 64u32),
        "float" => (Float, 32u32),
        "double" => (Double, 64u32),
        witness if witness.starts_with('<') => (Type::Struct(witness.to_owned()), 32u32),
        _ => return None,
    };
    Some((bits, lane, bits / lane_bits))
}

pub(crate) fn is_valid_simd_lane(ty: &Type) -> bool {
    matches!(
        ty,
        Byte | SByte | Short | UShort | Int | UInt | Long | ULong | Float | Double
    )
}

fn reinterpret_target_lane(method: &str) -> Option<Type> {
    Some(match method {
        "AsByte" => Byte,
        "AsSByte" => SByte,
        "AsInt16" => Short,
        "AsUInt16" => UShort,
        "AsInt32" => Int,
        "AsUInt32" => UInt,
        "AsInt64" => Long,
        "AsUInt64" => ULong,
        "AsSingle" => Float,
        "AsDouble" => Double,
        _ => return None,
    })
}

impl Checker<'_> {
    pub(super) fn simd_static_property(
        &mut self,
        loc: &Loc,
        owner_ty: &Type,
        member: &str,
    ) -> Result<Option<Expr>> {
        if let Some((_, _, lanes)) = parse_simd_vector(owner_ty) {
            return match member {
                "Zero" => Ok(Some(Expr {
                    ty: owner_ty.clone(),
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Zero), vec![]),
                })),
                "AllBitsSet" => Ok(Some(Expr {
                    ty: owner_ty.clone(),
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::AllBitsSet), vec![]),
                })),
                "Count" => Ok(Some(constant(Int, i64::from(lanes)))),
                "IsHardwareAccelerated" => Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::IsHardwareAccelerated),
                        vec![constant(
                            Int,
                            if matches!(owner_ty, Type::Struct(n) if stdlib::is_vector256(n)) {
                                256
                            } else {
                                128
                            },
                        )],
                    ),
                })),
                _ => bail!("{loc}: error CSXX2003: '{owner_ty}' has no static property '{member}'"),
            };
        }
        let owner_name = match owner_ty {
            Type::Class(n) | Type::Struct(n) => n.as_str(),
            _ => return Ok(None),
        };
        match (owner_name, member) {
            (stdlib::VECTOR128 | stdlib::VECTOR128_FACTORY, "IsHardwareAccelerated") => {
                Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::IsHardwareAccelerated),
                        vec![constant(Int, 128)],
                    ),
                }))
            }
            (stdlib::VECTOR256 | stdlib::VECTOR256_FACTORY, "IsHardwareAccelerated") => {
                Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::IsHardwareAccelerated),
                        vec![constant(Int, 256)],
                    ),
                }))
            }
            (stdlib::SSE2, "IsSupported") => Ok(Some(Expr {
                ty: Bool,
                kind: E::Builtin(
                    Builtin::Simd(SimdIntrinsic::IsHardwareAccelerated),
                    vec![constant(Int, 1)],
                ),
            })),
            (stdlib::AVX2, "IsSupported") => Ok(Some(Expr {
                ty: Bool,
                kind: E::Builtin(
                    Builtin::Simd(SimdIntrinsic::IsHardwareAccelerated),
                    vec![constant(Int, 2)],
                ),
            })),
            (stdlib::ADVSIMD, "IsSupported") => Ok(Some(Expr {
                ty: Bool,
                kind: E::Builtin(
                    Builtin::Simd(SimdIntrinsic::IsHardwareAccelerated),
                    vec![constant(Int, 3)],
                ),
            })),
            _ => Ok(None),
        }
    }

    pub(super) fn simd_instance_property(
        &self,
        loc: &Loc,
        receiver: Expr,
        member: &str,
    ) -> Result<Option<Expr>> {
        let Some((_, _, lanes)) = parse_simd_vector(&receiver.ty) else {
            return Ok(None);
        };
        match member {
            "Count" => Ok(Some(Expr {
                ty: Int,
                kind: E::Sequence(
                    Box::new(receiver),
                    Box::new(constant(Int, i64::from(lanes))),
                ),
            })),
            _ => bail!(
                "{loc}: error CSXX2010: '{}' has no property '{member}'",
                receiver.ty
            ),
        }
    }

    pub(super) fn simd_index(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        index: &ast::Expr,
    ) -> Result<Option<Expr>> {
        let Some((_, lane_ty, _)) = parse_simd_vector(&receiver.ty) else {
            return Ok(None);
        };
        let ix = self.value_as(index, Int)?;
        let _ = loc;
        Ok(Some(Expr {
            ty: lane_ty,
            kind: E::Builtin(Builtin::Simd(SimdIntrinsic::GetElement), vec![receiver, ix]),
        }))
    }

    pub(super) fn simd_instance_call(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        method: &str,
        type_args: Option<&[Type]>,
        args: &[ast::Expr],
    ) -> Result<Option<Expr>> {
        let Some((bits, lane_ty, _)) = parse_simd_vector(&receiver.ty) else {
            return Ok(None);
        };
        let is_256 = bits == 256;
        if let Some(target_lane) = reinterpret_target_lane(method) {
            ensure!(
                type_args.is_none() && args.is_empty(),
                "{loc}: error CSXX2008: '{}.{method}()' takes no arguments",
                receiver.ty
            );
            let dst_ty = self.expansion.simd_vector(loc, is_256, &target_lane)?;
            return Ok(Some(Expr {
                ty: dst_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::AsVector), vec![receiver]),
            }));
        }
        match method {
            "As" => {
                let Some([target_lane]) = type_args else {
                    bail!(
                        "{loc}: error CSXX2014: '{}.As<T>()' expects 1 type argument",
                        receiver.ty
                    );
                };
                ensure!(
                    args.is_empty(),
                    "{loc}: error CSXX2008: '{}.As<{target_lane}>()' takes no arguments",
                    receiver.ty
                );
                ensure!(
                    is_valid_simd_lane(target_lane),
                    "{loc}: error CSXX2014: unsupported SIMD lane type '{target_lane}'"
                );
                let dst_ty = self.expansion.simd_vector(loc, is_256, target_lane)?;
                Ok(Some(Expr {
                    ty: dst_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::AsVector), vec![receiver]),
                }))
            }
            "GetElement" => {
                ensure!(
                    type_args.is_none() && args.len() == 1,
                    "{loc}: error CSXX2008: '{}.GetElement(int)' expects 1 argument",
                    receiver.ty
                );
                let ix = self.value_as(&args[0], Int)?;
                Ok(Some(Expr {
                    ty: lane_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::GetElement), vec![receiver, ix]),
                }))
            }
            "WithElement" => {
                ensure!(
                    type_args.is_none() && args.len() == 2,
                    "{loc}: error CSXX2008: '{}.WithElement(int, {lane_ty})' expects 2 arguments",
                    receiver.ty
                );
                let vec_ty = receiver.ty.clone();
                let ix = self.value_as(&args[0], Int)?;
                let val = self.value_as(&args[1], lane_ty)?;
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::WithElement),
                        vec![receiver, ix, val],
                    ),
                }))
            }
            "Equals" if type_args.is_none() && args.len() == 1 => {
                let other = self.value_as(&args[0], receiver.ty.clone())?;
                Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Equals), vec![receiver, other]),
                }))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn simd_unary(&self, loc: &Loc, op: &str, value: Expr) -> Result<Option<Expr>> {
        let Some((_, lane_ty, _)) = parse_simd_vector(&value.ty) else {
            return Ok(None);
        };
        let vec_ty = value.ty.clone();
        match op {
            "+" => Ok(Some(value)),
            "~" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Not), vec![value]),
            })),
            "-" => {
                ensure!(
                    !lane_ty.unsigned(),
                    "{loc}: error CSXX2007: unary '-' cannot be applied to unsigned SIMD vector '{vec_ty}'"
                );
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Neg), vec![value]),
                }))
            }
            _ => bail!("{loc}: error CSXX2007: cannot apply '{op}' to '{vec_ty}'"),
        }
    }

    pub(super) fn simd_binary(
        &self,
        loc: &Loc,
        op: &str,
        lhs: Expr,
        rhs: Expr,
    ) -> Result<Option<Expr>> {
        let lhs_info = parse_simd_vector(&lhs.ty);
        let rhs_info = parse_simd_vector(&rhs.ty);
        if lhs_info.is_none() && rhs_info.is_none() {
            return Ok(None);
        }
        let Some((_, lane_ty, _)) = lhs_info else {
            bail!(
                "{loc}: error CSXX2007: cannot apply '{op}' to '{}' and '{}'",
                lhs.ty,
                rhs.ty
            );
        };
        let vec_ty = lhs.ty.clone();
        if matches!(op, "<<" | ">>" | ">>>") {
            ensure!(
                lane_ty.integral() && rhs.ty == Int,
                "{loc}: error CSXX2007: SIMD shift '{op}' requires an integer vector and an 'int' shift count"
            );
            let intrinsic = match op {
                "<<" => SimdIntrinsic::ShiftLeftLogical,
                ">>>" => SimdIntrinsic::ShiftRightLogical,
                ">>" if lane_ty.unsigned() => SimdIntrinsic::ShiftRightLogical,
                _ => SimdIntrinsic::ShiftRightArithmetic,
            };
            return Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(intrinsic), vec![lhs, rhs]),
            }));
        }
        if op == "*" && rhs.ty == lane_ty {
            let broadcast = Expr {
                ty: vec_ty.clone(),
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::CreateBroadcast), vec![rhs]),
            };
            return Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Mul), vec![lhs, broadcast]),
            }));
        }
        ensure!(
            lhs.ty == rhs.ty,
            "{loc}: error CSXX2007: SIMD operator '{op}' requires matching vector types, found '{}' and '{}'",
            lhs.ty,
            rhs.ty
        );
        match op {
            "+" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Add), vec![lhs, rhs]),
            })),
            "-" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Sub), vec![lhs, rhs]),
            })),
            "*" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Mul), vec![lhs, rhs]),
            })),
            "/" => {
                ensure!(
                    lane_ty.floating(),
                    "{loc}: error CSXX2007: SIMD '/' operator is only supported on float and double vectors"
                );
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Div), vec![lhs, rhs]),
                }))
            }
            "&" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::And), vec![lhs, rhs]),
            })),
            "|" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Or), vec![lhs, rhs]),
            })),
            "^" => Ok(Some(Expr {
                ty: vec_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Xor), vec![lhs, rhs]),
            })),
            "==" => Ok(Some(Expr {
                ty: Bool,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Equals), vec![lhs, rhs]),
            })),
            "!=" => {
                let eq = Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Equals), vec![lhs, rhs]),
                };
                Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Unary("!".into(), Box::new(eq)),
                }))
            }
            _ => bail!("{loc}: error CSXX2007: unsupported SIMD operator '{op}' on '{vec_ty}'"),
        }
    }

    pub(super) fn volatile_static_call(
        &mut self,
        loc: &Loc,
        owner: &str,
        method: &str,
        type_args: Option<&[Type]>,
        args: &[ast::Expr],
    ) -> Result<Option<Expr>> {
        if owner != stdlib::VOLATILE {
            return Ok(None);
        }
        let valid_volatile_ty = |t: &Type| -> bool {
            t.integral()
                || t.floating()
                || *t == Bool
                || *t == Char
                || matches!(t, Type::Enum(_) | Type::Pointer(_) | Type::Class(_))
                || *t == Type::String
                || t.is_native_int()
        };
        match method {
            "Read" => {
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2008: Volatile.Read expects 1 'ref' argument"
                );
                ensure!(
                    matches!(args[0].kind, A::ByRef(_, false)),
                    "{loc}: error CSXX2021: Volatile.Read requires a 'ref' variable argument"
                );
                let arg = self.argument(&args[0])?;
                let Some(borrowed) = &arg else {
                    bail!("{loc}: error CSXX2021: invalid 'ref' argument to Volatile.Read");
                };
                let Type::ByRef(pointee, false) = &borrowed.ty else {
                    bail!("{loc}: error CSXX2021: Volatile.Read requires a 'ref' argument");
                };
                let target_ty = match type_args {
                    Some([explicit]) => {
                        ensure!(
                            explicit == pointee.as_ref(),
                            "{loc}: error CSXX2014: Volatile.Read<{explicit}> cannot read 'ref {pointee}'"
                        );
                        explicit.clone()
                    }
                    None => (**pointee).clone(),
                    _ => bail!(
                        "{loc}: error CSXX2014: Volatile.Read expects at most 1 type argument"
                    ),
                };
                ensure!(
                    valid_volatile_ty(&target_ty),
                    "{loc}: error CSXX2014: Volatile.Read does not support '{target_ty}'"
                );
                let ptr_arg = self.finish_argument(
                    &args[0],
                    arg,
                    &Type::ByRef(Box::new(target_ty.clone()), false),
                )?;
                Ok(Some(Expr {
                    ty: target_ty,
                    kind: E::Builtin(Builtin::VolatileRead, vec![ptr_arg]),
                }))
            }
            "Write" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: Volatile.Write expects (ref location, value)"
                );
                ensure!(
                    matches!(args[0].kind, A::ByRef(_, false)),
                    "{loc}: error CSXX2021: Volatile.Write requires a 'ref' variable as first argument"
                );
                let arg = self.argument(&args[0])?;
                let Some(borrowed) = &arg else {
                    bail!("{loc}: error CSXX2021: invalid 'ref' argument to Volatile.Write");
                };
                let Type::ByRef(pointee, false) = &borrowed.ty else {
                    bail!("{loc}: error CSXX2021: Volatile.Write requires a 'ref' argument");
                };
                let target_ty = match type_args {
                    Some([explicit]) => {
                        ensure!(
                            explicit == pointee.as_ref(),
                            "{loc}: error CSXX2014: Volatile.Write<{explicit}> cannot write to 'ref {pointee}'"
                        );
                        explicit.clone()
                    }
                    None => (**pointee).clone(),
                    _ => bail!(
                        "{loc}: error CSXX2014: Volatile.Write expects at most 1 type argument"
                    ),
                };
                ensure!(
                    valid_volatile_ty(&target_ty),
                    "{loc}: error CSXX2014: Volatile.Write does not support '{target_ty}'"
                );
                let ptr_arg = self.finish_argument(
                    &args[0],
                    arg,
                    &Type::ByRef(Box::new(target_ty.clone()), false),
                )?;
                let val_arg = self.value_as(&args[1], target_ty)?;
                Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(Builtin::VolatileWrite, vec![ptr_arg, val_arg]),
                }))
            }
            _ => bail!("{loc}: error CSXX2008: unknown Volatile method '{method}'"),
        }
    }

    pub(super) fn simd_static_call(
        &mut self,
        loc: &Loc,
        owner: &str,
        method: &str,
        type_args: Option<&[Type]>,
        args: &[ast::Expr],
    ) -> Result<Option<Expr>> {
        if let Some(vol) = self.volatile_static_call(loc, owner, method, type_args, args)? {
            return Ok(Some(vol));
        }
        let is_factory_128 = matches!(owner, stdlib::VECTOR128 | stdlib::VECTOR128_FACTORY);
        let is_factory_256 = matches!(owner, stdlib::VECTOR256 | stdlib::VECTOR256_FACTORY);
        let is_sse2 = owner == stdlib::SSE2;
        let is_avx2 = owner == stdlib::AVX2;
        let is_advsimd = owner == stdlib::ADVSIMD;
        if !(is_factory_128 || is_factory_256 || is_sse2 || is_avx2 || is_advsimd) {
            return Ok(None);
        }
        let is_256 = is_factory_256 || is_avx2;
        let expected_bits = if is_256 { 256u32 } else { 128u32 };

        if (is_factory_128 || is_factory_256)
            && let Some(target_lane) = reinterpret_target_lane(method)
        {
            ensure!(
                args.len() == 1,
                "{loc}: error CSXX2008: '{owner}.{method}' expects 1 vector argument"
            );
            let src = self.expr(&args[0])?;
            let Some((bits, _, _)) = parse_simd_vector(&src.ty) else {
                bail!(
                    "{loc}: error CSXX2003: '{method}' expects a SIMD vector, found '{}'",
                    src.ty
                );
            };
            ensure!(
                bits == expected_bits,
                "{loc}: error CSXX2003: vector width mismatch in '{method}'"
            );
            let dst_ty = self.expansion.simd_vector(loc, is_256, &target_lane)?;
            return Ok(Some(Expr {
                ty: dst_ty,
                kind: E::Builtin(Builtin::Simd(SimdIntrinsic::AsVector), vec![src]),
            }));
        }

        match method {
            "As" if is_factory_128 || is_factory_256 => {
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2008: '{method}' expects 1 vector argument"
                );
                let Some(targs) = type_args else {
                    bail!("{loc}: error CSXX2014: '{method}' requires explicit type arguments");
                };
                let target_lane = match targs {
                    [dst] => dst,
                    [_, dst] => dst,
                    _ => bail!("{loc}: error CSXX2014: '{method}' expects 1 or 2 type arguments"),
                };
                ensure!(
                    is_valid_simd_lane(target_lane),
                    "{loc}: error CSXX2014: unsupported SIMD lane type '{target_lane}'"
                );
                let src = self.expr(&args[0])?;
                let Some((bits, _, _)) = parse_simd_vector(&src.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected a SIMD vector, found '{}'",
                        src.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let dst_ty = self.expansion.simd_vector(loc, is_256, target_lane)?;
                Ok(Some(Expr {
                    ty: dst_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::AsVector), vec![src]),
                }))
            }
            "Create" | "CreateScalar" if is_factory_128 || is_factory_256 => {
                ensure!(
                    !args.is_empty(),
                    "{loc}: error CSXX2008: '{method}' requires at least 1 argument"
                );
                let explicit_lane = match type_args {
                    None => None,
                    Some([t]) => {
                        ensure!(
                            is_valid_simd_lane(t),
                            "{loc}: error CSXX2014: unsupported SIMD lane type '{t}'"
                        );
                        Some(t.clone())
                    }
                    _ => bail!("{loc}: error CSXX2014: '{method}' takes at most 1 type argument"),
                };
                let first = match &explicit_lane {
                    Some(t) => self.value_as(&args[0], t.clone())?,
                    None => self.expr(&args[0])?,
                };
                let lane_ty = first.ty.clone();
                ensure!(
                    is_valid_simd_lane(&lane_ty),
                    "{loc}: error CSXX2014: unsupported SIMD lane type '{lane_ty}'"
                );
                let vec_ty = self.expansion.simd_vector(loc, is_256, &lane_ty)?;
                let (_, _, lanes) = parse_simd_vector(&vec_ty).unwrap();
                if method == "CreateScalar" {
                    ensure!(
                        args.len() == 1,
                        "{loc}: error CSXX2008: CreateScalar expects 1 argument"
                    );
                    return Ok(Some(Expr {
                        ty: vec_ty,
                        kind: E::Builtin(Builtin::Simd(SimdIntrinsic::CreateScalar), vec![first]),
                    }));
                }
                if args.len() == 1 {
                    return Ok(Some(Expr {
                        ty: vec_ty,
                        kind: E::Builtin(
                            Builtin::Simd(SimdIntrinsic::CreateBroadcast),
                            vec![first],
                        ),
                    }));
                }
                ensure!(
                    args.len() == lanes as usize,
                    "{loc}: error CSXX2008: '{vec_ty}.Create' expects 1 broadcast value or {lanes} lane values, found {}",
                    args.len()
                );
                let mut lane_vals = Vec::with_capacity(args.len());
                lane_vals.push(first);
                for a in &args[1..] {
                    lane_vals.push(self.value_as(a, lane_ty.clone())?);
                }
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::CreateLanes), lane_vals),
                }))
            }
            "GetElement" if is_factory_128 || is_factory_256 => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: GetElement expects (vector, index)"
                );
                let v = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&v.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        v.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let ix = self.value_as(&args[1], Int)?;
                Ok(Some(Expr {
                    ty: lane_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::GetElement), vec![v, ix]),
                }))
            }
            "WithElement" if is_factory_128 || is_factory_256 => {
                ensure!(
                    args.len() == 3,
                    "{loc}: error CSXX2008: WithElement expects (vector, index, value)"
                );
                let v = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&v.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        v.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let vec_ty = v.ty.clone();
                let ix = self.value_as(&args[1], Int)?;
                let val = self.value_as(&args[2], lane_ty)?;
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::WithElement), vec![v, ix, val]),
                }))
            }
            "Load" | "LoadAligned" | "LoadVector128" | "LoadVector256" => {
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2008: '{method}' expects 1 source argument"
                );
                let src = self.expr(&args[0])?;
                let (lane_ty, aligned) = if let Type::Pointer(elem) = &src.ty {
                    ensure!(
                        self.unsafe_depth > 0,
                        "{loc}: error CSXX2015: pointer SIMD Load requires an unsafe block"
                    );
                    ((**elem).clone(), method == "LoadAligned")
                } else if src.ty.span_view() {
                    ensure!(
                        method == "Load",
                        "{loc}: error CSXX2008: '{method}' requires a pointer argument; use Vector128.Load / Vector256.Load for Span<T>"
                    );
                    (self.span_element(&src.ty).unwrap(), false)
                } else if let Some((elem, count, _)) = self.inline_array_info(&src.ty) {
                    let ro_span = self.expansion.readonly_span(loc, &elem)?;
                    let span_src = self.convert_inline_array_to_span(loc, src, ro_span, count)?;
                    ensure!(
                        is_valid_simd_lane(&elem),
                        "{loc}: error CSXX2014: unsupported SIMD lane type '{elem}'"
                    );
                    let vec_ty = self.expansion.simd_vector(loc, is_256, &elem)?;
                    return Ok(Some(Expr {
                        ty: vec_ty,
                        kind: E::Builtin(
                            Builtin::Simd(SimdIntrinsic::Load),
                            vec![span_src, constant(Bool, 0)],
                        ),
                    }));
                } else {
                    bail!(
                        "{loc}: error CSXX2003: '{method}' expects T*, Span<T>, or ReadOnlySpan<T>, found '{}'",
                        src.ty
                    );
                };
                if let Some([explicit]) = type_args {
                    ensure!(
                        *explicit == lane_ty,
                        "{loc}: error CSXX2014: '{method}<{explicit}>' does not match source element '{lane_ty}'"
                    );
                }
                ensure!(
                    is_valid_simd_lane(&lane_ty),
                    "{loc}: error CSXX2014: unsupported SIMD lane type '{lane_ty}'"
                );
                let vec_ty = self.expansion.simd_vector(loc, is_256, &lane_ty)?;
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::Load),
                        vec![src, constant(Bool, i64::from(aligned))],
                    ),
                }))
            }
            "Store" | "StoreAligned" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: '{method}' expects 2 arguments"
                );
                // Vector128.Store(vec, dst) vs Sse2/Avx2/AdvSimd.Store(ptr, vec)
                let (vec_expr, dst_expr) = if is_sse2 || is_avx2 || is_advsimd {
                    (self.expr(&args[1])?, self.expr(&args[0])?)
                } else {
                    (self.expr(&args[0])?, self.expr(&args[1])?)
                };
                let Some((bits, lane_ty, _)) = parse_simd_vector(&vec_expr.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector in '{method}', found '{}'",
                        vec_expr.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let aligned = method == "StoreAligned";
                let dst = if let Type::Pointer(elem) = &dst_expr.ty {
                    ensure!(
                        self.unsafe_depth > 0,
                        "{loc}: error CSXX2015: pointer SIMD Store requires an unsafe block"
                    );
                    ensure!(
                        **elem == lane_ty,
                        "{loc}: error CSXX2003: cannot store '{}' into '{}'",
                        vec_expr.ty,
                        dst_expr.ty
                    );
                    dst_expr
                } else if dst_expr.ty.writable_view() {
                    ensure!(
                        !aligned && !(is_sse2 || is_avx2 || is_advsimd),
                        "{loc}: error CSXX2008: '{owner}.{method}' requires a pointer destination"
                    );
                    let elem = self.span_element(&dst_expr.ty).unwrap();
                    ensure!(
                        elem == lane_ty,
                        "{loc}: error CSXX2003: cannot store '{}' into '{}'",
                        vec_expr.ty,
                        dst_expr.ty
                    );
                    dst_expr
                } else if let Some((elem, count, _)) = self.inline_array_info(&dst_expr.ty) {
                    ensure!(
                        elem == lane_ty,
                        "{loc}: error CSXX2003: cannot store '{}' into '{}'",
                        vec_expr.ty,
                        dst_expr.ty
                    );
                    let wr_span = self.expansion.writable_span(loc, &elem)?;
                    self.convert_inline_array_to_span(loc, dst_expr, wr_span, count)?
                } else {
                    bail!(
                        "{loc}: error CSXX2003: '{method}' destination must be {lane_ty}* or writable Span<{lane_ty}>, found '{}'",
                        dst_expr.ty
                    );
                };
                Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::Store),
                        vec![vec_expr, dst, constant(Bool, i64::from(aligned))],
                    ),
                }))
            }
            "Add" | "Subtract" | "Multiply" | "MultiplyLow" | "Divide" | "BitwiseAnd" | "And"
            | "BitwiseOr" | "Or" | "Xor" | "AndNot" | "Min" | "Max" | "Equals" | "CompareEqual"
            | "GreaterThan" | "CompareGreaterThan" | "LessThan" | "CompareLessThan" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: '{owner}.{method}' expects 2 vector arguments"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let b = self.value_as(&args[1], a.ty.clone())?;
                if method == "Divide" {
                    ensure!(
                        lane_ty.floating(),
                        "{loc}: error CSXX2007: SIMD Divide requires float or double vector"
                    );
                }
                if method == "MultiplyLow" {
                    ensure!(
                        matches!(lane_ty, Short | UShort | Int | UInt),
                        "{loc}: error CSXX2007: '{method}' requires 16-bit or 32-bit integer vector"
                    );
                }
                let intrinsic = match method {
                    "Add" => SimdIntrinsic::Add,
                    "Subtract" => SimdIntrinsic::Sub,
                    "Multiply" | "MultiplyLow" => SimdIntrinsic::Mul,
                    "Divide" => SimdIntrinsic::Div,
                    "BitwiseAnd" | "And" => SimdIntrinsic::And,
                    "BitwiseOr" | "Or" => SimdIntrinsic::Or,
                    "Xor" => SimdIntrinsic::Xor,
                    "AndNot" => SimdIntrinsic::AndNot,
                    "Min" => SimdIntrinsic::Min,
                    "Max" => SimdIntrinsic::Max,
                    "Equals" | "CompareEqual" => SimdIntrinsic::CompareEqual,
                    "GreaterThan" | "CompareGreaterThan" => SimdIntrinsic::GreaterThan,
                    "LessThan" | "CompareLessThan" => SimdIntrinsic::LessThan,
                    _ => unreachable!(),
                };
                let vec_ty = a.ty.clone();
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(intrinsic), vec![a, b]),
                }))
            }
            "EqualsAll" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: EqualsAll expects 2 vector arguments"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, _, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let b = self.value_as(&args[1], a.ty.clone())?;
                Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Equals), vec![a, b]),
                }))
            }
            "Dot" if is_factory_128 || is_factory_256 => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: Dot expects 2 vector arguments"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                let b = self.value_as(&args[1], a.ty.clone())?;
                Ok(Some(Expr {
                    ty: lane_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Dot), vec![a, b]),
                }))
            }
            "Sum" | "AddAcross" => {
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2008: '{method}' expects 1 vector argument"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                Ok(Some(Expr {
                    ty: lane_ty,
                    kind: E::Builtin(Builtin::Simd(SimdIntrinsic::Sum), vec![a]),
                }))
            }
            "OnesComplement" | "Not" | "Negate" | "Abs" | "Sqrt" => {
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2008: '{method}' expects 1 vector argument"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                if method == "Sqrt" {
                    ensure!(
                        lane_ty.floating(),
                        "{loc}: error CSXX2007: SIMD Sqrt requires float or double vector"
                    );
                }
                if method == "Negate" {
                    ensure!(
                        !lane_ty.unsigned(),
                        "{loc}: error CSXX2007: SIMD Negate requires signed or floating vector"
                    );
                }
                let intrinsic = match method {
                    "OnesComplement" | "Not" => SimdIntrinsic::Not,
                    "Negate" => SimdIntrinsic::Neg,
                    "Abs" => SimdIntrinsic::Abs,
                    "Sqrt" => SimdIntrinsic::Sqrt,
                    _ => unreachable!(),
                };
                let vec_ty = a.ty.clone();
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(intrinsic), vec![a]),
                }))
            }
            "ShiftLeft" | "ShiftLeftLogical" | "ShiftRightLogical" | "ShiftRightArithmetic" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: '{method}' expects (vector, shiftCount)"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits && lane_ty.integral(),
                    "{loc}: error CSXX2007: '{method}' requires an integer vector"
                );
                if method == "ShiftRightArithmetic" {
                    ensure!(
                        !lane_ty.unsigned(),
                        "{loc}: error CSXX2007: ShiftRightArithmetic requires a signed integer vector"
                    );
                }
                let shift = self.value_as(&args[1], Int)?;
                let intrinsic = match method {
                    "ShiftLeft" | "ShiftLeftLogical" => SimdIntrinsic::ShiftLeftLogical,
                    "ShiftRightLogical" => SimdIntrinsic::ShiftRightLogical,
                    "ShiftRightArithmetic" => SimdIntrinsic::ShiftRightArithmetic,
                    _ => unreachable!(),
                };
                let vec_ty = a.ty.clone();
                Ok(Some(Expr {
                    ty: vec_ty,
                    kind: E::Builtin(Builtin::Simd(intrinsic), vec![a, shift]),
                }))
            }
            "ExtractMostSignificantBits" | "MoveMask" => {
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2008: '{method}' expects 1 vector argument"
                );
                let a = self.expr(&args[0])?;
                let Some((bits, lane_ty, _)) = parse_simd_vector(&a.ty) else {
                    bail!(
                        "{loc}: error CSXX2003: expected SIMD vector, found '{}'",
                        a.ty
                    );
                };
                ensure!(
                    bits == expected_bits,
                    "{loc}: error CSXX2003: vector width mismatch"
                );
                if method == "MoveMask" {
                    ensure!(
                        matches!(lane_ty, Byte | SByte | Float | Double),
                        "{loc}: error CSXX2007: MoveMask supports byte, sbyte, float, and double vectors"
                    );
                }
                let ret_ty = if method == "MoveMask" { Int } else { UInt };
                Ok(Some(Expr {
                    ty: ret_ty,
                    kind: E::Builtin(
                        Builtin::Simd(SimdIntrinsic::ExtractMostSignificantBits),
                        vec![a],
                    ),
                }))
            }
            _ => bail!("{loc}: error CSXX2008: unknown SIMD intrinsic '{owner}.{method}'"),
        }
    }
}
