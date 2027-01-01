//! A class value is a reference. Its inline fields start after the managed
//! instance header and use the target-specific layout of the class body.
use super::{Emitter, Expr, Type, stride, ty};

fn class_name(class: &Type) -> &str {
    let Type::Class(name) = class else {
        unreachable!("expected a class receiver")
    };
    name
}

impl Emitter {
    pub(super) fn new_object(
        &mut self,
        class: &Type,
        constructor: Option<usize>,
        args: &[Expr],
        fields: &[(usize, Expr)],
    ) -> String {
        let base = self.gc.temporaries.len();
        let operands = self.arguments(args);
        let name = class_name(class);
        let body = Type::Struct(name.to_owned());
        let tag = self.class_tags[name];
        if class.shared_cell() {
            let [(0, field)] = fields else {
                unreachable!("generated cell needs an initial value")
            };
            let value = self.expr(field);
            let object = self.value(format_args!("call ptr @csxx_shared_new(i64 {tag})"));
            if field.ty == Type::String {
                self.store_text(&object, &value);
            } else {
                let slot = self.value(format_args!("call ptr @csxx_shared_slot(ptr {object})"));
                self.atomic_store(&field.ty, &value, &slot);
            }
            return object;
        }
        // Channel<T> itself stores two traced endpoint references.
        let object = if crate::stdlib::is_queue(name)
            && name.split('<').next() != Some(crate::stdlib::CHANNEL)
        {
            debug_assert!(fields.is_empty());
            self.value(format_args!("call ptr @csxx_queue_new(i64 {tag})"))
        } else {
            let size = stride(&body);
            let layout = self.reference_layout(&body);
            self.value(format_args!(
                "call ptr @csxx_object(i64 {size}, ptr {layout}, i64 {tag})"
            ))
        };

        // Constructor arguments may hold the only reference to an object.
        // Keep them and the unfinished instance alive until the call returns.
        if let Some(id) = constructor {
            self.gc.hold(class, &object);
            self.invoke(id, &Type::Void, Some(&object), operands);
            self.gc.temporaries.truncate(base);
        }
        self.initialize_fields(class, &body, &object, fields);
        object
    }

    pub(super) fn copy_record(&mut self, base: &Expr, fields: &[(usize, Expr)]) -> String {
        let class = &base.ty;
        let body = Type::Struct(class_name(class).into());
        let retained = self.gc.temporaries.len();
        let source = self.expr(base);
        self.check_receiver(&source);
        // Keep the source rooted until its payload is reachable from a
        // fresh instance. Never copy the identity or collector header.
        let copy = self.new_object(class, None, &[], &[]);
        let values = self.record_body(&body, &source);
        let data = self.instance_data(&copy);
        self.line(format_args!("store {} {values}, ptr {data}", ty(&body)));
        self.gc.temporaries.truncate(retained);
        self.initialize_fields(class, &body, &copy, fields);
        copy
    }

    fn initialize_fields(
        &mut self,
        class: &Type,
        body: &Type,
        object: &str,
        fields: &[(usize, Expr)],
    ) {
        if fields.is_empty() {
            return;
        }
        self.gc.hold(class, object);
        let retained = self.gc.temporaries.len();
        let data = self.instance_data(object);
        for (index, field) in fields {
            let value = self.expr(field);
            let address = self.field_address(body, &data, *index);
            self.line(format_args!(
                "store {} {value}, ptr {address}",
                ty(&field.ty)
            ));
            // Stored references are now reachable from the instance.
            self.gc.temporaries.truncate(retained);
        }
    }

    pub(super) fn check_receiver(&mut self, object: &str) {
        let missing = self.value(format_args!("icmp eq ptr {object}, null"));
        self.fault_if(
            &missing,
            "System.NullReferenceException",
            "null object reference",
        );
    }

    // An interface value is the instance pointer itself. Guard the load so
    // that a null reference never matches a concrete class.
    pub(super) fn is_instance(&mut self, object: &str, class: &str) -> String {
        let expected = self.class_tags[class];
        let start = self.open.unwrap();
        let test = self.label("instance.test");
        let done = self.label("instance.end");
        let exists = self.value(format_args!("icmp ne ptr {object}, null"));
        self.branch(&exists, test, done);
        self.start(test);
        let actual = self.instance_tag(object);
        let matched = self.value(format_args!("icmp eq i64 {actual}, {expected}"));
        self.jump(done);
        self.start(done);
        self.value(format_args!(
            "phi i1 [ false, %{start} ], [ {matched}, %{test} ]"
        ))
    }

