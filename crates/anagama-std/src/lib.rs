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

// fdlibm ports for Math functions where the platform libm rounds differently
// from V8. Node/V8's results are the compatibility target; these reproduce
// them bit for bit (Node-exact tables in the tests below). The algorithms are
// the fdlibm ones V8 ships in src/base/ieee754.cc, transcribed with Rust's
// to_bits/from_bits in place of the word-extraction macros.

fn high_word(x: f64) -> u32 {
    (x.to_bits() >> 32) as u32
}

fn low_word(x: f64) -> u32 {
    x.to_bits() as u32
}

fn with_high_word(x: f64, h: u32) -> f64 {
    f64::from_bits(((h as u64) << 32) | (x.to_bits() & 0xFFFF_FFFF))
}

/// fdlibm `log1p` (V8 `base/ieee754.cc`): log(1+x), error < 1 ulp.
#[allow(clippy::excessive_precision)] // fdlibm constants kept verbatim
pub fn js_log1p(x: f64) -> f64 {
    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;
    const TWO54: f64 = 1.80143985094819840000e+16;
    const LP1: f64 = 6.666666666666735130e-01;
    const LP2: f64 = 3.999999999940941908e-01;
    const LP3: f64 = 2.857142874366239149e-01;
    const LP4: f64 = 2.222219843214978396e-01;
    const LP5: f64 = 1.818357216161805012e-01;
    const LP6: f64 = 1.531383769920937332e-01;
    const LP7: f64 = 1.479819860511658591e-01;

    let hx = high_word(x) as i32;
    let ax = hx & 0x7FFF_FFFF;
    let mut k: i32 = 1;
    let mut f = 0.0;
    let mut c = 0.0;
    let mut hu = 0u32;
    if hx < 0x3FDA827A {
        // 1+x < sqrt(2)+
        if ax >= 0x3FF00000 {
            // x <= -1.0
            return if x == -1.0 {
                f64::NEG_INFINITY
            } else {
                f64::NAN
            };
        }
        if ax < 0x3E200000 {
            // |x| < 2**-29
            if TWO54 + x > 0.0 && ax < 0x3C900000 {
                // |x| < 2**-54
                return x;
            }
            return x - x * x * 0.5;
        }
        if hx > 0 || hx <= 0xBFD2BEC4u32 as i32 {
            k = 0;
            f = x;
            hu = 1;
        } // sqrt(2)/2- <= 1+x < sqrt(2)+
    }
    if hx >= 0x7FF00000 {
        return x + x;
    }
    if k != 0 {
        let mut u;
        if hx < 0x43400000 {
            u = 1.0 + x;
            hu = high_word(u);
            k = (hu >> 20) as i32 - 1023;
            c = if k > 0 { 1.0 - (u - x) } else { x - (u - 1.0) };
            c /= u;
        } else {
            u = x;
            hu = high_word(u);
            k = (hu >> 20) as i32 - 1023;
            c = 0.0;
        }
        hu &= 0x000F_FFFF;
        // The sqrt(2) thresholds above must be looser than this one, so the
        // k == 0 case is never reached here after committing to the
        // correction term.
        if hu < 0x6A09E {
            // u ~< sqrt(2)
            u = with_high_word(u, hu | 0x3FF00000);
        } else {
            k += 1;
            u = with_high_word(u, hu | 0x3FE00000);
            hu = (0x00100000 - hu) >> 2;
        }
        f = u - 1.0;
    }
    let hfsq = 0.5 * f * f;
    if hu == 0 {
        // |f| < 2**-20
        if f == 0.0 {
            return if k == 0 {
                0.0
            } else {
                c += k as f64 * LN2_LO;
                k as f64 * LN2_HI + c
            };
        }
        let r = hfsq * (1.0 - 0.66666666666666666 * f);
        return if k == 0 {
            f - r
        } else {
            k as f64 * LN2_HI - ((r - (k as f64 * LN2_LO + c)) - f)
        };
    }
    let s = f / (2.0 + f);
    let z = s * s;
    let r = z * (LP1 + z * (LP2 + z * (LP3 + z * (LP4 + z * (LP5 + z * (LP6 + z * LP7))))));
    if k == 0 {
        f - (hfsq - s * (hfsq + r))
    } else {
        k as f64 * LN2_HI - ((hfsq - (s * (hfsq + r) + (k as f64 * LN2_LO + c))) - f)
    }
}

