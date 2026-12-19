//! `anagama-std` core: hot builtins as typed intrinsics (ADR-10) — the single
//! table every tier (T0, LIR ref, Cranelift host, D0, stencils) evaluates
//! through, so math semantics cannot drift between backends.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntrinsicKind {
    Abs = 0,
    Floor = 1,
    Ceil = 2,
    Sqrt = 3,
    Min = 4,
    Max = 5,
    Imul = 6,
    // Batch OH (agent7 recipe): appended codes, never reused.
    Pow = 7,
    Round = 8,
    Trunc = 9,
    Sign = 10,
    Hypot = 11,
    Log = 12,
    // Batch OJ (agent8-sealed recipe): appended codes.
    Exp = 13,
    Sin = 14,
    Cos = 15,
    Tan = 16,
}

impl IntrinsicKind {
    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => IntrinsicKind::Abs,
            1 => IntrinsicKind::Floor,
            2 => IntrinsicKind::Ceil,
            3 => IntrinsicKind::Sqrt,
            4 => IntrinsicKind::Min,
            5 => IntrinsicKind::Max,
            6 => IntrinsicKind::Imul,
            7 => IntrinsicKind::Pow,
            8 => IntrinsicKind::Round,
            9 => IntrinsicKind::Trunc,
            10 => IntrinsicKind::Sign,
            11 => IntrinsicKind::Hypot,
            12 => IntrinsicKind::Log,
            13 => IntrinsicKind::Exp,
            14 => IntrinsicKind::Sin,
            15 => IntrinsicKind::Cos,
            16 => IntrinsicKind::Tan,
            _ => return None,
        })
    }
    pub fn code(&self) -> u8 {
        *self as u8
    }
    pub fn from_math_name(name: &str) -> Option<Self> {
        Some(match name {
            "abs" => IntrinsicKind::Abs,
            "floor" => IntrinsicKind::Floor,
            "ceil" => IntrinsicKind::Ceil,
            "sqrt" => IntrinsicKind::Sqrt,
            "min" => IntrinsicKind::Min,
            "max" => IntrinsicKind::Max,
            "imul" => IntrinsicKind::Imul,
            "pow" => IntrinsicKind::Pow,
            "round" => IntrinsicKind::Round,
            "trunc" => IntrinsicKind::Trunc,
            "sign" => IntrinsicKind::Sign,
            "hypot" => IntrinsicKind::Hypot,
            "log" => IntrinsicKind::Log,
            "exp" => IntrinsicKind::Exp,
            "sin" => IntrinsicKind::Sin,
            "cos" => IntrinsicKind::Cos,
            "tan" => IntrinsicKind::Tan,
            _ => return None,
        })
    }
    pub fn math_name(&self) -> &'static str {
        match self {
            IntrinsicKind::Abs => "abs",
            IntrinsicKind::Floor => "floor",
            IntrinsicKind::Ceil => "ceil",
            IntrinsicKind::Sqrt => "sqrt",
            IntrinsicKind::Min => "min",
            IntrinsicKind::Max => "max",
            IntrinsicKind::Imul => "imul",
            IntrinsicKind::Pow => "pow",
            IntrinsicKind::Round => "round",
            IntrinsicKind::Trunc => "trunc",
            IntrinsicKind::Sign => "sign",
            IntrinsicKind::Hypot => "hypot",
            IntrinsicKind::Log => "log",
            IntrinsicKind::Exp => "exp",
            IntrinsicKind::Sin => "sin",
            IntrinsicKind::Cos => "cos",
            IntrinsicKind::Tan => "tan",
        }
    }
    pub fn host_name(&self) -> &'static str {
        match self {
            IntrinsicKind::Abs => "anagama_math_abs",
            IntrinsicKind::Floor => "anagama_math_floor",
            IntrinsicKind::Ceil => "anagama_math_ceil",
            IntrinsicKind::Sqrt => "anagama_math_sqrt",
            IntrinsicKind::Min => "anagama_math_min",
            IntrinsicKind::Max => "anagama_math_max",
            IntrinsicKind::Imul => "anagama_math_imul",
            IntrinsicKind::Pow => "anagama_math_pow",
            IntrinsicKind::Round => "anagama_math_round",
            IntrinsicKind::Trunc => "anagama_math_trunc",
            IntrinsicKind::Sign => "anagama_math_sign",
            IntrinsicKind::Hypot => "anagama_math_hypot",
            IntrinsicKind::Log => "anagama_math_log",
            IntrinsicKind::Exp => "anagama_math_exp",
            IntrinsicKind::Sin => "anagama_math_sin",
            IntrinsicKind::Cos => "anagama_math_cos",
            IntrinsicKind::Tan => "anagama_math_tan",
        }
    }
    pub fn arity(&self) -> usize {
        match self {
            IntrinsicKind::Min
            | IntrinsicKind::Max
            | IntrinsicKind::Imul
            | IntrinsicKind::Pow
            | IntrinsicKind::Hypot => 2,
            _ => 1,
        }
    }
}

/// Batch PAH3: JS-exact pow (NaN exponent -> NaN, unlike IEEE
/// which returns 1 for pow(1, NaN) and pow(1, ±inf)).
pub fn js_pow(a: f64, b: f64) -> f64 {
    if b.is_nan() || (a == 1.0 && b.is_infinite()) {
        f64::NAN
    } else {
        a.powf(b)
    }
}

