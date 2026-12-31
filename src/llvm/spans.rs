//! A view carries the GC owner independently from the stable byte address.
//! Slices keep both fields. Only Start and Count change when slicing.
use super::{Emitter, Expr, Type, ty};
use std::fmt::Write;

pub(super) fn validate_layout(s: &crate::ast::Struct) {
    assert!(
        matches!(&s.fields[..],
            [(_, Type::Array(_), owner), (_, Type::Int, start), (_, Type::Int, count), (_, Type::Long, data)]
            if owner == "Owner" && start == "Start" && count == "Count" && data == "Data"
        ),
        "invalid span layout"
    );
}

impl Emitter {
    pub(super) fn span_element(&self, span_ty: &Type) -> Type {
        if let Type::Struct(name) = span_ty
            && let Some(fields) = self.field_types.get(name.as_str())
            && let Some(Type::Array(elem)) = fields.first()
        {
            return (**elem).clone();
        }
        span_ty.view_element().expect("span element")
    }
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

    pub(super) fn byte_view(&mut self, owner: &str, count: &str, data: &str) -> String {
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
        let element = self.span_element(result);
        let is_byte = element == Type::Byte;
        let present = self.value(format_args!("icmp ne ptr {owner}, null"));
        self.select_branch(
            &present,
            result,
            |ir| {
                // A byte rental still needs the runtime's current lease
                // check. The view always keeps the local owner alive.
                if ir.local_vectors && (!is_byte || !ir.has_pool) {
                    let count = ir.raw_length(owner);
                    let storage = ir.array_storage(owner);
                    let data = ir.payload(&storage);
                    return ir.byte_view(owner, &count, &data);
                }
                let count = ir.value(format_args!("call i32 @csxx_length(ptr {owner})"));
                // The nonmoving array may be a proxy for data in a different
                // worker heap. Resolve that indirection once at construction.
                let data = if is_byte {
                    ir.value(format_args!("call ptr @csxx_span_data(ptr {owner})"))
                } else {
                    let elem_stride = super::stride(&element);
                    ir.value(format_args!(
                        "call ptr @csxx_span_elements(ptr {owner}, i64 {elem_stride})"
                    ))
                };
                ir.checked_pointer(&data);
                ir.byte_view(owner, &count, &data)
            },
            |_| "zeroinitializer".into(),
        )
    }

    pub(super) fn stack_bytes(&mut self, count: u32, result: &Type) -> String {
        debug_assert!(self.coroutine.is_none());
        if count == 0 {
            return "zeroinitializer".into();
        }
        let element = match result {
            Type::Pointer(element) => *element.clone(),
            _ => self.span_element(result),
        };
        let elem_ty = ty(&element);
        // Allocate each bounded site once in the entry block, even when
        // emitted inside a conditional or a shared exception cleanup.
        self.next += 1;
        let data = format!("%stack.{}", self.next);
        writeln!(
            self.stack_slots,
            "  {data} = alloca [{count} x {elem_ty}], align 16"
        )
        .unwrap();
        let count_str = count.to_string();
        let total_bytes = self.span_size(&count_str, &element);
        self.line(format_args!(
            "call void @llvm.memset.p0.i64(ptr {data}, i8 0, i64 {total_bytes}, i1 false)"
        ));
        if matches!(result, Type::Pointer(_)) {
            data
        } else {
            self.byte_view("null", &count_str, &data)
        }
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

    fn span_size(&mut self, count: &str, element: &Type) -> String {
        let n = self.value(format_args!("zext i32 {count} to i64"));
        if matches!(element, Type::Byte | Type::SByte | Type::Bool) {
            n
        } else {
            let elem_stride = super::stride(element);
            self.value(format_args!("mul i64 {n}, {elem_stride}"))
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
        let element = self.span_element(kind);
        let is_one_byte = matches!(element, Type::Byte | Type::SByte | Type::Bool);
        let shared_word_width = if self.shared_arrays && element.shareable_element() {
            match element {
                Type::Int | Type::UInt | Type::Float => Some(4u32),
                Type::Long | Type::ULong | Type::Double => Some(8u32),
                Type::Enum(ref def) => Some(def.repr.bytes()),
                _ => None,
            }
        } else {
            None
        };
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
        if is_one_byte && (self.shared_arrays || self.gc.stream_leases) {
            let src = self.value(format_args!("extractvalue %csxx.span {source}, 0"));
            let dst = self.value(format_args!("extractvalue %csxx.span {dest}, 0"));
            self.line(format_args!(
                "call void @csxx_span_move(ptr {src}, ptr {from}, ptr {dst}, ptr {to}, i32 {count})"
            ));
        } else if let Some(width) = shared_word_width {
            // Copy whole words atomically, including floating-point bit
            // patterns. Direction matters only when the ranges overlap.
            let word = format!("i{}", width * 8);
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
            let size = self.span_size(&count, &element);
            self.line(format_args!(
                "call void @llvm.memmove.p0.p0.i64(ptr {to}, ptr {from}, i64 {size}, i1 false)"
            ));
        }
        self.jump(done);
        self.start(done);
        success
    }

    pub(super) fn fill_view(&mut self, element: &Type, dest: &str, value: &str) -> String {
        let is_one_byte = matches!(element, Type::Byte | Type::SByte | Type::Bool);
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
        if is_one_byte && (self.shared_arrays || self.gc.stream_leases) {
            let dst = self.value(format_args!("extractvalue %csxx.span {dest}, 0"));
            let value = self.value(format_args!("zext i8 {byte} to i32"));
            self.line(format_args!(
                "call void @csxx_span_fill(ptr {dst}, ptr {to}, i32 {count}, i32 {value})"
            ));
        } else if is_one_byte || (!self.shared_arrays && value == "zeroinitializer") {
            let size = self.span_size(&count, element);
            let byte = if is_one_byte { &byte } else { "0" };
            self.line(format_args!(
                "call void @llvm.memset.p0.i64(ptr {to}, i8 {byte}, i64 {size}, i1 false)"
            ));
        } else {
            let t = ty(element);
            let atomic = self.shared_arrays && element.shareable_element();
            self.span_loop(&count, |ir, i| {
                let ptr = ir.value(format_args!("getelementptr {t}, ptr {to}, i32 {i}"));
                if atomic {
                    ir.atomic_store(element, value, &ptr);
                } else {
                    ir.line(format_args!("store {t} {value}, ptr {ptr}"));
                }
            });
        }
        self.jump(done);
        self.start(done);
        String::new()
    }
}