/// fdlibm `expm1` (V8 `base/ieee754.cc`): exp(x)-1, accurate for small x.
#[allow(clippy::excessive_precision)] // fdlibm constants kept verbatim
pub fn js_expm1(x: f64) -> f64 {
    const ONE: f64 = 1.0;
    const TINY: f64 = 1.0e-300;
    const O_THRESHOLD: f64 = 7.09782712893383973096e+02;
    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;
    // fdlibm's invln2 is exactly LOG2_E.
    const INVLN2: f64 = std::f64::consts::LOG2_E;
    // Scaled Q's: Qn_here = 2**n * Qn_above, for R(2*z) where z = hxs = x*x/2.
    const Q1: f64 = -3.33333333333331316428e-02;
    const Q2: f64 = 1.58730158725481460165e-03;
    const Q3: f64 = -7.93650757867487942473e-05;
    const Q4: f64 = 4.00821782732936239552e-06;
    const Q5: f64 = -2.01099218183624371326e-07;
    const HUGE: f64 = 1.0e+300;

    let hx0 = high_word(x);
    let xsb = hx0 & 0x8000_0000;
    let hx = hx0 & 0x7FFF_FFFF;
    let mut x = x;
    // Filter out huge and non-finite arguments.
    if hx >= 0x4043687A {
        // |x| >= 56*ln2
        if hx >= 0x40862E42 {
            // |x| >= 709.78...
            if hx >= 0x7FF00000 {
                if ((hx & 0xFFFFF) | low_word(x)) != 0 {
                    return x + x; // NaN
                }
                return if xsb == 0 { x } else { -1.0 }; // exp(+-inf) = {inf,-1}
            }
            if x > O_THRESHOLD {
                return HUGE * HUGE; // overflow
            }
        }
        if xsb != 0 && x + TINY < 0.0 {
            // x < -56*ln2, return -1.0 with inexact
            return TINY - ONE;
        }
    }
    // Argument reduction: (hi, lo, k) with x = hi - lo and the
    // reduction residual c = (hi - x) - lo.
    let (hi, lo, k) = if hx > 0x3FD62E42 {
        // |x| > 0.5 ln2
        if hx < 0x3FF0A2B2 {
            // |x| < 1.5 ln2
            if xsb == 0 {
                (x - LN2_HI, LN2_LO, 1)
            } else {
                (x + LN2_HI, -LN2_LO, -1)
            }
        } else {
            let k = (INVLN2 * x + if xsb == 0 { 0.5 } else { -0.5 }) as i32;
            let t = k as f64;
            (x - t * LN2_HI, t * LN2_LO, k) // t*LN2_HI is exact here
        }
    } else if hx < 0x3C900000 {
        // |x| < 2**-54
        let t = HUGE + x; // return x with inexact flags when x != 0
        return x - (t - (HUGE + x));
    } else {
        (x, 0.0, 0)
    };
    x = hi - lo;
    let c = (hi - x) - lo;
    // x is now in primary range.
    let hfx = 0.5 * x;
    let hxs = x * hfx;
    let r1 = ONE + hxs * (Q1 + hxs * (Q2 + hxs * (Q3 + hxs * (Q4 + hxs * Q5))));
    let t = 3.0 - r1 * hfx;
    let mut e = hxs * ((r1 - t) / (6.0 - x * t));
    if k == 0 {
        return x - (x * e - hxs); // c is 0
    }
    let twopk = f64::from_bits(
        (0x3FF00000u32.wrapping_add((k as u32) << 20) as u64) << 32, // 2^k
    );
    e = x * (e - c) - c;
    e -= hxs;
    if k == -1 {
        return 0.5 * (x - e) - 0.5;
    }
    if k == 1 {
        return if x < -0.25 {
            -2.0 * (e - (x + 0.5))
        } else {
            ONE + 2.0 * (x - e)
        };
    }
    if k <= -2 || k > 56 {
        // Suffice to return exp(x)-1.
        let mut y = ONE - (e - x);
        if k == 1024 {
            y *= 2.0 * 8.98846567431158e+307;
        } else {
            y *= twopk;
        }
        return y - ONE;
    }
    if k < 20 {
        let t = with_high_word(ONE, 0x3FF00000 - (0x200000u32 >> k)); // t = 1-2^-k
        (t - (e - x)) * twopk
    } else {
        let t = with_high_word(ONE, ((0x3FF - k) as u32) << 20); // 2^-k
        let mut y = x - (e + t);
        y += ONE;
        y * twopk
    }
}

