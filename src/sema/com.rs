//! Compile-time validation and HIR lowering for Native AOT COM Interop
//! (`[ComImport]`, `[Guid]`, `[InterfaceType]`, `[CoClass]`, `new IComInterface()`,
//! `QueryInterface` casts / `as`, `[PreserveSig]`, `[MarshalAs]`, and `Marshal.*Com*`),
//! plus general C# reference downcasts and `expr as T`.

use super::*;
use crate::{
    ast::{ComInterfaceKind, ComMarshalAs, ComMethodAttr},
    hir::{Builtin, ComCallSpec},
    stdlib,
};

/// `00000000-0000-0000-C000-000000000046` in Windows mixed-endian GUID byte layout.
pub(crate) const IID_IUNKNOWN: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

#[derive(Clone, Debug)]
pub(crate) struct ComInterfaceInfo {
    pub guid: [u8; 16],
    pub kind: ComInterfaceKind,
    pub coclass: Option<String>,
}

impl interfaces::Contracts {
    pub(super) fn is_com_interface(&self, name: &str) -> bool {
        self.com_interfaces.contains_key(name)
    }

    pub(super) fn is_com_coclass(&self, name: &str) -> bool {
        self.com_coclasses.contains_key(name)
    }

    pub(super) fn is_com_type(&self, name: &str) -> bool {
        self.is_com_interface(name) || self.is_com_coclass(name)
    }

    pub(super) fn bind_com_methods(
        &mut self,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) -> Result<()> {
        let mut next_slot_by_iface: HashMap<&str, usize> = HashMap::new();
        for (def_idx, def) in definitions.iter().enumerate() {
            let Some(info) = self.com_interfaces.get(&def.class) else {
                continue;
            };
            let m = &def.method;
            ensure!(
                m.type_params.is_empty() && !m.is_async && !m.is_params,
                "{}: error CSXX2032: [ComImport] method '{}.{}' cannot be generic, async, or params",
                m.loc,
                def.class,
                m.name
            );
            let attr = match &m.ffi {
                Some(ast::FfiAttr::ComMethod(a)) => a.clone(),
                None => ComMethodAttr::default(),
                _ => bail!(
                    "{}: error CSXX2032: invalid FFI attribute on [ComImport] method '{}.{}'",
                    m.loc,
                    def.class,
                    m.name
                ),
            };
            validate_com_type(
                &m.loc,
                &m.ret,
                attr.ret_marshal,
                true,
                attr.preserve_sig,
                self,
                layouts,
            )?;
            let mut params = Vec::with_capacity(m.params.len());
            for (i, (p_loc, p_ty, _)) in m.params.iter().enumerate() {
                let pm = attr.param_marshals.get(i).copied().flatten();
                validate_com_type(p_loc, p_ty, pm, false, attr.preserve_sig, self, layouts)?;
                params.push((p_ty.clone(), pm));
            }
            let entry = next_slot_by_iface
                .entry(&def.class)
                .or_insert_with(|| info.kind.vtable_offset());
            let slot = *entry;
            *entry += 1;
            let spec_id = u32::try_from(self.com_calls.len())
                .map_err(|_| anyhow!("{}: error CSXX2032: too many COM methods", m.loc))?;
            self.com_calls.push(ComCallSpec {
                slot,
                preserve_sig: attr.preserve_sig,
                ret: m.ret.clone(),
                ret_marshal: attr.ret_marshal,
                params,
            });
            self.com_method_specs.insert(def_idx, spec_id);
        }
        Ok(())
    }
}

