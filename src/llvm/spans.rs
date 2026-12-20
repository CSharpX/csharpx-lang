//! A view carries the GC owner independently from the stable byte address.
//! Slices keep both fields. Only Start and Count change when slicing.
use super::{Emitter, Expr, Type, ty};
use std::fmt::Write;

pub(super) fn validate_layout(s: &crate::ast::Struct) {
    assert!(
        matches!(&s.fields[..],
            [(_, Type::Array(item), owner), (_, Type::Int, start), (_, Type::Int, count), (_, Type::Long, data)]
            if Type::Struct(s.name.clone()).view_element().as_ref() == Some(item.as_ref()) && owner == "Owner" && start == "Start" && count == "Count" && data == "Data"
        ),
        "invalid scalar span layout"
    );
}

impl Emitter {
    // Evaluate the view once. Retain the ordinary throwing implementation
    // for short inputs, including default spans with no backing storage.
    pub(super) fn read_little_endian(&mut self, id: usize, arg: &Expr) -> String {
        let view = self.expr(arg);
        let count = self.value(format_args!("extractvalue %csxx.span {view}, 2"));
        let fits = self.value(format_args!("icmp sge i32 {count}, 8"));
        self.select_branch(
            &fits,
            &Type::ULong,
            |ir| {
                let data = ir.span_address(&view, None, &Type::Byte);
                if ir.shared_arrays || ir.gc.stream_leases || cfg!(target_endian = "big") {
                    // A native stream lease can also make an array shared.
                    let owner = ir.value(format_args!("extractvalue %csxx.span {view}, 0"));
                    ir.value(format_args!(
                        "call i64 @csxx_read_u64le(ptr {owner}, ptr {data})"
                    ))
                } else {
                    ir.value(format_args!("load i64, ptr {data}, align 1"))
                }
            },
            |ir| ir.invoke(id, &Type::ULong, None, vec![format!("%csxx.span {view}")]),
        )
    }

