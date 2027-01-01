//! LLVM IR lowering for Native AOT COM Interop (`[ComImport]`, `CoCreateInstance`,
//! `QueryInterface`, early-bound vtable dispatch, `HRESULT -> COMException`,
//! `LPWStr` / `BSTR` / `VariantBool` marshaling, deterministic `Release`, and
//! runtime reference cast failure).

use super::{Emitter, Expr, Type, escape, ffi, ty};
use crate::{
    ast::ComMarshalAs,
    hir::{Builtin, ComCallSpec},
};
use std::fmt::Write;

enum ComCleanup {
    CoTaskMem(String),
    BStr(String),
    MarshalMem(String),
}

enum ComWriteback {
    OutString {
        dst_ptr: String,
        native_slot: String,
        mode: ComMarshalAs,
        in_buf: Option<String>,
    },
    OutCom {
        dst_ptr: String,
        native_slot: String,
    },
    OutBool {
        dst_ptr: String,
        native_slot: String,
        variant_bool: bool,
    },
    OutNativeInt32 {
        dst_ptr: String,
        native_slot: String,
        csxx_ty: String,
        unsigned: bool,
    },
}

enum ComRetSlot {
    None,
    String {
        slot: String,
        mode: ComMarshalAs,
    },
    Com {
        slot: String,
    },
    Bool {
        slot: String,
        variant_bool: bool,
    },
    NativeInt32 {
        slot: String,
        csxx_ty: String,
        unsigned: bool,
    },
    DirectValue {
        slot: String,
        ir_ty: String,
    },
}

impl Emitter {
    fn guid_global(&mut self, bytes: &[u8; 16]) -> String {
        if let Some(existing) = self.guid_globals.get(bytes) {
            return existing.clone();
        }
        let id = self.guid_globals.len();
        let sym = format!("@csxx.guid.{id}");
        writeln!(
            self.globals,
            "{sym} = private unnamed_addr constant [16 x i8] c\"{}\", align 8",
            escape(bytes)
        )
        .unwrap();
        self.guid_globals.insert(*bytes, sym.clone());
        sym
    }

    fn enter_native_com_frame(&mut self) -> Option<String> {
        if !self.freestanding
            && self.gc.is_active()
            && (!self.ffi_exports.is_empty() || !self.gc.delegates.is_empty())
        {
            let frame = self.frame();
            Some(self.value(format_args!("call ptr @csxx_ffi_enter(ptr {frame})")))
        } else {
            None
        }
    }

    fn leave_native_com_frame(&mut self, saved: Option<String>) {
        if let Some(prev) = saved {
            self.line(format_args!("call void @csxx_ffi_leave(ptr {prev})"));
        }
    }

    fn raise_hresult(&mut self, hr: &str) {
        if !self.freestanding && self.gc.recover {
            let com_tag = self.class_tags[crate::stdlib::COM_EXCEPTION];
            self.line(format_args!(
                "call void @csxx_raise_com(i64 {com_tag}, i32 {hr})"
            ));
            self.emit_record_frame(true);
            self.unwind_fault();
        } else {
            self.fail("CSharpX runtime error: COM call failed with negative HRESULT");
        }
    }

    fn check_hresult(&mut self, hr: &str) {
        let failed = self.value(format_args!("icmp slt i32 {hr}, 0"));
        let fail_bb = self.label("com.fail");
        let ok_bb = self.label("com.ok");
        self.branch(&failed, fail_bb, ok_bb);
        self.start(fail_bb);
        self.raise_hresult(hr);
        self.start(ok_bb);
    }

    fn zero_ir_value(t: &Type) -> String {
        match t {
            Type::Void => String::new(),
            Type::Bool => "false".into(),
            Type::Byte
            | Type::SByte
            | Type::Short
            | Type::UShort
            | Type::Char
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::Decimal
            | Type::Enum(_) => "0".into(),
            Type::Float | Type::Double => "0.0".into(),
            Type::Struct(_) => "zeroinitializer".into(),
            _ => "null".into(),
        }
    }

