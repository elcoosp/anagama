//! Minimal arbitrary-precision signed integer for the D0 BigInt
//! subset. Sign-magnitude with little-endian u32 limbs; zero is
//! canonical (empty magnitude, non-negative). Operations follow
//! ECMA-262 BigInt semantics: truncating division, two's-complement
//! bitwise ops with infinite sign extension, arithmetic right shift.
//!
//! No external crate: the workspace rule is one implementation per
//! concern, and this is the only BigInt arithmetic in the tree.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BigIntVal {
    neg: bool,
    /// Little-endian limbs; empty for zero, no trailing zero limb.
    mag: Vec<u32>,
}

fn trim(v: &mut Vec<u32>) {
    while v.last() == Some(&0) {
        v.pop();
    }
}

fn bit_len_mag(a: &[u32]) -> usize {
    match a.last() {
        None => 0,
        Some(top) => (a.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
    }
}

fn bit_at(a: &[u32], i: usize) -> bool {
    a.get(i / 32).is_some_and(|l| (l >> (i % 32)) & 1 == 1)
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i].cmp(&b[i]);
        }
    }
    Ordering::Equal
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let n = a.len().max(b.len());
    let mut out = Vec::with_capacity(n + 1);
    let mut carry = 0u64;
    for i in 0..n {
        let s =
            a.get(i).copied().unwrap_or(0) as u64 + b.get(i).copied().unwrap_or(0) as u64 + carry;
        out.push(s as u32);
        carry = s >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    out
}

/// a - b for a >= b.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &ai) in a.iter().enumerate() {
        let d = ai as i64 - b.get(i).copied().unwrap_or(0) as i64 - borrow;
        if d < 0 {
            out.push((d + (1i64 << 32)) as u32);
            borrow = 1;
        } else {
            out.push(d as u32);
            borrow = 0;
        }
    }
    trim(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &ai) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &bj) in b.iter().enumerate() {
            let cur = out[i + j] as u64 + ai as u64 * bj as u64 + carry;
            out[i + j] = cur as u32;
            carry = cur >> 32;
        }
        let mut k = i + b.len();
        while carry != 0 {
            let cur = out[k] as u64 + carry;
            out[k] = cur as u32;
            carry = cur >> 32;
            k += 1;
        }
    }
    trim(&mut out);
    out
}

/// Binary long division on magnitudes. Returns (quotient, remainder).
fn divrem_mag(num: &[u32], den: &[u32]) -> (Vec<u32>, Vec<u32>) {
    debug_assert!(!den.is_empty());
    let mut q = vec![0u32; num.len()];
    let mut r: Vec<u32> = Vec::new();
    for i in (0..bit_len_mag(num)).rev() {
        // r <<= 1
        let mut carry = 0u32;
        for limb in r.iter_mut() {
            let next = *limb >> 31;
            *limb = (*limb << 1) | carry;
            carry = next;
        }
        if carry != 0 {
            r.push(carry);
        }
        if bit_at(num, i) {
            if r.is_empty() {
                r.push(1);
            } else {
                r[0] |= 1;
            }
        }
        trim(&mut r);
        if cmp_mag(&r, den) != Ordering::Less {
            r = sub_mag(&r, den);
            q[i / 32] |= 1 << (i % 32);
        }
    }
    trim(&mut q);
    (q, r)
}

/// Divide a magnitude by a small limb; returns (quotient, remainder).
fn divrem_small(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut q = vec![0u32; a.len()];
    let mut rem = 0u64;
    for i in (0..a.len()).rev() {
        let cur = (rem << 32) | a[i] as u64;
        q[i] = (cur / d as u64) as u32;
        rem = cur % d as u64;
    }
    trim(&mut q);
    (q, rem as u32)
}

fn shl_mag(a: &[u32], bits: usize) -> Vec<u32> {
    if a.is_empty() {
        return Vec::new();
    }
    let limbs = bits / 32;
    let shift = bits % 32;
    let mut out = vec![0u32; limbs];
    if shift == 0 {
        out.extend_from_slice(a);
    } else {
        let mut carry = 0u32;
        for &limb in a {
            out.push((limb << shift) | carry);
            carry = limb >> (32 - shift);
        }
        if carry != 0 {
            out.push(carry);
        }
    }
    out
}

