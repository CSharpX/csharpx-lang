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
            Type::Struct(name) if name.starts_with("System.Nullable<") => {
                let left_has = self.value(format_args!("extractvalue {value_type} {a}, 1"));
                let right_has = self.value(format_args!("extractvalue {value_type} {b}, 1"));
                let same_has = self.value(format_args!("icmp eq i1 {left_has}, {right_has}"));
                let inner = self.field_types[name][0].clone();
                self.select_branch(
                    &same_has,
                    &Type::Bool,
                    |ir| {
                        ir.select_branch(
                            &left_has,
                            &Type::Bool,
                            |ir2| {
                                let lv =
                                    ir2.value(format_args!("extractvalue {value_type} {a}, 0"));
                                let rv =
                                    ir2.value(format_args!("extractvalue {value_type} {b}, 0"));
                                ir2.equals(&inner, &lv, &rv)
                            },
                            |_| "true".into(),
                        )
                    },
                    |_| "false".into(),
                )
            }
            Type::Struct(name)
                if matches!(
                    name.as_str(),
                    crate::stdlib::DATE_TIME | crate::stdlib::DATE_TIME_OFFSET
                ) =>
            {
                let left = self.value(format_args!("extractvalue {value_type} {a}, 0"));
                let right = self.value(format_args!("extractvalue {value_type} {b}, 0"));
                self.value(format_args!("icmp eq i64 {left}, {right}"))
            }
            Type::Struct(name) if crate::stdlib::is_simd_vector(name) => {
                let (_, lane_ty, lanes) = crate::sema::simd::parse_simd_vector(t).unwrap();
                let mut result = "true".to_owned();
                for i in 0..lanes {
                    let left = self.value(format_args!("extractelement {value_type} {a}, i32 {i}"));
                    let right =
                        self.value(format_args!("extractelement {value_type} {b}, i32 {i}"));
                    let equal = self.equals(&lane_ty, &left, &right);
                    result = self.value(format_args!("and i1 {result}, {equal}"));
                }
                result
            }
            Type::Struct(name) if self.custom_layouts.contains_key(name) => {
                let info = self.custom_layouts[name].clone();
                let slot_a = self.entry_alloca(&value_type, info.align);
                let slot_b = self.entry_alloca(&value_type, info.align);
                self.line(format_args!(
                    "store {value_type} {a}, ptr {slot_a}, align {}",
                    info.align
                ));
                self.line(format_args!(
                    "store {value_type} {b}, ptr {slot_b}, align {}",
                    info.align
                ));
                if let Some(count) = self.structs_map.get(name).and_then(|s| s.inline_array) {
                    let elem = self.field_types[name][0].clone();
                    let elem_ir = ty(&elem);
                    let mut result = "true".to_owned();
                    for i in 0..count {
                        let pa = self.value(format_args!(
                            "getelementptr {elem_ir}, ptr {slot_a}, i32 {i}"
                        ));
                        let pb = self.value(format_args!(
                            "getelementptr {elem_ir}, ptr {slot_b}, i32 {i}"
                        ));
                        let la = self.value(format_args!(
                            "load {elem_ir}, ptr {pa}, align {}",
                            info.align
                        ));
                        let rb = self.value(format_args!(
                            "load {elem_ir}, ptr {pb}, align {}",
                            info.align
                        ));
                        let eq = self.equals(&elem, &la, &rb);
                        result = self.value(format_args!("and i1 {result}, {eq}"));
                    }
                    return result;
                }
                let mut result = "true".to_owned();
                for (index, field) in self.field_types[name].clone().iter().enumerate() {
                    let off = info.field_offsets[index];
                    let al = info.field_aligns[index];
                    let pa = if off == 0 {
                        slot_a.clone()
                    } else {
                        self.value(format_args!("getelementptr i8, ptr {slot_a}, i64 {off}"))
                    };
                    let pb = if off == 0 {
                        slot_b.clone()
                    } else {
                        self.value(format_args!("getelementptr i8, ptr {slot_b}, i64 {off}"))
                    };
                    let f_ir = ty(field);
                    let left = self.value(format_args!("load {f_ir}, ptr {pa}, align {al}"));
                    let right = self.value(format_args!("load {f_ir}, ptr {pb}, align {al}"));
                    let equal = self.equals(field, &left, &right);
                    result = self.value(format_args!("and i1 {result}, {equal}"));
                }
                result
            }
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
            Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase if self.shared_arrays => {
                let same = self.value(format_args!("call i32 @csxx_array_equal(ptr {a}, ptr {b})"));
                self.value(format_args!("icmp ne i32 {same}, 0"))
            }
            Type::String => {
                let same = self.value(format_args!("call i32 @csxx_equal(ptr {a}, ptr {b})"));
                self.value(format_args!("icmp ne i32 {same}, 0"))
            }
            Type::Decimal => {
                let (alo, ahi) = self.decimal_parts(a);
                let (blo, bhi) = self.decimal_parts(b);
                let cmp = self.value(format_args!(
                    "call i32 @csxx_decimal_cmp(i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi})"
                ));
                self.value(format_args!("icmp eq i32 {cmp}, 0"))
            }
            Type::Half | Type::BFloat16 => {
                let left = self.numeric_cast(t, &Type::Float, a.to_string(), false);
                let right = self.numeric_cast(t, &Type::Float, b.to_string(), false);
                self.equals(&Type::Float, &left, &right)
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
            Type::SByte => self.value(format_args!("sext i8 {v} to i32")),
            Type::UShort | Type::Char => self.value(format_args!("zext i16 {v} to i32")),
            Type::Short => self.value(format_args!("sext i16 {v} to i32")),
            Type::Int | Type::UInt => v.to_owned(),
            Type::Long | Type::ULong => self.fold_word(v),
            Type::Decimal => {
                let d = self.numeric_cast(&Type::Decimal, &Type::Double, v.to_owned(), false);
                self.hash_code(&Type::Double, &d, nested)
            }
            Type::Enum(def) => self.hash_code(&def.underlying(), v, nested),
            Type::Half | Type::BFloat16 => {
                // Half.GetHashCode folds signed zeros and NaN payloads, but
                // keeps the sign of infinities and all finite nonzero bits.
                let exp = if *t == Type::Half { 0x7c00 } else { 0x7f80 };
                let mag = self.value(format_args!("and i16 {v}, 32767"));
                let nan = self.value(format_args!("icmp ugt i16 {mag}, {exp}"));
                let zero = self.value(format_args!("icmp eq i16 {mag}, 0"));
                let bits = self.value(format_args!("select i1 {nan}, i16 {exp}, i16 {v}"));
                let result = self.value(format_args!("select i1 {zero}, i16 0, i16 {bits}"));
                self.value(format_args!("zext i16 {result} to i32"))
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
            | Type::Matrix(_, _)
            | Type::ArrayBase
            | Type::Null => self.value(format_args!(
                "call i32 @csxx_hash(ptr {v}, i32 {})",
                i32::from(nested)
            )),
            Type::Struct(name) if name.starts_with("System.Nullable<") => {
                let vt = ty(t);
                let has = self.value(format_args!("extractvalue {vt} {v}, 1"));
                let inner = self.field_types[name][0].clone();
                self.select_branch(
                    &has,
                    &Type::Int,
                    |ir| {
                        let val = ir.value(format_args!("extractvalue {vt} {v}, 0"));
                        ir.hash_code(&inner, &val, true)
                    },
                    |_| "0".into(),
                )
            }
            Type::Struct(name)
                if matches!(
                    name.as_str(),
                    crate::stdlib::DATE_TIME | crate::stdlib::DATE_TIME_OFFSET
                ) =>
            {
                let ticks = self.value(format_args!("extractvalue {} {v}, 0", ty(t)));
                self.fold_word(&ticks)
            }
            Type::Struct(name) if crate::stdlib::is_simd_vector(name) => {
                let (_, lane_ty, lanes) = crate::sema::simd::parse_simd_vector(t).unwrap();
                let vt = ty(t);
                let mut hash = "2166136261".to_owned();
                for i in 0..lanes {
                    let value = self.value(format_args!("extractelement {vt} {v}, i32 {i}"));
                    let code = self.hash_code(&lane_ty, &value, true);
                    let mixed = self.value(format_args!("xor i32 {hash}, {code}"));
                    hash = self.value(format_args!("mul i32 {mixed}, 16777619"));
                }
                hash
            }
            Type::Struct(name) if self.custom_layouts.contains_key(name) => {
                let vt = ty(t);
                let info = self.custom_layouts[name].clone();
                let slot = self.entry_alloca(&vt, info.align);
                self.line(format_args!(
                    "store {vt} {v}, ptr {slot}, align {}",
                    info.align
                ));
                let mut hash = "2166136261".to_owned();
                if let Some(count) = self.structs_map.get(name).and_then(|s| s.inline_array) {
                    let elem = self.field_types[name][0].clone();
                    let elem_ir = ty(&elem);
                    for i in 0..count {
                        let p = self
                            .value(format_args!("getelementptr {elem_ir}, ptr {slot}, i32 {i}"));
                        let value = self.value(format_args!(
                            "load {elem_ir}, ptr {p}, align {}",
                            info.align
                        ));
                        let code = self.hash_code(&elem, &value, true);
                        let mixed = self.value(format_args!("xor i32 {hash}, {code}"));
                        hash = self.value(format_args!("mul i32 {mixed}, 16777619"));
                    }
                    return hash;
                }
                for (index, field) in self.field_types[name].clone().iter().enumerate() {
                    let off = info.field_offsets[index];
                    let al = info.field_aligns[index];
                    let p = if off == 0 {
                        slot.clone()
                    } else {
                        self.value(format_args!("getelementptr i8, ptr {slot}, i64 {off}"))
                    };
                    let f_ir = ty(field);
                    let value = self.value(format_args!("load {f_ir}, ptr {p}, align {al}"));
                    let code = self.hash_code(field, &value, true);
                    let mixed = self.value(format_args!("xor i32 {hash}, {code}"));
                    hash = self.value(format_args!("mul i32 {mixed}, 16777619"));
                }
                hash
            }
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