/// fdlibm `atanh` (V8 `base/ieee754.cc`), composed with [`js_log1p`] exactly
/// as V8 composes it.
pub fn js_atanh(x: f64) -> f64 {
    const ONE: f64 = 1.0;
    const HUGE: f64 = 1e300;

    let hx = high_word(x) as i32;
    let lx = low_word(x);
    let ix = hx & 0x7FFF_FFFF;
    if ((ix as u32) | ((lx | (lx as i32).wrapping_neg() as u32) >> 31)) > 0x3FF00000 {
        // |x| > 1
        return f64::NAN;
    }
    if ix == 0x3FF00000 {
        return if x > 0.0 {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        };
    }
    if ix < 0x3E300000 && (HUGE + x) > 0.0 {
        return x; // |x| < 2**-28
    }
    let x = with_high_word(x, ix as u32);
    let t = if ix < 0x3FE00000 {
        // |x| < 0.5
        let t = x + x;
        0.5 * js_log1p(t + t * x / (ONE - x))
    } else {
        0.5 * js_log1p((x + x) / (ONE - x))
    };
    if hx >= 0 { t } else { -t }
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

    #[test]
    fn fdlibm_expm1_atanh_node_exact() {
        // Expected values recorded from Node (V8) via
        // `Math.expm1` / `Math.atanh` on the same inputs. Bit-exact
        // comparison: -0.0 must stay -0.0 (hence to_bits, not ==).
        let expm1_cases: [(f64, f64); 20] = [
            (-10.0, -0.9999546000702375),
            (-5.0, -0.9932620530009145),
            (-2.0, -0.8646647167633873),
            (-1.0, -0.6321205588285577),
            (-0.5, -0.3934693402873666),
            (-0.1, -0.09516258196404043),
            (-0.0, -0.0),
            (0.0, 0.0),
            (1e-10, 1.00000000005e-10),
            (0.1, 0.10517091807564763),
            (0.25, 0.2840254166877415),
            (0.5, 0.6487212707001282),
            (0.75, 1.1170000166126748),
            (1.0, 1.718281828459045),
            (1.5, 3.481689070338065),
            (2.0, 6.38905609893065),
            (5.0, 147.4131591025766),
            (10.0, 22025.465794806718),
            (20.0, 485165194.4097903),
            (100.0, 2.6881171418161356e+43),
        ];
        let atanh_cases: [(f64, f64); 20] = [
            (-0.99, -2.6466524123622457),
            (-0.9, -1.4722194895832204),
            (-0.75, -0.9729550745276566),
            (-0.5, -0.5493061443340548),
            (-0.25, -0.25541281188299536),
            (-0.1, -0.10033534773107558),
            (-1e-3, -0.0010000003333335333),
            (-1e-10, -1e-10),
            (-0.0, -0.0),
            (0.0, 0.0),
            (1e-10, 1e-10),
            (1e-3, 0.0010000003333335333),
            (0.1, 0.10033534773107558),
            (0.25, 0.25541281188299536),
            (0.5, 0.5493061443340548),
            (0.75, 0.9729550745276566),
            (0.9, 1.4722194895832204),
            (0.99, 2.6466524123622457),
            (0.999, 3.8002011672501994),
            (0.9999999, 8.40562139102231),
        ];
        let mut expm1_match = 0;
        for (x, want) in expm1_cases {
            let got = js_expm1(x);
            if got.to_bits() == want.to_bits() {
                expm1_match += 1;
            } else {
                eprintln!("expm1({x}): got {got:?}, Node {want:?}");
            }
        }
        let mut atanh_match = 0;
        for (x, want) in atanh_cases {
            let got = js_atanh(x);
            if got.to_bits() == want.to_bits() {
                atanh_match += 1;
            } else {
                eprintln!("atanh({x}): got {got:?}, Node {want:?}");
            }
        }
        assert_eq!(expm1_match, 20, "expm1 Node-exact matches");
        assert_eq!(atanh_match, 20, "atanh Node-exact matches");
        // Special cases.
        assert_eq!(js_expm1(f64::INFINITY), f64::INFINITY);
        assert_eq!(js_expm1(f64::NEG_INFINITY), -1.0);
        assert!(js_expm1(f64::NAN).is_nan());
        assert_eq!(js_atanh(1.0), f64::INFINITY);
        assert_eq!(js_atanh(-1.0), f64::NEG_INFINITY);
        assert!(js_atanh(2.0).is_nan());
        assert!(js_atanh(-2.0).is_nan());
        assert!(js_atanh(f64::NAN).is_nan());
        assert_eq!(js_log1p(-1.0), f64::NEG_INFINITY);
        assert!(js_log1p(-2.0).is_nan());
        assert_eq!(js_log1p(f64::INFINITY), f64::INFINITY);
    }
}