fn shr_mag(a: &[u32], bits: usize) -> Vec<u32> {
    let limbs = bits / 32;
    if limbs >= a.len() {
        return Vec::new();
    }
    let shift = bits % 32;
    let src = &a[limbs..];
    let mut out = Vec::with_capacity(src.len());
    if shift == 0 {
        out.extend_from_slice(src);
    } else {
        for i in 0..src.len() {
            let lo = src[i] >> shift;
            let hi = src.get(i + 1).map(|n| n << (32 - shift)).unwrap_or(0);
            out.push(lo | hi);
        }
    }
    trim(&mut out);
    out
}

fn any_bits_below(a: &[u32], bits: usize) -> bool {
    let full = bits / 32;
    for &limb in a.iter().take(full) {
        if limb != 0 {
            return true;
        }
    }
    let rem = bits % 32;
    rem != 0 && a.get(full).is_some_and(|l| l & ((1u32 << rem) - 1) != 0)
}

impl BigIntVal {
    pub fn zero() -> Self {
        Self {
            neg: false,
            mag: Vec::new(),
        }
    }

    fn from_parts(neg: bool, mut mag: Vec<u32>) -> Self {
        trim(&mut mag);
        let neg = neg && !mag.is_empty();
        Self { neg, mag }
    }

    pub fn from_i64(n: i64) -> Self {
        if n == 0 {
            return Self::zero();
        }
        let neg = n < 0;
        let u = n.unsigned_abs();
        Self::from_parts(neg, vec![u as u32, (u >> 32) as u32])
    }

    pub fn from_u64(n: u64) -> Self {
        Self::from_parts(false, vec![n as u32, (n >> 32) as u32])
    }

