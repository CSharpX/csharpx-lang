//! LLVM integers share a representation. Operations, extension and overflow
//! checks must use the signedness of the CSharpX operands.
use super::{Emitter, Type, ty};

// An exclusive upper bound, even for ulong. The endpoints are powers of two
// or zero, so each is also exactly representable as an LLVM double.
fn bounds(t: &Type) -> (i128, i128) {
    if t.unsigned() {
        (0, 1i128 << t.integer_width())
    } else {
        let limit = 1i128 << (t.integer_width() - 1);
        (-limit, limit)
    }
}

impl Emitter {
    pub(super) fn checked_arithmetic(
        &mut self,
        op: &str,
        kind: &Type,
        left: &str,
        right: &str,
    ) -> String {
        let t = ty(kind);
        let sign = if kind.unsigned() { "u" } else { "s" };
        let operation = match op {
            "+" => "add",
            "-" => "sub",
            "*" => "mul",
            _ => unreachable!("invalid checked arithmetic"),
        };
        // An overflow intrinsic produces both the low bits and a flag. Do
        // not use nsw/nuw here, which would turn overflow into poison.
        let pair = self.value(format_args!(
            "call {{ {t}, i1 }} @llvm.{sign}{operation}.with.overflow.{t}({t} {left}, {t} {right})"
        ));
        let overflow = self.value(format_args!("extractvalue {{ {t}, i1 }} {pair}, 1"));
        self.fault_if(&overflow, "System.OverflowException", "integer overflow");
        self.value(format_args!("extractvalue {{ {t}, i1 }} {pair}, 0"))
    }

    fn check_integer_conversion(&mut self, from: &Type, to: &Type, arg: &str) {
        let (low, high) = bounds(to);
        let (source_low, source_high) = bounds(from);
        let t = ty(from);
        let below =
            (low > source_low).then(|| self.value(format_args!("icmp slt {t} {arg}, {low}")));
        let above = (high < source_high).then(|| {
            let cmp = if from.unsigned() { "uge" } else { "sge" };
            self.value(format_args!("icmp {cmp} {t} {arg}, {high}"))
        });
        let overflow = match (below, above) {
            (Some(a), Some(b)) => self.value(format_args!("or i1 {a}, {b}")),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => return,
        };
        self.fault_if(
            &overflow,
            "System.OverflowException",
            "integer conversion overflow",
        );
    }

    fn float_to_integer(&mut self, to: &Type, input: &str, checked: bool) -> String {
        let t = ty(to);
        let op = if to.unsigned() { "fptoui" } else { "fptosi" };
        if checked {
            // Truncate before testing so e.g. -0.5 is a valid uint zero.
            // Ordered comparisons reject NaN and guard the conversion from
            // all out-of-range inputs, including infinities.
            let integer = self.value(format_args!("call double @llvm.trunc.f64(double {input})"));
            let (min, end) = bounds(to);
            let lower = (min as f64).to_bits();
            let upper = (end as f64).to_bits();
            let a = self.value(format_args!("fcmp oge double {integer}, 0x{lower:016X}"));
            let b = self.value(format_args!("fcmp olt double {integer}, 0x{upper:016X}"));
            let valid = self.value(format_args!("and i1 {a}, {b}"));
            let overflow = self.value(format_args!("xor i1 {valid}, true"));
            self.fault_if(
                &overflow,
                "System.OverflowException",
                "integer conversion overflow",
            );
            return self.value(format_args!("{op} double {integer} to {t}"));
        }
        // Out-of-range unchecked casts clamp to the integer bounds. NaN
        // becomes zero. Narrow casts keep the low bits of an int.
        if to.narrow_promoted() {
            let n = self.float_to_integer(&Type::Int, input, false);
            return self.value(format_args!("trunc i32 {n} to {t}"));
        }
        self.value(format_args!(
            "call {t} @llvm.{op}.sat.{t}.f64(double {input})"
        ))
    }

    pub(super) fn decimal_parts(&mut self, value: &str) -> (String, String) {
        let lo = self.value(format_args!("trunc i128 {value} to i64"));
        let shifted = self.value(format_args!("lshr i128 {value}, 64"));
        let hi = self.value(format_args!("trunc i128 {shifted} to i64"));
        (lo, hi)
    }

    pub(super) fn decimal_slot(&mut self) -> String {
        use std::fmt::Write;
        let id = self.next;
        self.next += 1;
        let slot = format!("%dec.tmp.{id}");
        writeln!(self.stack_slots, "  {slot} = alloca i128, align 8").unwrap();
        slot
    }

