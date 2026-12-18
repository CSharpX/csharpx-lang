//! Lower indexers and the equality and hashing operations used by collections.
use super::{Emitter, Expr, ExprKind, Type, ty};

impl Emitter {
    pub(super) fn assign_item(
        &mut self,
        target: &Expr,
        op: Option<&str>,
        value: &Expr,
        postfix: bool,
    ) -> String {
        let ExprKind::Item {
            receiver,
            index,
            get,
            set,
        } = &target.kind
        else {
            unreachable!("expected a collection indexer")
        };
        // Capture receiver and key once. Both remain roots while arguments,
        // accessors and the right-hand expression can trigger a collection.
        let object = self.expr(receiver);
        let key = self.argument(index);
        let (new, old) = if let Some(op) = op {
            self.check_receiver(&object);
            let old = self.invoke(*get, &target.ty, Some(&object), vec![key.clone()]);
            self.gc.hold(&target.ty, &old);
            if op == "??" {
                let flag = self.value(format_args!("icmp eq ptr {old}, null"));
                return self.select_branch(
                    &flag,
                    &target.ty,
                    |ir| {
                        let new = ir.expr(value);
                        ir.invoke(
                            *set,
                            &Type::Void,
                            Some(&object),
                            vec![key, format!("ptr {new}")],
                        );
                        new
                    },
                    |_| old,
                );
            }
            let new = self.binary(op, &target.ty, old.clone(), value);
            self.gc.hold(&target.ty, &new);
            (new, Some(old))
        } else {
            let new = self.expr(value);
            self.check_receiver(&object);
            (new, None)
        };
        self.invoke(
            *set,
            &Type::Void,
            Some(&object),
            vec![key, format!("{} {new}", ty(&target.ty))],
        );
        if postfix { old.unwrap() } else { new }
    }

    // Unlike the floating-point == operator, collection equality groups all
    // NaNs together. Normalizing the bits also gives +0 and -0 the same hash.
    fn floating_bits(&mut self, t: &Type, v: &str) -> String {
        let (bits, nan) = if *t == Type::Float {
            ("i32", 0x7fc0_0000_u64)
        } else {
            ("i64", 0x7ff8_0000_0000_0000_u64)
        };
        let fp = ty(t);
        let raw = self.value(format_args!("bitcast {fp} {v} to {bits}"));
        let zero = self.value(format_args!("fcmp oeq {fp} {v}, 0.0"));
        let is_nan = self.value(format_args!("fcmp uno {fp} {v}, {v}"));
        let normalized = self.value(format_args!("select i1 {zero}, {bits} 0, {bits} {raw}"));
        self.value(format_args!(
            "select i1 {is_nan}, {bits} {nan}, {bits} {normalized}"
        ))
    }

    // A returned queue can have a different wrapper. Preserve identity
    // after conversion to IDisposable, including when used as a key.
    pub(super) fn queue_identity(&self, name: &str) -> bool {
        crate::stdlib::is_queue(name)
            || name == crate::stdlib::DISPOSABLE
                && self
                    .class_tags
                    .keys()
                    .any(|n| crate::stdlib::is_blocking_collection(n))
    }

    pub(super) fn queue_equal(&mut self, t: &Type, left: &str, right: &str) -> String {
        let op = if matches!(t, Type::Class(n) if n.split('<').next() == Some(crate::stdlib::CHANNEL))
        {
            "csxx_channel_equal"
        } else {
            "csxx_queue_equal"
        };
        self.value(format_args!("call i32 @{op}(ptr {left}, ptr {right})"))
    }