    pub fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.neg
    }

    pub fn bit_len(&self) -> usize {
        bit_len_mag(&self.mag)
    }

    pub fn neg(&self) -> Self {
        if self.is_zero() {
            self.clone()
        } else {
            Self {
                neg: !self.neg,
                mag: self.mag.clone(),
            }
        }
    }

    pub fn add(&self, o: &Self) -> Self {
        if self.neg == o.neg {
            Self::from_parts(self.neg, add_mag(&self.mag, &o.mag))
        } else {
            match cmp_mag(&self.mag, &o.mag) {
                Ordering::Greater => Self::from_parts(self.neg, sub_mag(&self.mag, &o.mag)),
                Ordering::Less => Self::from_parts(o.neg, sub_mag(&o.mag, &self.mag)),
                Ordering::Equal => Self::zero(),
            }
        }
    }

    pub fn sub(&self, o: &Self) -> Self {
        self.add(&o.neg())
    }

    pub fn mul(&self, o: &Self) -> Self {
        Self::from_parts(self.neg != o.neg, mul_mag(&self.mag, &o.mag))
    }

    /// Truncated division (JS semantics). None for a zero divisor.
    pub fn divrem(&self, o: &Self) -> Option<(Self, Self)> {
        if o.is_zero() {
            return None;
        }
        let (q, r) = divrem_mag(&self.mag, &o.mag);
        Some((
            Self::from_parts(self.neg != o.neg, q),
            Self::from_parts(self.neg, r),
        ))
    }

    pub fn div(&self, o: &Self) -> Option<Self> {
        self.divrem(o).map(|(q, _)| q)
    }

    pub fn rem(&self, o: &Self) -> Option<Self> {
        self.divrem(o).map(|(_, r)| r)
    }

    /// Exponentiation; None when the exponent is negative or too
    /// large to be practical (callers map that to a RangeError).
    pub fn pow(&self, e: &Self) -> Option<Self> {
        if e.neg {
            return None;
        }
        let exp = e.to_u64()?;
        if exp > 1_000_000 {
            return None;
        }
        let mut result = Self::from_i64(1);
        let mut base = self.clone();
        let mut n = exp;
        while n > 0 {
            if n & 1 == 1 {
                result = result.mul(&base);
            }
            n >>= 1;
            if n > 0 {
                base = base.mul(&base);
            }
        }
        Some(result)
    }

    fn cmp_value(&self, o: &Self) -> Ordering {
        match (self.neg, o.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_mag(&self.mag, &o.mag),
            (true, true) => cmp_mag(&o.mag, &self.mag),
        }
    }

    pub fn to_decimal_string(&self) -> String {
        if self.is_zero() {
            return "0".to_string();
        }
        let mut mag = self.mag.clone();
        let mut chunks = Vec::new();
        while !mag.is_empty() {
            let (q, r) = divrem_small(&mag, 1_000_000_000);
            chunks.push(r);
            mag = q;
        }
        let mut s = String::new();
        if self.neg {
            s.push('-');
        }
        s.push_str(&chunks.last().unwrap().to_string());
        for c in chunks.iter().rev().skip(1) {
            s.push_str(&format!("{c:09}"));
        }
        s
    }

    /// Positional string in `radix` (2..=36), lowercase digits, with a
    /// leading `-` for negative values. Radix 10 reuses the chunked
    /// decimal path; other radices divide the magnitude by the radix.
    pub fn to_string_radix(&self, radix: u32) -> String {
        debug_assert!((2..=36).contains(&radix));
        if radix == 10 {
            return self.to_decimal_string();
        }
        if self.is_zero() {
            return "0".to_string();
        }
        let mut mag = self.mag.clone();
        let mut digits = Vec::new();
        while !mag.is_empty() {
            let (q, r) = divrem_small(&mag, radix);
            digits.push(r);
            mag = q;
        }
        let mut s = String::new();
        if self.neg {
            s.push('-');
        }
        for &d in digits.iter().rev() {
            s.push(std::char::from_digit(d, radix).expect("digit below radix"));
        }
        s
    }

    /// Parse the BigInt(string) grammar: optional whitespace and
    /// sign, then decimal digits or a 0x/0o/0b radix prefix.
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        if t.is_empty() {
            return Some(Self::zero());
        }
        let (neg, rest) = match t.as_bytes()[0] {
            b'+' => (false, &t[1..]),
            b'-' => (true, &t[1..]),
            _ => (false, t),
        };
        let (radix, digits) = if let Some(d) = rest.strip_prefix("0x").or(rest.strip_prefix("0X")) {
            (16u32, d)
        } else if let Some(d) = rest.strip_prefix("0o").or(rest.strip_prefix("0O")) {
            (8, d)
        } else if let Some(d) = rest.strip_prefix("0b").or(rest.strip_prefix("0B")) {
            (2, d)
        } else {
            (10, rest)
        };
        if digits.is_empty() {
            return None;
        }
        let big_radix = Self::from_i64(radix as i64);
        let mut acc = Self::zero();
        for ch in digits.chars() {
            let d = ch.to_digit(radix)?;
            acc = acc.mul(&big_radix).add(&Self::from_i64(d as i64));
        }
        Some(if neg { acc.neg() } else { acc })
    }

    /// Exact integral f64 -> BigInt; None for non-finite or
    /// fractional values (BigInt(number) RangeError).
    pub fn from_f64(n: f64) -> Option<Self> {
        if !n.is_finite() || n.fract() != 0.0 {
            return None;
        }
        if n == 0.0 {
            return Some(Self::zero());
        }
        let neg = n < 0.0;
        let bits = n.abs().to_bits();
        let exp = ((bits >> 52) & 0x7FF) as i64 - 1023;
        let mant = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
        let shift = exp - 52;
        let mut m = Self::from_u64(mant);
        m = if shift >= 0 {
            m.shl(shift as u64)
        } else {
            m.shr((-shift) as u64)
        };
        Some(if neg { m.neg() } else { m })
    }

    /// Correctly rounded BigInt -> f64 (round half to even).
    pub fn to_f64(&self) -> f64 {
        let bits = self.bit_len();
        if bits == 0 {
            return 0.0;
        }
        let val = if bits <= 53 {
            let mut a = 0u64;
            for &limb in self.mag.iter().rev() {
                a = (a << 32) | limb as u64;
            }
            a as f64
        } else {
            let shift = bits - 54;
            // Top 54 bits: 53 significant bits plus the guard bit.
            let top = extract_bits(&self.mag, shift, 54);
            let mut mant = top >> 1;
            let guard = top & 1 == 1;
            let sticky = any_bits_below(&self.mag, shift);
            if guard && (sticky || (mant & 1) == 1) {
                mant += 1;
            }
            let scale = shift + 1;
            if scale > 1100 {
                f64::INFINITY
            } else {
                (mant as f64) * (2f64).powi(scale as i32)
            }
        };
        if self.neg { -val } else { val }
    }

    pub fn to_u64(&self) -> Option<u64> {
        if self.neg || self.mag.len() > 2 {
            return None;
        }
        let mut v = 0u64;
        for &limb in self.mag.iter().rev() {
            v = (v << 32) | limb as u64;
        }
        Some(v)
    }

    pub fn shl(&self, bits: u64) -> Self {
        if self.is_zero() {
            return Self::zero();
        }
        let bits = bits.min(usize::MAX as u64) as usize;
        Self::from_parts(self.neg, shl_mag(&self.mag, bits))
    }

    /// Arithmetic right shift (floor division by 2^bits).
    pub fn shr(&self, bits: u64) -> Self {
        if self.is_zero() {
            return Self::zero();
        }
        let bits = bits.min(usize::MAX as u64) as usize;
        if !self.neg {
            return Self::from_parts(false, shr_mag(&self.mag, bits));
        }
        // floor(-a / 2^b) = -ceil(a / 2^b)
        let mut q = shr_mag(&self.mag, bits);
        if any_bits_below(&self.mag, bits) {
            q = add_mag(&q, &[1]);
        }
        Self::from_parts(true, q)
    }

    fn to_twos(&self, width: usize) -> Vec<u32> {
        let mut v = vec![0u32; width];
        let n = self.mag.len().min(width);
        v[..n].copy_from_slice(&self.mag[..n]);
        if self.neg {
            for limb in v.iter_mut() {
                *limb = !*limb;
            }
            let mut carry = 1u64;
            for limb in v.iter_mut() {
                let s = *limb as u64 + carry;
                *limb = s as u32;
                carry = s >> 32;
            }
        }
        v
    }

    fn from_twos(mut v: Vec<u32>) -> Self {
        let width = v.len();
        let is_neg = width > 0 && (v[width - 1] & 0x8000_0000) != 0;
        if !is_neg {
            trim(&mut v);
            return Self::from_parts(false, v);
        }
        for limb in v.iter_mut() {
            *limb = !*limb;
        }
        let mut carry = 1u64;
        for limb in v.iter_mut() {
            let s = *limb as u64 + carry;
            *limb = s as u32;
            carry = s >> 32;
        }
        Self::from_parts(true, v)
    }

    fn bitop(&self, o: &Self, f: impl Fn(u32, u32) -> u32) -> Self {
        let width = self.mag.len().max(o.mag.len()) + 1;
        let a = self.to_twos(width);
        let b = o.to_twos(width);
        let v: Vec<u32> = a.iter().zip(b.iter()).map(|(x, y)| f(*x, *y)).collect();
        Self::from_twos(v)
    }

    pub fn bitand(&self, o: &Self) -> Self {
        self.bitop(o, |a, b| a & b)
    }

    pub fn bitor(&self, o: &Self) -> Self {
        self.bitop(o, |a, b| a | b)
    }

    pub fn bitxor(&self, o: &Self) -> Self {
        self.bitop(o, |a, b| a ^ b)
    }

    pub fn bitnot(&self) -> Self {
        self.neg().sub(&Self::from_i64(1))
    }

    /// 2^bits as a BigInt (bits capped by callers).
    fn pow2(bits: u64) -> Self {
        let mut v = vec![0u32; (bits / 32) as usize + 1];
        v[(bits / 32) as usize] = 1 << (bits % 32);
        Self::from_parts(false, v)
    }

    pub fn as_uint_n(&self, bits: u64) -> Option<Self> {
        if bits == 0 {
            return Some(Self::zero());
        }
        if bits > 1_000_000 {
            return None;
        }
        let width = (bits as usize).div_ceil(32);
        let mut v = self.to_twos(width.max(self.mag.len() + 1));
        v.truncate(width);
        v.resize(width, 0);
        let rem = (bits % 32) as u32;
        if rem != 0 {
            let last = v.len() - 1;
            v[last] &= (1u32 << rem) - 1;
        }
        trim(&mut v);
        Some(Self::from_parts(false, v))
    }

    pub fn as_int_n(&self, bits: u64) -> Option<Self> {
        if bits == 0 {
            return Some(Self::zero());
        }
        let u = self.as_uint_n(bits)?;
        if bit_at(&u.mag, (bits - 1) as usize) {
            Some(u.sub(&Self::pow2(bits)))
        } else {
            Some(u)
        }
    }
}

