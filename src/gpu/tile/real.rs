//! Portable tile math. Preserve libm operations for SIMT, host and MLIR.
//! Expand AIV vector expressions in the checked graph *before* liveness,
//! workspace selection and allocation. Every intermediate counts toward UB.
use super::{Builder, Op::*, Relation::*, Value};
use anyhow::Result;
use serde::Serialize;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, LN_2, LOG2_E, LOG10_E, PI, SQRT_2};

#[derive(Clone, Copy, Hash, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Unary {
    Asin,
    Acos,
    Atan,
    Asinh,
    Acosh,
    Atanh,
    Sinh,
    Cosh,
    Tan,
    Exp2,
    Log2,
    Log10,
    Rsqrt,
}

impl Unary {
    pub(super) fn from_symbol(symbol: &str) -> Option<Self> {
        Some(match symbol {
            "gpu_asinf" => Self::Asin,
            "gpu_acosf" => Self::Acos,
            "gpu_atanf" => Self::Atan,
            "gpu_asinhf" => Self::Asinh,
            "gpu_acoshf" => Self::Acosh,
            "gpu_atanhf" => Self::Atanh,
            "gpu_sinhf" => Self::Sinh,
            "gpu_coshf" => Self::Cosh,
            "gpu_tanf" => Self::Tan,
            "gpu_exp2f" => Self::Exp2,
            "gpu_log2f" => Self::Log2,
            "gpu_log10f" => Self::Log10,
            "gpu_rsqrtf" => Self::Rsqrt,
            _ => return None,
        })
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Asin => "asin",
            Self::Acos => "acos",
            Self::Atan => "atan",
            Self::Asinh => "asinh",
            Self::Acosh => "acosh",
            Self::Atanh => "atanh",
            Self::Sinh => "sinh",
            Self::Cosh => "cosh",
            Self::Tan => "tan",
            Self::Exp2 => "exp2",
            Self::Log2 => "log2",
            Self::Log10 => "log10",
            Self::Rsqrt => "rsqrt",
        }
    }
}