    // Compare declared fields, never padding bytes. User-defined equality
    // and nested record classes are lowered to bounded HIR calls in sema.
    // Ordinary classes and arrays compare by identity.
    pub(super) fn equals(&mut self, t: &Type, a: &str, b: &str) -> String {
        let value_type = ty(t);
        match t {
            Type::Struct(name) => {
                let mut result = "true".to_owned();
                for (index, field) in self.field_types[name].clone().iter().enumerate() {
                    let left = self.value(format_args!("extractvalue {value_type} {a}, {index}"));
                    let right = self.value(format_args!("extractvalue {value_type} {b}, {index}"));
                    let equal = self.equals(field, &left, &right);
                    result = self.value(format_args!("and i1 {result}, {equal}"));
                }
                result
            }
            Type::Class(name) if self.records.contains(name) => {
                let left = self.value(format_args!("icmp eq ptr {a}, null"));
                let right = self.value(format_args!("icmp eq ptr {b}, null"));
                let missing = self.value(format_args!("or i1 {left}, {right}"));
                self.select_branch(
                    &missing,
                    &Type::Bool,
                    |ir| ir.value(format_args!("icmp eq ptr {a}, {b}")),
                    |ir| {
                        let body = Type::Struct(name.clone());
                        let left = ir.record_body(&body, a);
                        let right = ir.record_body(&body, b);
                        ir.equals(&body, &left, &right)
                    },
                )
            }
            Type::Class(name) if self.queue_identity(name) => {
                let same = self.queue_equal(t, a, b);
                self.value(format_args!("icmp ne i32 {same}, 0"))
            }
            Type::Array(_) | Type::Matrix(_) if self.shared_arrays => {
                let same = self.value(format_args!("call i32 @csxx_array_equal(ptr {a}, ptr {b})"));
                self.value(format_args!("icmp ne i32 {same}, 0"))
            }
            Type::String => {
                let same = self.value(format_args!("call i32 @csxx_equal(ptr {a}, ptr {b})"));
                self.value(format_args!("icmp ne i32 {same}, 0"))
            }
            Type::Float | Type::Double => {
                let bits = if *t == Type::Float { "i32" } else { "i64" };
                let left = self.floating_bits(t, a);
                let right = self.floating_bits(t, b);
                self.value(format_args!("icmp eq {bits} {left}, {right}"))
            }
            _ => self.value(format_args!("icmp eq {value_type} {a}, {b}")),
        }
    }

    fn fold_word(&mut self, v: &str) -> String {
        let upper = self.value(format_args!("lshr i64 {v}, 32"));
        let mixed = self.value(format_args!("xor i64 {upper}, {v}"));
        self.value(format_args!("trunc i64 {mixed} to i32"))
    }

    pub(super) fn hash_code(&mut self, t: &Type, v: &str, nested: bool) -> String {
        match t {
            Type::Bool => self.value(format_args!("zext i1 {v} to i32")),
            Type::Byte => self.value(format_args!("zext i8 {v} to i32")),
            Type::Int | Type::UInt => v.to_owned(),
            Type::Long | Type::ULong => self.fold_word(v),
            Type::Enum(def) => {
                if def.wide {
                    self.fold_word(v)
                } else {
                    v.to_owned()
                }
            }
            Type::Float | Type::Double => {
                let bits = self.floating_bits(t, v);
                let word = if *t == Type::Float {
                    bits
                } else {
                    self.fold_word(&bits)
                };
                // Mix high exponent bits into low bits for power-of-two tables.
                let hi = self.value(format_args!("lshr i32 {word}, 16"));
                let mixed = self.value(format_args!("xor i32 {word}, {hi}"));
                let product = self.value(format_args!("mul i32 {mixed}, 16777619"));
                let hi = self.value(format_args!("lshr i32 {product}, 16"));
                self.value(format_args!("xor i32 {product}, {hi}"))
            }
            Type::Class(name) if self.records.contains(name) => {
                let missing = self.value(format_args!("icmp eq ptr {v}, null"));
                self.select_branch(
                    &missing,
                    &Type::Int,
                    |ir| {
                        ir.value(format_args!(
                            "call i32 @csxx_hash(ptr null, i32 {})",
                            i32::from(nested)
                        ))
                    },
                    |ir| {
                        let body = Type::Struct(name.clone());
                        let payload = ir.record_body(&body, v);
                        ir.hash_code(&body, &payload, true)
                    },
                )
            }
            Type::Task(_)
            | Type::String
            | Type::Class(_)
            | Type::Array(_)
            | Type::Matrix(_)
            | Type::Null => self.value(format_args!(
                "call i32 @csxx_hash(ptr {v}, i32 {})",
                i32::from(nested)
            )),
            Type::Struct(name) => {
                let mut hash = "2166136261".to_owned();
                for (index, field) in self.field_types[name].clone().iter().enumerate() {
                    let value = self.value(format_args!("extractvalue {} {v}, {index}", ty(t)));
                    let code = self.hash_code(field, &value, true);
                    let mixed = self.value(format_args!("xor i32 {hash}, {code}"));
                    hash = self.value(format_args!("mul i32 {mixed}, 16777619"));
                }
                hash
            }
            Type::Void
            | Type::Annotated(_)
            | Type::Generic(..)
            | Type::Pointer(_)
            | Type::ByRef(..) => {
                unreachable!("invalid dictionary key type")
            }
        }
    }
}
