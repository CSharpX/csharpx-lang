//! Exact fixed-width integer semantics. Widen before computing overflow
//! conditions so even 64-bit multiplication is checked without wrapping.
use super::{
    engine::Engine,
    logic::{Sort, Term},
};
use anyhow::{Result, bail, ensure};

impl Engine<'_> {
    pub(super) fn convert(&mut self, pc: Term, a: Term, dst: Sort, checked: bool) -> Result<Term> {
        let (w, signed) = self.g.sort(a).bits()?;
        let (d, dsigned) = dst.bits()?;
        let result = self.g.cast(a, dst, signed);
        if checked || self.deny_overflow {
            let wide = Sort::Bits(w.max(d) + 1, true);
            let original = self.g.cast(a, wide, signed);
            let converted = self.g.cast(result, wide, dsigned);
            let safe = self.g.eq(original, converted);
            self.require(pc, safe, "integer conversion in range");
        }
        Ok(result)
    }

    pub(super) fn binary(&mut self, pc: Term, operator: &str, a: Term, b: Term) -> Result<Term> {
        let sort = self.g.sort(a);
        let rhs = self.g.sort(b);
        let checked = operator.starts_with("checked");
        let op = operator.strip_prefix("checked").unwrap_or(operator);
        if sort == Sort::Bits(8, false) && rhs == Sort::Bits(32, true) {
            let left = self.g.cast(a, rhs, false);
            let n = self.binary(pc, operator, left, b)?;
            return self.convert(pc, n, sort, checked);
        }
        if matches!(op, "<<" | ">>" | ">>>") {
            let (width, signed) = sort.bits()?;
            ensure!(
                matches!(width, 32 | 64) && rhs == Sort::Bits(32, true),
                "unsupported shift types"
            );
            let mask = self.g.lit(rhs, u64::from(width - 1));
            let amount = self.g.app(rhs, "bvand", &[b, mask]);
            let amount = self.g.cast(amount, sort, false);
            let instr = match op {
                "<<" => "bvshl",
                ">>" if signed => "bvashr",
                _ => "bvlshr",
            };
            return Ok(self.g.app(sort, instr, &[a, amount]));
        }
        ensure!(sort == rhs, "mixed proof operands {sort:?}, {rhs:?}");
        if matches!(op, "==" | "!=") {
            let eq = self.g.eq(a, b);
            return Ok(if op == "==" { eq } else { self.g.not(eq) });
        }
        if sort == Sort::Bool {
            let instr = match op {
                "&&" | "&" => "and",
                "||" | "|" => "or",
                "^" => "xor",
                _ => bail!("unknown Boolean operator {op}"),
            };
            return Ok(self.g.app(sort, instr, &[a, b]));
        }
        let (w, signed) = sort.bits()?;
        let instr = match op {
            "<" if signed => "bvslt",
            ">" if signed => "bvsgt",
            "<=" if signed => "bvsle",
            ">=" if signed => "bvsge",
            "<" => "bvult",
            ">" => "bvugt",
            "<=" => "bvule",
            ">=" => "bvuge",
            "+" => "bvadd",
            "-" => "bvsub",
            "*" => "bvmul",
            "&" => "bvand",
            "|" => "bvor",
            "^" => "bvxor",
            "/" | "%" => {
                let zero = self.g.lit(sort, 0);
                let is_zero = self.g.eq(b, zero);
                let nonzero = self.g.not(is_zero);
                self.require(pc, nonzero, "nonzero divisor");
                if signed {
                    let min = self.g.lit(sort, 1 << (w - 1));
                    let neg_one = self.g.lit(sort, u64::MAX);
                    let left = self.g.eq(a, min);
                    let right = self.g.eq(b, neg_one);
                    let overflow = self.g.and(left, right);
                    let safe = self.g.not(overflow);
                    self.require(pc, safe, "signed division in range");
                    if op == "/" { "bvsdiv" } else { "bvsrem" }
                } else if op == "/" {
                    "bvudiv"
                } else {
                    "bvurem"
                }
            }
            _ => bail!("unknown integer operator {operator}"),
        };
        let ty = if matches!(op, "<" | ">" | "<=" | ">=") {
            Sort::Bool
        } else {
            sort
        };
        let result = self.g.app(ty, instr, &[a, b]);
        if (checked || self.deny_overflow) && matches!(op, "+" | "-" | "*") {
            let wide = Sort::Bits(w * 2, signed);
            let left = self.g.cast(a, wide, signed);
            let right = self.g.cast(b, wide, signed);
            let exact = self.g.app(wide, instr, &[left, right]);
            let extended = self.g.cast(result, wide, signed);
            let safe = self.g.eq(exact, extended);
            self.require(pc, safe, format!("no overflow in {operator}"));
        }
        Ok(result)
    }
}