/// JS ToInt32: ToNumber then modulo 2^32 into the signed range;
/// non-finite -> 0. Unlike Rust's `as i32` (saturating), this wraps.
fn to_int32_js(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    let m = n.trunc() % 4_294_967_296.0;
    let m = if m < 0.0 { m + 4_294_967_296.0 } else { m };
    (m as u32) as i32
}

/// JS Math semantics for the subset (NaN propagates; imul is ToInt32 mul).
pub fn eval(kind: IntrinsicKind, args: &[f64]) -> f64 {
    match kind {
        IntrinsicKind::Abs => args[0].abs(),
        IntrinsicKind::Floor => args[0].floor(),
        IntrinsicKind::Ceil => args[0].ceil(),
        IntrinsicKind::Sqrt => args[0].sqrt(),
        IntrinsicKind::Min => {
            if args.iter().any(|a| a.is_nan()) {
                f64::NAN
            } else {
                args.iter().copied().fold(f64::INFINITY, f64::min)
            }
        }
        IntrinsicKind::Max => {
            if args.iter().any(|a| a.is_nan()) {
                f64::NAN
            } else {
                args.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            }
        }
        IntrinsicKind::Imul => {
            let a = to_int32_js(args[0]);
            let b = to_int32_js(args[1]);
            a.wrapping_mul(b) as f64
        }
        // Batch OH: JS-exact semantics (Round is half toward
        // +inf with -0 preserved; Sign preserves NaN and ±0).
        // Batch PAH3 (sealed sweep D11): IEEE pow(1, NaN) = 1,
        // but JS Math.pow returns NaN when the exponent is NaN.
        IntrinsicKind::Pow => js_pow(args[0], args[1]),
        IntrinsicKind::Round => {
            let r = (args[0] + 0.5).floor();
            if r == 0.0 && args[0] < 0.0 { -0.0 } else { r }
        }
        IntrinsicKind::Trunc => args[0].trunc(),
        IntrinsicKind::Sign => {
            if args[0].is_nan() {
                f64::NAN
            } else if args[0] > 0.0 {
                1.0
            } else if args[0] < 0.0 {
                -1.0
            } else {
                args[0]
            }
        }
        IntrinsicKind::Hypot => {
            if args.iter().any(|x| x.is_infinite()) {
                f64::INFINITY
            } else if args.iter().any(|x| x.is_nan()) {
                f64::NAN
            } else {
                let m = args.iter().fold(0.0f64, |a, x| a.max(x.abs()));
                if m == 0.0 {
                    0.0
                } else {
                    m * args.iter().map(|x| (x / m) * (x / m)).sum::<f64>().sqrt()
                }
            }
        }
        IntrinsicKind::Log => args[0].ln(),
        IntrinsicKind::Exp => args[0].exp(),
        IntrinsicKind::Sin => args[0].sin(),
        IntrinsicKind::Cos => args[0].cos(),
        IntrinsicKind::Tan => args[0].tan(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn math_semantics() {
        assert_eq!(eval(IntrinsicKind::Abs, &[-3.5]), 3.5);
        assert_eq!(eval(IntrinsicKind::Floor, &[2.7]), 2.0);
        assert_eq!(eval(IntrinsicKind::Ceil, &[2.1]), 3.0);
        assert_eq!(eval(IntrinsicKind::Sqrt, &[16.0]), 4.0);
        assert!(eval(IntrinsicKind::Sqrt, &[-1.0]).is_nan());
        assert_eq!(eval(IntrinsicKind::Min, &[3.0, 1.0, 2.0]), 1.0);
        assert_eq!(eval(IntrinsicKind::Max, &[3.0, 1.0, 2.0]), 3.0);
        assert!(eval(IntrinsicKind::Min, &[f64::NAN, 1.0]).is_nan());
        assert_eq!(eval(IntrinsicKind::Imul, &[3.0, 4.0]), 12.0);
        assert_eq!(
            eval(IntrinsicKind::Imul, &[0xFFFF_FFFFu32 as i32 as f64, 2.0]),
            -2.0
        );
        assert_eq!(eval(IntrinsicKind::Pow, &[2.0, 10.0]), 1024.0);
        assert_eq!(eval(IntrinsicKind::Round, &[2.5]), 3.0);
        assert_eq!(eval(IntrinsicKind::Round, &[-2.5]), -2.0);
        assert_eq!(eval(IntrinsicKind::Round, &[-0.5]), -0.0);
        assert_eq!(eval(IntrinsicKind::Trunc, &[-2.7]), -2.0);
        assert!(eval(IntrinsicKind::Sign, &[f64::NAN]).is_nan());
        assert_eq!(eval(IntrinsicKind::Sign, &[-0.0]), -0.0);
        assert_eq!(eval(IntrinsicKind::Hypot, &[3.0, 4.0]), 5.0);
        assert_eq!(eval(IntrinsicKind::Log, &[std::f64::consts::E]), 1.0);
        assert_eq!(eval(IntrinsicKind::Exp, &[0.0]), 1.0);
        assert_eq!(eval(IntrinsicKind::Sin, &[0.0]), 0.0);
        assert_eq!(eval(IntrinsicKind::Cos, &[0.0]), 1.0);
        assert_eq!(eval(IntrinsicKind::Tan, &[0.0]), 0.0);
    }
}
