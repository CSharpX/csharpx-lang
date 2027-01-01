//! Adapt typed CSharpX functions to a uniform 64-bit task entry ABI. The
//! launcher owns the argument packet only until csxx_task_start returns.
use super::*;

impl Emitter {
    pub(super) fn pack(&mut self, t: &Type, value: String) -> String {
        match t {
            Type::Void => "0".into(),
            Type::Enum(def) => self.pack(&def.underlying(), value),
            Type::Long | Type::ULong => value,
            Type::Bool
            | Type::Char
            | Type::SByte
            | Type::Byte
            | Type::Short
            | Type::UShort
            | Type::Half
            | Type::BFloat16
            | Type::Int
            | Type::UInt => self.value(format_args!("zext {} {value} to i64", ty(t))),
            Type::Float => {
                let bits = self.value(format_args!("bitcast float {value} to i32"));
                self.pack(&Type::Int, bits)
            }
            Type::Double => self.value(format_args!("bitcast double {value} to i64")),
            Type::Decimal | Type::Struct(_) => {
                let size = super::stride(t);
                let layout = self.reference_layout(t);
                let boxed = self.value(format_args!(
                    "call ptr @csxx_object(i64 {size}, ptr {layout}, i64 0)"
                ));
                let payload = self.value(format_args!(
                    "getelementptr %csxx.instance, ptr {boxed}, i32 0, i32 3"
                ));
                self.line(format_args!("store {} {value}, ptr {payload}", ty(t)));
                self.value(format_args!("ptrtoint ptr {boxed} to i64"))
            }
            t if t.reference() => self.value(format_args!("ptrtoint ptr {value} to i64")),
            _ => unreachable!("invalid task value"),
        }
    }

    pub(super) fn worker_packet(&mut self, t: &Type, value: String, returning: bool) -> String {
        let bits = self.pack(t, value);
        if !t.native_buffer() && !t.native_arena() {
            return bits;
        }
        let kind = super::library::payload_kind(t);
        self.value(format_args!(
            "call i64 @csxx_worker_transfer(i64 {bits}, i32 {kind}, i32 {})",
            i32::from(returning)
        ))
    }

    pub(super) fn unpack(&mut self, t: &Type, bits: String) -> String {
        match t {
            Type::Void => String::new(),
            Type::Enum(def) => self.unpack(&def.underlying(), bits),
            Type::Long | Type::ULong => bits,
            Type::Bool
            | Type::Char
            | Type::SByte
            | Type::Byte
            | Type::Short
            | Type::UShort
            | Type::Half
            | Type::BFloat16
            | Type::Int
            | Type::UInt => self.value(format_args!("trunc i64 {bits} to {}", ty(t))),
            Type::Float => {
                let value = self.unpack(&Type::Int, bits);
                self.value(format_args!("bitcast i32 {value} to float"))
            }
            Type::Double => self.value(format_args!("bitcast i64 {bits} to double")),
            Type::Decimal | Type::Struct(_) => {
                let empty = self.value(format_args!("icmp eq i64 {bits}, 0"));
                self.select_branch(
                    &empty,
                    t,
                    |_| "zeroinitializer".into(),
                    |ir| {
                        let boxed = ir.value(format_args!("inttoptr i64 {bits} to ptr"));
                        let payload = ir.value(format_args!(
                            "getelementptr %csxx.instance, ptr {boxed}, i32 0, i32 3"
                        ));
                        ir.value(format_args!("load {}, ptr {payload}", ty(t)))
                    },
                )
            }
            t if t.reference() => self.value(format_args!("inttoptr i64 {bits} to ptr")),
            _ => unreachable!("invalid task value"),
        }
    }

