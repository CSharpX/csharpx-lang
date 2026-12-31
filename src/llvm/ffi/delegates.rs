//! Ahead-of-time reverse P/Invoke. The native function's address selects a
//! weak handle on the current heap. All slots share one typed ABI adapter.
use super::{Emitter, FfiExport, FfiSignature, Program, Type, classify_type};
use std::fmt::Write;

const SLOTS: usize = 64;

impl Emitter {
    pub(in crate::llvm) fn delegate_ptr(
        &mut self,
        dispatcher: Option<usize>,
        target: &str,
        result: &str,
    ) -> String {
        let null = self.value(format_args!("icmp eq ptr {target}, null"));
        self.fault_if(&null, "System.ArgumentNullException", "delegate is null");
        let Some(id) = dispatcher else {
            self.fault_if(
                "true",
                "System.ArgumentException",
                "The specified Type must not be a generic type.",
            );
            return "zeroinitializer".into();
        };
        let ptr = self.value(format_args!(
            "call ptr @csxx_ffi_bind_delegate(ptr {target}, ptr @csxx.dt.{id}.table, ptr @csxx.dt.{id}.claims, i32 {SLOTS})"
        ));
        let exhausted = self.value(format_args!("icmp eq ptr {ptr}, null"));
        self.fault_if(
            &exhausted,
            "System.InvalidOperationException",
            "no free native delegate slots",
        );
        let raw = self.ptr_cast(&Type::Pointer(Box::new(Type::Void)), &Type::Long, ptr);
        self.value(format_args!(
            "insertvalue {result} zeroinitializer, i64 {raw}, 0"
        ))
    }

    pub(super) fn delegate_exports(
        &mut self,
        program: &Program,
        exports: &mut Vec<(usize, FfiExport)>,
    ) {
        for &id in &self.gc.delegates {
            let f = &program.functions[id];
            let abi = |ty: &Type| classify_type(ty, &self.structs_map, self.target_arch);
            // f.locals[0] is the managed receiver. The public C signature
            // omits it. The adapter recovers it from the current heap.
            let sig = FfiSignature {
                ret: abi(&f.ret),
                params: f.locals[1..f.param_count].iter().map(abi).collect(),
            };
            let (ret, params) = sig.llvm_parts();
            let args = params
                .iter()
                .enumerate()
                .map(|(i, decl)| format!("{decl} %c{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let id_name = format!("csxx.dt.{id}");
            let comma = if args.is_empty() { "" } else { ", " };
            let entries = (0..SLOTS)
                .map(|slot| format!("ptr @{id_name}.{slot}"))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                self.globals,
                "@{id_name}.table = private constant [{SLOTS} x ptr] [{entries}]"
            )
            .unwrap();
            writeln!(
                self.globals,
                "@{id_name}.claims = internal global [{SLOTS} x i8] zeroinitializer"
            )
            .unwrap();
            let (assign, returned) = if f.ret == Type::Void {
                ("", "ret void".to_owned())
            } else {
                ("%result = ", format!("ret {} %result", sig.call_ret_ty()))
            };
            for slot in 0..SLOTS {
                writeln!(self.code,
                    "\ndefine internal {ret} @{id_name}.{slot}({args}) {{\nentry:\n  {assign}call {ret} @{id_name}(ptr @{id_name}.{slot}{comma}{args}) noinline\n  {returned}\n}}"
                ).unwrap();
            }
            exports.push((
                id,
                FfiExport {
                    wrapper_symbol: id_name,
                    public_linkage: false,
                    sig,
                },
            ));
        }
    }
}
