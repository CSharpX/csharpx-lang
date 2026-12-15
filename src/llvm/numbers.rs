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
        // becomes zero. Narrow byte casts keep the low bits of an int.
        if *to == Type::Byte {
            let n = self.float_to_integer(&Type::Int, input, false);
            return self.value(format_args!("trunc i32 {n} to i8"));
        }
        self.value(format_args!(
            "call {t} @llvm.{op}.sat.{t}.f64(double {input})"
        ))
    }

    pub(super) fn numeric_cast(
        &mut self,
        from: &Type,
        to: &Type,
        arg: String,
        checked: bool,
    ) -> String {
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