    fn emit_str_to_native(&mut self, str_val: &str, mode: ComMarshalAs) -> (String, ComCleanup) {
        match mode {
            ComMarshalAs::BStr => {
                let raw = self.value(format_args!(
                    "call i64 @csxx_marshal_str_to_utf16(ptr {str_val}, i32 1)"
                ));
                (raw.clone(), ComCleanup::BStr(raw))
            }
            ComMarshalAs::LPStr | ComMarshalAs::LPUTF8Str => {
                let raw = self.value(format_args!(
                    "call i64 @csxx_marshal_str_to_utf8(ptr {str_val})"
                ));
                (raw.clone(), ComCleanup::MarshalMem(raw))
            }
            _ => {
                let raw = self.value(format_args!(
                    "call i64 @csxx_marshal_str_to_utf16(ptr {str_val}, i32 0)"
                ));
                (raw.clone(), ComCleanup::CoTaskMem(raw))
            }
        }
    }

    fn emit_free_native_str(&mut self, raw_i64: &str, mode: ComMarshalAs) {
        match mode {
            ComMarshalAs::BStr => {
                self.line(format_args!("call void @csxx_free_bstr(i64 {raw_i64})"));
            }
            ComMarshalAs::LPStr | ComMarshalAs::LPUTF8Str => {
                self.line(format_args!("call void @csxx_marshal_free(i64 {raw_i64})"));
            }
            _ => {
                self.line(format_args!(
                    "call void @csxx_free_cotaskmem(i64 {raw_i64})"
                ));
            }
        }
    }

    fn emit_native_to_str_and_free(&mut self, raw_i64: &str, mode: ComMarshalAs) -> String {
        let str_ptr = match mode {
            ComMarshalAs::BStr => self.value(format_args!(
                "call ptr @csxx_marshal_utf16_to_str(i64 {raw_i64}, i32 -1, i32 1)"
            )),
            ComMarshalAs::LPStr | ComMarshalAs::LPUTF8Str => self.value(format_args!(
                "call ptr @csxx_marshal_utf8_to_str(i64 {raw_i64}, i32 -1)"
            )),
            _ => self.value(format_args!(
                "call ptr @csxx_marshal_utf16_to_str(i64 {raw_i64}, i32 -1, i32 0)"
            )),
        };
        if !self.freestanding && self.gc.recover {
            self.check_exception();
        }
        self.emit_free_native_str(raw_i64, mode);
        str_ptr
    }

    fn run_com_cleanups(&mut self, cleanups: &[ComCleanup]) {
        for item in cleanups {
            match item {
                ComCleanup::CoTaskMem(raw) => {
                    self.line(format_args!("call void @csxx_free_cotaskmem(i64 {raw})"));
                }
                ComCleanup::BStr(raw) => {
                    self.line(format_args!("call void @csxx_free_bstr(i64 {raw})"));
                }
                ComCleanup::MarshalMem(raw) => {
                    self.line(format_args!("call void @csxx_marshal_free(i64 {raw})"));
                }
            }
        }
    }