fn validate_com_type(
    loc: &Loc,
    ty: &Type,
    marshal: Option<ComMarshalAs>,
    is_return: bool,
    preserve_sig: bool,
    contracts: &interfaces::Contracts,
    layouts: &aggregates::Layouts,
) -> Result<()> {
    if is_return && matches!(ty, Type::ByRef(..)) {
        bail!("{loc}: error CSXX2032: [ComImport] method cannot return by reference");
    }
    let inner = match ty {
        Type::ByRef(inner, _) if !is_return => inner.as_ref(),
        other => other,
    };
    if *inner == Void {
        ensure!(
            is_return && marshal.is_none(),
            "{loc}: error CSXX2032: invalid 'void' or [MarshalAs] on void in [ComImport] signature"
        );
        return Ok(());
    }
    if *inner == Type::String {
        ensure!(
            !(is_return && preserve_sig),
            "{loc}: error CSXX2032: [PreserveSig] COM method cannot return 'string' directly; use an out parameter or remove [PreserveSig]"
        );
        ensure!(
            matches!(
                marshal,
                None | Some(
                    ComMarshalAs::LPWStr
                        | ComMarshalAs::BStr
                        | ComMarshalAs::LPStr
                        | ComMarshalAs::LPUTF8Str
                )
            ),
            "{loc}: error CSXX2032: incompatible [MarshalAs] attribute for 'string' in [ComImport] signature"
        );
        return Ok(());
    }
    if let Type::Class(c) = inner
        && contracts.is_com_interface(c)
    {
        ensure!(
            !(is_return && preserve_sig),
            "{loc}: error CSXX2032: [PreserveSig] COM method cannot return [ComImport] interface '{c}' directly; use an out parameter or remove [PreserveSig]"
        );
        ensure!(
            matches!(
                marshal,
                None | Some(ComMarshalAs::Interface | ComMarshalAs::IUnknown)
            ),
            "{loc}: error CSXX2032: incompatible [MarshalAs] attribute for [ComImport] interface '{c}'"
        );
        return Ok(());
    }
    if *inner == Bool {
        ensure!(
            matches!(
                marshal,
                None | Some(ComMarshalAs::Bool | ComMarshalAs::VariantBool | ComMarshalAs::Scalar)
            ),
            "{loc}: error CSXX2032: incompatible [MarshalAs] attribute for 'bool' in [ComImport] signature"
        );
        return Ok(());
    }
    if crate::native_abi::is_unmanaged_value(inner, layouts, &mut HashSet::new()) {
        if is_return && preserve_sig && matches!(inner, Type::Struct(_)) && !inner.is_native_int() {
            bail!(
                "{loc}: error CSXX2032: [PreserveSig] COM return type must be void, bool, scalar, enum, IntPtr/UIntPtr, or pointer, found '{inner}'"
            );
        }
        ensure!(
            matches!(marshal, None | Some(ComMarshalAs::Scalar)),
            "{loc}: error CSXX2032: incompatible [MarshalAs] attribute for unmanaged type '{inner}'"
        );
        return Ok(());
    }
    bail!("{loc}: error CSXX2032: type '{ty}' cannot be marshaled across a [ComImport] boundary")
}