    pub(super) fn decimal_binary(&mut self, op: &str, left: &str, right: &str) -> String {
        let (alo, ahi) = self.decimal_parts(left);
        let (blo, bhi) = self.decimal_parts(right);
        if matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=") {
            let cmp = self.value(format_args!(
                "call i32 @csxx_decimal_cmp(i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi})"
            ));
            let pred = match op {
                "==" => "eq",
                "!=" => "ne",
                "<" => "slt",
                "<=" => "sle",
                ">" => "sgt",
                _ => "sge",
            };
            return self.value(format_args!("icmp {pred} i32 {cmp}, 0"));
        }
        if matches!(op, "/" | "%") {
            let bhi_low = self.value(format_args!("and i64 {bhi}, 4294967295"));
            let b_any = self.value(format_args!("or i64 {blo}, {bhi_low}"));
            let zero = self.value(format_args!("icmp eq i64 {b_any}, 0"));
            self.fault_if(&zero, "System.DivideByZeroException", "division by zero");
        }
        let code = match op {
            "+" => 0,
            "-" => 1,
            "*" => 2,
            "/" => 3,
            "%" => 4,
            _ => unreachable!("unsupported decimal operator {op}"),
        };
        let slot = self.decimal_slot();
        self.line(format_args!(
            "call void @csxx_decimal_op(i32 {code}, i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi}, ptr {slot})"
        ));
        if self.gc.recover {
            self.check_exception();
        }
        self.value(format_args!("load i128, ptr {slot}, align 8"))
    }

    pub(super) fn numeric_cast(
        &mut self,
        from: &Type,
        to: &Type,
        arg: String,
        checked: bool,
    ) -> String {
        if from == to {
            return arg;
        }
        // FP16/BF16 storage has the same layout in arrays, fields and C
        // launchers. Only an explicit precision conversion changes the bits.
        if *from == Type::Half && *to == Type::Float {
            let narrow = self.value(format_args!("bitcast i16 {arg} to half"));
            return self.value(format_args!("fpext half {narrow} to float"));
        }
        if *from == Type::Float && *to == Type::Half {
            let narrow = self.value(format_args!("fptrunc float {arg} to half"));
            return self.value(format_args!("bitcast half {narrow} to i16"));
        }
        if *from == Type::BFloat16 && *to == Type::Float {
            let high = self.value(format_args!("zext i16 {arg} to i32"));
            let bits = self.value(format_args!("shl i32 {high}, 16"));
            return self.value(format_args!("bitcast i32 {bits} to float"));
        }
        if *from == Type::Float && *to == Type::BFloat16 {
            // Add half an ulp minus 1, plus the retained low bit for ties
            // to even. A NaN with payload confined to the discarded bits
            // must stay a NaN, including when rounding would carry out.
            let bits = self.value(format_args!("bitcast float {arg} to i32"));
            let magnitude = self.value(format_args!("and i32 {bits}, 2147483647"));
            let nan = self.value(format_args!("icmp ugt i32 {magnitude}, 2139095040"));
            let upper = self.value(format_args!("lshr i32 {bits}, 16"));
            let quiet = self.value(format_args!("or i32 {upper}, 64"));
            let odd = self.value(format_args!("and i32 {upper}, 1"));
            let bias = self.value(format_args!("add i32 {odd}, 32767"));
            let rounded = self.value(format_args!("add i32 {bits}, {bias}"));
            let high = self.value(format_args!("lshr i32 {rounded}, 16"));
            let result = self.value(format_args!("select i1 {nan}, i32 {quiet}, i32 {high}"));
            return self.value(format_args!("trunc i32 {result} to i16"));
        }
        if *to == Type::Decimal {
            let slot = self.decimal_slot();
            if from.floating() {
                let single = i32::from(*from == Type::Float);
                let wide = if *from == Type::Float {
                    self.value(format_args!("fpext float {arg} to double"))
                } else {
                    arg
                };
                self.line(format_args!(
                    "call void @csxx_decimal_from_f64(double {wide}, i32 {single}, ptr {slot})"
                ));
                if self.gc.recover {
                    self.check_exception();
                }
            } else {
                let unsigned = i32::from(from.unsigned());
                let wide = self.numeric_cast(from, &Type::Long, arg, false);
                self.line(format_args!(
                    "call void @csxx_decimal_from_i64(i64 {wide}, i32 {unsigned}, ptr {slot})"
                ));
            }
            return self.value(format_args!("load i128, ptr {slot}, align 8"));
        }
        if *from == Type::Decimal {
            let (lo, hi) = self.decimal_parts(&arg);
            if to.floating() {
                let d = self.value(format_args!(
                    "call double @csxx_decimal_to_f64(i64 {lo}, i64 {hi})"
                ));
                return if *to == Type::Float {
                    self.value(format_args!("fptrunc double {d} to float"))
                } else {
                    d
                };
            }
            let code = match to {
                Type::Byte => 8,
                Type::SByte => 108,
                Type::Short => 16,
                Type::UShort | Type::Char => -16,
                Type::Int => 32,
                Type::UInt => -32,
                Type::Long => 64,
                Type::ULong => -64,
                Type::Enum(def) => {
                    if def.wide {
                        64
                    } else {
                        32
                    }
                }
                _ => unreachable!("invalid decimal cast target {to}"),
            };
            // C# decimal-to-integer casts always throw OverflowException on out-of-range values
            // unless explicitly inside unchecked, which truncates modulo 2^width or throws in .NET
            // (in .NET, Decimal.op_Explicit always checks overflow even in unchecked; honor checked flag).
            let raw = self.value(format_args!(
                "call i64 @csxx_decimal_to_i64(i64 {lo}, i64 {hi}, i32 {code}, i32 {})",
                i32::from(checked)
            ));
            if self.gc.recover {
                self.check_exception();
            }
            let target = ty(to);
            return if target == "i64" {
                raw
            } else {
                self.value(format_args!("trunc i64 {raw} to {target}"))
            };
        }
        let source = ty(from);
        let target = ty(to);
        let op = if from.floating() && !to.floating() {
            let value = if *from == Type::Float {
                self.value(format_args!("fpext float {arg} to double"))
            } else {
                arg
            };
            return self.float_to_integer(to, &value, checked);
        } else if to.floating() {
            match from {
                _ if from == to => return arg,
                Type::Float => "fpext",
                Type::Double => "fptrunc",
                _ if from.unsigned() => "uitofp",
                _ => "sitofp",
            }
        } else {
            // A same-width conversion can still cross a sign boundary.
            if checked {
                self.check_integer_conversion(from, to, &arg);
            }
            if source == target {
                return arg;
            }
            if from.integer_width() > to.integer_width() {
                "trunc"
            } else if from.unsigned() {
                "zext"
            } else {
                "sext"
            }
        };
        self.value(format_args!("{op} {source} {arg} to {target}"))
    }
}