    fn run_com_writebacks(&mut self, writebacks: Vec<ComWriteback>) {
        for wb in writebacks {
            match wb {
                ComWriteback::OutString {
                    dst_ptr,
                    native_slot,
                    mode,
                    in_buf,
                } => {
                    let out_raw = self.value(format_args!("load i64, ptr {native_slot}, align 8"));
                    let str_obj = match mode {
                        ComMarshalAs::BStr => self.value(format_args!(
                            "call ptr @csxx_marshal_utf16_to_str(i64 {out_raw}, i32 -1, i32 1)"
                        )),
                        ComMarshalAs::LPStr | ComMarshalAs::LPUTF8Str => self.value(format_args!(
                            "call ptr @csxx_marshal_utf8_to_str(i64 {out_raw}, i32 -1)"
                        )),
                        _ => self.value(format_args!(
                            "call ptr @csxx_marshal_utf16_to_str(i64 {out_raw}, i32 -1, i32 0)"
                        )),
                    };
                    if !self.freestanding && self.gc.recover {
                        self.check_exception();
                    }
                    self.emit_free_native_str(&out_raw, mode);
                    if let Some(in_raw) = in_buf {
                        let diff = self.value(format_args!("icmp ne i64 {in_raw}, {out_raw}"));
                        let free_in = self.label("com.freein");
                        let done_in = self.label("com.donein");
                        self.branch(&diff, free_in, done_in);
                        self.start(free_in);
                        self.emit_free_native_str(&in_raw, mode);
                        self.jump(done_in);
                        self.start(done_in);
                    }
                    self.line(format_args!("store ptr {str_obj}, ptr {dst_ptr}"));
                }
                ComWriteback::OutCom {
                    dst_ptr,
                    native_slot,
                } => {
                    let out_punk = self.value(format_args!("load ptr, ptr {native_slot}"));
                    let rcw = self.value(format_args!("call ptr @csxx_com_adopt(ptr {out_punk})"));
                    self.line(format_args!("store ptr {rcw}, ptr {dst_ptr}"));
                }
                ComWriteback::OutBool {
                    dst_ptr,
                    native_slot,
                    variant_bool,
                } => {
                    let int_ty = if variant_bool { "i16" } else { "i32" };
                    let raw = self.value(format_args!("load {int_ty}, ptr {native_slot}"));
                    let b = self.value(format_args!("icmp ne {int_ty} {raw}, 0"));
                    self.line(format_args!("store i1 {b}, ptr {dst_ptr}"));
                }
                ComWriteback::OutNativeInt32 {
                    dst_ptr,
                    native_slot,
                    csxx_ty,
                    unsigned,
                } => {
                    let raw32 = self.value(format_args!("load i32, ptr {native_slot}"));
                    let op = if unsigned { "zext" } else { "sext" };
                    let raw64 = self.value(format_args!("{op} i32 {raw32} to i64"));
                    let s_val = self.value(format_args!(
                        "insertvalue {csxx_ty} zeroinitializer, i64 {raw64}, 0"
                    ));
                    self.line(format_args!("store {csxx_ty} {s_val}, ptr {dst_ptr}"));
                }
            }
        }
    }

