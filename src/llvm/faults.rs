//! Both generated checks and native helpers use the ordinary exception ABI.
//! A task is an exception boundary even if its creator never awaits it.
use super::{Emitter, Type};
use std::fmt::Write;

// Order shared with FaultKind in runtime/csxx.c. The values are concrete
// class tags for this build, never indices into the managed heap.
const NATIVE_FAULTS: &[&str] = &[
    "System.NullReferenceException",
    "System.IndexOutOfRangeException",
    "System.OverflowException",
    "System.ArgumentOutOfRangeException",
    "System.FormatException",
    "System.ArgumentNullException",
    "System.ArgumentException",
    "System.IO.IOException",
    "System.IO.FileNotFoundException",
    "System.UnauthorizedAccessException",
    "System.ObjectDisposedException",
    "System.DllNotFoundException",
    "System.EntryPointNotFoundException",
];

impl Emitter {
    pub(super) fn fault_setup(&mut self) -> String {
        if !self.gc.recover {
            return String::new();
        }
        let tags = NATIVE_FAULTS
            .iter()
            .map(|name| format!("i64 {}", self.class_tags[*name]))
            .collect::<Vec<_>>()
            .join(", ");
        let count = NATIVE_FAULTS.len();
        writeln!(
            self.globals,
            "@csxx.faults = private constant [{count} x i64] [{tags}]"
        )
        .unwrap();
        format!("\n  call void @csxx_enable_faults(ptr @csxx.faults, i32 {count})")
    }

    pub(super) fn class_setup(&mut self, program: &super::Program) -> String {
        if !self.trace_frames || program.structs.is_empty() {
            return String::new();
        }
        let mut entries = vec!["ptr null".to_owned()];
        for (i, s) in program.structs.iter().enumerate() {
            let tag = i + 1;
            let len = s.name.len() + 1;
            writeln!(
                self.globals,
                "@csxx.cls.{tag} = private unnamed_addr constant [{len} x i8] c\"{}\\00\"",
                super::escape(s.name.as_bytes())
            )
            .unwrap();
            entries.push(format!("ptr @csxx.cls.{tag}"));
        }
        let count = entries.len();
        writeln!(
            self.globals,
            "@csxx.classes = private constant [{count} x ptr] [{}]",
            entries.join(", ")
        )
        .unwrap();
        format!("\n  call void @csxx_enable_classes(ptr @csxx.classes, i64 {count})")
    }

    pub(super) fn fault_if(&mut self, cond: &str, class: &str, message: &str) {
        let failed = self.label("check.fail");
        let ok = self.label("check.ok");
        self.branch_cold_yes(cond, failed, ok);
        self.start(failed);
        if self.gc.recover {
            let tag = self.class_tags[class];
            let text = self.literal(message);
            self.line(format_args!("call void @csxx_raise(i64 {tag}, ptr {text})"));
            self.emit_record_frame(true);
            self.unwind_fault();
        } else {
            self.fail(&format!("CSharpX runtime error: {message}"));
        }
        self.start(ok);
    }

    pub(super) fn check_null(&mut self, object: &str, class: &str, message: &str) {
        if self.gc.recover {
            let null = self.value(format_args!("icmp eq ptr {object}, null"));
            self.fault_if(&null, class, message);
        }
    }

    pub(super) fn check_length(&mut self, object: &str, kind: &Type) {
        self.check_null(
            object,
            "System.NullReferenceException",
            if *kind == Type::String {
                "null string reference"
            } else {
                "null array reference"
            },
        );
    }

    // These C operations return NULL only after setting csxx_pending.
    // Branch on their result instead of loading TLS on every array access.
    pub(super) fn checked_pointer(&mut self, ptr: &str) {
        if self.gc.recover {
            let failed = self.value(format_args!("icmp eq ptr {ptr}, null"));
            self.propagate_if(&failed);
        }
    }
}
