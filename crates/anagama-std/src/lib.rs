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
    if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) {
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
            let x = args[0];
            if x >= 0.0 {
                let f = x.floor();
                if x - f >= 0.5 { f + 1.0 } else { f }
            } else {
                let c = x.ceil();
                let r = if c - x > 0.5 { c - 1.0 } else { c };
                if r == 0.0 { -0.0 } else { r }
            }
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

/// ES2025 `Math.f16round`: round to the nearest IEEE half (binary16)
/// value, returned as an f64. Round-to-nearest, ties-to-even; values at
/// or above the 65520 overflow threshold become ±Infinity, and
/// half-subnormal results round on the 2^-24 grid.
pub fn js_f16round(x: f64) -> f64 {
    let bits = x.to_bits();
    let sign = bits & (1u64 << 63);
    let exp = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let with_sign = |b: u64| f64::from_bits(sign | b);
    if exp == 0x7FF {
        // ±Infinity keeps its value; NaN keeps only its sign.
        return if frac == 0 {
            x
        } else {
            with_sign(0x7FF8_0000_0000_0000)
        };
    }
    if exp == 0 {
        // f64 subnormal (and ±0): every magnitude is far below the
        // half min subnormal 2^-24, so it rounds to the signed zero.
        return with_sign(0);
    }
    let unbiased = exp - 1023;
    if unbiased > 15 {
        return with_sign(0x7FF0_0000_0000_0000);
    }
    let field = if unbiased >= -14 {
        // Normal half: 10 mantissa bits from the top of the 52.
        let mant = frac >> 42;
        let rem = frac & ((1u64 << 42) - 1);
        let half = 1u64 << 41;
        let mut field = (((unbiased + 15) as u64) << 10) | mant;
        if rem > half || (rem == half && (field & 1) == 1) {
            field += 1; // may carry into exponent 31 => Infinity
        }
        field
    } else {
        // Subnormal half: round the 53-bit significand onto the
        // 2^-24 grid (ties to even); 0x400 is the min normal.
        let m = (1u64 << 52) | frac;
        let shift = (28 - unbiased) as u32;
        round_shift_even(m, shift)
    };
    with_sign(half_field_to_f64_bits(field))
}

/// Round `v` right by `shift` bits, nearest with ties to even.
fn round_shift_even(v: u64, shift: u32) -> u64 {
    if shift == 0 {
        return v;
    }
    if shift >= 64 {
        // v < 2^53 here, so it lies below half of 2^shift.
        return 0;
    }
    let truncated = v >> shift;
    let rem = v & ((1u64 << shift) - 1);
    let half = 1u64 << (shift - 1);
    if rem > half || (rem == half && (truncated & 1) == 1) {
        truncated + 1
    } else {
        truncated
    }
}

/// Re-encode a binary16 field (sign excluded) as positive f64 bits.
fn half_field_to_f64_bits(field: u64) -> u64 {
    if field >= 0x7C00 {
        return 0x7FF0_0000_0000_0000;
    }
    let e = ((field >> 10) & 0x1F) as i32;
    let m = field & 0x3FF;
    let v = if e == 0 {
        (m as f64) * 2.0f64.powi(-24)
    } else {
        ((1024 + m) as f64) * 2.0f64.powi(e - 25)
    };
    v.to_bits()
}

/// Accumulator width in u64 words: covers the whole f64 exponent range
/// (2^-1074 .. 2^1024, ~2098 bits) plus carry headroom.
const SUM_ACC_WORDS: usize = 40;

/// ES2025 `Math.sumPrecise`: the exact sum of the values, rounded once
/// to the nearest f64 (ties to even). The accumulator is a fixed-point
/// superaccumulator in units of 2^-1074, so intermediate overflow or
/// cancellation (e.g. `1e308 + 1e308 - 1e308`) cannot drop bits. Empty
/// input is -0, matching Node; +Inf and -Inf together (or any NaN) is
/// NaN.
pub fn js_sum_precise<I: IntoIterator<Item = f64>>(values: I) -> f64 {
    let mut pos = [0u64; SUM_ACC_WORDS];
    let mut neg = [0u64; SUM_ACC_WORDS];
    // ±0 terms never enter the magnitude accumulator; IEEE addition
    // keeps their sign (-0 for empty or all-negative-zero input).
    let mut zero = -0.0f64;
    let mut saw_nonzero = false;
    let mut has_nan = false;
    let mut has_pos_inf = false;
    let mut has_neg_inf = false;
    for x in values {
        if x.is_nan() {
            has_nan = true;
        } else if x == f64::INFINITY {
            has_pos_inf = true;
        } else if x == f64::NEG_INFINITY {
            has_neg_inf = true;
        } else if x == 0.0 {
            zero += x;
        } else {
            saw_nonzero = true;
            let bits = x.to_bits();
            let exp = ((bits >> 52) & 0x7FF) as usize;
            let frac = bits & ((1u64 << 52) - 1);
            // Value = sig * 2^(shift - 1074): subnormals sit at 0,
            // normals at exp-1 (their exponent already carries the
            // implicit bit offset).
            let (sig, shift) = if exp == 0 {
                (frac, 0)
            } else {
                ((1u64 << 52) | frac, exp - 1)
            };
            if bits >> 63 == 0 {
                sum_acc_add(&mut pos, shift, sig);
            } else {
                sum_acc_add(&mut neg, shift, sig);
            }
        }
    }
    if has_nan || (has_pos_inf && has_neg_inf) {
        return f64::NAN;
    }
    if has_pos_inf {
        return f64::INFINITY;
    }
    if has_neg_inf {
        return f64::NEG_INFINITY;
    }
    match sum_acc_cmp(&pos, &neg) {
        std::cmp::Ordering::Greater => sum_acc_round(&sum_acc_sub(&pos, &neg)),
        std::cmp::Ordering::Less => -sum_acc_round(&sum_acc_sub(&neg, &pos)),
        std::cmp::Ordering::Equal => {
            if saw_nonzero {
                0.0 // exact cancellation of nonzero terms is +0
            } else {
                zero
            }
        }
    }
}

/// Add a 53-bit significand at bit position `shift` of the accumulator.
fn sum_acc_add(words: &mut [u64; SUM_ACC_WORDS], shift: usize, sig: u64) {
    let mut add = (sig as u128) << (shift % 64);
    let mut i = shift / 64;
    while add != 0 {
        let cur = words[i] as u128 + (add & 0xFFFF_FFFF_FFFF_FFFF);
        words[i] = cur as u64;
        add = (add >> 64) + (cur >> 64);
        i += 1;
    }
}

fn sum_acc_cmp(a: &[u64; SUM_ACC_WORDS], b: &[u64; SUM_ACC_WORDS]) -> std::cmp::Ordering {
    for i in (0..SUM_ACC_WORDS).rev() {
        match a[i].cmp(&b[i]) {
            std::cmp::Ordering::Equal => {}
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

fn sum_acc_sub(a: &[u64; SUM_ACC_WORDS], b: &[u64; SUM_ACC_WORDS]) -> [u64; SUM_ACC_WORDS] {
    let mut out = [0u64; SUM_ACC_WORDS];
    let mut borrow = 0u64;
    for i in 0..SUM_ACC_WORDS {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        out[i] = d2;
        borrow = b1 as u64 + b2 as u64;
    }
    out
}

/// Round the fixed-point magnitude (units of 2^-1074) to the nearest
/// f64, ties to even. Overflow yields +Infinity.
fn sum_acc_round(m: &[u64; SUM_ACC_WORDS]) -> f64 {
    let mut h = match (0..SUM_ACC_WORDS)
        .rev()
        .find(|&i| m[i] != 0)
        .map(|i| i * 64 + 63 - m[i].leading_zeros() as usize)
    {
        Some(h) => h,
        None => return 0.0,
    };
    if h <= 51 {
        // Half-subnormal range: the magnitude is exactly the fraction.
        return f64::from_bits(m[0]);
    }
    let shift = h - 52;
    let wi = shift / 64;
    let off = shift % 64;
    let mut top = m[wi] >> off;
    if off != 0 && wi + 1 < SUM_ACC_WORDS {
        top |= m[wi + 1] << (64 - off);
    }
    top &= (1u64 << 53) - 1;
    // Round bit (bit shift-1) and sticky (any lower bit set).
    let (round_bit, sticky) = if off == 0 {
        if wi == 0 {
            (0, false)
        } else {
            ((m[wi - 1] >> 63) & 1, m[..wi - 1].iter().any(|&w| w != 0))
        }
    } else {
        let rb = (m[wi] >> (off - 1)) & 1;
        let low_mask = (1u64 << (off - 1)) - 1;
        let sticky = (m[wi] & low_mask) != 0 || m[..wi].iter().any(|&w| w != 0);
        (rb, sticky)
    };
    if round_bit == 1 && (sticky || (top & 1) == 1) {
        top += 1;
        if top == (1u64 << 53) {
            top >>= 1;
            h += 1;
        }
    }
    let biased = h - 51;
    if biased >= 0x7FF {
        return f64::INFINITY;
    }
    f64::from_bits(((biased as u64) << 52) | (top & ((1u64 << 52) - 1)))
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

// fdlibm `log`, `log10` and `log2` (V8 `base/ieee754.cc`). Node 26 rounds
// these through the fdlibm code, not the platform libm, so `Math.log10` and
// `Math.log2` are reproduced from the same source; `js_log1p` above is the
// matching fdlibm `log1p`.

// Shared by the fdlibm log kernel and log2's `k_log1p`.
#[allow(clippy::excessive_precision)] // fdlibm constants kept verbatim
const LG1: f64 = 6.666666666666735130e-01;
#[allow(clippy::excessive_precision)]
const LG2: f64 = 3.999999999940941908e-01;
#[allow(clippy::excessive_precision)]
const LG3: f64 = 2.857142874366239149e-01;
#[allow(clippy::excessive_precision)]
const LG4: f64 = 2.222219843214978396e-01;
#[allow(clippy::excessive_precision)]
const LG5: f64 = 1.818357216161805012e-01;
#[allow(clippy::excessive_precision)]
const LG6: f64 = 1.531383769920937332e-01;
#[allow(clippy::excessive_precision)]
const LG7: f64 = 1.479819860511658591e-01;

/// fdlibm `log` kernel: the natural log Node's `Math.log` rounds.
#[allow(clippy::excessive_precision)] // fdlibm constants kept verbatim
fn log_fdlibm(x: f64) -> f64 {
    const LN2_HI: f64 = 6.93147180369123816490e-01;
    const LN2_LO: f64 = 1.90821492927058770002e-10;
    const TWO54: f64 = 1.80143985094819840000e+16;

    let mut x = x;
    let mut hx = high_word(x) as i32;
    let lx = low_word(x);
    let mut k = 0i32;
    if hx < 0x00100000 {
        // x < 2**-1022
        if ((hx & 0x7FFF_FFFF) | lx as i32) == 0 {
            return f64::NEG_INFINITY; // log(+-0) = -inf
        }
        if hx < 0 {
            return f64::NAN; // log(-#) = NaN
        }
        k -= 54;
        x *= TWO54; // subnormal: scale up
        hx = high_word(x) as i32;
    }
    if hx >= 0x7FF00000 {
        return x + x;
    }
    k += (hx >> 20) - 1023;
    hx &= 0x000F_FFFF;
    let i = (hx + 0x95F64) & 0x100000;
    x = with_high_word(x, (hx | (i ^ 0x3FF00000)) as u32); // normalize x or x/2
    k += i >> 20;
    let f = x - 1.0;
    if (0x000F_FFFF & (2 + hx)) < 3 {
        // -2**-20 <= f < 2**-20
        if f == 0.0 {
            if k == 0 {
                return 0.0;
            }
            let dk = k as f64;
            return dk * LN2_HI + dk * LN2_LO;
        }
        let r = f * f * (0.5 - 0.33333333333333333 * f);
        return if k == 0 {
            f - r
        } else {
            let dk = k as f64;
            dk * LN2_HI - ((r - dk * LN2_LO) - f)
        };
    }
    let s = f / (2.0 + f);
    let dk = k as f64;
    let z = s * s;
    let mut i = hx - 0x6147A;
    let w = z * z;
    let j = 0x6B851 - hx;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    i |= j;
    let r = t2 + t1;
    if i > 0 {
        let hfsq = 0.5 * f * f;
        if k == 0 {
            f - (hfsq - s * (hfsq + r))
        } else {
            dk * LN2_HI - ((hfsq - (s * (hfsq + r) + dk * LN2_LO)) - f)
        }
    } else if k == 0 {
        f - s * (f - r)
    } else {
        dk * LN2_HI - ((s * (f - r) - dk * LN2_LO) - f)
    }
}

/// fdlibm `log10` (V8 `base/ieee754.cc`): Node-exact `Math.log10`.
#[allow(clippy::excessive_precision)] // fdlibm constants kept verbatim
pub fn js_log10(x: f64) -> f64 {
    const TWO54: f64 = 1.80143985094819840000e+16;
    #[allow(clippy::approx_constant)] // fdlibm's constant, not LOG10_E
    const IVLN10: f64 = 4.34294481903251816668e-01;
    const LOG10_2HI: f64 = 3.01029995663611771306e-01;
    const LOG10_2LO: f64 = 3.69423907715893078616e-13;

    let mut x = x;
    let mut hx = high_word(x) as i32;
    let mut lx = low_word(x);
    let mut k = 0i32;
    if hx < 0x00100000 {
        // x < 2**-1022
        if ((hx & 0x7FFF_FFFF) | lx as i32) == 0 {
            return f64::NEG_INFINITY; // log(+-0) = -inf
        }
        if hx < 0 {
            return f64::NAN; // log(-#) = NaN
        }
        k -= 54;
        x *= TWO54; // subnormal: scale up
        hx = high_word(x) as i32;
        lx = low_word(x);
    }
    if hx >= 0x7FF00000 {
        return x + x;
    }
    if hx == 0x3FF00000 && lx == 0 {
        return 0.0; // log(1) = +0
    }
    k += (hx >> 20) - 1023;
    let i = i32::from(k < 0);
    hx = (hx & 0x000F_FFFF) | ((0x3FF - i) << 20);
    let y = (k + i) as f64;
    x = f64::from_bits(((hx as u32 as u64) << 32) | lx as u64);
    let z = y * LOG10_2LO + IVLN10 * log_fdlibm(x);
    z + y * LOG10_2HI
}

/// fdlibm `k_log1p`: the polynomial shared by `log1p` and `log2`.
fn k_log1p(f: f64) -> f64 {
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (LG2 + w * (LG4 + w * LG6));
    let t2 = z * (LG1 + w * (LG3 + w * (LG5 + w * LG7)));
    let r = t2 + t1;
    s * (0.5 * f * f + r)
}

/// fdlibm `log2` (V8 `base/ieee754.cc`): Node-exact `Math.log2`.
#[allow(clippy::excessive_precision)] // fdlibm constants kept verbatim
pub fn js_log2(x: f64) -> f64 {
    const TWO54: f64 = 1.80143985094819840000e+16;
    const IVLN2HI: f64 = 1.44269504072144627571e+00;
    const IVLN2LO: f64 = 1.67517131648865118353e-10;

    let mut x = x;
    let mut hx = high_word(x) as i32;
    let lx = low_word(x);
    let mut k = 0i32;
    if hx < 0x00100000 {
        // x < 2**-1022
        if ((hx & 0x7FFF_FFFF) | lx as i32) == 0 {
            return f64::NEG_INFINITY; // log(+-0) = -inf
        }
        if hx < 0 {
            return f64::NAN; // log(-#) = NaN
        }
        k -= 54;
        x *= TWO54; // subnormal: scale up
        hx = high_word(x) as i32;
    }
    if hx >= 0x7FF00000 {
        return x + x;
    }
    if hx == 0x3FF00000 && lx == 0 {
        return 0.0; // log(1) = +0
    }
    k += (hx >> 20) - 1023;
    hx &= 0x000F_FFFF;
    let i = (hx + 0x95F64) & 0x100000;
    x = with_high_word(x, (hx | (i ^ 0x3FF00000)) as u32); // normalize x or x/2
    k += i >> 20;
    let y = k as f64;
    let f = x - 1.0;
    let hfsq = 0.5 * f * f;
    let r = k_log1p(f);
    let mut hi = f - hfsq;
    hi = f64::from_bits(hi.to_bits() & 0xFFFF_FFFF_0000_0000); // low word = 0
    let lo = (f - hi) - hfsq + r;
    let val_hi = hi * IVLN2HI;
    let mut val_lo = (lo + hi) * IVLN2LO + lo * IVLN2HI;
    let w = y + val_hi;
    val_lo += (y - w) + val_hi;
    val_lo + w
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
        assert!(eval(IntrinsicKind::Pow, &[-1.0, f64::INFINITY]).is_nan());
        assert!(eval(IntrinsicKind::Pow, &[1.0, f64::NEG_INFINITY]).is_nan());
        assert_eq!(eval(IntrinsicKind::Round, &[2.5]), 3.0);
        assert_eq!(eval(IntrinsicKind::Round, &[-2.5]), -2.0);
        assert_eq!(eval(IntrinsicKind::Round, &[-0.5]), -0.0);
        assert_eq!(eval(IntrinsicKind::Round, &[0.49999999999999994]), 0.0);
        assert_eq!(
            eval(IntrinsicKind::Round, &[-0.49999999999999994]).to_bits(),
            (-0.0f64).to_bits()
        );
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

    #[test]
    fn log_family_node_exact() {
        // Inputs and expected bits recorded from Node 26 (`Math.log1p`,
        // `Math.log10`, `Math.log2`), whose V8 rounds these through the
        // fdlibm ports above. The u64::MAX sentinel means the result is NaN.
        // Values span +/-0, subnormals, huge/tiny magnitudes, 1e-300..1e300
        // and the region around 1 where last-ulp differences cluster. The
        // baseline counts use the platform libm methods the D0 builtins
        // dispatched to before this batch.
        #[rustfmt::skip]
        const LOG_TABLE: [(f64, u64, u64, u64); 200] = [
            (0.0, 0x0000000000000000, 0xFFF0000000000000, 0xFFF0000000000000),
            (-0.0, 0x8000000000000000, 0xFFF0000000000000, 0xFFF0000000000000),
            (5e-324, 0x0000000000000001, 0xC07434E6420F4374, 0xC090C80000000000),
            (-5e-324, 0x8000000000000001, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1e-323, 0x0000000000000002, 0xC07430153D3B1B95, 0xC090C40000000000),
            (-1e-323, 0x8000000000000002, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (2.5e-323, 0x0000000000000005, 0xC07429B746E36B52, 0xC090BEB6587B432E),
            (-2.5e-323, 0x8000000000000005, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1e-320, 0x00000000000007E8, 0xC07400000511DF19, 0xC0909C116A21E20A),
            (-1e-320, 0x80000000000007E8, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1e-310, 0x000012688B70E62B, 0xC073600000000000, 0xC0901730DABCA5F6),
            (-1e-310, 0x800012688B70E62B, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (2.2250738585072014e-308, 0x0010000000000000, 0xC0733A7146F72A42, 0xC08FF00000000000),
            (-2.2250738585072014e-308, 0x8010000000000000, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1e-300, 0x01A56E1FC2F8F359, 0xC072C00000000000, 0xC08F24A09F1A8B89),
            (1e-275, 0x06D62884F31E93FF, 0xC071300000000000, 0xC08C8C3DE72DAA93),
            (1e-250, 0x0C06E93F5DA2824C, 0xC06F400000000000, 0xC089F3DB2F40C99D),
            (1e-225, 0x1137B08617A104EE, 0xC06C200000000000, 0xC0875B787753E8A7),
            (1e-200, 0x16687E92154EF7AC, 0xC069000000000000, 0xC084C315BF6707B1),
            (1e-175, 0x1B99539E3A40DFB8, 0xC065E00000000000, 0xC0822AB3077A26BB),
            (1e-150, 0x20CA2FE76A3F9475, 0xC062C00000000000, 0xC07F24A09F1A8B89),
            (1e-125, 0x25FB13AC9AAF4C0F, 0xC05F400000000000, 0xC079F3DB2F40C99D),
            (1e-100, 0x2B2BFF2EE48E0530, 0xC059000000000000, 0xC074C315BF6707B1),
            (1e-75, 0x305CF2B1970E7258, 0xC052C00000000000, 0xC06F24A09F1A8B89),
            (1e-50, 0x358DEE7A4AD4B81F, 0xC049000000000000, 0xC064C315BF6707B1),
            (1e-25, 0x3ABEF2D0F5DA7DD9, 0xC039000000000000, 0xC054C315BF6707B1),
            (1.0, 0x3FE62E42FEFA39EF, 0x0000000000000000, 0x0000000000000000),
            (1e+25, 0x404CC845B54B54F2, 0x4039000000000000, 0x4054C315BF6707B1),
            (1e+50, 0x405CC845B54B54F2, 0x4049000000000000, 0x4064C315BF6707B1),
            (1e+75, 0x4065963447F87FB5, 0x4052C00000000000, 0x406F24A09F1A8B89),
            (1e+100, 0x406CC845B54B54F2, 0x4059000000000000, 0x4074C315BF6707B1),
            (1e+125, 0x4071FD2B914F1517, 0x405F400000000000, 0x4079F3DB2F40C99D),
            (1e+150, 0x4075963447F87FB5, 0x4062C00000000000, 0x407F24A09F1A8B89),
            (1e+175, 0x40792F3CFEA1EA53, 0x4065E00000000000, 0x40822AB3077A26BB),
            (1e+200, 0x407CC845B54B54F2, 0x4069000000000000, 0x4084C315BF6707B1),
            (1e+225, 0x408030A735FA5FC8, 0x406C200000000000, 0x40875B787753E8A7),
            (1e+250, 0x4081FD2B914F1517, 0x406F400000000000, 0x4089F3DB2F40C99D),
            (1e+275, 0x4083C9AFECA3CA66, 0x4071300000000000, 0x408C8C3DE72DAA93),
            (1e+300, 0x4085963447F87FB5, 0x4072C00000000000, 0x408F24A09F1A8B89),
            (5e-324, 0x0000000000000001, 0xC07434E6420F4374, 0xC090C80000000000),
            (2.2250738585072014e-308, 0x0010000000000000, 0xC0733A7146F72A42, 0xC08FF00000000000),
            (9.332636185032189e-302, 0x0170000000000000, 0xC072D07ADCBBBD23, 0xC08F400000000000),
            (3.054936363499605e-151, 0x20B0000000000000, 0xC062D07ADCBBBD23, 0xC07F400000000000),
            (7.888609052210118e-31, 0x39B0000000000000, 0xC03E1A5E2DF92E9E, 0xC059000000000000),
            (1.1102230246251565e-16, 0x3CA0000000000000, 0xC02FE8BFFD88220E, 0xC04A800000000000),
            (0.5, 0x3FD9F323ECBF984C, 0xBFD34413509F79FF, 0xBFF0000000000000),
            (1.0, 0x3FE62E42FEFA39EF, 0x0000000000000000, 0x0000000000000000),
            (2.0, 0x3FF193EA7AAD030A, 0x3FD34413509F79FF, 0x3FF0000000000000),
            (4.0, 0x3FF9C041F7ED8D33, 0x3FE34413509F79FF, 0x4000000000000000),
            (1024.0, 0x401BBAD39EBE1CC1, 0x4008151824C7587F, 0x4024000000000000),
            (4503599627370496.0, 0x404205966F2B4F12, 0x402F4E9F6303263E, 0x404A000000000000),
            (1.2676506002282294e+30, 0x4051542457337D43, 0x403E1A5E2DF92E9E, 0x4059000000000000),
            (3.273390607896142e+150, 0x4075A92D6D005C94, 0x4062D07ADCBBBD23, 0x407F400000000000),
            (8.98846567431158e+307, 0x408628B76E3A7B61, 0x40733F424BCB5220, 0x408FF80000000000),
            (2.0769322043867094e-128, 0x256CCB11713E403A, 0xC05FEBAF5A4AAB0E, 0xC07A826FFE2FF870),
            (3.380306677163709e-123, 0x2681E0673C2DECBD, 0xC05E9E25954CD852, 0xC0796D70A571EE4C),
            (5.501611081740457e-118, 0x2796329D232DE199, 0xC05D509BD04F0595, 0xC07858714CB3E428),
            (8.954135640771486e-113, 0x28AB9037D955CA2E, 0xC05C03120B5132D8, 0xC0774371F3F5DA04),
            (1.4573284785512322e-107, 0x29C11CECE8B5D57F, 0xC05AB5884653601C, 0xC0762E729B37CFE0),
            (2.371871925555801e-102, 0x2AD53FE28DF496F2, 0xC05967FE81558D5F, 0xC07519734279C5BC),
            (3.860335205164256e-97, 0x2BEA62D11883DD7F, 0xC0581A74BC57BAA2, 0xC0740473E9BBBB98),
            (6.282880511239462e-92, 0x2D0061CC1B09E660, 0xC056CCEAF759E7E6, 0xC072EF7490FDB174),
            (1.0225689071173035e-86, 0x2E1457862D6588F2, 0xC0557F61325C1529, 0xC071DA75383FA751),
            (1.664279891894355e-81, 0x2F29424A1FCF52E8, 0xC05431D76D5E426C, 0xC070C575DF819D2D),
            (2.7086952666810816e-76, 0x303F5D530B4F5EDD, 0xC052E44DA8606FB0, 0xC06F60ED0D872611),
            (4.408531331463226e-71, 0x31537916A222F236, 0xC05196C3E3629CF3, 0xC06D36EE5C0B11CA),
            (7.17509597316441e-66, 0x32682E16284F5EC4, 0xC050493A1E64CA36, 0xC06B0CEFAA8EFD82),
            (1.1677812485237086e-60, 0x337E065B82DD95A0, 0xC04DF760B2CDEEF3, 0xC068E2F0F912E93A),
            (1.9006199352650016e-55, 0x3492A42764857B19, 0xC04B5C4D28D2497A, 0xC066B8F24796D4F2),
            (3.0933500113085605e-50, 0x35A725AE6E7B9D34, 0xC048C1399ED6A401, 0xC0648EF3961AC0AA),
            (5.0345753587649823e-45, 0x36BCBE0A45F75EB1, 0xC046262614DAFE87, 0xC06264F4E49EAC62),
            (8.194012623990515e-40, 0x37D1D8508FA8246A, 0xC0438B128ADF590E, 0xC0603AF63322981B),
            (1.3336148155022614e-34, 0x38E62891F06B3450, 0xC040EFFF00E3B395, 0xC05C21EF034D07A6),
            (2.1705220113036395e-29, 0x39FB83BF23A9A9EB, 0xC03CA9D6EDD01C37, 0xC057CDF1A054DF16),
            (3.532628572200807e-24, 0x3B11152EAEB73C08, 0xC03773AFD9D8D144, 0xC05379F43D5CB686),
            (5.74952226429356e-19, 0x3C2536452EE2F75C, 0xC0323D88C5E18651, 0xC04E4BEDB4C91BED),
            (9.357622968840175e-14, 0x3D3A56E0C2AC7E1A, 0xC02A0EC363D476BD, 0xC045A3F2EED8CACE),
            (1.522997974471263e-8, 0x3E505A628A52C72B, 0xC01F44EA77CBC1B0, 0xC039F7F051D0F35E),
            (0.0024787521766663585, 0x3F6447E35674B30E, 0xC004D89C4FDD2BCB, 0xC0214FF58BE0A23F),
            (403.4287934927351, 0x40180288FC6ACE96, 0x4004D89C4FDD2BCB, 0x40214FF58BE0A23F),
            (65659969.13733051, 0x403200000041698A, 0x401F44EA77CBC1B0, 0x4039F7F051D0F35E),
            (10686474581524.463, 0x403E00000000001A, 0x402A0EC363D476BD, 0x4045A3F2EED8CACE),
            (1739274941520501000.0, 0x4045000000000000, 0x40323D88C5E18651, 0x404E4BEDB4C91BED),
            (2.830753303274694e+23, 0x404B000000000000, 0x403773AFD9D8D144, 0x405379F43D5CB686),
            (4.607186634331292e+28, 0x4050800000000000, 0x403CA9D6EDD01C37, 0x4057CDF1A054DF16),
            (7.49841699699012e+33, 0x4053800000000000, 0x4040EFFF00E3B395, 0x405C21EF034D07A6),
            (1.2204032943178408e+39, 0x4056800000000000, 0x40438B128ADF590E, 0x40603AF63322981B),
            (1.9862648361376543e+44, 0x4059800000000000, 0x4046262614DAFE87, 0x406264F4E49EAC62),
            (3.2327411910848595e+49, 0x405C800000000000, 0x4048C1399ED6A401, 0x40648EF3961AC0AA),
            (5.261441182666386e+54, 0x405F800000000000, 0x404B5C4D28D2497A, 0x4066B8F24796D4F2),
            (8.56324762248225e+59, 0x4061400000000000, 0x404DF760B2CDEEF3, 0x4068E2F0F912E93A),
            (1.3937095806663797e+65, 0x4062C00000000000, 0x4050493A1E64CA36, 0x406B0CEFAA8EFD82),
            (2.2683291210002406e+70, 0x4064400000000000, 0x405196C3E3629CF3, 0x406D36EE5C0B11CA),
            (3.691814329580466e+75, 0x4065C00000000000, 0x4052E44DA8606FB0, 0x406F60ED0D872611),
            (6.008604711685586e+80, 0x4067400000000000, 0x405431D76D5E426C, 0x4070C575DF819D2D),
            (9.779292065696317e+85, 0x4068C00000000000, 0x40557F61325C1529, 0x4071DA75383FA751),
            (1.5916266403779241e+91, 0x406A400000000000, 0x4056CCEAF759E7E6, 0x4072EF7490FDB174),
            (2.5904486187163903e+96, 0x406BC00000000000, 0x40581A74BC57BAA2, 0x40740473E9BBBB98),
            (4.216079246208329e+101, 0x406D400000000000, 0x405967FE81558D5F, 0x407519734279C5BC),
            (6.861870983226278e+106, 0x406EC00000000000, 0x405AB5884653601C, 0x40762E729B37CFE0),
            (1.1168023806191083e+112, 0x4070200000000000, 0x405C03120B5132D8, 0x40774371F3F5DA04),
            (1.8176493851391001e+117, 0x4070E00000000000, 0x405D509BD04F0595, 0x407858714CB3E428),
            (2.9583114655119493e+122, 0x4071A00000000000, 0x405E9E25954CD852, 0x40796D70A571EE4C),
            (4.814793655218451e+127, 0x4072600000000000, 0x405FEBAF5A4AAB0E, 0x407A826FFE2FF870),
            (1.0, 0x3FE62E42FEFA39EF, 0x0000000000000000, 0x0000000000000000),
            (0.9999999999999999, 0x3FE62E42FEFA39EF, 0xBC8BCB7B1526E50E, 0xBCA71547652B82FE),
            (1.0000000000000002, 0x3FE62E42FEFA39F0, 0x3C9BCB7B1526E50D, 0x3CB71547652B82FD),
            (0.9999999999999997, 0x3FE62E42FEFA39EE, 0xBCA4D89C4FDD2BCB, 0xBCC14FF58BE0A23F),
            (1.000000000000001, 0x3FE62E42FEFA39F4, 0x3CC15F2CED384F26, 0x3CDCDA993E7663B9),
            (0.999999999999999, 0x3FE62E42FEFA39EB, 0xBCBF44EA77CBC1B5, 0xBCD9F7F051D0F362),
            (1.0000000001, 0x3FE62E42FF011927, 0x3DC7E026E7233B79, 0x3DE3D40846F44141),
            (0.9999999999, 0x3FE62E42FEF35AB7, 0xBDC7E026E72D7C9F, 0xBDE3D40846FCC564),
            (1.00000001, 0x3FE62E4301A96BCB, 0x3E32A71E473B7BF2, 0x3E4EFB4CBE206B09),
            (0.99999999, 0x3FE62E42FC4B0813, 0xBE32A71E4DD60D1A, 0xBE4EFB4CC918639F),
            (1.00001, 0x3FE62E4D7B534694, 0x3ED2372D9CEC2B3C, 0x3EEE415F0D4C3BE2),
            (0.99999, 0x3FE62E38829DBDAF, 0xBED237398CFEAFE5, 0xBEEE4172E152F604),
            (1.001, 0x3FE6325B4F58D14E, 0x3F3C729C93DDD23A, 0x3F57A013FACA698F),
            (0.999, 0x3FE62A2A2863E471, 0xBF3C79E5DBF022B6, 0xBF57A6210FFB7151),
            (1.1, 0x3FE7BDF362E9666E, 0x3FA5316C0A18ADD6, 0x3FC199B728CB9D0C),
            (0.9, 0x3FE48A11293D785C, 0xBFA76D869B02A02E, 0xBFC374D65D9E608D),
            (1.25, 0x3FE9F323ECBF984C, 0x3FB8CF183886480D, 0x3FD49A784BCD1B8B),
            (0.75, 0x3FE1E85F5E7040D0, 0xBFBFFBFC2BBC7802, 0xBFDA8FF971810A5E),
            (1.5, 0x3FED5240F0E0E078, 0x3FC68A288B60B7FC, 0x3FE2B803473F7AD1),
            (0.5, 0x3FD9F323ECBF984C, 0xBFD34413509F79FF, 0xBFF0000000000000),
            (1.75, 0x3FF02F84700434A8, 0x3FCF1BDEEB654900, 0x3FE9D5D9FD5010B3),
            (0.25, 0x3FCC8FF7C79A9A22, 0xBFE34413509F79FF, 0xC000000000000000),
            (1.9, 0x3FF1090E20315212, 0x3FD1D71957EF0441, 0x3FEDA1C9885A0C3C),
            (0.09999999999999998, 0x3FB8663F793C46C5, 0xBFF0000000000000, 0xC00A934F0979A372),
            (1.99, 0x3FF1863D63312C2C, 0x3FD32068A75F4685, 0x3FEFC4C24CD4EBAE),
            (0.010000000000000009, 0x3F8460D6CCCA367C, 0xBFFFFFFFFFFFFFFE, 0xC01A934F0979A370),
            (1.9999999999999998, 0x3FF193EA7AAD030A, 0x3FD34413509F79FE, 0x3FEFFFFFFFFFFFFF),
            (2.220446049250313e-16, 0x3CAFFFFFFFFFFFFF, 0xC02F4E9F6303263E, 0xC04A000000000000),
            (2.0, 0x3FF193EA7AAD030A, 0x3FD34413509F79FF, 0x3FF0000000000000),
            (-2.220446049250313e-16, 0xBCB0000000000000, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (2.0000000000000004, 0x3FF193EA7AAD030B, 0x3FD34413509F7A01, 0x3FF0000000000001),
            (-4.440892098500626e-16, 0xBCC0000000000001, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (3.0, 0x3FF62E42FEFA39EF, 0x3FDE8927964FD5FD, 0x3FF95C01A39FBD68),
            (-0.9999999999999998, 0xC04205966F2B4F12, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-0.5, 0xBFE62E42FEFA39EF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-0.1, 0xBFBAF8E8210A415E, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-0.9, 0xC0026BB1BBB55516, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-0.99, 0xC0126BB1BBB55514, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1e-10, 0xBDDB7CDFD9DDA4E3, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1e-16, 0xBC9CD2B297D889BC, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-0.9999999999999999, 0xC0425E4F7B2737FA, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.0, 0xFFF0000000000000, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.0000000000000002, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-2.0, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1e+300, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (f64::NEG_INFINITY, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1e+308, 0x40862991D5D62A5E, 0x4073400000000000, 0x408FF93B176658A4),
            (1.7976931348623157e+308, 0x40862E42FEFA39EF, 0x40734413509F79FF, 0x4090000000000000),
            (1e-308, 0x000730D67819E8D2, 0xC073400000000000, 0xC08FF93B176658A4),
            (5e-324, 0x0000000000000001, 0xC07434E6420F4374, 0xC090C80000000000),
            (f64::INFINITY, 0x7FF0000000000000, 0x7FF0000000000000, 0x7FF0000000000000),
            (2.6819675066061765e+82, 0x4067B98D8B35F620, 0x40549B6BC8475021, 0x40711D246FA61A64),
            (9.729888568797887e+287, 0x4084B8EFDEC7098F, 0x4071FFCF4A31BC5E, 0x408DE56802C2B468),
            (-2.063605920436257e+184, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.3355948494540643e-28, 0xBA2529D0FCFBEDBF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-2.8497155172715373e-112, 0xA8C5EE39B55A53B8, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (7.429723506178435e-181, 0x1A88A9EEF918A8B4, 0xC0668420FDF60021, 0xC082B30162C2B508),
            (6.081365473860448e+220, 0x407FC5FBB2B1FD8C, 0x406B9916897BC9A2, 0x4086EB6DB957BE0D),
            (2.133488744255253e-250, 0x0C1870B843E1465F, 0xC06F357817807535, 0xC089EB1C48027AB6),
            (5.978673382662165e-239, 0x0E78EA8A761DC0DE, 0xC06DC7260DA18564, 0xC088BAE34E58FFD9),
            (2.0433345194475814e-237, 0x0ECA9C7DF5E7493F, 0xC06D9611B2F4B14A, 0xC0889220D5F34171),
            (-2.133024593622813e-285, 0x84D44CBFA536E9DE, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1.4040807569850838e+278, 0x408403AA102E5D19, 0x4071625BB7CE2E15, 0x408CDFE2954819B6),
            (-3.1081579702689624e-59, 0xB3C8F91C318EC249, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.6137275515496142e+83, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-3.0791582973542164e+276, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.768421418717136e-93, 0xACAD82A683D0D79A, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-3.514089862759103e-13, 0xBD58BA6BE8A46808, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-2.342008059804632e+295, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (4.1121579901672105e-171, 0x1C8FC87E558F2D7E, 0xC0654C598A4EBAE8, 0xC081B014167ECDA4),
            (-3.520161811119385e-57, 0xB43618AE935F84DF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (3.8185733815385126e-177, 0x1B4EF29D66BB3273, 0xC0660D6110DBD064, 0xC0825062CB27433B),
            (2.158496829585006e-162, 0x1E5F13297B73EBB4, 0xC064354EA1B107BD, 0xC080C856AE2C8998),
            (-2.483986879672708e+32, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-2.1180482544160036e+211, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1.0813180779973087e+296, 0x40854D259E42E829, 0x4072808B12C9896B, 0x408EBB3A61E7BF06),
            (-8.677014285873169e-162, 0x9E7F3ACE5DFE0DFD, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (5.626406288428015e-210, 0x147D987D493F1344, 0xC06A27FE1B5E9BA4, 0xC085B8E6C80498EB),
            (-260933565.53838658, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-2.0723892291641687e+232, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1.414213096940436e-208, 0x14C73F29976EB1B8, 0xC069FB2EFB789469, 0xC08593B037F28F04),
            (4.342603203308113e+204, 0x407D732221BCB652, 0x4069946872FFCA92, 0x40853E55CB34F0BB),
            (-1.782479159165501e-215, 0x9358942EBA7F8CC0, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (2.0806335331014635e-43, 0x37128F53B9E359CF, 0xC04557455DE5CDEE, 0xC061B925F8B6F94B),
            (-6.656763650282086e-263, 0x8980C4E2B28541EC, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (9.138083938164764e+65, 0x4062FC2CE81CA570, 0x40507D7EA691CE51, 0x406B63C03FAC960A),
            (-1.1193990099901575e-58, 0xB3E67C2CF01B81BD, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.4057656416700457e-281, 0x85A054CB681719B7, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-1.3160602361619154e+227, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (-3.571797418730903e-103, 0xAAA99987AABF9C2B, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (5.617132313319277e+300, 0x4085A402C35A2D5F, 0x4072CBFE0313E8B5, 0x408F388BCD1475D9),
            (-1.5773104490009117e-268, 0x8854D5054C7BF39F, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (1.3848093790745985e+246, 0x4081B6178AE30432, 0x406EC48644503FF7, 0x40898D4FDE92B749),
            (-6.570516469241484e-64, 0xB2D14C84F371A5A4, 0xFFFF_FFFF_FFFF_FFFF, 0xFFFF_FFFF_FFFF_FFFF),
            (0.003608000181776521, 0x3F6D80E853E3582D, 0xC0038AB7D5AAFB32, 0xC0203AAADE579914),
            (1.6614036128524347e-40, 0x37ACF21B94171B6C, 0xC043E3C778636E18, 0xC06084A18E59EE66),
        ];

        let matches = |got: f64, want: u64| {
            if want == u64::MAX {
                got.is_nan()
            } else {
                got.to_bits() == want
            }
        };
        let (mut base1, mut base10, mut base2) = (0, 0, 0);
        let (mut m1, mut m10, mut m2) = (0, 0, 0);
        for &(x, e1, e10, e2) in &LOG_TABLE {
            if matches(x.ln_1p(), e1) {
                base1 += 1;
            }
            if matches(x.log10(), e10) {
                base10 += 1;
            }
            if matches(x.log2(), e2) {
                base2 += 1;
            }
            let g1 = js_log1p(x);
            let g10 = js_log10(x);
            let g2 = js_log2(x);
            if matches(g1, e1) {
                m1 += 1;
            } else {
                eprintln!(
                    "log1p({x:?}) = {g1:?} ({:016x}), Node {e1:016x}",
                    g1.to_bits()
                );
            }
            if matches(g10, e10) {
                m10 += 1;
            } else {
                eprintln!(
                    "log10({x:?}) = {g10:?} ({:016x}), Node {e10:016x}",
                    g10.to_bits()
                );
            }
            if matches(g2, e2) {
                m2 += 1;
            } else {
                eprintln!(
                    "log2({x:?}) = {g2:?} ({:016x}), Node {e2:016x}",
                    g2.to_bits()
                );
            }
        }
        eprintln!("log1p {base1}/200 -> {m1}/200");
        eprintln!("log10 {base10}/200 -> {m10}/200");
        eprintln!("log2 {base2}/200 -> {m2}/200");
        assert_eq!(m1, 200, "log1p Node-exact matches");
        assert_eq!(m10, 200, "log10 Node-exact matches");
        assert_eq!(m2, 200, "log2 Node-exact matches");
    }

    #[test]
    fn f16round_node_exact() {
        // Inputs recorded from Node 26 (`Math.f16round`) and compared
        // bit for bit: round to nearest binary16, ties to even. The
        // table spans ±0, normals, subnormals, the 2^-24 grid, the
        // 65504/65520 overflow boundary, ties, and random in-range
        // values. NaN/Infinity specials are checked after the table.
        #[rustfmt::skip]
        const F16_TABLE: [(f64, u64); 64] = [
            (0.0, 0x0000000000000000),
            (-0.0, 0x8000000000000000),
            (1.0, 0x3ff0000000000000),
            (-1.0, 0xbff0000000000000),
            (1.0000001, 0x3ff0000000000000),
            (65504.0, 0x40effc0000000000),
            (65519.999, 0x40effc0000000000),
            (65520.0, 0x7ff0000000000000),
            (65535.0, 0x7ff0000000000000),
            (65536.0, 0x7ff0000000000000),
            (10000000000.0, 0x7ff0000000000000),
            (5.96e-8, 0x3e70000000000000),
            (2.98e-8, 0x0000000000000000),
            (1e-8, 0x0000000000000000),
            (1e-7, 0x3e80000000000000),
            (0.000061, 0x3f0ff80000000000),
            (0.00006097555160522461, 0x3f0ff80000000000),
            (0.5, 0x3fe0000000000000),
            (0.3333333333333333, 0x3fd5540000000000),
            (2049.0, 0x40a0000000000000),
            (2053.0, 0x40a0080000000000),
            (2054.0, 0x40a00c0000000000),
            (0.1, 0x3fb9980000000000),
            (-0.1, 0xbfb9980000000000),
            (2.9802322387695312e-8, 0x0000000000000000),
            (5.960464477539063e-8, 0x3e70000000000000),
            (8.940696716308594e-8, 0x3e80000000000000),
            (0.00006103515625, 0x3f10000000000000),
            (0.000030517578125, 0x3f00000000000000),
            (0.0000152587890625, 0x3ef0000000000000),
            (1023.5, 0x408ffc0000000000),
            (1024.5, 0x4090000000000000),
            (2048.5, 0x40a0000000000000),
            (2047.5, 0x40a0000000000000),
            (0.0021057862964514833, 0x3f61400000000000),
            (-191.72916132319335, 0xc067f80000000000),
            (-17980.60424122749, 0xc0d1900000000000),
            (-0.3992132303611222, 0xbfd98c0000000000),
            (0.028558789690361627, 0x3f9d400000000000),
            (0.004766914808132593, 0x3f73880000000000),
            (-51540.820220612695, 0xc0e92c0000000000),
            (6.029924286032355, 0x4018200000000000),
            (2.434430829081738, 0x4003780000000000),
            (3053.6918313386136, 0x40a7dc0000000000),
            (-682.1330706542595, 0xc085500000000000),
            (0.002217895671375798, 0x3f622c0000000000),
            (-40.39701285202922, 0xc044340000000000),
            (-0.027152794542463932, 0xbf9bcc0000000000),
            (1244.9966904637752, 0x4093740000000000),
            (-6.848821830997913, 0xc01b640000000000),
            (-4.247817768713571, 0xc010fc0000000000),
            (15.67435028733583, 0x402f580000000000),
            (1826.1265368742108, 0x409c880000000000),
            (12.956930099219237, 0x4029e80000000000),
            (0.00021894186708150206, 0x3f2cb40000000000),
            (0.1382058688497372, 0x3fc1b00000000000),
            (-0.0006983170651030643, 0xbf46e00000000000),
            (77.40300726966043, 0x4053580000000000),
            (-7.066372401973223, 0xc01c440000000000),
            (-18.712978966696138, 0xc032b80000000000),
            (26742.23569540201, 0x40da1c0000000000),
            (24.950049256184922, 0x4038f40000000000),
            (0.008077899543727195, 0x3f808c0000000000),
            (-0.011538459920515979, 0xbf87a00000000000),
        ];
        let mut matched = 0;
        for (x, want) in F16_TABLE {
            let got = js_f16round(x);
            if got.to_bits() == want {
                matched += 1;
            } else {
                eprintln!(
                    "f16round({x:?}) = {got:?} ({:016x}), Node {want:016x}",
                    got.to_bits()
                );
            }
        }
        assert_eq!(matched, 64, "f16round Node-exact matches");
        assert_eq!(js_f16round(f64::INFINITY), f64::INFINITY);
        assert_eq!(js_f16round(f64::NEG_INFINITY), f64::NEG_INFINITY);
        assert_eq!(js_f16round(65520.0), f64::INFINITY);
        assert_eq!(js_f16round(-65520.0), f64::NEG_INFINITY);
        // NaN keeps only its sign; Node canonicalizes the payload.
        assert_eq!(js_f16round(f64::NAN).to_bits(), 0x7FF8_0000_0000_0000);
        assert_eq!(js_f16round(-f64::NAN).to_bits(), 0xFFF8_0000_0000_0000);
    }

    #[test]
    fn sum_precise_node_exact() {
        // Cases recorded from Node 26 (`Math.sumPrecise` under
        // --js-sum-precise) and compared bit for bit. The exact sum is
        // accumulated in a 2^-1074 superaccumulator and rounded once,
        // so these cover naive-sum error (0.1+0.2+0.3 -> 0.6), massive
        // cancellation after intermediate overflow, subnormals, ±0
        // seeding, and Infinity/NaN. u64::MAX marks an expected NaN.
        #[rustfmt::skip]
        const SUM_TABLE: [(&[f64], u64); 47] = [
            (&[], 0x8000000000000000),
            (&[-0.0], 0x8000000000000000),
            (&[0.0], 0x0000000000000000),
            (&[-0.0, -0.0], 0x8000000000000000),
            (&[-0.0, 0.0], 0x0000000000000000),
            (&[0.0, -0.0], 0x0000000000000000),
            (&[0.1, 0.2, 0.3], 0x3fe3333333333333),
            (&[0.1, 0.2, -0.3], 0x3c80000000000000),
            (&[0.1, -0.1], 0x0000000000000000),
            (&[-0.0, 0.1, -0.1], 0x0000000000000000),
            (&[1e+308, 1e+308], 0x7ff0000000000000),
            (&[-1e+308, -1e+308], 0xfff0000000000000),
            (&[1e+308, 1e+308, -1e+308], 0x7fe1ccf385ebc8a0),
            (&[1.7976931348623157e+308, 1.7976931348623157e+308], 0x7ff0000000000000),
            (&[1.7976931348623157e+308, -1.7976931348623157e+308], 0x0000000000000000),
            (&[f64::INFINITY], 0x7ff0000000000000),
            (&[f64::NEG_INFINITY], 0xfff0000000000000),
            (&[f64::INFINITY, f64::NEG_INFINITY], u64::MAX),
            (&[f64::NAN], u64::MAX),
            (&[1.0, f64::NAN], u64::MAX),
            (&[f64::INFINITY, f64::NAN], u64::MAX),
            (&[10000000000000000.0, 1.0, -10000000000000000.0], 0x3ff0000000000000),
            (&[1e+100, 1.0, -1e+100], 0x3ff0000000000000),
            (&[5e-324, 5e-324, 5e-324], 0x0000000000000003),
            (&[9007199254740992.0, 1.0, 1.0], 0x4340000000000001),
            (&[9007199254740992.0, 1.0], 0x4340000000000000),
            (&[1.5, 2.5], 0x4010000000000000),
            (&[1e-10, 10000000000.0, -10000000000.0], 0x3ddb7cdfd9d7bdbb),
            (&[-0.0, 1.0, -1.0], 0x0000000000000000),
            (&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9], 0x4012000000000000),
            (&[1e+300, 1e+300, 1e+300, -1e+300, -1e+300, -1e+300], 0x0000000000000000),
            (&[1.7976931348623157e+308, 1.7976931348623157e+308, -1.7976931348623157e+308, 1.0], 0x7fefffffffffffff),
            (&[5e-324, 5e-324, 5e-324, 5e-324], 0x0000000000000004),
            (&[123456789.12345679, -123456789.12345679, 1e-300], 0x01a56e1fc2f8f359),
            (&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0], 0x404b800000000000),
            (&[-147502.10869174995], 0xc1020170de99c7bb),
            (&[-3.553524081039868e+295, 6.312821463879858e-258], 0xfd4bd1dc4bad7dc3),
            (&[-312031.71780907543, -3.082673697247884e-254, 12132.540263221857], 0xc1124decb5ce948b),
            (&[-0.033050673297936095, -4.139664114572517e-274, 409291.2629740245, -2.220190271223921e+256], 0xf527a88789e6af5e),
            (&[-4.333491776065317e-168, -4.194915346100023e+297, 299591.4146081676, -3.035215745149136e+61, -1.2728565554169657e-270], 0xfdb9a8375268f3e4),
            (&[1.375871162510236e+89, -0.39672691781935454, -2.542161209798408e+207, -4.15939236231525, 380892.54982685606, 340970.19869919], 0xeaffac3aaf79f4a5),
            (&[494007.86186146195, -31941915457948132.0, 0.3495206287826068, -0.41424606017663634, 146969.30399913754, -317199.4727949039, 1.4106587606351984e-156], 0xc35c5ec02f130649),
            (&[186503.41271842775], 0x4106c43b4d3f51ad),
            (&[-41016.49289273324, 310290.5579991929], 0x41106f6842ab448c),
            (&[0.2052903497436419, 1.3740741969708658e-41, 488756.3158667385], 0x411dd4d215aa3428),
            (&[3.2075855373064114e-143, 89515.84105013777, 9.657443552368638e+244, 63245.935595283794], 0x72cc499e60b1a483),
            (&[-6.640796002822157e-38, -0.1606670857896102, -0.17931072053567432, -8.757622868808579e+62, 2.102111583722952e+167], 0x62ac84c2c41b9155),
        ];
        let mut matched = 0;
        for (xs, want) in SUM_TABLE {
            let got = js_sum_precise(xs.iter().copied());
            let ok = if want == u64::MAX {
                got.is_nan()
            } else {
                got.to_bits() == want
            };
            if ok {
                matched += 1;
            } else {
                eprintln!(
                    "sumPrecise({xs:?}) = {got:?} ({:016x}), Node {want:016x}",
                    got.to_bits()
                );
            }
        }
        assert_eq!(matched, 47, "sumPrecise Node-exact matches");
        // Exactness beyond the table: the classic naive-error case and
        // a value that overflows every intermediate naive sum.
        assert_eq!(js_sum_precise([0.1, 0.2, 0.3]), 0.6);
        assert_eq!(js_sum_precise([1e308, 1e308, -1e308]), 1e308);
        assert_eq!(js_sum_precise([]).to_bits(), (-0.0f64).to_bits());
    }
}