    pub(super) fn com_builtin(
        &mut self,
        op: Builtin,
        result: &Type,
        _args: &[Expr],
        values: &[String],
    ) -> String {
        use Builtin::*;
        match op {
            InvalidCast => {
                self.fault_if(
                    "true",
                    crate::stdlib::INVALID_CAST_EXCEPTION,
                    "Unable to cast object to target type.",
                );
                Self::zero_ir_value(result)
            }
            MarshalStrToUtf16 { bstr } => self.value(format_args!(
                "call i64 @csxx_marshal_str_to_utf16(ptr {}, i32 {})",
                values[0],
                i32::from(bstr)
            )),
            MarshalUtf16ToStr { bstr } => {
                let res = self.value(format_args!(
                    "call ptr @csxx_marshal_utf16_to_str(i64 {}, i32 {}, i32 {})",
                    values[0],
                    values[1],
                    i32::from(bstr)
                ));
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                res
            }
            MarshalFreeCoTaskMem => {
                self.line(format_args!(
                    "call void @csxx_free_cotaskmem(i64 {})",
                    values[0]
                ));
                String::new()
            }
            MarshalFreeBstr => {
                self.line(format_args!("call void @csxx_free_bstr(i64 {})", values[0]));
                String::new()
            }
            ComRegisterFactory => {
                let guid_ty = ty(&Type::Struct(crate::stdlib::GUID.into()));
                let lo = self.value(format_args!("extractvalue {guid_ty} {}, 0", values[0]));
                let hi = self.value(format_args!("extractvalue {guid_ty} {}, 1", values[0]));
                self.line(format_args!(
                    "call void @csxx_com_register_factory(i64 {lo}, i64 {hi}, i64 {})",
                    values[1]
                ));
                String::new()
            }
            ComRawAddRef => {
                let saved = self.enter_native_com_frame();
                let rc = self.value(format_args!(
                    "call i32 @csxx_com_raw_addref(i64 {})",
                    values[0]
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                rc
            }
            ComRawRelease => {
                let saved = self.enter_native_com_frame();
                let rc = self.value(format_args!(
                    "call i32 @csxx_com_raw_release(i64 {})",
                    values[0]
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                rc
            }
            ComRawQueryInterface => {
                let saved = self.enter_native_com_frame();
                let ptr_out = self.value(format_args!(
                    "call i64 @csxx_com_raw_qi(i64 {}, ptr {}, ptr {})",
                    values[0], values[1], values[2]
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                ptr_out
            }
            ComCreate { clsid, iid } => {
                let clsid_g = self.guid_global(&clsid);
                let iid_g = self.guid_global(&iid);
                let hr_slot = self.entry_alloca("i32", 4);
                let saved = self.enter_native_com_frame();
                let slot = self.value(format_args!(
                    "call ptr @csxx_com_create(ptr {clsid_g}, ptr {iid_g}, ptr {hr_slot})"
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                let hr = self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
                self.check_hresult(&hr);
                slot
            }
            ComQueryInterface { iid, throw_on_fail } => {
                let iid_g = self.guid_global(&iid);
                let hr_slot = self.entry_alloca("i32", 4);
                let src = &values[0];
                let saved = self.enter_native_com_frame();
                let out_slot = self.value(format_args!(
                    "call ptr @csxx_com_qi(ptr {src}, ptr {iid_g}, ptr {hr_slot})"
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                let hr = self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
                // Released RCW always raises COMException (COR_E_INVALIDCOMOBJECT = 0x80131527).
                let invalid_obj =
                    self.value(format_args!("icmp eq i32 {hr}, {}", 0x80131527u32 as i32));
                let inv_bb = self.label("com.qi.disposed");
                let next_bb = self.label("com.qi.next");
                self.branch(&invalid_obj, inv_bb, next_bb);
                self.start(inv_bb);
                self.raise_hresult(&hr);
                self.start(next_bb);
                if throw_on_fail {
                    let non_null_src = self.value(format_args!("icmp ne ptr {src}, null"));
                    let null_out = self.value(format_args!("icmp eq ptr {out_slot}, null"));
                    let bad_cast = self.value(format_args!("and i1 {non_null_src}, {null_out}"));
                    self.fault_if(
                        &bad_cast,
                        crate::stdlib::INVALID_CAST_EXCEPTION,
                        "Unable to cast COM object to target interface (E_NOINTERFACE).",
                    );
                }
                out_slot
            }
            ComRelease { final_release } => {
                let saved = self.enter_native_com_frame();
                let rc = self.value(format_args!(
                    "call i32 @csxx_com_release_slot(ptr {}, i32 {})",
                    values[0],
                    i32::from(final_release)
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                if *result == Type::Void {
                    String::new()
                } else {
                    rc
                }
            }
            ComGetIUnknown => {
                let hr_slot = self.entry_alloca("i32", 4);
                let saved = self.enter_native_com_frame();
                let raw = self.value(format_args!(
                    "call i64 @csxx_com_get_iunknown(ptr {}, ptr {hr_slot})",
                    values[0]
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                let hr = self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
                self.check_hresult(&hr);
                let ptr_ty = ty(result);
                self.value(format_args!(
                    "insertvalue {ptr_ty} zeroinitializer, i64 {raw}, 0"
                ))
            }
            ComWrapIUnknown { iid } => {
                let iid_g = self.guid_global(&iid);
                let hr_slot = self.entry_alloca("i32", 4);
                let intptr_ty = ty(&Type::Struct(crate::stdlib::INT_PTR.into()));
                let raw = self.value(format_args!("extractvalue {intptr_ty} {}, 0", values[0]));
                let saved = self.enter_native_com_frame();
                let out_slot = self.value(format_args!(
                    "call ptr @csxx_com_wrap_iunknown(i64 {raw}, ptr {iid_g}, ptr {hr_slot})"
                ));
                self.leave_native_com_frame(saved);
                if !self.freestanding && self.gc.recover {
                    self.check_exception();
                }
                let hr = self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
                let no_iface =
                    self.value(format_args!("icmp eq i32 {hr}, {}", 0x80004002u32 as i32));
                self.fault_if(
                    &no_iface,
                    crate::stdlib::INVALID_CAST_EXCEPTION,
                    "Unable to cast IUnknown pointer to target COM interface (E_NOINTERFACE).",
                );
                self.check_hresult(&hr);
                out_slot
            }
            ComCall(spec_id) => {
                let spec = self.com_calls[spec_id as usize].clone();
                self.lower_com_call(&spec, values)
            }
            _ => unreachable!("non-COM builtin routed to com_builtin"),
        }
    }

    fn lower_com_call(&mut self, spec: &ComCallSpec, values: &[String]) -> String {
        let recv_slot = &values[0];
        self.check_receiver(recv_slot);
        let hr_slot = self.entry_alloca("i32", 4);
        let punk = self.value(format_args!(
            "call ptr @csxx_com_require_punk(ptr {recv_slot}, ptr {hr_slot})"
        ));
        let req_hr = self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
        self.check_hresult(&req_hr);

        let vtbl = self.value(format_args!("load ptr, ptr {punk}"));
        let fn_slot = self.value(format_args!(
            "getelementptr ptr, ptr {vtbl}, i64 {}",
            spec.slot
        ));
        let fn_ptr = self.value(format_args!("load ptr, ptr {fn_slot}"));

        let mut c_args = Vec::with_capacity(2 + spec.params.len());
        c_args.push(format!("ptr {punk}"));
        let mut cleanups: Vec<ComCleanup> = Vec::new();
        let mut writebacks: Vec<ComWriteback> = Vec::new();

        for ((param_ty, param_marshal), val) in spec.params.iter().zip(&values[1..]) {
            match param_ty {
                Type::String => {
                    let mode = param_marshal.unwrap_or(ComMarshalAs::LPWStr);
                    let (raw_i64, cleanup) = self.emit_str_to_native(val, mode);
                    cleanups.push(cleanup);
                    let p = self.value(format_args!("inttoptr i64 {raw_i64} to ptr"));
                    c_args.push(format!("ptr {p}"));
                }
                Type::Class(_) => {
                    let arg_punk = self.value(format_args!(
                        "call ptr @csxx_com_arg_punk(ptr {val}, ptr {hr_slot})"
                    ));
                    let arg_hr = self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
                    self.check_hresult(&arg_hr);
                    c_args.push(format!("ptr {arg_punk}"));
                }
                Type::Bool => {
                    if *param_marshal == Some(ComMarshalAs::VariantBool) {
                        let vb = self.value(format_args!("select i1 {val}, i16 -1, i16 0"));
                        c_args.push(format!("i16 signext {vb}"));
                    } else {
                        let wb = self.value(format_args!("zext i1 {val} to i32"));
                        c_args.push(format!("i32 {wb}"));
                    }
                }
                Type::ByRef(inner, is_out) => match inner.as_ref() {
                    Type::String => {
                        let mode = param_marshal.unwrap_or(ComMarshalAs::LPWStr);
                        let native_slot = self.entry_alloca("i64", 8);
                        let in_buf = if !*is_out {
                            let cur_s = self.value(format_args!("load ptr, ptr {val}"));
                            let (in_raw, _) = self.emit_str_to_native(&cur_s, mode);
                            self.line(format_args!(
                                "store i64 {in_raw}, ptr {native_slot}, align 8"
                            ));
                            Some(in_raw)
                        } else {
                            self.line(format_args!("store i64 0, ptr {native_slot}, align 8"));
                            None
                        };
                        c_args.push(format!("ptr {native_slot}"));
                        writebacks.push(ComWriteback::OutString {
                            dst_ptr: val.clone(),
                            native_slot,
                            mode,
                            in_buf,
                        });
                    }
                    Type::Class(_) => {
                        let native_slot = self.entry_alloca("ptr", 8);
                        if !*is_out {
                            let cur_rcw = self.value(format_args!("load ptr, ptr {val}"));
                            let in_p = self.value(format_args!(
                                "call ptr @csxx_com_arg_punk(ptr {cur_rcw}, ptr {hr_slot})"
                            ));
                            let in_hr =
                                self.value(format_args!("load i32, ptr {hr_slot}, align 4"));
                            self.check_hresult(&in_hr);
                            self.line(format_args!("store ptr {in_p}, ptr {native_slot}"));
                        } else {
                            self.line(format_args!("store ptr null, ptr {native_slot}"));
                        }
                        c_args.push(format!("ptr {native_slot}"));
                        writebacks.push(ComWriteback::OutCom {
                            dst_ptr: val.clone(),
                            native_slot,
                        });
                    }
                    Type::Bool => {
                        let variant_bool = *param_marshal == Some(ComMarshalAs::VariantBool);
                        let (int_ty, align) = if variant_bool { ("i16", 2) } else { ("i32", 4) };
                        let native_slot = self.entry_alloca(int_ty, align);
                        if !*is_out {
                            let cur_b = self.value(format_args!("load i1, ptr {val}"));
                            let init = if variant_bool {
                                self.value(format_args!("select i1 {cur_b}, i16 -1, i16 0"))
                            } else {
                                self.value(format_args!("zext i1 {cur_b} to i32"))
                            };
                            self.line(format_args!("store {int_ty} {init}, ptr {native_slot}"));
                        } else {
                            self.line(format_args!("store {int_ty} 0, ptr {native_slot}"));
                        }
                        c_args.push(format!("ptr {native_slot}"));
                        writebacks.push(ComWriteback::OutBool {
                            dst_ptr: val.clone(),
                            native_slot,
                            variant_bool,
                        });
                    }
                    other
                        if other.is_native_int() && self.target_arch == ffi::TargetArch::Wasm32 =>
                    {
                        let csxx_ty = ty(other);
                        let unsigned =
                            matches!(other, Type::Struct(n) if n == crate::stdlib::UINT_PTR);
                        let native_slot = self.entry_alloca("i32", 4);
                        if !*is_out {
                            let cur_s = self.value(format_args!("load {csxx_ty}, ptr {val}"));
                            let raw64 =
                                self.value(format_args!("extractvalue {csxx_ty} {cur_s}, 0"));
                            let raw32 = self.value(format_args!("trunc i64 {raw64} to i32"));
                            self.line(format_args!("store i32 {raw32}, ptr {native_slot}"));
                        } else {
                            self.line(format_args!("store i32 0, ptr {native_slot}"));
                        }
                        c_args.push(format!("ptr {native_slot}"));
                        writebacks.push(ComWriteback::OutNativeInt32 {
                            dst_ptr: val.clone(),
                            native_slot,
                            csxx_ty,
                            unsigned,
                        });
                    }
                    _ => {
                        c_args.push(format!("ptr {val}"));
                    }
                },
                other => {
                    let lowering = ffi::classify_type(other, &self.structs_map, self.target_arch);
                    c_args.push(self.lower_arg_to_c(&lowering, val.clone()));
                }
            }
        }

        if !spec.preserve_sig {
            let ret_slot = match &spec.ret {
                Type::Void => ComRetSlot::None,
                Type::String => {
                    let mode = spec.ret_marshal.unwrap_or(ComMarshalAs::LPWStr);
                    let slot = self.entry_alloca("i64", 8);
                    self.line(format_args!("store i64 0, ptr {slot}, align 8"));
                    c_args.push(format!("ptr {slot}"));
                    ComRetSlot::String { slot, mode }
                }
                Type::Class(_) => {
                    let slot = self.entry_alloca("ptr", 8);
                    self.line(format_args!("store ptr null, ptr {slot}"));
                    c_args.push(format!("ptr {slot}"));
                    ComRetSlot::Com { slot }
                }
                Type::Bool => {
                    let variant_bool = spec.ret_marshal == Some(ComMarshalAs::VariantBool);
                    let (int_ty, align) = if variant_bool { ("i16", 2) } else { ("i32", 4) };
                    let slot = self.entry_alloca(int_ty, align);
                    self.line(format_args!("store {int_ty} 0, ptr {slot}"));
                    c_args.push(format!("ptr {slot}"));
                    ComRetSlot::Bool { slot, variant_bool }
                }
                other if other.is_native_int() && self.target_arch == ffi::TargetArch::Wasm32 => {
                    let csxx_ty = ty(other);
                    let unsigned = matches!(other, Type::Struct(n) if n == crate::stdlib::UINT_PTR);
                    let slot = self.entry_alloca("i32", 4);
                    self.line(format_args!("store i32 0, ptr {slot}"));
                    c_args.push(format!("ptr {slot}"));
                    ComRetSlot::NativeInt32 {
                        slot,
                        csxx_ty,
                        unsigned,
                    }
                }
                other => {
                    let ir_ty = ty(other);
                    let slot = self.entry_alloca(&ir_ty, 8);
                    self.line(format_args!(
                        "store {ir_ty} {}, ptr {slot}",
                        Self::zero_ir_value(other)
                    ));
                    c_args.push(format!("ptr {slot}"));
                    ComRetSlot::DirectValue { slot, ir_ty }
                }
            };

            let saved = self.enter_native_com_frame();
            let hr = self.value(format_args!("call i32 {fn_ptr}({})", c_args.join(", ")));
            self.leave_native_com_frame(saved);
            self.run_com_cleanups(&cleanups);
            if !self.freestanding && self.gc.recover {
                self.check_exception();
            }
            self.check_hresult(&hr);
            self.run_com_writebacks(writebacks);

            return match ret_slot {
                ComRetSlot::None => String::new(),
                ComRetSlot::String { slot, mode } => {
                    let raw = self.value(format_args!("load i64, ptr {slot}, align 8"));
                    self.emit_native_to_str_and_free(&raw, mode)
                }
                ComRetSlot::Com { slot } => {
                    let raw_punk = self.value(format_args!("load ptr, ptr {slot}"));
                    self.value(format_args!("call ptr @csxx_com_adopt(ptr {raw_punk})"))
                }
                ComRetSlot::Bool { slot, variant_bool } => {
                    let int_ty = if variant_bool { "i16" } else { "i32" };
                    let raw = self.value(format_args!("load {int_ty}, ptr {slot}"));
                    self.value(format_args!("icmp ne {int_ty} {raw}, 0"))
                }
                ComRetSlot::NativeInt32 {
                    slot,
                    csxx_ty,
                    unsigned,
                } => {
                    let raw32 = self.value(format_args!("load i32, ptr {slot}"));
                    let op = if unsigned { "zext" } else { "sext" };
                    let raw64 = self.value(format_args!("{op} i32 {raw32} to i64"));
                    self.value(format_args!(
                        "insertvalue {csxx_ty} zeroinitializer, i64 {raw64}, 0"
                    ))
                }
                ComRetSlot::DirectValue { slot, ir_ty } => {
                    self.value(format_args!("load {ir_ty}, ptr {slot}"))
                }
            };
        }

        // [PreserveSig]: return directly in register without HRESULT check or [out, retval].
        if spec.ret == Type::Void {
            let saved = self.enter_native_com_frame();
            self.line(format_args!("call void {fn_ptr}({})", c_args.join(", ")));
            self.leave_native_com_frame(saved);
            self.run_com_cleanups(&cleanups);
            if !self.freestanding && self.gc.recover {
                self.check_exception();
            }
            self.run_com_writebacks(writebacks);
            return String::new();
        }

        if spec.ret == Type::Bool {
            let variant_bool = spec.ret_marshal == Some(ComMarshalAs::VariantBool);
            let (ret_ir, call_attr) = if variant_bool {
                ("i16", " signext")
            } else {
                ("i32", "")
            };
            let saved = self.enter_native_com_frame();
            let raw = self.value(format_args!(
                "call{call_attr} {ret_ir} {fn_ptr}({})",
                c_args.join(", ")
            ));
            self.leave_native_com_frame(saved);
            self.run_com_cleanups(&cleanups);
            if !self.freestanding && self.gc.recover {
                self.check_exception();
            }
            self.run_com_writebacks(writebacks);
            return self.value(format_args!("icmp ne {ret_ir} {raw}, 0"));
        }

        let ret_lowering = ffi::classify_type(&spec.ret, &self.structs_map, self.target_arch);
        let (ret_ir, call_attr) = match &ret_lowering {
            ffi::AbiLowering::Direct { ir_ty, attr } => (ir_ty.as_str(), *attr),
            ffi::AbiLowering::NativeInt { narrow_32, .. } => {
                (if *narrow_32 { "i32" } else { "i64" }, "")
            }
            ffi::AbiLowering::CoercedStruct { abi_ty, .. } => (abi_ty.as_str(), ""),
            _ => unreachable!("[PreserveSig] indirect struct return rejected by sema"),
        };
        let saved = self.enter_native_com_frame();
        let raw_ret = self.value(format_args!(
            "call{call_attr} {ret_ir} {fn_ptr}({})",
            c_args.join(", ")
        ));
        self.leave_native_com_frame(saved);
        self.run_com_cleanups(&cleanups);
        if !self.freestanding && self.gc.recover {
            self.check_exception();
        }
        self.run_com_writebacks(writebacks);
        self.lift_c_value(&ret_lowering, raw_ret)
    }
}