impl PartialOrd for BigIntVal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigIntVal {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_value(other)
    }
}

/// Extract `count` bits starting at `start` from a magnitude,
/// low bit of the result = bit `start`.
fn extract_bits(a: &[u32], start: usize, count: usize) -> u64 {
    let mut out = 0u64;
    for i in 0..count {
        if bit_at(a, start + i) {
            out |= 1u64 << i;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bi(s: &str) -> BigIntVal {
        BigIntVal::parse(s).unwrap()
    }

    #[test]
    fn roundtrip_and_arith() {
        for s in ["0", "1", "-1", "123456789012345678901234567890", "-7"] {
            assert_eq!(bi(s).to_decimal_string(), s);
        }
        assert_eq!(
            bi("2").pow(&bi("100")).unwrap().to_decimal_string(),
            "1267650600228229401496703205376"
        );
        assert_eq!(
            bi("2")
                .pow(&bi("100"))
                .unwrap()
                .div(&bi("3"))
                .unwrap()
                .to_decimal_string(),
            "422550200076076467165567735125"
        );
        assert_eq!(
            bi("2")
                .pow(&bi("100"))
                .unwrap()
                .rem(&bi("3"))
                .unwrap()
                .to_decimal_string(),
            "1"
        );
        assert_eq!(bi("-7").div(&bi("3")).unwrap().to_decimal_string(), "-2");
        assert_eq!(bi("-7").rem(&bi("3")).unwrap().to_decimal_string(), "-1");
    }

    #[test]
    fn string_radix() {
        assert_eq!(bi("255").to_string_radix(16), "ff");
        assert_eq!(bi("-255").to_string_radix(2), "-11111111");
        assert_eq!(bi("0").to_string_radix(36), "0");
        assert_eq!(bi("35").to_string_radix(36), "z");
        assert_eq!(
            bi("123456789012345678901234567890").to_string_radix(36),
            "byw97um9s91dlz68tsi"
        );
    }

    #[test]
    fn bitwise_two_complement() {
        assert_eq!(bi("1").bitnot().to_decimal_string(), "-2");
        assert_eq!(bi("-1").shl(2).to_decimal_string(), "-4");
        assert_eq!(bi("-1").shr(2).to_decimal_string(), "-1");
        assert_eq!(bi("5").bitand(&bi("3")).to_decimal_string(), "1");
        assert_eq!(bi("5").bitor(&bi("3")).to_decimal_string(), "7");
        assert_eq!(bi("5").bitxor(&bi("3")).to_decimal_string(), "6");
        assert_eq!(bi("-5").bitand(&bi("3")).to_decimal_string(), "3");
    }

    #[test]
    fn as_n() {
        assert_eq!(bi("255").as_int_n(8).unwrap().to_decimal_string(), "-1");
        assert_eq!(bi("-1").as_uint_n(8).unwrap().to_decimal_string(), "255");
        assert_eq!(bi("5").as_int_n(0).unwrap().to_decimal_string(), "0");
    }

    #[test]
    fn f64_edges() {
        assert_eq!(bi("9007199254740993").to_f64(), 9007199254740992.0);
        assert_eq!(bi("1").to_f64(), 1.0);
        assert_eq!(BigIntVal::from_f64(1.5), None);
        assert_eq!(BigIntVal::from_f64(-2.0).unwrap().to_decimal_string(), "-2");
        assert_eq!(
            BigIntVal::from_f64(1e21).unwrap().to_decimal_string(),
            "1000000000000000000000"
        );
        assert_eq!(BigIntVal::from_f64(1.5e300).unwrap().to_f64(), 1.5e300);
    }
}
