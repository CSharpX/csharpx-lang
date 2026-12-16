//! A view carries the GC owner independently from the stable byte address.
//! Slices keep both fields. Only Start and Count change when slicing.
use super::{Emitter, Type};
use std::fmt::Write;

pub(super) fn validate_layout(s: &crate::ast::Struct) {
    assert!(
        matches!(&s.fields[..],
            [(_, Type::Array(item), owner), (_, Type::Int, start), (_, Type::Int, count), (_, Type::Long, data)]
            if **item == Type::Byte && owner == "Owner" && start == "Start" && count == "Count" && data == "Data"
        ),
        "invalid byte span layout"
    );
}

impl Emitter {
    fn byte_view(&mut self, owner: &str, count: &str, data: &str) -> String {
        let bits = self.value(format_args!("ptrtoint ptr {data} to i64"));
        let view = self.value(format_args!(
            "insertvalue %csxx.span zeroinitializer, ptr {owner}, 0"
        ));
        let view = self.value(format_args!(
            "insertvalue %csxx.span {view}, i32 {count}, 2"
        ));
        self.value(format_args!("insertvalue %csxx.span {view}, i64 {bits}, 3"))
    }

    pub(super) fn array_view(&mut self, result: &Type, owner: &str) -> String {
        let present = self.value(format_args!("icmp ne ptr {owner}, null"));
        self.select_branch(
            &present,
            result,
            |ir| {
                let count = ir.value(format_args!("call i32 @csxx_length(ptr {owner})"));
                // The nonmoving array may be a proxy for data in a different
                // worker heap. Resolve that indirection once at construction.
                let data = ir.value(format_args!("call ptr @csxx_span_data(ptr {owner})"));
                ir.checked_pointer(&data);
                ir.byte_view(owner, &count, &data)
            },
            |_| "zeroinitializer".into(),
        )
    }

    pub(super) fn stack_bytes(&mut self, count: u32) -> String {
        debug_assert!(self.coroutine.is_none());
        if count == 0 {
            return "zeroinitializer".into();
        }
        // Allocate each bounded site once in the entry block, even when
        // emitted inside a conditional or a shared exception cleanup.
        self.next += 1;
        let data = format!("%stack.{}", self.next);
        writeln!(
            self.stack_slots,
            "  {data} = alloca [{count} x i8], align 16"
        )
        .unwrap();
        self.line(format_args!(
            "call void @llvm.memset.p0.i64(ptr {data}, i8 0, i64 {count}, i1 false)"
        ));
        self.byte_view("null", &count.to_string(), &data)
    }

    fn span_address(&mut self, view: &str, index: Option<&str>) -> String {
        // The caller proved the range is nonempty. The invariant
        // Count <= backing_length - Start bounds the absolute index.
        let start = self.value(format_args!("extractvalue %csxx.span {view}, 1"));
        let offset = match index {
            Some(ix) => self.value(format_args!("add i32 {start}, {ix}")),
            None => start,
        };
        let bits = self.value(format_args!("extractvalue %csxx.span {view}, 3"));
        let data = self.value(format_args!("inttoptr i64 {bits} to ptr"));
        self.value(format_args!("getelementptr i8, ptr {data}, i32 {offset}"))
    }

    pub(super) fn span_slot(&mut self, view: &str, index: &str) -> String {
        let count = self.value(format_args!("extractvalue %csxx.span {view}, 2"));
        let bad = self.value(format_args!("icmp uge i32 {index}, {count}"));
        self.fault_if(
            &bad,
            "System.IndexOutOfRangeException",
            "span index out of bounds",
        );
        self.span_address(view, Some(index))
    }

    pub(super) fn copy_view(&mut self, result: &Type, source: &str, dest: &str) -> String {
        let count = self.value(format_args!("extractvalue %csxx.span {source}, 2"));
        let space = self.value(format_args!("extractvalue %csxx.span {dest}, 2"));
        let nonempty = self.value(format_args!("icmp ne i32 {count}, 0"));
        let (proceed, success) = if *result == Type::Bool {
            let fits = self.value(format_args!("icmp ule i32 {count}, {space}"));
            (self.value(format_args!("and i1 {fits}, {nonempty}")), fits)
        } else {
            let short = self.value(format_args!("icmp ugt i32 {count}, {space}"));
            self.fault_if(
                &short,
                "System.ArgumentException",
                "destination span is too short",
            );
            (nonempty, String::new())
        };
        let run = self.label("span.copy");
        let done = self.label("span.end");
        self.branch(&proceed, run, done);
        self.start(run);
        let from = self.span_address(source, None);
        let to = self.span_address(dest, None);
        if self.shared_arrays || !self.stream_classes.is_empty() {
            let src = self.value(format_args!("extractvalue %csxx.span {source}, 0"));
            let dst = self.value(format_args!("extractvalue %csxx.span {dest}, 0"));
            self.line(format_args!(
                "call void @csxx_span_move(ptr {src}, ptr {from}, ptr {dst}, ptr {to}, i32 {count})"
            ));
        } else {
            let size = self.value(format_args!("zext i32 {count} to i64"));
            self.line(format_args!(
                "call void @llvm.memmove.p0.p0.i64(ptr {to}, ptr {from}, i64 {size}, i1 false)"
            ));
        }
        self.jump(done);
        self.start(done);
        success
    }

    pub(super) fn fill_view(&mut self, dest: &str, byte: &str) -> String {
        let count = self.value(format_args!("extractvalue %csxx.span {dest}, 2"));
        let nonempty = self.value(format_args!("icmp ne i32 {count}, 0"));
        let run = self.label("span.fill");
        let done = self.label("span.end");
        self.branch(&nonempty, run, done);
        self.start(run);
        let to = self.span_address(dest, None);
        if self.shared_arrays || !self.stream_classes.is_empty() {
            let dst = self.value(format_args!("extractvalue %csxx.span {dest}, 0"));
            let value = self.value(format_args!("zext i8 {byte} to i32"));
            self.line(format_args!(
                "call void @csxx_span_fill(ptr {dst}, ptr {to}, i32 {count}, i32 {value})"
            ));
        } else {
            let size = self.value(format_args!("zext i32 {count} to i64"));
            self.line(format_args!(
                "call void @llvm.memset.p0.i64(ptr {to}, i8 {byte}, i64 {size}, i1 false)"
            ));
        }
        self.jump(done);
        self.start(done);
        String::new()
    }
}
