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
        let snapshot = |ir: &mut Self| {
            ir.value(format_args!(
                "call ptr @csxx_index_data(ptr {owner}, i64 {}, ptr %index.tmp)",
                stride(element)
            ))
        };
        let data = if self.local_vectors {
            // Header offsets are checked in csxx.c. Never expose a
            // rental's payload. Only the physical array owns the tag.
            let present = self.value(format_args!("icmp ne ptr {owner}, null"));
            self.select_branch(
                &present,
                &Type::Null,
                |ir| {
                    let len = ir.raw_length(owner);
                    ir.line(format_args!("store i32 {len}, ptr %index.tmp"));
                    let storage = if ir.array_views || element.shareable_element() {
                        ir.array_storage(owner)
                    } else {
                        owner.to_owned()
                    };
                    let data = ir.payload(&storage);
                    if ir.has_pool && **element == Type::Byte {
                        let state =
                            ir.value(format_args!("getelementptr i8, ptr {storage}, i64 36"));
                        let pool = ir.value(format_args!(
                            "load atomic i32, ptr {state} acquire, align 4"
                        ));
                        let private = ir.value(format_args!("icmp eq i32 {pool}, 0"));
                        ir.value(format_args!("select i1 {private}, ptr {data}, ptr null"))
                    } else {
                        data
                    }
                },
                snapshot,
            )
        } else {
            snapshot(self)
        };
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
        if array.ty.native_buffer() {
            let struct_ty = ty(&array.ty);
            let handle = self.value(format_args!("extractvalue {struct_ty} {base}, 0"));
            let generation = self.value(format_args!("extractvalue {struct_ty} {base}, 1"));
            let ptr = self.value(format_args!(
                "call ptr @csxx_native_buf_slot(i64 {handle}, i64 {generation}, i32 {ix})"
            ));
            self.checked_pointer(&ptr);
            return ptr;
        }
        let Some(slot) = self.bounds.vector(array) else {
            if self.local_vectors
                && matches!(array.kind, E::ObjectField(..))
                && !matches!(target.ty, Type::Byte | Type::SByte | Type::Bool)
            {
                // Mutable fields can change identity at any call. Only
                // reuse this evaluation, never a previous field read.
                let n = self.field_length(base);
                let valid = self.value(format_args!("icmp ult i32 {ix}, {n}"));
                return self.select_branch(
                    &valid,
                    &Type::Null,
                    |ir| {
                        let storage = if ir.array_views || target.ty.shareable_element() {
                            ir.array_storage(base)
                        } else {
                            base.to_owned()
                        };
                        let data = ir.payload(&storage);
                        ir.value(format_args!(
                            "getelementptr {}, ptr {data}, i32 {ix}",
                            ty(&target.ty)
                        ))
                    },
                    |ir| ir.array_slot(base, ix, &target.ty),
                );
            }
            return self.array_slot(base, ix, &target.ty);
        };
        let data = self.value(format_args!("load ptr, ptr %index.data.{slot}"));
        let valid = self.value(format_args!("icmp ne ptr {data}, null"));
        let fast = if matches!(index.kind, E::Load(i) if self.ranges.contains(&(slot, i))) {
            // The counted loop establishes 0 <= i < Length in the body.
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

    // Task-enabled runtimes can proxy a scalar vector. Each proxy retains
    // a stable physical backing allocation. GC still traces the local owner.
    pub(super) fn array_storage(&mut self, owner: &str) -> String {
        // Flat views also indirect through the physical allocation, including unmanaged structs.
        // They do not by themselves require atomic worker loads/stores.
        if !self.array_views && (!self.task_layout || !self.shared_arrays) {
            return owner.to_owned();
        }
        let storage = self.value(format_args!("getelementptr i8, ptr {owner}, i64 64"));
        let backing = self.value(format_args!("load ptr, ptr {storage}"));
        let proxy = self.value(format_args!("icmp ne ptr {backing}, null"));
        self.value(format_args!(
            "select i1 {proxy}, ptr {backing}, ptr {owner}"
        ))
    }

    pub(super) fn payload(&mut self, storage: &str) -> String {
        let offset = if self.task_layout || self.array_views {
            80
        } else {
            64
        };
        self.value(format_args!(
            "getelementptr i8, ptr {storage}, i64 {offset}"
        ))
    }

    pub(super) fn raw_length(&mut self, owner: &str) -> String {
        let address = self.value(format_args!("getelementptr i8, ptr {owner}, i64 32"));
        self.value(format_args!("load i32, ptr {address}"))
    }

    pub(super) fn field_length(&mut self, owner: &str) -> String {
        let null = self.value(format_args!("icmp eq ptr {owner}, null"));
        self.fault_if(
            &null,
            "System.NullReferenceException",
            "null array reference",
        );
        self.raw_length(owner)
    }

    // For a proved interval, equality implies that every iteration of the
    // original loop succeeds. On mismatch the scalar loop still determines
    // the first mismatch. It also handles missing, short and rented arrays.
    pub(super) fn compare_loop(
        &mut self,
        scan: &crate::hir::bounds::ByteComparison,
        test: &Expr,
        body: &super::Stmt,
    ) {
        let i = self.value(format_args!("load i32, ptr %slot{}", scan.index));
        let n = self.value(format_args!("load i32, ptr %slot{}", scan.count));
        let zero = self.value(format_args!("icmp eq i32 {i}, 0"));
        let positive = self.value(format_args!("icmp sgt i32 {n}, 0"));
        let mut valid = self.value(format_args!("and i1 {positive}, {zero}"));
        let [a, b] = scan.inputs.map(|(slot, offset)| {
            let start = offset.map_or_else(
                || "0".to_owned(),
                |j| self.value(format_args!("load i32, ptr %slot{j}")),
            );
            let len = self.value(format_args!("load i32, ptr %index.count.{slot}"));
            let data = self.value(format_args!("load ptr, ptr %index.data.{slot}"));
            let present = self.value(format_args!("icmp ne ptr {data}, null"));
            let room = self.value(format_args!("sub i32 {len}, {n}"));
            let fits = self.value(format_args!("icmp sge i32 {room}, 0"));
            let inside = self.value(format_args!("icmp ule i32 {start}, {room}"));
            for guard in [present, fits, inside] {
                valid = self.value(format_args!("and i1 {valid}, {guard}"));
            }
            (data, start)
        });
        let compare = self.label("bytes.compare");
        let matched = self.label("bytes.equal");
        let scalar = self.label("bytes.scalar");
        let end = self.label("bytes.end");
        self.branch(&valid, compare, scalar);
        self.start(compare);
        let [left, right] = [a, b].map(|(data, start)| {
            self.value(format_args!("getelementptr i8, ptr {data}, i32 {start}"))
        });
        let [x, y] = scan
            .inputs
            .map(|(slot, _)| self.value(format_args!("load ptr, ptr %slot{slot}")));
        let same = self.value(format_args!(
            "call i32 @csxx_private_equal(ptr {x}, ptr {left}, ptr {y}, ptr {right}, i32 {n})"
        ));
        let ok = self.value(format_args!("icmp ne i32 {same}, 0"));
        self.branch(&ok, matched, scalar);
        self.start(matched);
        self.line(format_args!("store i32 {n}, ptr %slot{}", scan.index));
        self.jump(end);
        self.start(scalar);
        self.loop_body(Some(test), None, body);
        self.jump(end);
        self.start(end);
    }
}