impl Builder<'_> {
    pub(super) fn literal(&mut self, value: f32) -> Result<Value> {
        self.intern(Constant(value.to_bits()))
    }

    // Preserve the sign of zero on the odd functions. The unsigned
    // magnitude is independent of x, except for NaN propagation.
    fn odd_result(&mut self, x: Value, magnitude: Value) -> Result<Value> {
        let zero = self.literal(0.)?;
        let negative = self.intern(Neg(magnitude))?;
        let signed = self.intern(Select(Lt, x, zero, negative, magnitude))?;
        self.intern(Select(Eq, x, zero, x, signed))
    }

    pub(super) fn vector_real(&mut self, f: Unary, x: Value) -> Result<Value> {
        use Unary::*;
        match f {
            Log2 | Log10 => {
                let c = self.literal(if f == Log2 { LOG2_E } else { LOG10_E })?;
                let l = self.intern(Log(x))?;
                self.intern(Mul(l, c))
            }
            Rsqrt => {
                let one = self.literal(1.)?;
                let root = self.intern(Sqrt(x))?;
                self.intern(Div(one, root))
            }
            Exp2 => self.vector_exp2(x),
            Tan => {
                let s = self.intern(Sin(x))?;
                let c = self.intern(Cos(x))?;
                self.intern(Div(s, c))
            }
            Atan | Asin | Acos => {
                let a = self.intern(Abs(x))?;
                let one = self.literal(1.)?;
                let bound = if f == Atan {
                    one
                } else {
                    let lower = self.intern(Sub(one, a))?;
                    let upper = self.intern(Add(one, a))?;
                    let square = self.intern(Mul(lower, upper))?;
                    self.intern(Sqrt(square))?
                };
                if f == Acos {
                    let angle = self.acute(bound, a)?;
                    self.reflect_angle(x, angle, false)
                } else {
                    let angle = self.acute(a, bound)?;
                    self.odd_result(x, angle)
                }
            }
            Sinh | Cosh => self.vector_hyperbolic(f, x),
            Asinh | Acosh | Atanh => self.vector_inverse_hyperbolic(f, x),
        }
    }

    // Both arguments are nonnegative. Reduce to [0,pi/4] and then
    // [-pi/8,pi/8], so the final odd series converges uniformly.
    fn acute(&mut self, y: Value, x: Value) -> Result<Value> {
        let one = self.literal(1.)?;
        let zero = self.literal(0.)?;
        let hi = self.intern(Select(Gt, y, x, y, x))?;
        let lo = self.intern(Select(Gt, y, x, x, y))?;
        // Equal infinities have slope 1. Equal zeros have angle 0.
        let numerator = self.intern(Select(Eq, x, y, one, lo))?;
        let denominator = self.intern(Select(Eq, x, y, one, hi))?;
        let ratio = self.intern(Div(numerator, denominator))?;
        let limit = self.literal(SQRT_2 - 1.)?;
        let num = self.intern(Sub(ratio, one))?;
        let den = self.intern(Add(ratio, one))?;
        let rotated = self.intern(Div(num, den))?;
        let r = self.intern(Select(Gt, ratio, limit, rotated, ratio))?;
        let square = self.intern(Mul(r, r))?;
        let u = self.intern(Neg(square))?;
        let mut p = self.literal(1. / 19.)?;
        for i in (1..9).rev() {
            let c = self.literal(1. / (2 * i + 1) as f32)?;
            let term = self.intern(Mul(u, p))?;
            p = self.intern(Add(c, term))?;
        }
        let cube = self.intern(Mul(r, u))?;
        let tail = self.intern(Mul(cube, p))?;
        let a = self.intern(Add(r, tail))?;
        let quarter = self.literal(FRAC_PI_4)?;
        let add = self.intern(Add(quarter, a))?;
        let t = self.intern(Select(Gt, ratio, limit, add, a))?;
        let half = self.literal(FRAC_PI_2)?;
        let sub = self.intern(Sub(half, t))?;
        let angle = self.intern(Select(Gt, y, x, sub, t))?;
        self.intern(Select(Eq, hi, zero, lo, angle))
    }

    // Comparison alone cannot distinguish +0 from -0. For atan2 only,
    // the sign of 1/zero chooses the side of the branch cut.
    fn quadrant_sign(&mut self, x: Value) -> Result<Value> {
        let zero = self.literal(0.)?;
        let one = self.literal(1.)?;
        let r = self.intern(Div(one, x))?;
        self.intern(Select(Eq, x, zero, r, x))
    }

    fn reflect_angle(&mut self, x: Value, acute: Value, signed_zero: bool) -> Result<Value> {
        let zero = self.literal(0.)?;
        let pi = self.literal(PI)?;
        let reflected = self.intern(Sub(pi, acute))?;
        let sign = if signed_zero {
            self.quadrant_sign(x)?
        } else {
            x
        };
        self.intern(Select(Lt, sign, zero, reflected, acute))
    }

    pub(super) fn vector_atan2(&mut self, y: Value, x: Value) -> Result<Value> {
        let a = self.intern(Abs(y))?;
        let b = self.intern(Abs(x))?;
        let angle = self.acute(a, b)?;
        let angle = self.reflect_angle(x, angle, true)?;
        let sign = self.quadrant_sign(y)?;
        let zero = self.literal(0.)?;
        let negative = self.intern(Neg(angle))?;
        self.intern(Select(Lt, sign, zero, negative, angle))
    }

    fn vector_hyperbolic(&mut self, f: Unary, x: Value) -> Result<Value> {
        let a = self.intern(Abs(x))?;
        let one = self.literal(1.)?;
        let half = self.literal(0.5)?;
        let normal = if f == Unary::Sinh {
            let t = self.vector_near_zero(a, false)?;
            let den = self.intern(Add(t, one))?;
            let frac = self.intern(Div(t, den))?;
            self.intern(Add(t, frac))?
        } else {
            let e = self.intern(Exp(a))?;
            let inv = self.intern(Div(one, e))?;
            self.intern(Add(e, inv))?
        };
        let normal = self.intern(Mul(half, normal))?;
        let h = self.intern(Mul(half, a))?;
        let e = self.intern(Exp(h))?;
        let factor = self.intern(Mul(half, e))?;
        let big = self.intern(Mul(factor, e))?;
        let limit = self.literal(88.)?;
        let magnitude = self.intern(Select(Gt, a, limit, big, normal))?;
        if f == Unary::Sinh {
            self.odd_result(x, magnitude)
        } else {
            Ok(magnitude)
        }
    }

    fn vector_inverse_hyperbolic(&mut self, f: Unary, x: Value) -> Result<Value> {
        let one = self.literal(1.)?;
        let a = if f == Unary::Acosh {
            x
        } else {
            self.intern(Abs(x))?
        };
        if f == Unary::Atanh {
            let num = self.intern(Add(a, a))?;
            let den = self.intern(Sub(one, a))?;
            let z = self.intern(Div(num, den))?;
            let log = self.vector_near_zero(z, true)?;
            let half = self.literal(0.5)?;
            let t = self.intern(Mul(half, log))?;
            return self.odd_result(x, t);
        }
        // Cap the argument to the near expression because select is
        // eager. A finite large input must not overflow in an unused square.
        let limit = self.literal(4096.)?;
        let u = self.intern(Select(Ge, a, limit, one, a))?;
        let v = if f == Unary::Asinh {
            let uu = self.intern(Mul(u, u))?;
            let sum = self.intern(Add(one, uu))?;
            let root = self.intern(Sqrt(sum))?;
            let den = self.intern(Add(one, root))?;
            let frac = self.intern(Div(uu, den))?;
            self.intern(Add(u, frac))?
        } else {
            // For x < -1 both factors would be negative. Their product
            // can overflow to +inf, hiding the domain error in d+root.
            let zero = self.literal(0.)?;
            let u = self.intern(Select(Lt, u, one, zero, u))?;
            let d = self.intern(Sub(u, one))?;
            let p = self.intern(Add(u, one))?;
            let square = self.intern(Mul(d, p))?;
            let root = self.intern(Sqrt(square))?;
            self.intern(Add(d, root))?
        };
        let near = self.vector_near_zero(v, true)?;
        let c = self.literal(LN_2)?;
        let l = self.intern(Log(a))?;
        let far = self.intern(Add(l, c))?;
        let magnitude = self.intern(Select(Ge, a, limit, far, near))?;
        if f == Unary::Asinh {
            self.odd_result(x, magnitude)
        } else {
            Ok(magnitude)
        }
    }

    // Form 2^x as exp((x-k)*ln(2)) times exact powers of two. Applying
    // exp to x*ln(2) directly loses low bits on large arguments. Split
    // the scale into two normal factors, so only the last multiply can
    // overflow or round into the subnormal range.
    fn vector_exp2(&mut self, x: Value) -> Result<Value> {
        let lo = self.literal(-150.)?;
        let hi = self.literal(128.)?;
        let v = self.intern(Select(Lt, x, lo, lo, x))?;
        let v = self.intern(Select(Gt, v, hi, hi, v))?;
        // The spacing of FP32 values near 1.5 * 2^23 is one.
        let bias = self.literal(12582912.)?;
        let sum = self.intern(Add(v, bias))?;
        let k = self.intern(Sub(sum, bias))?;
        let r = self.intern(Sub(v, k))?;
        let c = self.literal(LN_2)?;
        let residual = self.intern(Mul(r, c))?;
        let mut out = self.intern(Exp(residual))?;
        let mut group = self.literal(-192.)?;
        let mut scale = self.literal(2.0f32.powi(-96))?;
        for base in [-128, -64, 0, 64, 128] {
            let cut = self.literal(base as f32)?;
            let power = self.literal(2.0f32.powi(base / 2))?;
            group = self.intern(Select(Ge, k, cut, cut, group))?;
            scale = self.intern(Select(Ge, k, cut, power, scale))?;
        }
        let one = self.literal(1.)?;
        let mut tail = self.intern(Sub(k, group))?;
        for bit in [32, 16, 8, 4, 2, 1] {
            let cut = self.literal(bit as f32)?;
            let power = self.literal(2.0f32.powi(bit))?;
            let factor = self.intern(Select(Ge, tail, cut, power, one))?;
            out = self.intern(Mul(out, factor))?;
            if bit != 1 {
                let reduced = self.intern(Sub(tail, cut))?;
                tail = self.intern(Select(Ge, tail, cut, reduced, tail))?;
            }
        }
        let high = self.intern(Mul(out, scale))?;
        self.intern(Mul(high, scale))
    }
}