    pub(super) fn emit_workers(&mut self, program: &Program) {
        self.location = None;
        for id in std::mem::take(&mut self.workers) {
            let f = &program.functions[id];
            let count = f.param_count;
            let params = &f.locals[..count];
            let value_ty = |t: &Type| -> Type {
                match t {
                    Type::ByRef(inner, false) => (**inner).clone(),
                    other => other.clone(),
                }
            };
            let signature = params
                .iter()
                .enumerate()
                .map(|(i, t)| format!("{} %a{i}", ty(&value_ty(t))))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                self.code,
                "\ndefine internal ptr @csxx.spawn.{id}({signature}) {{"
            )
            .unwrap();
            self.start(Label("entry", 0));
            let packet = if count == 0 {
                "null"
            } else {
                self.line(format_args!("%packet = alloca [{count} x i64]"));
                "%packet"
            };
            let mut mask = 0u64;
            let mut tokens = 0u64;
            let mut shared = 0u64;
            for (i, raw_t) in params.iter().enumerate() {
                let vt = value_ty(raw_t);
                if vt == Type::String {
                    mask |= 1u64 << i;
                } else if matches!(&vt, Type::Class(name) if name == crate::stdlib::TOKEN) {
                    tokens |= 1u64 << i;
                } else if matches!(
                    &vt,
                    Type::Array(_)
                        | Type::Matrix(_, _)
                        | Type::ArrayBase
                        | Type::Class(_)
                        | Type::Decimal
                        | Type::Struct(_)
                ) || vt.shared_cell()
                {
                    shared |= 1u64 << i;
                }
                let bits = self.worker_packet(&vt, format!("%a{i}"), false);
                let slot = self.value(format_args!("getelementptr i64, ptr {packet}, i64 {i}"));
                self.line(format_args!("store i64 {bits}, ptr {slot}"));
            }
            let owned = if f.ret.reference() {
                1
            } else if matches!(f.ret, Type::Decimal | Type::Struct(_)) {
                2
            } else {
                0
            };
            // The HTTP reactor queues this worker only when a terminal
            // response is available.
            let io = f.source.as_ref().is_some_and(|(name, _)| {
                name.strip_prefix(crate::stdlib::HTTP_CLIENT) == Some(".SendCoreAsync")
            });
            let (start, extra) = if io {
                debug_assert!(
                    !self.gc.suspends(id)
                        && tokens == 512
                        && mask == 55
                        && shared == 8
                        && count == 10
                );
                ("csxx_task_start_http", String::new())
            } else if f.source.as_ref().is_some_and(|(name, _)| {
                name.strip_prefix(crate::stdlib::LISTENER) == Some(".AcceptCoreAsync")
            }) {
                debug_assert!(!self.gc.suspends(id) && tokens == 4 && mask == 0 && count == 3);
                ("csxx_task_start_accept", String::new())
            } else if shared != 0 {
                (
                    "csxx_task_start_shared",
                    format!(", i64 {tokens}, i64 {shared}"),
                )
            } else if tokens == 0 {
                ("csxx_task_start", String::new())
            } else {
                ("csxx_task_start_tokens", format!(", i64 {tokens}"))
            };
            let task = self.value(format_args!("call ptr @{start}(ptr @csxx.worker.{id}, i32 {count}, ptr {packet}, i64 {mask}{extra}, i32 {owned})"));
            self.end(format_args!("ret ptr {task}"));
            writeln!(
                self.code,
                "}}\n\ndefine internal i64 @csxx.worker.{id}(ptr %packet) {{"
            )
            .unwrap();
            self.start(Label("entry", 0));
            let mut byref_slots = Vec::new();
            for (i, raw_t) in params.iter().enumerate() {
                if let Type::ByRef(inner, false) = raw_t {
                    let s = self.value(format_args!("alloca {}", ty(inner)));
                    byref_slots.push((i, s));
                }
            }
            let mut args = Vec::new();
            for (i, raw_t) in params.iter().enumerate() {
                let vt = value_ty(raw_t);
                let slot = self.value(format_args!("getelementptr i64, ptr %packet, i64 {i}"));
                let bits = self.value(format_args!("load i64, ptr {slot}"));
                let unpacked = self.unpack(&vt, bits);
                if matches!(raw_t, Type::ByRef(_, false)) {
                    let addr = &byref_slots.iter().find(|(idx, _)| *idx == i).unwrap().1;
                    self.line(format_args!("store {} {unpacked}, ptr {addr}", ty(&vt)));
                    args.push(format!("ptr {addr}"));
                } else {
                    args.push(format!("{} {unpacked}", ty(raw_t)));
                }
            }
            // Worker roots must never link into a frame on the parent's stack.
            if self.gc.polls(id) {
                args.push("ptr null".to_owned());
            }
            let call = format!("call {} @csxx.{id}({})", ty(&f.ret), args.join(", "));
            let bits = if f.ret == Type::Void || self.gc.suspends(id) {
                self.line(call);
                "0".into()
            } else {
                let result = self.value(call);
                self.worker_packet(&f.ret, result, true)
            };
            self.end(format_args!("ret i64 {bits}"));
            self.code.push_str("}\n");
        }
    }
}
