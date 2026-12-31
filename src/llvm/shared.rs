//! Worker aliases keep independent collector headers. Only scalar payloads
//! cross heaps. A plain read or write is indivisible, a compound update still
//! requires Interlocked for read-modify-write semantics.
use super::{Emitter, Expr, ExprKind, Type, ty};

fn width(t: &str) -> usize {
    match t {
        "i8" => 1,
        "i16" => 2,
        "i32" | "float" => 4,
        "i64" | "double" => 8,
        _ => unreachable!("unsupported shared scalar"),
    }
}

impl Emitter {
    pub(super) fn interlocked(
        &mut self,
        op: crate::hir::AtomicOp,
        t: &str,
        values: &[String],
    ) -> String {
        use crate::hir::AtomicOp::*;
        let ptr = &values[0];
        match op {
            Increment | Decrement | Add => {
                let delta = match op {
                    Increment => "1",
                    Decrement => "-1",
                    _ => &values[1],
                };
                let old = self.value(format_args!("atomicrmw add ptr {ptr}, {t} {delta} seq_cst"));
                self.value(format_args!("add {t} {old}, {delta}"))
            }
            Read => self.value(format_args!(
                "load atomic {t}, ptr {ptr} seq_cst, align {}",
                width(t)
            )),
            Exchange => self.value(format_args!(
                "atomicrmw xchg ptr {ptr}, {t} {} seq_cst",
                values[1]
            )),
            CompareExchange => {
                let pair = self.value(format_args!(
                    "cmpxchg ptr {ptr}, {t} {}, {t} {} seq_cst seq_cst",
                    values[2], values[1]
                ));
                self.value(format_args!("extractvalue {{ {t}, i1 }} {pair}, 0"))
            }
        }
    }

    fn atomic_access(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::ObjectField(obj, field) => {
                obj.ty.shared_cell()
                    || matches!(&obj.ty, Type::Class(class) if self.stream_classes.contains(class) && matches!(field, 1 | 2))
            }
            ExprKind::Index(..) | ExprKind::Cell(..) => {
                (self.shared_arrays && e.ty.shareable_element())
                    || (self.gc.stream_leases && e.ty == Type::Byte)
            }
            ExprKind::Static(_) => self.task_layout && e.ty.shareable_element(),
            ExprKind::Deref(_) => self.shared_references && e.ty.shareable_element(),
            _ => false,
        }
    }

    fn custom_field_align(&self, e: &Expr) -> Option<usize> {
        let mut cur = e;
        let mut align: Option<usize> = None;
        while let ExprKind::Field(base, idx) = &cur.kind {
            if let Type::Struct(name) = &base.ty
                && let Some(info) = self.custom_layouts.get(name)
            {
                let a = info.field_aligns[*idx];
                align = Some(align.map_or(a, |prev| prev.min(a)));
            }
            cur = base;
        }
        align
    }

    pub(super) fn load_at(&mut self, e: &Expr, address: &str) -> String {
        let t = ty(&e.ty);
        if !self.atomic_access(e) {
            // BlockCopy and SetByte preserve the raw byte. CLR bool array
            // elements can contain non-canonical nonzero values.
            if e.ty == Type::Bool && matches!(&e.kind, ExprKind::Index(..) | ExprKind::Cell(..)) {
                let byte = self.value(format_args!("load i8, ptr {address}, align 1"));
                return self.value(format_args!("icmp ne i8 {byte}, 0"));
            }
            if let Some(align) = self.custom_field_align(e) {
                return self.value(format_args!("load {t}, ptr {address}, align {align}"));
            }
            return self.value(format_args!("load {t}, ptr {address}"));
        }
        if e.ty == Type::Bool {
            let data = self.value(format_args!(
                "load atomic i8, ptr {address} monotonic, align 1"
            ));
            return self.value(format_args!("icmp ne i8 {data}, 0"));
        }
        self.value(format_args!(
            "load atomic {t}, ptr {address} monotonic, align {}",
            width(&t)
        ))
    }

    pub(super) fn store_at(&mut self, e: &Expr, value: &str, address: &str) {
        if self.atomic_access(e) {
            self.atomic_store(&e.ty, value, address);
        } else if let Some(align) = self.custom_field_align(e) {
            self.line(format_args!(
                "store {} {value}, ptr {address}, align {align}",
                ty(&e.ty)
            ));
        } else {
            self.line(format_args!("store {} {value}, ptr {address}", ty(&e.ty)));
        }
    }

    pub(super) fn atomic_store(&mut self, kind: &Type, value: &str, address: &str) {
        let (t, v) = if *kind == Type::Bool {
            (
                "i8".into(),
                self.value(format_args!("zext i1 {value} to i8")),
            )
        } else {
            (ty(kind), value.to_owned())
        };
        self.line(format_args!(
            "store atomic {t} {v}, ptr {address} monotonic, align {}",
            width(&t)
        ));
    }

    pub(super) fn store_text(&mut self, object: &str, value: &str) {
        self.line(format_args!(
            "call void @csxx_shared_write_text(ptr {object}, ptr {value})"
        ));
    }

    pub(super) fn assign_text(&mut self, obj: &Expr, op: Option<&str>, value: &Expr) -> String {
        let receiver = self.expr(obj);
        let new = if let Some(op) = op {
            let old = self.value(format_args!(
                "call ptr @csxx_shared_read_text(ptr {receiver})"
            ));
            self.gc.hold(&Type::String, &old);
            if op == "??" {
                let flag = self.value(format_args!("icmp eq ptr {old}, null"));
                return self.select_branch(
                    &flag,
                    &Type::String,
                    |ir| {
                        let new = ir.expr(value);
                        ir.store_text(&receiver, &new);
                        new
                    },
                    |_| old,
                );
            }
            self.binary(op, &Type::String, old, value)
        } else {
            self.expr(value)
        };
        self.store_text(&receiver, &new);
        new
    }
}
