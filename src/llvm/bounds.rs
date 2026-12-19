//! Snapshot an eligible vector's payload and count at its definition. The GC
//! still traces its original slot. The payload never moves and a worker's
//! proxy keeps the backing storage alive. No cached payload survives await.
use super::{Emitter, Expr, ExprKind as E, Function, Type, stride, ty};

impl Emitter {
    pub(super) fn init_bounds(&mut self, id: usize, f: &Function) {
        if self.gc.suspends(id) {
            self.bounds = Default::default();
            return;
        }
        let slots: Vec<_> = self.bounds.slots().collect();
        if slots.is_empty() {
            return;
        }
        self.line("%index.tmp = alloca i32");
        for slot in slots {
            self.line(format_args!("%index.data.{slot} = alloca ptr"));
            self.line(format_args!("%index.count.{slot} = alloca i32"));
            if slot < f.param_count {
                self.save_vector(slot, &f.locals[slot], &format!("%arg{slot}"));
            } else {
                self.line(format_args!("store ptr null, ptr %index.data.{slot}"));
                self.line(format_args!("store i32 0, ptr %index.count.{slot}"));
            }
        }
    }

    pub(super) fn save_vector(&mut self, slot: usize, array: &Type, owner: &str) {
        let Type::Array(element) = array else {
            unreachable!()
        };
        let data = self.value(format_args!(
            "call ptr @csxx_index_data(ptr {owner}, i64 {}, ptr %index.tmp)",
            stride(element)
        ));
        let count = self.value("load i32, ptr %index.tmp");
        self.line(format_args!("store ptr {data}, ptr %index.data.{slot}"));
        self.line(format_args!("store i32 {count}, ptr %index.count.{slot}"));
    }

    pub(super) fn vector_length(&mut self, slot: usize, owner: &str) -> String {
        // The nonthrowing snapshot must not move a null fault earlier.
        let null = self.value(format_args!("icmp eq ptr {owner}, null"));
        self.fault_if(
            &null,
            "System.NullReferenceException",
            "null array reference",
        );
        self.value(format_args!("load i32, ptr %index.count.{slot}"))
    }

    pub(super) fn index_slot(&mut self, target: &Expr, base: &str, ix: &str) -> String {
        let E::Index(array, index) = &target.kind else {
            unreachable!()
        };
        let Some(slot) = self.bounds.vector(array) else {
            return self.array_slot(base, ix, &target.ty);
        };
        let data = self.value(format_args!("load ptr, ptr %index.data.{slot}"));
        let valid = self.value(format_args!("icmp ne ptr {data}, null"));
        let fast = if matches!(index.kind, E::Load(i) if self.ranges.contains(&(slot, i))) {
            // i starts at zero. i < Length entails i + 1 <= Int32.MaxValue.
            // We still have to guard against a returned pooled array.
            valid
        } else {
            let count = self.value(format_args!("load i32, ptr %index.count.{slot}"));
            let limit = self.value(format_args!("select i1 {valid}, i32 {count}, i32 0"));
            self.value(format_args!("icmp ult i32 {ix}, {limit}"))
        };
        self.select_branch(
            &fast,
            &Type::Null,
            |ir| {
                ir.value(format_args!(
                    "getelementptr {}, ptr {data}, i32 {ix}",
                    ty(&target.ty)
                ))
            },
            |ir| ir.array_slot(base, ix, &target.ty),
        )
    }
}