    // Boxes and the two special reference families inherit the default
    // implementation of Object methods, never a user class's override.
    pub(super) fn instance_tag(&mut self, object: &str) -> String {
        if let Some(&root) = self.class_tags.get(crate::stdlib::OBJECT) {
            let raw = self.value(format_args!("call i64 @csxx_object_tag(ptr {object})"));
            let special = self.value(format_args!("icmp slt i64 {raw}, 0"));
            return self.value(format_args!("select i1 {special}, i64 {root}, i64 {raw}"));
        }
        let address = self.value(format_args!(
            "getelementptr %csxx.instance, ptr {object}, i32 0, i32 2"
        ));
        self.value(format_args!("load i64, ptr {address}"))
    }

    fn payload_tag(&mut self, t: &Type) -> u64 {
        match t {
            Type::String => u64::MAX,
            Type::ArrayBase => u64::MAX - 1,
            _ => {
                let next = u64::MAX - 2 - self.box_tags.len() as u64;
                *self.box_tags.entry(t.clone()).or_insert(next)
            }
        }
    }

    pub(super) fn object_is(&mut self, t: &Type, object: &str) -> String {
        let tag = self.payload_tag(t);
        let actual = self.value(format_args!("call i64 @csxx_object_tag(ptr {object})"));
        self.value(format_args!("icmp eq i64 {actual}, {tag}"))
    }

    pub(super) fn box_value(&mut self, t: &Type, value: &str) -> String {
        if let Type::Struct(name) = t
            && name.starts_with("System.Nullable<")
        {
            let inner = self.field_types[name][0].clone();
            let full = self.value(format_args!("extractvalue {} {value}, 1", ty(t)));
            return self.select_branch(
                &full,
                &Type::Class(crate::stdlib::OBJECT.into()),
                |ir| {
                    let data = ir.value(format_args!("extractvalue {} {value}, 0", ty(t)));
                    ir.box_value(&inner, &data)
                },
                |_| "null".into(),
            );
        }
        let tag = self.payload_tag(t);
        let layout = self.reference_layout(t);
        let size = stride(t);
        let object = self.value(format_args!(
            "call ptr @csxx_object(i64 {size}, ptr {layout}, i64 {tag})"
        ));
        let data = self.instance_data(&object);
        self.line(format_args!("store {} {value}, ptr {data}", ty(t)));
        object
    }

    pub(super) fn unbox_value(&mut self, t: &Type, object: &str) -> String {
        self.check_receiver(object);
        let matches = self.object_is(t, object);
        let bad = self.value(format_args!("xor i1 {matches}, true"));
        self.fault_if(
            &bad,
            "System.InvalidCastException",
            "invalid unboxing conversion",
        );
        self.record_body(t, object)
    }

    fn instance_data(&mut self, object: &str) -> String {
        self.value(format_args!(
            "getelementptr %csxx.instance, ptr {object}, i32 0, i32 3"
        ))
    }

    // Called only after a null check. The object header contains identity
    // and GC metadata and is never part of a record's value.
    pub(super) fn record_body(&mut self, body: &Type, object: &str) -> String {
        let data = self.instance_data(object);
        self.value(format_args!("load {}, ptr {data}", ty(body)))
    }

    pub(super) fn object_field(&mut self, class: &Type, object: &str, field: usize) -> String {
        if class.shared_cell() {
            return self.value(format_args!("call ptr @csxx_shared_slot(ptr {object})"));
        }
        self.check_receiver(object);
        let data = self.instance_data(object);
        self.field_address(&Type::Struct(class_name(class).to_owned()), &data, field)
    }

    pub(super) fn field_address(&mut self, body: &Type, data: &str, field: usize) -> String {
        // Stream.csxx starts with a private cursor followed by Position and
        // Length. Their backing slots survive an async transfer independently
        // of the owning instance, including through a Stream upcast.
        if let Type::Struct(name) = body
            && self.stream_classes.contains(name)
            && matches!(field, 1 | 2)
        {
            let cursor = self.value(format_args!("load ptr, ptr {data}"));
            let slot = self.value(format_args!(
                "call ptr @csxx_stream_slot(ptr {cursor}, i32 {})",
                field - 1
            ));
            self.check_null(
                &slot,
                "System.InvalidOperationException",
                "Stream operation in progress.",
            );
            return slot;
        }
        if let Type::Struct(name) = body
            && let Some(info) = self.custom_layouts.get(name)
        {
            let off = info.field_offsets[field];
            if off == 0 {
                return data.to_owned();
            }
            return self.value(format_args!("getelementptr i8, ptr {data}, i64 {off}"));
        }
        self.value(format_args!(
            "getelementptr {}, ptr {data}, i32 0, i32 {field}",
            ty(body)
        ))
    }
}
