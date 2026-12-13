//! `kiln-std` core: hot builtins as typed intrinsics (ADR-10) — the single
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
        }
    }
    pub fn host_name(&self) -> &'static str {
        match self {
            IntrinsicKind::Abs => "kiln_math_abs",
            IntrinsicKind::Floor => "kiln_math_floor",
            IntrinsicKind::Ceil => "kiln_math_ceil",
            IntrinsicKind::Sqrt => "kiln_math_sqrt",
            IntrinsicKind::Min => "kiln_math_min",
            IntrinsicKind::Max => "kiln_math_max",
            IntrinsicKind::Imul => "kiln_math_imul",
        }
    }
    pub fn arity(&self) -> usize {
        match self {
            IntrinsicKind::Min | IntrinsicKind::Max | IntrinsicKind::Imul => 2,
            _ => 1,
        }
    }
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
            let a = args[0].trunc() as i32;
            let b = args[1].trunc() as i32;
            a.wrapping_mul(b) as f64
        }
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
    }
}