    // The binder checks both reserved signatures. Evaluate operands once
    // before testing bounds. Use the ordinary method for every invalid
    // range so exception creation and dispatch are unchanged.
    pub(super) fn slice_call(&mut self, id: usize, result: &Type, args: &[Expr]) -> String {
        let view = self.expr(&args[0]);
        let start = self.expr(&args[1]);
        let length = args.get(2).map(|e| self.expr(e));
        let count = self.value(format_args!("extractvalue %csxx.span {view}, 2"));
        let room = self.value(format_args!("sub i32 {count}, {start}"));
        let inside = self.value(format_args!("icmp ule i32 {start}, {count}"));
        let valid = if let Some(n) = &length {
            let fits = self.value(format_args!("icmp ule i32 {n}, {room}"));
            self.value(format_args!("and i1 {inside}, {fits}"))
        } else {
            inside
        };
        self.select_branch(
            &valid,
            result,
            |ir| {
                let origin = ir.value(format_args!("extractvalue %csxx.span {view}, 1"));
                let offset = ir.value(format_args!("add i32 {origin}, {start}"));
                let updated = ir.value(format_args!(
                    "insertvalue %csxx.span {view}, i32 {offset}, 1"
                ));
                let n = length.as_ref().unwrap_or(&room);
                ir.value(format_args!("insertvalue %csxx.span {updated}, i32 {n}, 2"))
            },
            |ir| {
                let mut operands = vec![format!("%csxx.span {view}"), format!("i32 {start}")];
                if let Some(n) = &length {
                    operands.push(format!("i32 {n}"));
                }
                ir.invoke(id, result, None, operands)
            },
        )
    }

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
        let width = result.view_element().unwrap().span_width();
        let present = self.value(format_args!("icmp ne ptr {owner}, null"));
        self.select_branch(
            &present,
            result,
            |ir| {
                // This conversion is only defined on scalar vectors.
                // A byte rental still needs the runtime's current lease
                // check. The view always keeps the local owner alive.
                if ir.local_vectors && (width != 1 || !ir.has_pool) {
                    let count = ir.raw_length(owner);
                    let storage = ir.array_storage(owner);
                    let data = ir.payload(&storage);
                    return ir.byte_view(owner, &count, &data);
                }
                let count = ir.value(format_args!("call i32 @csxx_length(ptr {owner})"));
                // The nonmoving array may be a proxy for data in a different
                // worker heap. Resolve that indirection once at construction.
                let data = if width == 1 {
                    ir.value(format_args!("call ptr @csxx_span_data(ptr {owner})"))
                } else {
                    ir.value(format_args!(
                        "call ptr @csxx_span_words(ptr {owner}, i32 {width})"
                    ))
                };
                ir.checked_pointer(&data);
                ir.byte_view(owner, &count, &data)
            },
            |_| "zeroinitializer".into(),
        )
    }

    pub(super) fn stack_bytes(&mut self, bytes: u32, result: &Type) -> String {
        debug_assert!(self.coroutine.is_none());
        if bytes == 0 {
            return "zeroinitializer".into();
        }
        // Allocate each bounded site once in the entry block, even when
        // emitted inside a conditional or a shared exception cleanup.
        self.next += 1;
        let data = format!("%stack.{}", self.next);
        writeln!(
            self.stack_slots,
            "  {data} = alloca [{bytes} x i8], align 16"
        )
        .unwrap();
        self.line(format_args!(
            "call void @llvm.memset.p0.i64(ptr {data}, i8 0, i64 {bytes}, i1 false)"
        ));
        let count = bytes / result.view_element().unwrap().span_width();
        self.byte_view("null", &count.to_string(), &data)
    }

    pub(super) fn span_address(
        &mut self,
        view: &str,
        index: Option<&str>,
        element: &Type,
    ) -> String {
        // Count <= backing_length - Start bounds the absolute element
        // index. GEP scales it in pointer width, avoiding i32 byte offsets.
        // A default view may yield null here. Dereference only if nonempty.
        let start = self.value(format_args!("extractvalue %csxx.span {view}, 1"));
        let offset = match index {
            Some(ix) => self.value(format_args!("add i32 {start}, {ix}")),
            None => start,
        };
        let bits = self.value(format_args!("extractvalue %csxx.span {view}, 3"));
        let data = self.value(format_args!("inttoptr i64 {bits} to ptr"));
        self.value(format_args!(
            "getelementptr {}, ptr {data}, i32 {offset}",
            ty(element)
        ))
    }

    pub(super) fn span_slot(&mut self, view: &str, index: &str, element: &Type) -> String {
        let count = self.value(format_args!("extractvalue %csxx.span {view}, 2"));
        let bad = self.value(format_args!("icmp uge i32 {index}, {count}"));
        self.fault_if(
            &bad,
            "System.IndexOutOfRangeException",
            "span index out of bounds",
        );
        self.span_address(view, Some(index), element)
    }

    fn span_size(&mut self, count: &str, width: u32) -> String {
        let n = self.value(format_args!("zext i32 {count} to i64"));
        if width == 1 {
            n
        } else {
            self.value(format_args!("mul i64 {n}, {width}"))
        }
    }

    // The caller has already established a nonempty range. These loops do
    // not allocate, suspend or call user code between individual accesses.
    fn span_loop(&mut self, count: &str, emit: impl FnOnce(&mut Self, &str)) {
        let before = self.open.unwrap();
        let body = self.label("span.step");
        let end = self.label("span.done");
        self.jump(body);
        self.start(body);
        let next = format!("%span.next.{}", self.next);
        let index = self.value(format_args!("phi i32 [0, %{before}], [{next}, %{body}]"));
        emit(self, &index);
        self.line(format_args!("{next} = add i32 {index}, 1"));
        let more = self.value(format_args!("icmp ult i32 {next}, {count}"));
        self.branch(&more, body, end);
        self.start(end);
    }

    pub(super) fn copy_view(
        &mut self,
        result: &Type,
        kind: &Type,
        source: &str,
        dest: &str,
    ) -> String {
        let element = kind.view_element().unwrap();
        let width = element.span_width();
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
        let from = self.span_address(source, None, &element);
        let to = self.span_address(dest, None, &element);
        if width == 1 && (self.shared_arrays || !self.stream_classes.is_empty()) {
            let src = self.value(format_args!("extractvalue %csxx.span {source}, 0"));
            let dst = self.value(format_args!("extractvalue %csxx.span {dest}, 0"));
            self.line(format_args!(
                "call void @csxx_span_move(ptr {src}, ptr {from}, ptr {dst}, ptr {to}, i32 {count})"
            ));
        } else if self.shared_arrays {
            // Copy whole words atomically, including floating-point bit
            // patterns. Direction matters only when the ranges overlap.
            let word = if width == 4 { "i32" } else { "i64" };
            let reverse = self.value(format_args!("icmp ugt ptr {to}, {from}"));
            let last = self.value(format_args!("sub i32 {count}, 1"));
            self.span_loop(&count, |ir, i| {
                let back = ir.value(format_args!("sub i32 {last}, {i}"));
                let k = ir.value(format_args!("select i1 {reverse}, i32 {back}, i32 {i}"));
                let src = ir.value(format_args!("getelementptr {word}, ptr {from}, i32 {k}"));
                let dst = ir.value(format_args!("getelementptr {word}, ptr {to}, i32 {k}"));
                let bits = ir.value(format_args!(
                    "load atomic {word}, ptr {src} monotonic, align {width}"
                ));
                ir.line(format_args!(
                    "store atomic {word} {bits}, ptr {dst} monotonic, align {width}"
                ));
            });
        } else {
            let size = self.span_size(&count, width);
            self.line(format_args!(
                "call void @llvm.memmove.p0.p0.i64(ptr {to}, ptr {from}, i64 {size}, i1 false)"
            ));
        }
        self.jump(done);
        self.start(done);
        success
    }

    pub(super) fn fill_view(&mut self, element: &Type, dest: &str, value: &str) -> String {
        let width = element.span_width();
        let count = self.value(format_args!("extractvalue %csxx.span {dest}, 2"));
        let nonempty = self.value(format_args!("icmp ne i32 {count}, 0"));
        let run = self.label("span.fill");
        let done = self.label("span.end");
        self.branch(&nonempty, run, done);
        self.start(run);
        let to = self.span_address(dest, None, element);
        let byte = if *element == Type::Bool {
            self.value(format_args!("zext i1 {value} to i8"))
        } else {
            value.to_owned()
        };
        if width == 1 && (self.shared_arrays || !self.stream_classes.is_empty()) {
            let dst = self.value(format_args!("extractvalue %csxx.span {dest}, 0"));
            let value = self.value(format_args!("zext i8 {byte} to i32"));
            self.line(format_args!(
                "call void @csxx_span_fill(ptr {dst}, ptr {to}, i32 {count}, i32 {value})"
            ));
        } else if width == 1 || !self.shared_arrays && value == "zeroinitializer" {
            let size = self.span_size(&count, width);
            let byte = if width == 1 { &byte } else { "0" };
            self.line(format_args!(
                "call void @llvm.memset.p0.i64(ptr {to}, i8 {byte}, i64 {size}, i1 false)"
            ));
        } else {
            let t = ty(element);
            self.span_loop(&count, |ir, i| {
                let ptr = ir.value(format_args!("getelementptr {t}, ptr {to}, i32 {i}"));
                if ir.shared_arrays {
                    ir.atomic_store(element, value, &ptr);
                } else {
                    ir.line(format_args!("store {t} {value}, ptr {ptr}, align {width}"));
                }
            });
        }
        self.jump(done);
        self.start(done);
        String::new()
    }
}