impl Checker<'_> {
    pub(super) fn new_com_instance(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
        fields: &[(String, ast::Expr)],
    ) -> Result<Expr> {
        ensure!(
            args.is_empty() && fields.is_empty(),
            "{loc}: error CSXX2032: [ComImport] activation 'new {name}()' does not accept constructor arguments or object initializers"
        );
        if let Some(info) = self.contracts.com_interfaces.get(name) {
            let Some(co_name) = &info.coclass else {
                bail!(
                    "{loc}: error CSXX2032: cannot instantiate [ComImport] interface '{name}' without a [CoClass(typeof(...))] attribute"
                );
            };
            let clsid = self.contracts.com_coclasses[co_name];
            return Ok(Expr {
                ty: Type::Class(name.into()),
                kind: E::Builtin(
                    Builtin::ComCreate {
                        clsid,
                        iid: info.guid,
                    },
                    vec![],
                ),
            });
        }
        let clsid = self.contracts.com_coclasses[name];
        Ok(Expr {
            ty: Type::Class(name.into()),
            kind: E::Builtin(
                Builtin::ComCreate {
                    clsid,
                    iid: IID_IUNKNOWN,
                },
                vec![],
            ),
        })
    }

    pub(super) fn invoke_com(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        class: &str,
        name: &str,
        args: &[ast::Expr],
        explicit: Option<&[Type]>,
    ) -> Result<Expr> {
        ensure!(
            explicit.is_none(),
            "{loc}: error CSXX2032: [ComImport] type '{class}' does not support generic methods"
        );
        if name == "Dispose" && args.is_empty() && !self.symbols.contains_key(&(class, "Dispose")) {
            return Ok(Expr {
                ty: Void,
                kind: E::Builtin(
                    Builtin::ComRelease {
                        final_release: true,
                    },
                    vec![receiver],
                ),
            });
        }
        if self.contracts.is_com_coclass(class) {
            bail!(
                "{loc}: error CSXX2032: cast [ComImport] CoClass '{class}' to a [ComImport] interface before invoking COM methods"
            );
        }
        let (def_index, method, ordered_args, prefix) =
            self.resolve_call_ordered(loc, (class, name), Receiver::Instance, args)?;
        let spec_id = self.contracts.com_method_specs[&def_index];
        let mut steps = Vec::new();
        let receiver = if prefix.is_some() {
            self.hoist_value(loc, receiver, &mut steps)
        } else {
            receiver
        };
        if let Some(arg_steps) = prefix {
            steps.push(arg_steps);
        }
        let mut call_args = Vec::with_capacity(1 + ordered_args.len());
        call_args.push(receiver);
        call_args.extend(ordered_args);
        let call = Expr {
            ty: method.ret.clone(),
            kind: E::Builtin(Builtin::ComCall(spec_id), call_args),
        };
        Ok(Self::with_prefix(Self::chain_steps(steps), call))
    }

    pub(super) fn marshal_com_helper(
        &mut self,
        loc: &Loc,
        method: &str,
        type_args: Option<&[Type]>,
        args: &[ast::Expr],
    ) -> Result<Option<Expr>> {
        match method {
            "ReleaseComObject" | "FinalReleaseComObject" => {
                ensure!(
                    type_args.is_none() && args.len() == 1,
                    "{loc}: error CSXX2032: Marshal.{method} expects 1 [ComImport] argument"
                );
                let obj = self.expr(&args[0])?;
                ensure!(
                    matches!(&obj.ty, Type::Class(c) if self.contracts.is_com_type(c)),
                    "{loc}: error CSXX2032: Marshal.{method} requires a [ComImport] interface or CoClass instance, got '{}'",
                    obj.ty
                );
                let final_release = method == "FinalReleaseComObject";
                Ok(Some(Expr {
                    ty: Int,
                    kind: E::Builtin(Builtin::ComRelease { final_release }, vec![obj]),
                }))
            }
            "IsComObject" => {
                ensure!(
                    type_args.is_none() && args.len() == 1,
                    "{loc}: error CSXX2032: Marshal.IsComObject expects 1 argument"
                );
                let obj = self.expr(&args[0])?;
                ensure!(
                    obj.ty.reference(),
                    "{loc}: error CSXX2032: Marshal.IsComObject requires a reference type argument, got '{}'",
                    obj.ty
                );
                if matches!(&obj.ty, Type::Class(c) if self.contracts.is_com_type(c)) {
                    Ok(Some(null_test(obj, false)))
                } else {
                    Ok(Some(Expr {
                        ty: Bool,
                        kind: E::Sequence(Box::new(obj), Box::new(constant(Bool, 0))),
                    }))
                }
            }
            "GetIUnknownForObject" => {
                ensure!(
                    type_args.is_none() && args.len() == 1,
                    "{loc}: error CSXX2032: Marshal.GetIUnknownForObject expects 1 [ComImport] argument"
                );
                let obj = self.expr(&args[0])?;
                ensure!(
                    matches!(&obj.ty, Type::Class(c) if self.contracts.is_com_type(c)),
                    "{loc}: error CSXX2032: Marshal.GetIUnknownForObject requires a [ComImport] interface or CoClass instance, got '{}'",
                    obj.ty
                );
                Ok(Some(Expr {
                    ty: Type::Struct(stdlib::INT_PTR.into()),
                    kind: E::Builtin(Builtin::ComGetIUnknown, vec![obj]),
                }))
            }
            "GetObjectForIUnknown" => {
                let Some([target_ty]) = type_args else {
                    bail!(
                        "{loc}: error CSXX2032: Marshal.GetObjectForIUnknown<T>(IntPtr) requires 1 [ComImport] interface type argument"
                    );
                };
                self.validate_type(loc, target_ty)?;
                ensure!(
                    args.len() == 1,
                    "{loc}: error CSXX2032: Marshal.GetObjectForIUnknown<T> expects 1 IntPtr argument"
                );
                let Type::Class(iface_name) = target_ty else {
                    bail!(
                        "{loc}: error CSXX2032: Marshal.GetObjectForIUnknown<T> requires T to be a [ComImport] interface, got '{target_ty}'"
                    );
                };
                let Some(info) = self.contracts.com_interfaces.get(iface_name) else {
                    bail!(
                        "{loc}: error CSXX2032: Marshal.GetObjectForIUnknown<T> requires T to be a [ComImport] interface, got '{target_ty}'"
                    );
                };
                let ptr = self.value_as(&args[0], Type::Struct(stdlib::INT_PTR.into()))?;
                Ok(Some(Expr {
                    ty: target_ty.clone(),
                    kind: E::Builtin(Builtin::ComWrapIUnknown { iid: info.guid }, vec![ptr]),
                }))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn reference_cast_or_as(
        &mut self,
        loc: &Loc,
        value: Expr,
        target_ty: &Type,
        is_as: bool,
    ) -> Result<Option<Expr>> {
        if is_as {
            ensure!(
                target_ty.reference() || self.nullable_inner(target_ty).is_some(),
                "{loc}: error CSXX2003: the 'as' operator must be used with a reference type or nullable type ('{target_ty}' is a non-nullable value type)"
            );
            if value.ty == *target_ty {
                return Ok(Some(value));
            }
            if value.ty == Null {
                return self.convert(loc, value, target_ty.clone()).map(Some);
            }
        }
        if target_ty.object_root() && self.standard_implicit(&value.ty, target_ty) {
            return self.convert(loc, value, target_ty.clone()).map(Some);
        }
        if value.ty.object_root()
            && let Some(result) = self.object_cast(value.clone(), target_ty, is_as)
        {
            return Ok(Some(result));
        }
        if is_as {
            if self.nullable_inner(target_ty).is_some() {
                if self.standard_implicit(&value.ty, target_ty) {
                    return self.convert(loc, value, target_ty.clone()).map(Some);
                }
                bail!(
                    "{loc}: error CSXX2003: cannot convert '{}' to '{target_ty}' via 'as'",
                    value.ty
                );
            }
        }

        if value.ty == Null && target_ty.reference() {
            return self.convert(loc, value, target_ty.clone()).map(Some);
        }

        if *target_ty == Type::ArrayBase && matches!(value.ty, Type::Array(_) | Type::Matrix(..)) {
            return self.convert(loc, value, target_ty.clone()).map(Some);
        }
        if value.ty == Type::ArrayBase && matches!(target_ty, Type::Array(_) | Type::Matrix(..)) {
            let attempt = |array| Expr {
                ty: target_ty.clone(),
                kind: E::Builtin(Builtin::TryArrayCast, vec![array]),
            };
            if is_as {
                return Ok(Some(attempt(value)));
            }
            // Null propagates through an explicit reference cast. A failed
            // non-null cast uses the ordinary managed InvalidCastException.
            let slot = self.locals.len();
            self.locals.push(Type::ArrayBase);
            let source = local(slot, Type::ArrayBase);
            let matches = null_test(attempt(source.clone()), false);
            let ok = Expr {
                ty: Bool,
                kind: E::Binary(
                    "||".into(),
                    Box::new(null_test(source.clone(), true)),
                    Box::new(matches),
                ),
            };
            let success = Expr {
                ty: target_ty.clone(),
                kind: E::AsInterface(Box::new(source)),
            };
            let fail = Expr {
                ty: target_ty.clone(),
                kind: E::Builtin(Builtin::InvalidCast, vec![]),
            };
            let converted = Expr {
                ty: target_ty.clone(),
                kind: E::Choice(Box::new(ok), Box::new(success), Some(Box::new(fail))),
            };
            return Ok(Some(choices::sequence(slot, value, converted)));
        }
        let src_com = matches!(&value.ty, Type::Class(c) if self.contracts.is_com_type(c));
        let dst_com = matches!(target_ty, Type::Class(c) if self.contracts.is_com_type(c));
        if src_com || dst_com {
            if src_com
                && let Type::Class(dst_name) = target_ty
                && let Some(info) = self.contracts.com_interfaces.get(dst_name)
            {
                return Ok(Some(Expr {
                    ty: target_ty.clone(),
                    kind: E::Builtin(
                        Builtin::ComQueryInterface {
                            iid: info.guid,
                            throw_on_fail: !is_as,
                        },
                        vec![value],
                    ),
                }));
            }
            bail!(
                "{loc}: error CSXX2032: cannot convert '{}' to '{target_ty}'; COM QueryInterface conversions require [ComImport] types and a target [ComImport] interface",
                value.ty
            );
        }

        let (Type::Class(_), Type::Class(_)) = (&value.ty, target_ty) else {
            if is_as {
                bail!(
                    "{loc}: error CSXX2003: cannot convert '{}' to '{target_ty}' via 'as'",
                    value.ty
                );
            }
            return Ok(None);
        };

        if self.contracts.accepts(target_ty, &value.ty) {
            return Ok(Some(Expr {
                ty: target_ty.clone(),
                kind: E::AsInterface(Box::new(value)),
            }));
        }

        let slot = self.locals.len();
        let src_ty = value.ty.clone();
        self.locals.push(src_ty.clone());

        let matches_target = self.instance_matches(loc, &src_ty, target_ty, slot, false)?;

        let casted = Expr {
            ty: target_ty.clone(),
            kind: E::AsInterface(Box::new(local(slot, src_ty.clone()))),
        };
        let result = if is_as {
            let null_val = Expr {
                ty: target_ty.clone(),
                kind: E::Null,
            };
            Expr {
                ty: target_ty.clone(),
                kind: E::Choice(
                    Box::new(matches_target),
                    Box::new(casted),
                    Some(Box::new(null_val)),
                ),
            }
        } else {
            let is_null = null_test(local(slot, src_ty), true);
            let ok = Expr {
                ty: Bool,
                kind: E::Binary("||".into(), Box::new(is_null), Box::new(matches_target)),
            };
            let fail = Expr {
                ty: target_ty.clone(),
                kind: E::Builtin(Builtin::InvalidCast, vec![]),
            };
            Expr {
                ty: target_ty.clone(),
                kind: E::Choice(Box::new(ok), Box::new(casted), Some(Box::new(fail))),
            }
        };
        Ok(Some(choices::sequence(slot, value, result)))
    }

    // Both casts and type patterns use the same closed-world set of tags.
    // The slot has already evaluated the subject once.
    pub(super) fn instance_matches(
        &self,
        loc: &Loc,
        src_ty: &Type,
        target_ty: &Type,
        slot: usize,
        open_pattern: bool,
    ) -> Result<Expr> {
        let (Type::Class(src), Type::Class(dst)) = (src_ty, target_ty) else {
            unreachable!()
        };
        // C# permits a test between open types that may become unrelated
        // after specialization. In that case the matching set is empty.
        if !open_pattern {
            let src_iface = self.contracts.is_interface(src);
            let dst_iface = self.contracts.is_interface(dst);
            if !src_iface && !dst_iface {
                ensure!(
                    self.contracts.derives(dst, src),
                    "{loc}: error CSXX2003: cannot convert '{src}' to '{dst}'"
                );
            } else if !src_iface && dst_iface && self.contracts.sealed_classes.contains(src) {
                bail!("{loc}: error CSXX2003: sealed type '{src}' does not implement '{dst}'");
            } else if src_iface
                && !dst_iface
                && self.contracts.sealed_classes.contains(dst)
                && !self.contracts.accepts(src_ty, target_ty)
            {
                bail!("{loc}: error CSXX2003: sealed type '{dst}' does not implement '{src}'");
            }
        }
        let mut matching = Vec::new();
        for (_, concrete) in &self.contracts.concrete {
            let concrete_ty = Type::Class(concrete.clone());
            let fits_src = concrete == src || self.contracts.accepts(src_ty, &concrete_ty);
            let fits_dst = concrete == dst || self.contracts.accepts(target_ty, &concrete_ty);
            if fits_src && fits_dst {
                matching.push(concrete.clone());
            }
        }

        Ok(if matching.is_empty() {
            constant(Bool, 0)
        } else {
            let mut iter = matching.into_iter();
            let first = iter.next().unwrap();
            let mut acc = Expr {
                ty: Bool,
                kind: E::IsInstance(Box::new(local(slot, src_ty.clone())), first),
            };
            for next in iter {
                let rhs = Expr {
                    ty: Bool,
                    kind: E::IsInstance(Box::new(local(slot, src_ty.clone())), next),
                };
                acc = Expr {
                    ty: Bool,
                    kind: E::Binary("||".into(), Box::new(acc), Box::new(rhs)),
                };
            }
            acc
        })
    }
}
