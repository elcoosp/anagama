//! `anagama-interp`: T0 executor over TIR — the semantic oracle (ADR-2/11).

use anagama_tir::{BinOp, CmpOp, Inst, Module, Op, Terminator, Ty};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

mod bigint;
pub use bigint::BigIntVal;
pub mod regex;

/// A closure value (D0 dynamic tier; the sealed T0 never produces these).
/// `func` indexes the DynModule function table (template body);
/// captures are by-value snapshots taken at creation time.
#[derive(Debug, Clone)]
pub struct ClosureVal {
    pub func: u32,
    /// The constructor's `prototype` object (created on demand;
    /// Batch FO). `None` until first `.prototype` access.
    pub proto: Rc<RefCell<Option<Value>>>,
    /// Arbitrary own properties set on the function value
    /// (`f.x = 1`); `prototype` is routed to `proto` instead.
    pub props: Rc<RefCell<Vec<(String, Value)>>>,
    /// Shared so a hoisted FnDecl closure can patch its own capture
    /// slot to itself after creation (self-recursion; forms an Rc
    /// cycle that leaks for the skeleton interpreter's lifetime).
    pub captures: Rc<std::cell::RefCell<Vec<Value>>>,
    /// Original source slice for Function.prototype.toString and
    /// function-to-string coercion; None for synthetic functions.
    pub source: Option<String>,
}

/// Array storage: elements plus named properties (JS arrays are
/// objects; a.foo=1 creates a named prop invisible to length/JSON).
#[derive(Debug, Clone)]
pub struct ArrVal {
    /// Batch PAG: process-monotone allocation identity (never
    /// reused while the process lives) — proto_links keys on
    /// this instead of the Rc address (ABA-safe).
    pub id: u64,
    pub elems: Vec<Value>,
    pub props: Vec<(String, Value)>,
}

static NEXT_ARR_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl ArrVal {
    pub fn new(elems: Vec<Value>) -> Self {
        Self {
            id: NEXT_ARR_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            elems,
            props: Vec::new(),
        }
    }
    pub fn prop(&self, name: &str) -> Option<Value> {
        self.props
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }
    pub fn set_prop(&mut self, name: &str, v: Value) {
        if let Some(slot) = self.props.iter_mut().find(|(n, _)| n == name) {
            slot.1 = v;
        } else {
            self.props.push((name.to_string(), v));
        }
    }
}

/// T0 Map storage: insertion-ordered entries. Keys compare by
/// SameValueZero (NaN equals NaN, +0 equals -0, objects by identity).
#[derive(Debug, Clone)]
pub struct MapVal {
    pub entries: Vec<(Value, Value)>,
    /// WeakMap: no size, no iteration (the oracle keeps strong refs;
    /// GC behavior is not observable in T0).
    pub weak: bool,
}

/// T0 Set storage: insertion-ordered unique values (SameValueZero).
#[derive(Debug, Clone)]
pub struct SetVal {
    pub entries: Vec<Value>,
    /// WeakSet: no size, no iteration.
    pub weak: bool,
}

/// A T0 bound function: `bind` fixes the receiver and prepends arguments
/// to every call of the target function value.
#[derive(Debug, Clone)]
struct BoundFn {
    target: Rc<ClosureVal>,
    this: Value,
    args: Vec<Value>,
}

/// T0-only `CollIter` mode: which collection view an iterator walks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IterMode {
    Keys,
    Values,
    Entries,
}

/// PAH52: T0's native iterator target.
#[derive(Debug, Clone)]
enum IterTarget {
    Arr(Rc<RefCell<ArrVal>>),
    Str(String),
    /// T0-only Map/Set iterators (PAH57). `Entries` yields a fresh
    /// two-element array per step, as the JS iterators do.
    Map(Rc<RefCell<MapVal>>, IterMode),
    Set(Rc<RefCell<SetVal>>, IterMode),
    /// PAH53: iterator object produced by a user `@@iterator`. Its
    /// `next`/`return` methods are function values, so stepping and
    /// closing are driven by the Vm (`IterStep`/`IterClose`), not here.
    User(Value),
}

/// PAH52: T0's native iterator: a cursor over an array or string, or a
/// user iterator object. `index` counts array elements or UTF-16 code
/// units; `current` is the item produced by the last successful step.
#[derive(Debug, Clone)]
pub struct IterVal {
    target: IterTarget,
    index: usize,
    current: Value,
    done: bool,
}

impl IterVal {
    /// Advance one step; returns `done` (true also after exhaustion,
    /// so a second call past the end stays done). User iterators call
    /// back into JS and are handled by the Vm instead.
    fn step(&mut self) -> Result<bool, String> {
        if self.done {
            return Ok(true);
        }
        let target = self.target.clone();
        match &target {
            IterTarget::Arr(a) => {
                let a = a.borrow();
                if self.index < a.elems.len() {
                    // Array iterators yield undefined for holes.
                    self.current = match &a.elems[self.index] {
                        Value::Hole => Value::Void,
                        v => v.clone(),
                    };
                    self.index += 1;
                    Ok(false)
                } else {
                    self.done = true;
                    Ok(true)
                }
            }
            IterTarget::Str(s) => {
                // String iterators yield Unicode code points (a surrogate
                // pair is one item and advances two UTF-16 units).
                let units = js_units(s);
                if self.index < units.len() {
                    let n = if (0xD800..=0xDBFF).contains(&units[self.index])
                        && self.index + 1 < units.len()
                        && (0xDC00..=0xDFFF).contains(&units[self.index + 1])
                    {
                        2
                    } else {
                        1
                    };
                    self.current = Value::Str(js_from_units(&units[self.index..self.index + n]));
                    self.index += n;
                    Ok(false)
                } else {
                    self.done = true;
                    Ok(true)
                }
            }
            IterTarget::Map(m, mode) => {
                let m = m.borrow();
                if self.index < m.entries.len() {
                    let (k, v) = &m.entries[self.index];
                    self.current = match mode {
                        IterMode::Keys => k.clone(),
                        IterMode::Values => v.clone(),
                        IterMode::Entries => entry_pair(k, v),
                    };
                    self.index += 1;
                    Ok(false)
                } else {
                    self.done = true;
                    Ok(true)
                }
            }
            IterTarget::Set(s, mode) => {
                let s = s.borrow();
                if self.index < s.entries.len() {
                    let v = &s.entries[self.index];
                    self.current = match mode {
                        IterMode::Entries => entry_pair(v, v),
                        _ => v.clone(),
                    };
                    self.index += 1;
                    Ok(false)
                } else {
                    self.done = true;
                    Ok(true)
                }
            }
            IterTarget::User(_) => Err("user iterator step requires the Vm".into()),
        }
    }
}

/// A fresh `[first, second]` array value (Map/Set entry results).
fn entry_pair(first: &Value, second: &Value) -> Value {
    Value::Arr(Rc::new(RefCell::new(ArrVal::new(vec![
        first.clone(),
        second.clone(),
    ]))))
}

#[derive(Debug, Clone)]
pub enum Value {
    Num(f64),
    Bool(bool),
    Str(String),
    Fn(Rc<ClosureVal>),
    /// PAH52: native iterator value (for-of protocol in T0).
    Iter(Rc<RefCell<IterVal>>),
    /// T0-only insertion-ordered Map/Set (PAH57).
    Map(Rc<RefCell<MapVal>>),
    Set(Rc<RefCell<SetVal>>),
    Obj {
        shape: Rc<Cell<u32>>,
        fields: Rc<RefCell<Vec<Value>>>,
    },
    /// RtHeap-backed object (migration slice; see Vm::with_rt).
    ObjRt {
        heap: Rc<RefCell<anagama_rt::RtHeap>>,
        rref: anagama_rt::CageRef,
        shape: Rc<Cell<u32>>,
    },
    Arr(Rc<RefCell<ArrVal>>),
    /// Shared cell for live-binding closure captures (D0). LoadLocal
    /// unwraps cell locals; cells flow only through capture slots.
    Cell(Rc<RefCell<Value>>),
    /// Uninitialized TDZ slot (globals before their declaration
    /// statement runs; reads Err, capture loads degrade to Void).
    Tdz,
    /// JS null (distinct from undefined/Void: === and typeof differ).
    Null,
    Void,
    /// Batch PAF: array hole (length-extension, delete, sparse
    /// assignment, literal elision, `new Array(n)`). Distinct
    /// from Void (explicit undefined) for presence semantics;
    /// normalized to Void at JS-visible reads.
    Hole,
    /// ECMAScript BigInt primitive (D0 subset): arbitrary-precision
    /// integer, distinct from Number for `typeof`/`===` and never
    /// implicitly mixed in arithmetic.
    BigInt(Rc<BigIntVal>),
}

/// PAH56: reserved quiet-NaN payload marking the codePointAt out-of-range
/// result (JS `undefined`) in an f64 slot. Distinct from the canonical
/// quiet NaN below, so an ordinary NaN can never be mistaken for it once
/// arithmetic/conversion results are NaN-normalized.
pub const UNDEF_NUM_BITS: u64 = 0x7ff8_0000_0000_0001;
/// PAH56: canonical quiet NaN every numeric NaN is normalized to.
pub const CANON_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// JS Number::toString (radix 10) subset (Batch NF):
/// shortest round-trip decimal, exponential form for
/// |n| >= 1e21 or 0 < |n| < 1e-6, "Infinity"/"NaN", -0 -> "0".
/// Batch PAH11: Number.prototype.toPrecision (p significant digits).
/// Fixed form when -6 <= e < p, exponential otherwise; exact-decimal
/// rounding is approximated by Rust's formatter (binary rounding) and
/// the exponent is taken from the rounded exponential form so carry
/// cases (9.99 -> 10) keep p significant digits.
pub fn js_num_to_precision(x: f64, p: usize) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x.is_infinite() {
        return if x < 0.0 { "-Infinity" } else { "Infinity" }.to_string();
    }
    let neg = x < 0.0;
    let ax = x.abs();
    if ax == 0.0 {
        let mut s = String::from("0");
        if p > 1 {
            s.push('.');
            s.push_str(&"0".repeat(p - 1));
        }
        return s;
    }
    let ex = format!("{:.*e}", p - 1, ax);
    let (mant, exp) = ex.split_once('e').unwrap();
    let e: i64 = exp.parse().unwrap();
    let body = if e < -6 || e >= p as i64 {
        let sign = if e < 0 { "-" } else { "+" };
        format!("{mant}e{sign}{}", e.abs())
    } else {
        let frac = (p as i64 - (e + 1)).max(0) as usize;
        format!("{:.*}", frac, ax)
    };
    if neg { format!("-{body}") } else { body }
}

/// Batch PAH28: Number.prototype.toFixed with exact rounding.
/// Rust's formatter gives the correctly rounded decimal expansion
/// (ties to even); JS rounds ties (on the exact binary value) up, so
/// an exact tie whose odd mantissa is 1 mod 4 gets one ulp added.
pub fn js_num_to_fixed(x: f64, d: usize) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return js_num_to_string(x);
    }
    let neg = x.is_sign_negative() && x != 0.0;
    let ax = x.abs();
    let mut s = if ax == 0.0 {
        if d == 0 {
            "0".to_string()
        } else {
            format!("0.{}", "0".repeat(d))
        }
    } else {
        format!("{:.*}", d, ax)
    };
    if exact_tie_odd_quarter(ax, d) {
        s = incr_decimal(&s, d);
    }
    if neg { format!("-{s}") } else { s }
}

/// ax = m * 2^e with m odd. ax*10^d is a half-integer iff e == -(d+1);
/// its floor is then even iff m % 4 == 1, and Rust rounds half to
/// even (down), so JS (always up) needs a +1.
fn exact_tie_odd_quarter(ax: f64, d: usize) -> bool {
    if ax <= 0.0 || !ax.is_finite() {
        return false;
    }
    let bits = ax.to_bits();
    let mut m = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
    let mut e = ((bits >> 52) & 0x7FF) as i64 - 1023 - 52;
    while m & 1 == 0 {
        m >>= 1;
        e += 1;
    }
    e == -(d as i64) - 1 && m % 4 == 1
}

/// Add one unit in the last printed decimal place.
fn incr_decimal(s: &str, d: usize) -> String {
    let mut digits: Vec<u8> = s.bytes().filter(|b| *b != b'.').map(|b| b - b'0').collect();
    let mut i = digits.len();
    loop {
        if i == 0 {
            digits.insert(0, 1);
            break;
        }
        i -= 1;
        if digits[i] == 9 {
            digits[i] = 0;
        } else {
            digits[i] += 1;
            break;
        }
    }
    let ds: String = digits.iter().map(|x| (b'0' + x) as char).collect();
    if d == 0 {
        ds
    } else {
        let split = ds.len() - d;
        format!("{}.{}", &ds[..split], &ds[split..])
    }
}

/// Batch PAH3: JS-exact pow (NaN exponent -> NaN, unlike IEEE
/// which returns 1 for pow(1, NaN)).
pub fn js_pow(a: f64, b: f64) -> f64 {
    if b.is_nan() || (a.abs() == 1.0 && b.is_infinite()) {
        f64::NAN
    } else {
        a.powf(b)
    }
}

pub fn js_num_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if n == 0.0 {
        return "0".to_string();
    }
    let a = n.abs();
    if a >= 1e21 || a < 1e-6 {
        let s = format!("{:e}", n);
        return match s.find('e') {
            Some(pos) => {
                let (m, e) = s.split_at(pos);
                let exp = &e[1..];
                if exp.starts_with('-') {
                    s
                } else {
                    format!("{m}e+{exp}")
                }
            }
            None => s,
        };
    }
    if n == n.trunc() && a <= 9_007_199_254_740_991.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

/// Internal JS string encoding.
///
/// A JS string is a sequence of UTF-16 code units, while Rust's
/// `String` holds only valid Unicode scalars. Lone surrogate halves
/// are encoded with an escaping scheme so real private-use characters
/// stay distinct:
///
/// * a literal `U+E000` (the escape character) is stored as two
///   `U+E000` chars;
/// * a lone surrogate unit `0xD800 + d` is stored as `U+E000` followed
///   by `U+E800 + d` (`0xE800..=0xEFFF`);
/// * every other scalar is stored as itself.
///
/// The encoding is lossless and unambiguous: an escape is always
/// followed by either another escape (a literal `U+E000`) or a char in
/// `0xE800..=0xEFFF` (a lone surrogate). All JS string helpers decode
/// with [`js_units`] and encode with [`js_from_units`].
pub const JS_STRING_ESCAPE: char = '\u{E000}';
const JS_LONE_SURROGATE_ESCAPE_BASE: u32 = 0xE800;

/// Encode one lone UTF-16 surrogate unit into its internal escape.
pub fn js_lone_surrogate_string(unit: u32) -> String {
    let mut out = String::with_capacity(2);
    out.push(JS_STRING_ESCAPE);
    out.push(char::from_u32(JS_LONE_SURROGATE_ESCAPE_BASE + (unit - 0xD800)).unwrap_or('\u{FFFD}'));
    out
}

/// Decode one WebIDL-style JS code point (including a lone surrogate)
/// into the internal string representation.
pub fn js_char_from_code_point(cp: u32) -> Option<String> {
    if (0xD800..=0xDFFF).contains(&cp) {
        Some(js_lone_surrogate_string(cp))
    } else {
        char::from_u32(cp).map(|c| js_encode_str(c.encode_utf8(&mut [0; 4])))
    }
}

fn js_encode_scalar(out: &mut String, c: char) {
    out.push(c);
    if c == JS_STRING_ESCAPE {
        out.push(c);
    }
}

/// Encode external UTF-8 text (a host/file/byte-decoded string) into
/// the internal JS string representation. Only literal `U+E000` needs
/// escaping; lone surrogates cannot occur in valid UTF-8.
pub fn js_encode_str(raw: &str) -> String {
    if !raw.contains(JS_STRING_ESCAPE) {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len() + 1);
    for c in raw.chars() {
        js_encode_scalar(&mut out, c);
    }
    out
}

/// Decode an internal JS string to valid UTF-8 text for output or
/// host consumption; an unpaired surrogate becomes `U+FFFD`, matching
/// Node's UTF-8 output.
pub fn js_decode_lossy(s: &str) -> String {
    String::from_utf16_lossy(&js_units(s))
}

/// Decode an internal JS string used as JSON source text: real scalars
/// stay literal and an unpaired surrogate is written as a `\uXXXX`
/// escape, which carries the same code unit through the JSON parser.
pub fn js_json_text(s: &str) -> String {
    let units = js_units(s);
    let mut out = String::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            let cp = 0x10000 + (((u as u32) - 0xD800) << 10) + ((units[i + 1] as u32) - 0xDC00);
            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
            i += 2;
        } else if (0xD800..=0xDFFF).contains(&u) {
            out.push_str(&format!("\\u{u:04X}"));
            i += 1;
        } else {
            out.push(char::from_u32(u as u32).unwrap_or('\u{FFFD}'));
            i += 1;
        }
    }
    out
}

/// UTF-16 code units of an internal JS string (escaped lone halves
/// decode to their surrogate units, scalars keep their pair).
pub fn js_units(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == JS_STRING_ESCAPE {
            match it.peek().copied() {
                Some(JS_STRING_ESCAPE) => {
                    it.next();
                    out.push(0xE000);
                }
                Some(next) if (0xE800..=0xEFFF).contains(&(next as u32)) => {
                    it.next();
                    out.push(0xD800 + (next as u32 - 0xE800) as u16);
                }
                _ => out.push(0xE000),
            }
            continue;
        }
        let cp = c as u32;
        if cp <= 0xFFFF {
            out.push(cp as u16);
        } else {
            let mut buf = [0u16; 2];
            out.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    out
}

/// Build the internal JS string from UTF-16 code units: a valid
/// high/low pair is one scalar, lone halves become escapes.
pub fn js_from_units(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            let cp = 0x10000 + (((u as u32) - 0xD800) << 10) + ((units[i + 1] as u32) - 0xDC00);
            js_encode_scalar(&mut out, char::from_u32(cp).unwrap_or('\u{FFFD}'));
            i += 2;
            continue;
        }
        if (0xD800..=0xDFFF).contains(&u) {
            out.push(JS_STRING_ESCAPE);
            out.push(char::from_u32(0xE800 + (u as u32 - 0xD800)).unwrap_or('\u{FFFD}'));
        } else {
            js_encode_scalar(&mut out, char::from_u32(u as u32).unwrap_or('\u{FFFD}'));
        }
        i += 1;
    }
    out
}

/// Concatenate two internal JS strings, recombining a high/low
/// surrogate pair split across the boundary.
pub fn js_concat(a: &str, b: &str) -> String {
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    let mut units = js_units(a);
    units.extend(js_units(b));
    js_from_units(&units)
}

/// JS string relational order: UTF-16 code-unit order.
pub fn js_string_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    js_units(a).cmp(&js_units(b))
}

/// Code-point iteration over a JS string as internal strings, matching
/// `String.prototype[Symbol.iterator]`: a valid surrogate pair is one
/// item, a lone surrogate is one item.
pub fn js_code_points(s: &str) -> Vec<String> {
    let units = js_units(s);
    let mut out = Vec::new();
    let mut i = 0;
    while i < units.len() {
        if (0xD800..=0xDBFF).contains(&units[i])
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            out.push(js_from_units(&units[i..i + 2]));
            i += 2;
        } else {
            out.push(js_from_units(&units[i..i + 1]));
            i += 1;
        }
    }
    out
}

/// Canonical JavaScript string length in UTF-16 code units (D9):
/// `"é"` is 1, `"🙂"` is 2, `"a🙂b"` is 4. An escaped lone surrogate
/// is one code unit, matching Node.
pub fn utf16_len(s: &str) -> usize {
    js_units(s).len()
}

/// D9: byte offset of the next scalar boundary at or after UTF-16
/// code-unit offset `unit`.
pub fn utf16_boundary(s: &str, unit: usize) -> usize {
    let mut u = 0;
    for (b, c) in s.char_indices() {
        if u >= unit {
            return b;
        }
        u += c.len_utf16();
    }
    s.len()
}

/// D9: JavaScript `s[unit]` in UTF-16 code-unit space. A unit inside
/// a surrogate pair yields the lone half (as a marker string).
pub fn utf16_char_at(s: &str, unit: usize) -> Option<String> {
    js_units(s).get(unit).map(|&u| js_from_units(&[u]))
}

/// D9: UTF-16 code-unit slice; a slice that cuts a surrogate pair
/// yields the lone half, matching Node.
pub fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    let units = js_units(s);
    let len = units.len();
    let start = start.min(len);
    let end = end.min(len);
    if start >= end {
        return String::new();
    }
    js_from_units(&units[start..end])
}

/// D9: JavaScript `String.prototype.indexOf` in UTF-16 code-unit space.
pub fn utf16_index_of(s: &str, needle: &str, from: usize) -> i64 {
    let hay = js_units(s);
    let ndl = js_units(needle);
    let len = hay.len();
    if ndl.is_empty() {
        return from.min(len) as i64;
    }
    if from >= len || ndl.len() > len {
        return -1;
    }
    for i in from..=len - ndl.len() {
        if hay[i..i + ndl.len()] == ndl[..] {
            return i as i64;
        }
    }
    -1
}

/// D9: JavaScript `String.prototype.lastIndexOf` in UTF-16 code-unit
/// space. `pos` is already clamped to `0..=len`.
pub fn utf16_last_index_of(s: &str, needle: &str, pos: usize) -> i64 {
    let hay = js_units(s);
    let ndl = js_units(needle);
    let len = hay.len();
    let pos = pos.min(len);
    if ndl.is_empty() {
        return pos as i64;
    }
    if ndl.len() > len {
        return -1;
    }
    let mut best = -1i64;
    for i in 0..=len - ndl.len() {
        if i > pos {
            break;
        }
        if hay[i..i + ndl.len()] == ndl[..] {
            best = i as i64;
        }
    }
    best
}

/// D9: JavaScript `String.prototype.startsWith` in UTF-16 code-unit
/// space (`pos` already clamped to `0..=len`).
pub fn utf16_starts_with(s: &str, needle: &str, pos: usize) -> bool {
    let hay = js_units(s);
    let ndl = js_units(needle);
    hay.get(pos..).is_some_and(|h| h.starts_with(&ndl))
}

/// D9: JavaScript `String.prototype.endsWith` in UTF-16 code-unit
/// space (`end` already clamped).
pub fn utf16_ends_with(s: &str, needle: &str, end: usize) -> bool {
    let hay = js_units(s);
    let ndl = js_units(needle);
    let end = end.min(hay.len());
    hay[..end].ends_with(&ndl)
}

/// D9: JavaScript `String.prototype.includes` in UTF-16 code-unit
/// space (`from` already clamped to `0..=len`).
pub fn utf16_includes(s: &str, needle: &str, from: usize) -> bool {
    let hay = js_units(s);
    let ndl = js_units(needle);
    if ndl.is_empty() {
        return true;
    }
    if from >= hay.len() || ndl.len() > hay.len() {
        return false;
    }
    hay[from..].windows(ndl.len()).any(|w| w == ndl.as_slice())
}

/// D9: `split("")` in UTF-16 code-unit space (lone halves included).
pub fn utf16_split_units(s: &str) -> Vec<String> {
    js_units(s)
        .into_iter()
        .map(|u| js_from_units(&[u]))
        .collect()
}

/// D9: JavaScript `String.prototype.substring` in UTF-16 code-unit
/// space (negative/NaN clamp to 0, beyond-end to len, start > end
/// swaps).
pub fn utf16_substring(s: &str, a: i64, b: i64) -> String {
    let len = utf16_len(s) as i64;
    let norm = |v: i64| v.clamp(0, len) as usize;
    let (mut lo, mut hi) = (norm(a), norm(b));
    if lo > hi {
        std::mem::swap(&mut lo, &mut hi);
    }
    utf16_slice(s, lo, hi)
}

/// D9: legacy `String.prototype.substr` in UTF-16 code-unit space
/// (negative start counts from the end; non-positive length is empty).
pub fn utf16_substr(s: &str, start: i64, len: i64) -> String {
    let total = utf16_len(s) as i64;
    let st = if start < 0 {
        (total + start).max(0)
    } else {
        start.min(total)
    };
    if len <= 0 {
        return String::new();
    }
    let end = st.saturating_add(len).min(total);
    if st >= end {
        String::new()
    } else {
        utf16_slice(s, st as usize, end as usize)
    }
}

/// D9: JavaScript `padStart`/`padEnd` in UTF-16 code-unit space. The
/// fill repeats the pad's code units and truncates to the exact
/// remaining units (a cut pair yields a lone half, as in Node).
pub fn utf16_pad(s: &str, target: i64, pad: &str, start: bool) -> String {
    let units = js_units(s);
    let cur = units.len() as i64;
    if target <= cur || pad.is_empty() {
        return s.to_string();
    }
    let need = (target - cur) as usize;
    let pad_units = js_units(pad);
    let mut fill = Vec::with_capacity(need);
    while fill.len() < need {
        for &u in &pad_units {
            if fill.len() == need {
                break;
            }
            fill.push(u);
        }
    }
    let fill = js_from_units(&fill);
    if start {
        format!("{fill}{s}")
    } else {
        format!("{s}{fill}")
    }
}

/// Canonical array index (Batch NF): integer-valued,
/// 0 <= n < 2^32-1, for Num values or canonical numeric
/// strings ("0", "12"; not "01", "-1", "1.5").
/// Batch OU: shared JS string-to-number parse (D0 semantics,
/// byte-for-byte with the dyn-tier helpers). mode: 0 ToNumber,
/// 1 parseFloat prefix, 2 parseInt with radix (0 = auto/hex).
/// Batch OW: JS charCodeAt (BMP subset: a non-BMP char yields
/// its code point, not the UTF-16 surrogate pair; recorded).
pub fn str_char_code_at(s: &str, idx: i64) -> f64 {
    if idx < 0 {
        return f64::NAN;
    }
    let units = js_units(s);
    let mut i = 0usize;
    let mut k = 0i64;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u)
            && i + 1 < units.len()
            && (0xDC00..=0xDFFF).contains(&units[i + 1])
        {
            if k == idx {
                let cp = 0x10000 + (((u as u32) - 0xD800) << 10) + ((units[i + 1] as u32) - 0xDC00);
                return cp as f64;
            }
            i += 2;
        } else {
            if k == idx {
                return u as f64;
            }
            i += 1;
        }
        k += 1;
    }
    f64::NAN
}

/// Batch PV4: JS `charCodeAt` in UTF-16 code-unit space (OOB NaN).
/// Unlike `str_char_code_at`, a non-BMP scalar yields its surrogate
/// half, matching D0/Node. Both units of a pair are exact: the value
/// stores the whole scalar, so the trailing unit is derivable even
/// though a lone half could not be stored on its own.
pub fn utf16_char_code_at(s: &str, idx: i64) -> f64 {
    if idx < 0 {
        return f64::NAN;
    }
    js_units(s)
        .get(idx as usize)
        .map(|u| *u as f64)
        .unwrap_or(f64::NAN)
}

/// Batch PV4: JS `codePointAt` in UTF-16 code-unit space, combining
/// a surrogate pair when `idx` lands on its high half. OOB is NaN on
/// this F64 op (D0 returns undefined). A trailing unit returns the low
/// surrogate exactly: the whole scalar is stored, only a lone half
/// would be unrepresentable.
pub fn utf16_code_point_at(s: &str, idx: i64) -> f64 {
    if idx < 0 {
        return f64::NAN;
    }
    let units = js_units(s);
    let Ok(i) = usize::try_from(idx) else {
        return f64::NAN;
    };
    let Some(&u) = units.get(i) else {
        return f64::NAN;
    };
    if (0xD800..=0xDBFF).contains(&u)
        && let Some(&lo) = units.get(i + 1)
        && (0xDC00..=0xDFFF).contains(&lo)
    {
        return (0x10000 + (((u as u32) - 0xD800) << 10) + ((lo as u32) - 0xDC00)) as f64;
    }
    u as f64
}

/// Batch OW: JS String.prototype.repeat count semantics (negative
/// or NaN -> 0; the RangeError for non-finite/huge is a D0-only
/// surface, compiled tiers clamp to the empty string).
pub fn str_repeat(s: &str, count: i64) -> String {
    if count <= 0 || count > 1_000_000 {
        String::new()
    } else {
        s.repeat(count as usize)
    }
}

/// Batch PI: canonical JS string-pattern replace/replaceAll
/// (mirrors the D0 arms; char-based empty-needle advance, so
/// the non-BMP code-unit divergence vs Node is inherited).
/// $-expansion: $$, $&, $`, $' expand; $n and unknown/trailing
/// $ stay literal (JS-correct, superseding D0's old Err).
pub fn str_replace(s: &str, needle: &str, repl: &str, global: bool) -> String {
    fn expand(repl: &[u16], whole: &[u16], prefix: &[u16], suffix: &[u16]) -> Vec<u16> {
        let mut out = Vec::with_capacity(repl.len());
        let mut i = 0;
        while i < repl.len() {
            let u = repl[i];
            if u != b'$' as u16 {
                out.push(u);
                i += 1;
                continue;
            }
            match repl.get(i + 1).copied() {
                Some(x) if x == b'$' as u16 => {
                    out.push(b'$' as u16);
                    i += 2;
                }
                Some(x) if x == b'&' as u16 => {
                    out.extend_from_slice(whole);
                    i += 2;
                }
                Some(x) if x == b'`' as u16 => {
                    out.extend_from_slice(prefix);
                    i += 2;
                }
                Some(x) if x == b'\'' as u16 => {
                    out.extend_from_slice(suffix);
                    i += 2;
                }
                Some(x) => {
                    out.push(b'$' as u16);
                    out.push(x);
                    i += 2;
                }
                None => {
                    out.push(b'$' as u16);
                    i += 1;
                }
            }
        }
        out
    }
    fn find_from(hay: &[u16], ndl: &[u16], from: usize) -> Option<usize> {
        if ndl.is_empty() {
            return (from <= hay.len()).then_some(from);
        }
        if from >= hay.len() || ndl.len() > hay.len() - from {
            return None;
        }
        (from..=hay.len() - ndl.len()).find(|&i| hay[i..i + ndl.len()] == *ndl)
    }
    let hay = js_units(s);
    let ndl = js_units(needle);
    let rpl = js_units(repl);
    if !global {
        let Some(mstart) = find_from(&hay, &ndl, 0) else {
            return s.to_string();
        };
        let mend = mstart + ndl.len();
        let mut out = Vec::with_capacity(hay.len());
        out.extend_from_slice(&hay[..mstart]);
        out.extend_from_slice(&expand(
            &rpl,
            &hay[mstart..mend],
            &hay[..mstart],
            &hay[mend..],
        ));
        out.extend_from_slice(&hay[mend..]);
        return js_from_units(&out);
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    while let Some(mstart) = find_from(&hay, &ndl, search_from) {
        let mend = mstart + ndl.len();
        out.extend_from_slice(&hay[cursor..mstart]);
        out.extend_from_slice(&expand(
            &rpl,
            &hay[mstart..mend],
            &hay[..mstart],
            &hay[mend..],
        ));
        cursor = mend;
        if ndl.is_empty() {
            if mend >= hay.len() {
                break;
            }
            search_from = mend + 1;
        } else {
            search_from = mend;
        }
    }
    out.extend_from_slice(&hay[cursor..]);
    js_from_units(&out)
}

/// Batch PO2: JS string split (char-based; empty sep -> chars;
/// limit 0 -> [], negative/huge -> all; recorded code-unit
/// divergence for empty-sep non-BMP, same class as D0).
/// Batch PAA: sealed array search element equality (strict;
/// includes adds SameValueZero both-NaN). Obj/Arr by identity.
fn arr_search_hit(e: &Value, needle: &Value, svz: bool) -> bool {
    match (e, needle) {
        (Value::Num(x), Value::Num(y)) => x == y || (svz && x.is_nan() && y.is_nan()),
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => js_units(x) == js_units(y),
        (Value::Arr(x), Value::Arr(y)) => Rc::ptr_eq(x, y),
        (Value::Obj { fields: f1, .. }, Value::Obj { fields: f2, .. }) => Rc::ptr_eq(f1, f2),
        (Value::ObjRt { rref: r1, .. }, Value::ObjRt { rref: r2, .. }) => r1 == r2,
        _ => false,
    }
}

/// Batch PAA: JS join rendering (Null/Void -> "", nested Arr
/// recurses with "," — NOT Value::to_display which renders
/// Null as "null"; sealed follows JS, D0's join divergence is
/// deliberately not replicated here).
fn arr_join_render(v: &Value, sep: &str, top: bool) -> String {
    match v {
        Value::Null | Value::Void | Value::Tdz => String::new(),
        // PAH56: a marker element joins as undefined (empty string).
        Value::Num(n) if n.to_bits() == anagama_tir::UNDEF_MARKER_BITS => String::new(),
        Value::Arr(a) => {
            let use_sep = if top { sep } else { "," };
            a.borrow()
                .elems
                .iter()
                .map(|e| arr_join_render(e, use_sep, false))
                .collect::<Vec<_>>()
                .join(use_sep)
        }
        Value::Obj { .. } | Value::ObjRt { .. } => "[object Object]".to_string(),
        Value::Fn(cl) => closure_source(cl),
        Value::Cell(c) => arr_join_render(&c.borrow().clone(), sep, top),
        other => other.to_display(),
    }
}

pub fn str_split(s: &str, sep: &str, limit: i64) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let parts: Vec<String> = if sep.is_empty() {
        // D9: empty separator splits into UTF-16 code units.
        utf16_split_units(s)
    } else {
        let hay = js_units(s);
        let ndl = js_units(sep);
        let mut parts = Vec::new();
        let mut cursor = 0usize;
        let mut i = 0usize;
        while i + ndl.len() <= hay.len() {
            if hay[i..i + ndl.len()] == ndl[..] {
                parts.push(js_from_units(&hay[cursor..i]));
                i += ndl.len();
                cursor = i;
            } else {
                i += 1;
            }
        }
        parts.push(js_from_units(&hay[cursor..]));
        parts
    };
    if limit < 0 {
        parts
    } else {
        parts.into_iter().take(limit as usize).collect()
    }
}

/// Batch PO: JS substring (clamp + swap) and substr (negative
/// start from end; negative length -> empty). Char-indexed.
pub fn str_substring(s: &str, a: i64, b: i64) -> String {
    utf16_substring(s, a, b)
}

pub fn str_substr(s: &str, start: i64, len: i64) -> String {
    utf16_substr(s, start, len)
}

/// Batch PO: JS at() — code-unit item or the literal "undefined" text
/// (compiled tiers carry Kind::Str; typeof/=== on the OOB case
/// is the recorded subset vs D0's true Void).
pub fn str_at(s: &str, idx: i64) -> String {
    let len = utf16_len(s) as i64;
    let i = if idx < 0 { len + idx } else { idx };
    if i < 0 || i >= len {
        return "undefined".to_string();
    }
    utf16_char_at(s, i as usize).unwrap_or_else(|| "undefined".to_string())
}

/// ECMAScript `WhiteSpace` + `LineTerminator`: the exact set that
/// `trim`/`trimStart`/`trimEnd` strip. Rust's `char::is_whitespace`
/// differs at U+FEFF (JS strips it) and U+0085 (JS keeps it).
pub fn js_is_trim_ws(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// Batch PH: JS trimStart/trimEnd helpers (canonical).
pub fn str_trim_start(s: &str) -> String {
    s.trim_start_matches(js_is_trim_ws).to_string()
}

pub fn str_trim_end(s: &str) -> String {
    s.trim_end_matches(js_is_trim_ws).to_string()
}

pub fn str_trim(s: &str) -> String {
    str_trim_end(&str_trim_start(s))
}

/// Batch PF: JS charAt (UTF-16 code unit; OOB -> "").
pub fn str_char_at(s: &str, idx: i64) -> String {
    if idx < 0 {
        return String::new();
    }
    utf16_char_at(s, idx as usize).unwrap_or_default()
}

/// Batch PA: JS padStart/padEnd (UTF-16 code units; target NaN -> 0).
pub fn pad_str(s: &str, target: i64, pad: &str, start: bool) -> String {
    utf16_pad(s, target, pad, start)
}

pub fn parse_str_to_num(s: &str, mode: u32, radix: i64) -> f64 {
    if mode == 2 {
        // parseInt subset (Batch FV): radix 2..36 (0 = auto/hex).
        let mut t = s.trim_start();
        let mut neg = false;
        if let Some(r) = t.strip_prefix('-') {
            neg = true;
            t = r;
        } else if let Some(r) = t.strip_prefix('+') {
            t = r;
        }
        let mut radix = radix;
        if radix == 0 {
            if t.starts_with("0x") || t.starts_with("0X") {
                radix = 16;
                t = &t[2..];
            } else {
                radix = 10;
            }
        } else if !(2..=36).contains(&radix) {
            return f64::NAN;
        } else if radix == 16 && (t.starts_with("0x") || t.starts_with("0X")) {
            t = &t[2..];
        }
        let mut val: f64 = 0.0;
        let mut any = false;
        for ch in t.chars() {
            let d = match ch.to_digit(radix as u32) {
                Some(d) => d as f64,
                None => break,
            };
            val = val * radix as f64 + d;
            any = true;
        }
        if !any {
            return f64::NAN;
        }
        return if neg { -val } else { val };
    }
    if mode == 1 {
        // parseFloat prefix (Batch FV).
        let t = s.trim_start();
        let mut end = 0usize;
        let b = t.as_bytes();
        if end < b.len() && (b[end] == b'+' || b[end] == b'-') {
            end += 1;
        }
        if t[end..].starts_with("Infinity") {
            return if t.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        let mut seen_digit = false;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
            seen_digit = true;
        }
        if end < b.len() && b[end] == b'.' {
            let mut j = end + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
                seen_digit = true;
            }
            if seen_digit {
                end = j;
            }
        }
        if !seen_digit {
            return f64::NAN;
        }
        if end < b.len() && (b[end] == b'e' || b[end] == b'E') {
            let mut j = end + 1;
            if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            let mut exp_digits = false;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
                exp_digits = true;
            }
            if exp_digits {
                end = j;
            }
        }
        return t[..end].parse::<f64>().unwrap_or(f64::NAN);
    }
    // mode 0: JS ToNumber on a string (Batch FR semantics).
    let t = s.trim();
    if t.is_empty() {
        return 0.0;
    }
    // Batch PAD: 0x/0b/0o via f64 accumulation (no i64 overflow).
    let radix = if t.starts_with("0x") || t.starts_with("0X") {
        Some((&t[2..], 16))
    } else if t.starts_with("0b") || t.starts_with("0B") {
        Some((&t[2..], 2))
    } else if t.starts_with("0o") || t.starts_with("0O") {
        Some((&t[2..], 8))
    } else {
        None
    };
    if let Some((digits, radix)) = radix {
        if digits.is_empty() {
            return f64::NAN;
        }
        let mut acc = 0.0f64;
        for c in digits.chars() {
            match c.to_digit(radix) {
                Some(d) => acc = acc * radix as f64 + d as f64,
                None => return f64::NAN,
            }
        }
        return acc;
    }
    if t == "Infinity" || t == "+Infinity" {
        return f64::INFINITY;
    }
    if t == "-Infinity" {
        return f64::NEG_INFINITY;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

pub fn array_index_of(v: &Value) -> Option<usize> {
    match v {
        Value::Num(n) if *n >= 0.0 && *n == n.trunc() && *n < 4_294_967_295.0 => Some(*n as usize),
        Value::Str(s) => {
            if s.is_empty() || (s.len() > 1 && s.starts_with('0')) {
                return None;
            }
            match s.parse::<u64>() {
                Ok(n) if n < 4_294_967_295 => Some(n as usize),
                _ => None,
            }
        }
        _ => None,
    }
}

impl Value {
    pub fn to_display(&self) -> String {
        match self {
            Value::Num(n) => js_num_to_string(*n),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => s.clone(),
            Value::Fn(_) => "function".into(),
            Value::Iter(_) => "[object Iterator]".into(),
            Value::Map(m) => if m.borrow().weak {
                "[object WeakMap]"
            } else {
                "[object Map]"
            }
            .into(),
            Value::Set(s) => if s.borrow().weak {
                "[object WeakSet]"
            } else {
                "[object Set]"
            }
            .into(),
            Value::Obj { .. } | Value::ObjRt { .. } => "[object Object]".into(),
            Value::Arr(a) => a
                .borrow()
                .elems
                .iter()
                .map(|v| match v {
                    // PAH56: the reserved NaN payload in a slot is JS
                    // `undefined` for array display (a scalar NaN that
                    // merely propagated through arithmetic stays NaN).
                    Value::Num(n) if n.to_bits() == anagama_tir::UNDEF_MARKER_BITS => {
                        "undefined".into()
                    }
                    _ => v.to_display(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Value::Void | Value::Hole => "undefined".into(),
            Value::Null => "null".into(),
            Value::Cell(c) => c.borrow().to_display(),
            Value::Tdz => "undefined".into(),
            Value::BigInt(b) => b.to_decimal_string(),
        }
    }
    pub fn kind_name(&self) -> &'static str {
        match self {
            Value::Num(_) => "number",
            Value::Bool(_) => "boolean",
            Value::Str(_) => "string",
            Value::Fn(_) => "function",
            Value::Obj { .. }
            | Value::ObjRt { .. }
            | Value::Arr(_)
            | Value::Iter(_)
            | Value::Map(_)
            | Value::Set(_) => "object",
            Value::Cell(_) => "cell",
            Value::Tdz => "undefined",
            Value::Void | Value::Hole => "undefined",
            Value::Null => "object",
            Value::BigInt(_) => "bigint",
        }
    }
    fn truthy(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::Void | Value::Null => false,
            Value::BigInt(b) => !b.is_zero(),
            _ => true,
        }
    }
    fn as_num(&self) -> Result<f64, String> {
        match self {
            Value::Num(n) => Ok(*n),
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            _ => Err(format!("expected number, got {}", self.kind_name())),
        }
    }
}

/// Property attributes tracked by the T0 integrity side table
/// (Batch PAH48). Absent means the ordinary all-true data default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PropAttrs {
    writable: bool,
    enumerable: bool,
    configurable: bool,
}

impl PropAttrs {
    const DATA: PropAttrs = PropAttrs {
        writable: true,
        enumerable: true,
        configurable: true,
    };
    /// Defaults for a property created through [[DefineOwnProperty]].
    const NEW: PropAttrs = PropAttrs {
        writable: false,
        enumerable: false,
        configurable: false,
    };
}

/// Non-owning identity token for an object-like Value, so a recycled
/// allocation can never inherit a dead object's attributes.
#[derive(Debug, Clone)]
enum ObjToken {
    Obj {
        fields: std::rc::Weak<RefCell<Vec<Value>>>,
    },
    ObjRt {
        heap: std::rc::Weak<RefCell<anagama_rt::RtHeap>>,
        rref: anagama_rt::CageRef,
    },
    Arr(std::rc::Weak<RefCell<ArrVal>>),
    Fn(std::rc::Weak<ClosureVal>),
}

/// T0 runtime handler: a catch entry or a finally entry (mirrors the D0
/// completion design in anagama-lower-dyn).
#[derive(Debug)]
enum Handler {
    Catch { block: usize },
    Finally { block: usize, site: u32 },
}

/// What an abrupt exit carries across finalizers.
#[derive(Debug, Clone)]
enum Completion {
    Normal,
    Return(Option<Value>),
    Throw(Value),
    Jump { target: usize, unwind_to: usize },
}

#[derive(Default)]
struct PrintLine {
    text: String,
    has_arg: bool,
}

/// Per-frame handler stack plus one completion slot per finally site.
#[derive(Debug, Default)]
struct HandlerStack {
    entries: Vec<Handler>,
    pending: std::collections::HashMap<u32, Completion>,
}

impl HandlerStack {
    fn push(&mut self, h: Handler) {
        self.entries.push(h);
    }
    fn pop(&mut self) -> Option<Handler> {
        self.entries.pop()
    }
    fn set_pending(&mut self, site: u32, c: Completion) {
        self.pending.insert(site, c);
    }
    fn take_pending(&mut self, site: u32) -> Option<Completion> {
        self.pending.remove(&site)
    }
}

/// Where a resumed completion sends the frame.
enum Resume {
    Block(usize),
    Return(Value),
    /// The thrown value escaped the frame (the caller may still catch it).
    Abort(Value),
}

/// Resume an abrupt completion against the handler stack: pop catch
/// handlers it leaves, run the next finally (saving the completion for
/// its EndFinally), or finish it.
fn resume_completion(
    handlers: &mut HandlerStack,
    caught: &mut Option<Value>,
    c: Completion,
) -> Result<Resume, String> {
    match c {
        Completion::Normal => Err("normal completion is not abrupt".into()),
        Completion::Return(v) => {
            while let Some(h) = handlers.pop() {
                match h {
                    Handler::Catch { .. } => {}
                    Handler::Finally { block, site } => {
                        handlers.set_pending(site, Completion::Return(v));
                        return Ok(Resume::Block(block));
                    }
                }
            }
            Ok(Resume::Return(v.unwrap_or(Value::Void)))
        }
        Completion::Throw(v) => match handlers.pop() {
            Some(Handler::Catch { block }) => {
                *caught = Some(v);
                Ok(Resume::Block(block))
            }
            Some(Handler::Finally { block, site }) => {
                handlers.set_pending(site, Completion::Throw(v));
                Ok(Resume::Block(block))
            }
            None => Ok(Resume::Abort(v)),
        },
        Completion::Jump { target, unwind_to } => {
            while handlers.entries.len() > unwind_to {
                match handlers.pop().expect("entries non-empty") {
                    Handler::Catch { .. } => {}
                    Handler::Finally { block, site } => {
                        handlers.set_pending(site, Completion::Jump { target, unwind_to });
                        return Ok(Resume::Block(block));
                    }
                }
            }
            Ok(Resume::Block(target))
        }
    }
}

/// One active T0 JS call frame for `Error.stack` capture.
#[derive(Debug, Clone)]
struct CallFrame {
    label: String,
    loc: Option<(u32, u32)>,
}

pub struct Vm<'m> {
    module: &'m Module,
    pub output: Vec<String>,
    depth: usize,
    host: Option<Box<dyn anagama_host::Host>>,
    rt: Option<Rc<RefCell<anagama_rt::RtHeap>>>,
    rt_layouts: HashMap<u32, u32>,
    rt_side: HashMap<(u32, u32), Value>,
    /// Batch PAH48: Object integrity attributes keyed by object id.
    prop_attrs: HashMap<(usize, String), (ObjToken, PropAttrs)>,
    /// Objects made non-extensible by preventExtensions/freeze/seal.
    non_extensible: HashMap<usize, ObjToken>,
    /// Dynamic properties added through `any`-typed field assignment on
    /// objects whose static shape does not declare the field.
    dyn_fields: HashMap<(usize, String), (ObjToken, Value)>,
    /// Insertion order of dynamic field names per object id (JS own-key
    /// order is observable through `Object.keys`).
    dyn_order: HashMap<usize, Vec<String>>,
    /// PAH53: canonical function values for T0 `FnRef` (identity is
    /// observable: `f === f` must hold for the same function).
    fn_cache: HashMap<u32, Rc<ClosureVal>>,
    /// T0 `Function.prototype.bind` results keyed by the wrapper's
    /// allocation identity. The wrapper Rc is kept alive here so the
    /// address cannot be reused while the Vm lives.
    bound_fns: HashMap<usize, (Rc<ClosureVal>, BoundFn)>,
    /// The value of the last throw that escaped a frame: `exec_function`
    /// reports errors as strings, but a caller's catch must receive the
    /// original thrown value (an Error object, a number, ...).
    thrown: Option<Value>,
    /// Optional per-frame block-step budget for bounded fuzz runs.
    step_budget: Option<u64>,
    /// Active JS call frames, outermost first.
    call_stack: Vec<CallFrame>,
    /// `Error.stackTraceLimit` (V8 default 10).
    stack_trace_limit: f64,
}

impl<'m> Vm<'m> {
    pub fn new(module: &'m Module) -> Self {
        // RtHeap-backed objects are the default (Batch G flip); the legacy
        // Rc-object path remains via without_rt() for comparison tests.
        Self {
            module,
            output: Vec::new(),
            depth: 0,
            host: None,
            rt: None,
            rt_layouts: HashMap::new(),
            rt_side: HashMap::new(),
            prop_attrs: HashMap::new(),
            non_extensible: HashMap::new(),
            dyn_fields: HashMap::new(),
            dyn_order: HashMap::new(),
            fn_cache: HashMap::new(),
            bound_fns: HashMap::new(),
            thrown: None,
            step_budget: None,
            call_stack: Vec::new(),
            stack_trace_limit: 10.0,
        }
        .with_rt()
    }

    /// Cap the block-step count per frame (deterministic bounded fuzzing).
    pub fn with_step_budget(mut self, budget: Option<u64>) -> Self {
        self.step_budget = budget;
        self
    }

    pub fn without_rt(mut self) -> Self {
        self.rt = None;
        self.rt_layouts.clear();
        self.rt_side.clear();
        self
    }

    pub fn with_host(mut self, host: Box<dyn anagama_host::Host>) -> Self {
        self.host = Some(host);
        self
    }

    /// Enable RtHeap-backed objects (migration slice): ObjectNew/FieldGet/
    /// FieldSet/JsonParse decode into the arena; non-scalar field values
    /// (arrays, closures, legacy objects) live in a side table keyed by
    /// (cage ref, field index) and are read back transparently.
    pub fn with_rt(mut self) -> Self {
        let mut h = anagama_rt::RtHeap::new();
        h.enable_gc();
        let heap = Rc::new(RefCell::new(h));
        let mut layouts = HashMap::new();
        {
            let mut h = heap.borrow_mut();
            for (i, sh) in self.module.shapes.iter().enumerate() {
                let fields = sh
                    .fields
                    .iter()
                    .map(|(n, ty)| {
                        let name_id = h.strings.intern(n);
                        anagama_rt::FieldDesc {
                            name_id,
                            abi: anagama_repr::abi_of(ty),
                        }
                    })
                    .collect();
                let lid = h.intern_layout(anagama_rt::LayoutDesc { fields });
                layouts.insert(i as u32, lid);
            }
        }
        self.rt = Some(heap);
        self.rt_layouts = layouts;
        self
    }

    // ---- Batch PAH48: Object integrity statics -------------------

    /// PAH52: unwrap a native iterator value (through closure cells).
    fn iter_of(v: &Value) -> Option<Rc<RefCell<IterVal>>> {
        match v {
            Value::Iter(i) => Some(i.clone()),
            Value::Cell(c) => Self::iter_of(&c.borrow()),
            _ => None,
        }
    }

    /// PAH52/PAH60: open the default iterator of a value (an iterator is
    /// its own iterable; user iterables are driven through
    /// `@@iterator`). Shared by for-of and the Map/Set constructors so a
    /// user iterator init follows the same protocol.
    fn open_iter(&mut self, c: &Value) -> Result<Value, String> {
        // An iterator is already iterable (its @@iterator returns
        // itself), so for-of over `m.keys()` reuses the same cursor.
        if let Value::Iter(it) = c {
            return Ok(Value::Iter(it.clone()));
        }
        let target = match c {
            Value::Arr(a) => IterTarget::Arr(a.clone()),
            Value::Str(s) => IterTarget::Str(s.clone()),
            Value::Map(m) => IterTarget::Map(m.clone(), IterMode::Entries),
            Value::Set(s) => IterTarget::Set(s.clone(), IterMode::Values),
            // PAH53: user iterable: call its `@@iterator`. Functions are
            // objects too, so an iterable function (a `@@iterator` prop)
            // follows the same protocol.
            v @ (Value::Obj { .. } | Value::ObjRt { .. } | Value::Fn(_)) => {
                let m = self
                    .get_field(v, "__sym_iterator")?
                    .ok_or_else(|| format!("TypeError: {} is not iterable", v.kind_name()))?;
                // PAH54: `@@iterator` is called with the iterable as
                // `this`; a hoisted method receives it as its first
                // parameter (plain functions keep the no-arg call).
                let it = self.call_protocol_method(&m, v.clone(), &[])?;
                if !matches!(it, Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_)) {
                    return Err("TypeError: iterator result is not an object".to_string());
                }
                IterTarget::User(it)
            }
            other => {
                return Err(format!(
                    "for-of over {} is not iterable in T0",
                    other.kind_name()
                ));
            }
        };
        Ok(Value::Iter(Rc::new(RefCell::new(IterVal {
            target,
            index: 0,
            current: Value::Void,
            done: false,
        }))))
    }

    /// PAH52/PAH53: advance a native iterator one step, driving a user
    /// iterator object through its `next()` method. Returns `done`.
    fn step_iter(&mut self, it: &Rc<RefCell<IterVal>>) -> Result<bool, String> {
        let target = it.borrow().target.clone();
        if let IterTarget::User(obj) = target {
            // PAH53: `next()` returning { value, done }.
            if it.borrow().done {
                return Ok(true);
            }
            let next = self
                .get_field(&obj, "next")?
                .ok_or_else(|| "TypeError: iterator has no next method".to_string())?;
            // PAH54: `next` is called with the iterator as `this`.
            let res = self.call_protocol_method(&next, obj.clone(), &[])?;
            if !matches!(res, Value::Obj { .. } | Value::ObjRt { .. }) {
                return Err("TypeError: iterator result is not an object".into());
            }
            let done = self
                .get_field(&res, "done")?
                .map(|v| v.truthy())
                .unwrap_or(false);
            let value = self.get_field(&res, "value")?.unwrap_or(Value::Void);
            let mut b = it.borrow_mut();
            b.done = done;
            b.current = value;
            Ok(done)
        } else {
            it.borrow_mut().step()
        }
    }

    /// Close an iterator (spec IteratorClose): a user iterator that is
    /// not done has its `return` method called with itself as `this`;
    /// native iterators have no `return`, so close is a no-op for them.
    /// The iterator is marked done either way.
    fn close_iter(&mut self, it: &Rc<RefCell<IterVal>>) -> Result<(), String> {
        let target = it.borrow().target.clone();
        let done = it.borrow().done;
        if let IterTarget::User(obj) = target
            && !done
            && let Some(ret) = self.get_field(&obj, "return")?
        {
            match ret {
                Value::Void | Value::Null => {}
                Value::Fn(_) => {
                    // `return` is called with the iterator as `this`.
                    let r = self.call_protocol_method(&ret, obj.clone(), &[])?;
                    if !matches!(r, Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_)) {
                        return Err(
                            "TypeError: iterator return result is not an object".to_string()
                        );
                    }
                }
                other => {
                    return Err(format!(
                        "TypeError: iterator return is not callable ({})",
                        other.kind_name()
                    ));
                }
            }
        }
        it.borrow_mut().done = true;
        Ok(())
    }

    /// PAH60: run a Map/Set prototype method selected at run time (the
    /// receiver's static type was `any`). Mirrors the dedicated ops plus
    /// `clear`/`forEach`. `forEach` walks the live entry list by index;
    /// the spec's tombstone bookkeeping for entries deleted mid-callback
    /// is not reproduced (recorded).
    fn coll_method(&mut self, recv: &Value, method: &str, args: &[Value]) -> Result<Value, String> {
        let recv = match recv {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Void);
        // Weak collections expose only get/set/has/delete (Map) or
        // add/has/delete (Set).
        match &recv {
            Value::Map(m)
                if m.borrow().weak && !matches!(method, "get" | "set" | "has" | "delete") =>
            {
                return Err(format!(
                    "TypeError: WeakMap.prototype.{method} is not a function"
                ));
            }
            Value::Set(s) if s.borrow().weak && !matches!(method, "add" | "has" | "delete") => {
                return Err(format!(
                    "TypeError: WeakSet.prototype.{method} is not a function"
                ));
            }
            _ => {}
        }
        match &recv {
            Value::Map(m) => match method {
                "get" => {
                    let kv = arg(0);
                    Ok(m.borrow()
                        .entries
                        .iter()
                        .find(|(k, _)| Self::same_value_zero(k, &kv))
                        .map(|(_, v)| v.clone())
                        .unwrap_or(Value::Void))
                }
                "set" => {
                    let (kv, vv) = (arg(0), arg(1));
                    let mut b = m.borrow_mut();
                    match b
                        .entries
                        .iter_mut()
                        .find(|(k, _)| Self::same_value_zero(k, &kv))
                    {
                        Some(e) => e.1 = vv,
                        None => b.entries.push((kv, vv)),
                    }
                    Ok(recv.clone())
                }
                "has" => {
                    let kv = arg(0);
                    Ok(Value::Bool(
                        m.borrow()
                            .entries
                            .iter()
                            .any(|(k, _)| Self::same_value_zero(k, &kv)),
                    ))
                }
                "delete" => {
                    let kv = arg(0);
                    let mut b = m.borrow_mut();
                    match b
                        .entries
                        .iter()
                        .position(|(k, _)| Self::same_value_zero(k, &kv))
                    {
                        Some(i) => {
                            b.entries.remove(i);
                            Ok(Value::Bool(true))
                        }
                        None => Ok(Value::Bool(false)),
                    }
                }
                "clear" => {
                    m.borrow_mut().entries.clear();
                    Ok(Value::Void)
                }
                "keys" | "values" | "entries" => Ok(Value::Iter(Rc::new(RefCell::new(IterVal {
                    target: IterTarget::Map(
                        m.clone(),
                        match method {
                            "keys" => IterMode::Keys,
                            "values" => IterMode::Values,
                            _ => IterMode::Entries,
                        },
                    ),
                    index: 0,
                    current: Value::Void,
                    done: false,
                })))),
                "forEach" => {
                    let cb = arg(0);
                    let mut i = 0;
                    loop {
                        let entry = {
                            let b = m.borrow();
                            if i >= b.entries.len() {
                                break;
                            }
                            Some(b.entries[i].clone())
                        };
                        let (k, v) = entry.unwrap();
                        self.call_protocol_method(&cb, Value::Void, &[v, k, recv.clone()])?;
                        i += 1;
                    }
                    Ok(Value::Void)
                }
                _ => Err(format!(
                    "Map.{method} unsupported in sealed tier (T0 subset)"
                )),
            },
            Value::Set(s) => match method {
                "add" => {
                    let item = arg(0);
                    let mut b = s.borrow_mut();
                    if !b.entries.iter().any(|e| Self::same_value_zero(e, &item)) {
                        b.entries.push(item);
                    }
                    Ok(recv.clone())
                }
                "has" => {
                    let item = arg(0);
                    Ok(Value::Bool(
                        s.borrow()
                            .entries
                            .iter()
                            .any(|e| Self::same_value_zero(e, &item)),
                    ))
                }
                "delete" => {
                    let item = arg(0);
                    let mut b = s.borrow_mut();
                    match b
                        .entries
                        .iter()
                        .position(|e| Self::same_value_zero(e, &item))
                    {
                        Some(i) => {
                            b.entries.remove(i);
                            Ok(Value::Bool(true))
                        }
                        None => Ok(Value::Bool(false)),
                    }
                }
                "clear" => {
                    s.borrow_mut().entries.clear();
                    Ok(Value::Void)
                }
                "keys" | "values" | "entries" => Ok(Value::Iter(Rc::new(RefCell::new(IterVal {
                    target: IterTarget::Set(
                        s.clone(),
                        if method == "entries" {
                            IterMode::Entries
                        } else {
                            IterMode::Values
                        },
                    ),
                    index: 0,
                    current: Value::Void,
                    done: false,
                })))),
                "forEach" => {
                    let cb = arg(0);
                    let mut i = 0;
                    loop {
                        let item = {
                            let b = s.borrow();
                            if i >= b.entries.len() {
                                break;
                            }
                            Some(b.entries[i].clone())
                        };
                        let v = item.unwrap();
                        self.call_protocol_method(&cb, Value::Void, &[v.clone(), v, recv.clone()])?;
                        i += 1;
                    }
                    Ok(Value::Void)
                }
                _ => Err(format!(
                    "Set.{method} unsupported in sealed tier (T0 subset)"
                )),
            },
            other => Err(format!(
                "TypeError: {} has no Map/Set method {method}",
                other.kind_name()
            )),
        }
    }

    /// T0-only: feed the default iteration items of a value to
    /// `on_item`, as the Map/Set constructors and spread consume them.
    /// Arrays yield elements (holes as undefined), strings code points, a
    /// Map entry pairs, a Set its values and an existing native iterator is
    /// drained; `undefined`/`null` is the empty iterable the constructors
    /// accept. PAH60: a user iterable is driven through its
    /// `@@iterator`/`next` protocol. If `on_item` rejects an item, a user
    /// iterator is closed with `return` before the error propagates
    /// (IteratorClose), so a failing constructor does not leak the
    /// iterator.
    fn for_each_iter_item(
        &mut self,
        v: &Value,
        mut on_item: impl FnMut(&mut Self, Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let v = match v {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        match &v {
            Value::Void | Value::Null => Ok(()),
            Value::Arr(a) => {
                // Snapshot first: the callback may mutate the array.
                let items: Vec<Value> = a
                    .borrow()
                    .elems
                    .iter()
                    .map(|e| match e {
                        Value::Hole => Value::Void,
                        other => other.clone(),
                    })
                    .collect();
                for item in items {
                    on_item(self, item)?;
                }
                Ok(())
            }
            Value::Str(s) => {
                let items: Vec<Value> = js_code_points(s).into_iter().map(Value::Str).collect();
                for item in items {
                    on_item(self, item)?;
                }
                Ok(())
            }
            Value::Map(m) => {
                let items: Vec<Value> = m
                    .borrow()
                    .entries
                    .iter()
                    .map(|(k, val)| entry_pair(k, val))
                    .collect();
                for item in items {
                    on_item(self, item)?;
                }
                Ok(())
            }
            Value::Set(s) => {
                let items = s.borrow().entries.clone();
                for item in items {
                    on_item(self, item)?;
                }
                Ok(())
            }
            Value::Iter(_) | Value::Obj { .. } | Value::ObjRt { .. } | Value::Fn(_) => {
                let Value::Iter(it) = self.open_iter(&v)? else {
                    return Err("iterator open did not produce an iterator".into());
                };
                loop {
                    let done = self.step_iter(&it)?;
                    if done {
                        return Ok(());
                    }
                    let item = it.borrow().current.clone();
                    if let Err(e) = on_item(self, item) {
                        // IteratorClose keeps the original error unless
                        // `return` itself throws (then that one wins).
                        self.close_iter(&it)?;
                        return Err(e);
                    }
                }
            }
            other => Err(format!("TypeError: {} is not iterable", other.kind_name())),
        }
    }

    /// T0-only: materialize a value's default iteration items into a
    /// vector (spread and the collection constructors share this).
    fn iter_default_items(&mut self, v: &Value) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        self.for_each_iter_item(v, |_, item| {
            out.push(item);
            Ok(())
        })?;
        Ok(out)
    }

    /// PAH53: read an own property by name from a T0 value, following
    /// the static shape of objects (the name is resolved to an offset).
    /// `None` means the shape has no such field.
    fn get_field(&mut self, v: &Value, name: &str) -> Result<Option<Value>, String> {
        match v {
            Value::Obj { shape, fields } => {
                let sid = shape.get() as usize;
                if let Some(off) = self.module.shapes.get(sid).and_then(|s| s.offset(name)) {
                    return Ok(fields.borrow().get(off).cloned());
                }
                Ok(self.dyn_field_get(v, name))
            }
            Value::ObjRt { rref, shape, .. } => {
                let sid = shape.get() as usize;
                if let Some((off, fty)) = self
                    .module
                    .shapes
                    .get(sid)
                    .and_then(|s| s.offset(name).map(|o| (o, s.fields[o].1.clone())))
                {
                    return Ok(Some(self.rt_decode(*rref, off as u32, &fty)));
                }
                Ok(self.dyn_field_get(v, name))
            }
            // PAH60: `.size` on an `any`-typed Map/Set stays dispatched.
            Value::Map(m) if name == "size" => Ok(Some(if m.borrow().weak {
                Value::Void
            } else {
                Value::Num(m.borrow().entries.len() as f64)
            })),
            Value::Set(s) if name == "size" => Ok(Some(if s.borrow().weak {
                Value::Void
            } else {
                Value::Num(s.borrow().entries.len() as f64)
            })),
            Value::Arr(a) => Ok(if name == "length" {
                Some(Value::Num(a.borrow().elems.len() as f64))
            } else {
                a.borrow().prop(name)
            }),
            Value::Str(s) if name == "length" => Ok(Some(Value::Num(utf16_len(s) as f64))),
            Value::Fn(cl) => Ok(cl
                .props
                .borrow()
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())),
            Value::Cell(c) => {
                let inner = c.borrow().clone();
                self.get_field(&inner, name)
            }
            _ => Ok(None),
        }
    }

    /// Write an own property by name on a dynamic T0 receiver (`any`
    /// field assignment). Objects resolve the field through their static
    /// shape; arrays and function values carry a dynamic property list.
    fn set_field(&mut self, v: &Value, name: &str, val: Value) -> Result<(), String> {
        let v = match v {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        if !self.prop_attrs_of(&v, name).writable {
            return Ok(());
        }
        match &v {
            Value::Obj { shape, fields } => {
                let sid = shape.get() as usize;
                if let Some(off) = self.module.shapes.get(sid).and_then(|s| s.offset(name)) {
                    if off >= fields.borrow().len() {
                        return Err(format!("field set out of range for field {name}"));
                    }
                    fields.borrow_mut()[off] = val;
                    return Ok(());
                }
                self.dyn_field_set(&v, name, val)
            }
            Value::ObjRt { rref, shape, .. } => {
                let sid = shape.get() as usize;
                if let Some(off) = self.module.shapes.get(sid).and_then(|s| s.offset(name)) {
                    self.rt_store_dyn(*rref, off as u32, &val);
                    return Ok(());
                }
                self.dyn_field_set(&v, name, val)
            }
            Value::Arr(a) => {
                if name == "length" {
                    let n = dyn_to_number(&val);
                    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > 4_294_967_295.0 {
                        return Err("RangeError: Invalid array length".into());
                    }
                    let len = n as usize;
                    let mut b = a.borrow_mut();
                    if len < b.elems.len() {
                        b.elems.truncate(len);
                    } else {
                        b.elems.resize(len, Value::Hole);
                    }
                    return Ok(());
                }
                a.borrow_mut().set_prop(name, val);
                Ok(())
            }
            Value::Fn(cl) => {
                let mut props = cl.props.borrow_mut();
                if let Some((_, slot)) = props.iter_mut().find(|(n, _)| n == name) {
                    *slot = val;
                } else {
                    props.push((name.to_string(), val));
                }
                Ok(())
            }
            other => Err(format!(
                "field set on non-object {} in sealed tier",
                other.kind_name()
            )),
        }
    }

    fn dyn_field_get(&self, obj: &Value, name: &str) -> Option<Value> {
        let k = Self::obj_key(obj)?;
        let (tok, val) = self.dyn_fields.get(&(k, name.to_string()))?;
        if Self::token_matches(tok, obj) {
            Some(val.clone())
        } else {
            None
        }
    }

    fn dyn_field_set(&mut self, obj: &Value, name: &str, val: Value) -> Result<(), String> {
        if !self.is_extensible(obj) {
            return Ok(());
        }
        let Some(k) = Self::obj_key(obj) else {
            return Err(format!(
                "field set on non-object {} in sealed tier",
                obj.kind_name()
            ));
        };
        let Some(tok) = Self::obj_token(obj) else {
            return Err(format!(
                "field set on non-object {} in sealed tier",
                obj.kind_name()
            ));
        };
        let fresh = !self.dyn_fields.contains_key(&(k, name.to_string()));
        self.dyn_fields.insert((k, name.to_string()), (tok, val));
        if fresh {
            self.dyn_order.entry(k).or_default().push(name.to_string());
        }
        Ok(())
    }

    /// Own enumerable string properties of a runtime T0 value as
    /// `(key, value)` pairs in `[[OwnPropertyKeys]]` order: canonical
    /// integer indices ascending, then the remaining keys in insertion
    /// order. Static shape fields come first, followed by dynamic fields
    /// added through an `any` receiver.
    fn dyn_own_entries(&mut self, v: &Value) -> Result<Vec<(String, Value)>, String> {
        let v = match v {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        let mut out: Vec<(String, Value)> = Vec::new();
        let push = |out: &mut Vec<(String, Value)>, name: String, val: Value| {
            if name.starts_with("__sym_") || out.iter().any(|(n, _)| n == &name) {
                return;
            }
            out.push((name, val));
        };
        match &v {
            Value::Obj { shape, fields } => {
                let sid = shape.get() as usize;
                if let Some(sh) = self.module.shapes.get(sid) {
                    for (i, (n, _)) in sh.fields.iter().enumerate() {
                        if n.starts_with("__sym_") {
                            continue;
                        }
                        if !self.prop_attrs_of(&v, n).enumerable {
                            continue;
                        }
                        let pv = fields.borrow().get(i).cloned().unwrap_or(Value::Void);
                        push(&mut out, n.clone(), pv);
                    }
                }
            }
            Value::ObjRt { rref, shape, .. } => {
                let sid = shape.get() as usize;
                let rref = *rref;
                let fields = self
                    .module
                    .shapes
                    .get(sid)
                    .map(|s| s.fields.clone())
                    .unwrap_or_default();
                for (i, (n, fty)) in fields.iter().enumerate() {
                    if n.starts_with("__sym_") {
                        continue;
                    }
                    if !self.prop_attrs_of(&v, n).enumerable {
                        continue;
                    }
                    let pv = self.rt_decode(rref, i as u32, fty);
                    push(&mut out, n.clone(), pv);
                }
            }
            Value::Arr(a) => {
                let b = a.borrow();
                for (i, e) in b.elems.iter().enumerate() {
                    if !matches!(e, Value::Hole) {
                        push(&mut out, i.to_string(), e.clone());
                    }
                }
                for (n, val) in &b.props {
                    if n.starts_with("__sym_") || !self.prop_attrs_of(&v, n).enumerable {
                        continue;
                    }
                    push(&mut out, n.clone(), val.clone());
                }
            }
            Value::Str(st) => {
                for i in 0..utf16_len(st) {
                    let ch = utf16_char_at(st, i).map(Value::Str).unwrap_or(Value::Void);
                    push(&mut out, i.to_string(), ch);
                }
            }
            Value::Fn(cl) => {
                for (n, val) in cl.props.borrow().iter() {
                    if !self.prop_attrs_of(&v, n).enumerable {
                        continue;
                    }
                    push(&mut out, n.clone(), val.clone());
                }
            }
            Value::Null | Value::Void | Value::Hole | Value::Tdz => {
                return Err("TypeError: Cannot convert undefined or null to object".into());
            }
            _ => {}
        }
        // Append dynamic fields (only for object-like receivers that own
        // a slot in the side table).
        if let Some(k) = Self::obj_key(&v) {
            let names = self.dyn_order.get(&k).cloned().unwrap_or_default();
            for n in names {
                if n.starts_with("__sym_") || out.iter().any(|(x, _)| x == &n) {
                    continue;
                }
                if !self.prop_attrs_of(&v, &n).enumerable {
                    continue;
                }
                if let Some((tok, val)) = self.dyn_fields.get(&(k, n.clone())).cloned()
                    && Self::token_matches(&tok, &v)
                {
                    push(&mut out, n, val);
                }
            }
        }
        fn canon(s: &str) -> Option<u64> {
            if s.is_empty()
                || (s.len() > 1 && s.starts_with('0'))
                || !s.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            s.parse::<u64>().ok().filter(|n| *n < 4_294_967_295)
        }
        out.sort_by_key(|(k, _)| canon(k).map(|n| (0u8, n)).unwrap_or((1, 0)));
        Ok(out)
    }

    /// Read a dynamic property by runtime key (`any[key]`): numeric keys
    /// index arrays and strings, string keys resolve object/fn properties.
    fn dyn_key_get(&mut self, obj: &Value, key: &Value) -> Result<Value, String> {
        let obj = match obj {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        let key = match key {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        match &key {
            Value::Num(n) => {
                if *n >= 0.0 && n.fract() == 0.0 {
                    let i = *n as usize;
                    match &obj {
                        Value::Arr(a) => {
                            return Ok(a.borrow().elems.get(i).cloned().unwrap_or(Value::Void));
                        }
                        Value::Str(s) => {
                            return Ok(utf16_char_at(s, i).map(Value::Str).unwrap_or(Value::Void));
                        }
                        _ => {}
                    }
                }
                self.dyn_key_get(&obj, &Value::Str(js_num_to_string(*n)))
            }
            Value::Str(s) => {
                if let Value::Str(st) = &obj {
                    if let Some(i) = array_index_of(&Value::Str(s.clone())) {
                        return Ok(utf16_char_at(st, i).map(Value::Str).unwrap_or(Value::Void));
                    }
                    return Ok(if s == "length" {
                        Value::Num(utf16_len(st) as f64)
                    } else {
                        Value::Void
                    });
                }
                if let Value::Arr(a) = &obj {
                    if let Some(i) = array_index_of(&Value::Str(s.clone())) {
                        return Ok(a.borrow().elems.get(i).cloned().unwrap_or(Value::Void));
                    }
                    if s == "length" {
                        return Ok(Value::Num(a.borrow().elems.len() as f64));
                    }
                    return Ok(a.borrow().prop(s).unwrap_or(Value::Void));
                }
                Ok(self.get_field(&obj, s)?.unwrap_or(Value::Void))
            }
            _ => self.dyn_key_get(&obj, &Value::Str(dyn_to_string(&key))),
        }
    }

    /// Write a dynamic property by runtime key (`any[key] = v`).
    fn dyn_key_set(&mut self, obj: &Value, key: &Value, val: Value) -> Result<(), String> {
        let obj = match obj {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        let key = match key {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        let name = match &key {
            Value::Str(s) => s.clone(),
            Value::Num(n) => js_num_to_string(*n),
            other => other.to_display(),
        };
        if let Value::Arr(a) = &obj
            && let Some(i) = array_index_of(&Value::Str(name.clone()))
        {
            let mut b = a.borrow_mut();
            if i >= b.elems.len() {
                b.elems.resize(i + 1, Value::Hole);
            }
            b.elems[i] = val;
            return Ok(());
        }
        if let Value::Str(_) = &obj {
            return Err("index set on string".into());
        }
        self.set_field(&obj, &name, val)
    }

    /// PAH53: call a T0 function value. In T0 a `Value::Fn` carries the
    /// index of a TIR function; extra arguments are ignored like JS.
    /// `this` is passed to a callee whose leading parameter is the
    /// hoisted-method receiver (`__this_*`); otherwise it is dropped.
    fn call_fn_value(
        &mut self,
        f: &Value,
        args: &[Value],
        this: Option<&Value>,
    ) -> Result<Value, String> {
        let f = match f {
            Value::Cell(c) => c.borrow().clone(),
            other => other.clone(),
        };
        let Value::Fn(cl) = f else {
            return Err(format!("TypeError: {} is not a function", f.kind_name()));
        };
        if let Some((_, bound)) = self.bound_fns.get(&(Rc::as_ptr(&cl) as usize)).cloned() {
            let mut all = bound.args;
            all.extend_from_slice(args);
            return self.call_fn_value(&Value::Fn(bound.target), &all, Some(&bound.this));
        }
        let func = self
            .module
            .functions
            .get(cl.func as usize)
            .cloned()
            .ok_or_else(|| "call of non-T0 function value".to_string())?;
        if self.depth > 4096 {
            return Err("call depth exceeded".into());
        }
        // Captured boxes follow the declared parameters in the callee's
        // parameter list; user arguments beyond the declared arity are
        // ignored like JS unless a rest parameter collects them.
        let caps = cl.captures.borrow().clone();
        let declared = func.params.len().saturating_sub(caps.len());
        let wants_this = func
            .params
            .first()
            .map(|(n, _)| n.starts_with("__this_"))
            .unwrap_or(false);
        let mut argv: Vec<Value> = Vec::with_capacity(declared + caps.len());
        if wants_this {
            argv.push(this.cloned().unwrap_or(Value::Void));
        }
        let base = argv.len();
        let fixed_end = func.rest.unwrap_or(declared);
        let take = fixed_end.saturating_sub(base).min(args.len());
        argv.extend_from_slice(&args[..take]);
        argv.resize(declared, Value::Void);
        let rest_tail: Option<Vec<Value>> = if func.rest.is_some() {
            Some(args[take..].to_vec())
        } else {
            None
        };
        argv.extend(caps);
        self.depth += 1;
        let r = self.exec_function(&func, &argv, rest_tail.as_deref());
        self.depth -= 1;
        r
    }

    /// PAH54: call an iterator-protocol method with its JS `this`.
    /// T0 has no `this` register; a hoisted object-literal method takes
    /// the receiver as a leading `__this_*` parameter instead, so only
    /// those functions get the extra argument (a plain function
    /// reference keeps JS's no-argument call).
    fn call_protocol_method(
        &mut self,
        f: &Value,
        this: Value,
        args: &[Value],
    ) -> Result<Value, String> {
        self.call_fn_value(f, args, Some(&this))
    }

    /// Stable id for an object-like value (primitives have none).
    fn obj_key(v: &Value) -> Option<usize> {
        match v {
            Value::Obj { fields, .. } => Some(Rc::as_ptr(fields) as usize),
            Value::ObjRt { rref, .. } => Some(*rref as usize),
            Value::Arr(a) => Some(a.borrow().id as usize),
            Value::Fn(cl) => Some(Rc::as_ptr(cl) as usize),
            Value::Cell(c) => Self::obj_key(&c.borrow()),
            _ => None,
        }
    }

    fn obj_token(v: &Value) -> Option<ObjToken> {
        match v {
            Value::Obj { fields, .. } => Some(ObjToken::Obj {
                fields: Rc::downgrade(fields),
            }),
            Value::ObjRt { heap, rref, .. } => Some(ObjToken::ObjRt {
                heap: Rc::downgrade(heap),
                rref: *rref,
            }),
            Value::Arr(a) => Some(ObjToken::Arr(Rc::downgrade(a))),
            Value::Fn(cl) => Some(ObjToken::Fn(Rc::downgrade(cl))),
            Value::Cell(c) => Self::obj_token(&c.borrow()),
            _ => None,
        }
    }

    fn token_matches(t: &ObjToken, v: &Value) -> bool {
        match (t, v) {
            (ObjToken::Obj { fields: w }, Value::Obj { fields, .. }) => w
                .upgrade()
                .map(|rc| Rc::ptr_eq(&rc, fields))
                .unwrap_or(false),
            (
                ObjToken::ObjRt { heap, rref },
                Value::ObjRt {
                    heap: h2, rref: r2, ..
                },
            ) => {
                *rref == *r2
                    && heap
                        .upgrade()
                        .map(|h| Rc::ptr_eq(&h, h2) && !h.borrow().is_dead(*rref))
                        .unwrap_or(false)
            }
            (ObjToken::Arr(w), Value::Arr(a)) => {
                w.upgrade().map(|rc| Rc::ptr_eq(&rc, a)).unwrap_or(false)
            }
            (ObjToken::Fn(w), Value::Fn(cl)) => {
                w.upgrade().map(|rc| Rc::ptr_eq(&rc, cl)).unwrap_or(false)
            }
            _ => false,
        }
    }

    fn prop_attrs_of(&self, obj: &Value, name: &str) -> PropAttrs {
        let Some(k) = Self::obj_key(obj) else {
            return PropAttrs::DATA;
        };
        match self.prop_attrs.get(&(k, name.to_string())) {
            Some((token, attrs)) if Self::token_matches(token, obj) => *attrs,
            _ => PropAttrs::DATA,
        }
    }

    fn set_prop_attrs(&mut self, obj: &Value, name: &str, attrs: PropAttrs) {
        let Some(k) = Self::obj_key(obj) else {
            return;
        };
        let key = (k, name.to_string());
        if attrs == PropAttrs::DATA {
            self.prop_attrs.remove(&key);
        } else if let Some(token) = Self::obj_token(obj) {
            self.prop_attrs.insert(key, (token, attrs));
        }
    }

    fn is_extensible(&self, obj: &Value) -> bool {
        let Some(k) = Self::obj_key(obj) else {
            return true;
        };
        match self.non_extensible.get(&k) {
            Some(token) => !Self::token_matches(token, obj),
            None => true,
        }
    }

    fn prevent_extensions(&mut self, obj: &Value) {
        let Some(k) = Self::obj_key(obj) else {
            return;
        };
        if let Some(token) = Self::obj_token(obj) {
            self.non_extensible.insert(k, token);
        }
    }

    /// Own string key names in [[OwnPropertyKeys]] order for the static
    /// shape subset (internal `__sym_` marker fields are not JS keys).
    fn own_names(&self, target: &Value) -> Vec<String> {
        let mut names = Vec::new();
        match target {
            Value::Obj { shape, .. } | Value::ObjRt { shape, .. } => {
                if let Some(sh) = self.module.shapes.get(shape.get() as usize) {
                    for (i, (n, _)) in sh.fields.iter().enumerate() {
                        if n.starts_with("__sym_") {
                            continue;
                        }
                        if i == 0 && matches!(n.as_str(), "__anagama_number" | "__anagama_bool") {
                            continue;
                        }
                        names.push(n.clone());
                    }
                }
            }
            Value::Arr(a) => {
                let b = a.borrow();
                for (i, v) in b.elems.iter().enumerate() {
                    if !matches!(v, Value::Hole) {
                        names.push(i.to_string());
                    }
                }
                for (n, _) in &b.props {
                    if !n.starts_with("__sym_") {
                        names.push(n.clone());
                    }
                }
                names.push("length".to_string());
            }
            Value::Fn(cl) => {
                for (n, _) in cl.props.borrow().iter() {
                    names.push(n.clone());
                }
                names.extend(["length".to_string(), "name".to_string()]);
                names.push("prototype".to_string());
            }
            Value::Str(s) => {
                for i in 0..utf16_len(s) {
                    names.push(i.to_string());
                }
                names.push("length".to_string());
            }
            _ => {}
        }
        names
    }

    fn own_prop_exists(&self, target: &Value, name: &str) -> bool {
        match target {
            Value::Obj { shape, fields } => self
                .module
                .shapes
                .get(shape.get() as usize)
                .and_then(|s| s.fields.iter().position(|(n, _)| n == name))
                .is_some_and(|i| i < fields.borrow().len()),
            Value::ObjRt { shape, .. } => self
                .module
                .shapes
                .get(shape.get() as usize)
                .is_some_and(|s| s.fields.iter().any(|(n, _)| n == name)),
            Value::Arr(a) => {
                if let Some(i) = array_index_of(&Value::Str(name.to_string())) {
                    a.borrow()
                        .elems
                        .get(i)
                        .is_some_and(|v| !matches!(v, Value::Hole))
                } else if name == "length" {
                    true
                } else {
                    a.borrow().prop(name).is_some()
                }
            }
            Value::Fn(cl) => {
                matches!(name, "prototype" | "length" | "name")
                    || cl.props.borrow().iter().any(|(n, _)| n == name)
            }
            Value::Str(s) => {
                name == "length"
                    || name
                        .parse::<usize>()
                        .map(|i| i < utf16_len(s))
                        .unwrap_or(false)
            }
            _ => false,
        }
    }

    /// Own property value (no prototype walk).
    fn own_get(&mut self, target: &Value, name: &str) -> Option<Value> {
        match target {
            Value::Obj { shape, fields } => {
                let i = self
                    .module
                    .shapes
                    .get(shape.get() as usize)?
                    .fields
                    .iter()
                    .position(|(n, _)| n == name)?;
                fields.borrow().get(i).cloned()
            }
            Value::ObjRt { shape, rref, .. } => {
                let (i, ty) = self
                    .module
                    .shapes
                    .get(shape.get() as usize)?
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, (n, _))| n == name)
                    .map(|(i, (_, t))| (i, t.clone()))?;
                Some(self.rt_decode(*rref, i as u32, &ty))
            }
            Value::Arr(a) => {
                if let Some(i) = array_index_of(&Value::Str(name.to_string())) {
                    a.borrow().elems.get(i).cloned()
                } else if name == "length" {
                    Some(Value::Num(a.borrow().elems.len() as f64))
                } else {
                    a.borrow().prop(name)
                }
            }
            Value::Fn(cl) => {
                if name == "length" {
                    Some(Value::Num(0.0))
                } else if name == "name" {
                    Some(Value::Str(String::new()))
                } else {
                    cl.props
                        .borrow()
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, v)| v.clone())
                }
            }
            _ => None,
        }
    }

    /// Write an own property ignoring attribute checks ([[DefineOwnProperty]]
    /// has already validated the change).
    fn own_set_force(&mut self, target: &Value, name: &str, val: Value) -> Result<(), String> {
        match target {
            Value::Obj { shape, fields } => {
                let i = self
                    .module
                    .shapes
                    .get(shape.get() as usize)
                    .and_then(|s| s.fields.iter().position(|(n, _)| n == name))
                    .ok_or_else(|| format!("cannot add property {name} in sealed T0"))?;
                if let Some(slot) = fields.borrow_mut().get_mut(i) {
                    *slot = val;
                }
            }
            Value::ObjRt { shape, rref, .. } => {
                let (i, fty) = self
                    .module
                    .shapes
                    .get(shape.get() as usize)
                    .and_then(|s| {
                        s.fields
                            .iter()
                            .enumerate()
                            .find(|(_, (n, _))| n == name)
                            .map(|(i, (_, t))| (i, t.clone()))
                    })
                    .ok_or_else(|| format!("cannot add property {name} in sealed T0"))?;
                self.rt_encode_typed(*rref, i as u32, &val, &fty);
            }
            Value::Arr(a) => {
                if let Some(i) = array_index_of(&Value::Str(name.to_string())) {
                    let mut b = a.borrow_mut();
                    if i >= b.elems.len() {
                        b.elems.resize(i + 1, Value::Hole);
                    }
                    b.elems[i] = val;
                } else if name == "length" {
                    let n = val.as_num()?;
                    a.borrow_mut().elems.resize(n as usize, Value::Hole);
                } else {
                    a.borrow_mut().set_prop(name, val);
                }
            }
            Value::Fn(cl) => {
                let mut props = cl.props.borrow_mut();
                if let Some(slot) = props.iter_mut().find(|(n, _)| n == name) {
                    slot.1 = val;
                } else {
                    props.push((name.to_string(), val));
                }
            }
            _ => return Err("TypeError: defineProperty on non-object".into()),
        }
        Ok(())
    }

    fn set_integrity(&mut self, target: &Value, freeze: bool) {
        for n in self.own_names(target) {
            let mut attrs = self.prop_attrs_of(target, &n);
            attrs.configurable = false;
            if freeze {
                attrs.writable = false;
            }
            self.set_prop_attrs(target, &n, attrs);
        }
        self.prevent_extensions(target);
    }

    fn integrity_status(&mut self, target: &Value, frozen: bool) -> bool {
        if Self::obj_key(target).is_none() {
            return true;
        }
        if self.is_extensible(target) {
            return false;
        }
        for n in self.own_names(target) {
            let attrs = self.prop_attrs_of(target, &n);
            if attrs.configurable {
                return false;
            }
            if frozen && attrs.writable {
                return false;
            }
        }
        true
    }

    fn truthy_value(v: &Value) -> bool {
        match v {
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            Value::Void | Value::Null | Value::Hole | Value::Tdz => false,
            Value::BigInt(b) => !b.is_zero(),
            _ => true,
        }
    }

    fn same_value(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Num(x), Value::Num(y)) => {
                (x.is_nan() && y.is_nan()) || x.to_bits() == y.to_bits()
            }
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Str(x), Value::Str(y)) => js_units(x) == js_units(y),
            (Value::Null, Value::Null) => true,
            (Value::Void | Value::Hole, Value::Void | Value::Hole) => true,
            (Value::Obj { fields: x, .. }, Value::Obj { fields: y, .. }) => Rc::ptr_eq(x, y),
            (Value::Arr(x), Value::Arr(y)) => Rc::ptr_eq(x, y),
            (Value::Fn(x), Value::Fn(y)) => Rc::ptr_eq(x, y),
            (Value::ObjRt { rref: x, .. }, Value::ObjRt { rref: y, .. }) => x == y,
            (Value::BigInt(x), Value::BigInt(y)) => x == y,
            (Value::Map(x), Value::Map(y)) => Rc::ptr_eq(x, y),
            (Value::Set(x), Value::Set(y)) => Rc::ptr_eq(x, y),
            _ => false,
        }
    }

    /// JS strict equality (`===`) on dynamic values: same-kind primitives
    /// compare by value (NaN unequal, ±0 equal), objects/arrays/functions by
    /// identity, and distinct kinds are never equal.
    fn strict_eq_value(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Num(x), Value::Num(y)) => x == y,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Str(x), Value::Str(y)) => js_units(x) == js_units(y),
            (Value::Null, Value::Null) => true,
            (Value::Void | Value::Hole, Value::Void | Value::Hole) => true,
            (Value::Obj { fields: x, .. }, Value::Obj { fields: y, .. }) => Rc::ptr_eq(x, y),
            (Value::Arr(x), Value::Arr(y)) => Rc::ptr_eq(x, y),
            (Value::Fn(x), Value::Fn(y)) => Rc::ptr_eq(x, y),
            (Value::ObjRt { rref: x, .. }, Value::ObjRt { rref: y, .. }) => x == y,
            (Value::BigInt(x), Value::BigInt(y)) => x == y,
            (Value::Map(x), Value::Map(y)) => Rc::ptr_eq(x, y),
            (Value::Set(x), Value::Set(y)) => Rc::ptr_eq(x, y),
            _ => false,
        }
    }

    /// SameValueZero, the Map/Set key equality: like SameValue except
    /// +0 and -0 are equal.
    fn same_value_zero(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Num(x), Value::Num(y)) => x == y || (x.is_nan() && y.is_nan()),
            _ => Self::same_value(a, b),
        }
    }

    /// [[DefineOwnProperty]] subset for the sealed tier: data descriptors
    /// on existing shape fields / array slots (accessors rejected).
    fn define_own_property(
        &mut self,
        target: &Value,
        name: &str,
        desc: &Value,
    ) -> Result<(), String> {
        if !matches!(
            target,
            Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
        ) {
            return Err("TypeError: Object.defineProperty called on non-object".into());
        }
        let dnames = self.own_names(desc);
        let has = |n: &str| dnames.iter().any(|x| x == n);
        if has("get") || has("set") {
            return Err("accessor descriptors unsupported in sealed T0 (use --tier d0)".into());
        }
        let flag = |vm: &mut Self, n: &str| {
            vm.own_get(desc, n)
                .map(|v| Self::truthy_value(&v))
                .unwrap_or(false)
        };
        let old = self.own_get(target, name);
        let exists = old.is_some();
        let old = old.unwrap_or(Value::Void);
        let cur = if exists {
            self.prop_attrs_of(target, name)
        } else {
            PropAttrs::NEW
        };
        let reject = || -> Result<(), String> { Err("TypeError: Cannot redefine property".into()) };
        if !exists && !self.is_extensible(target) {
            return reject();
        }
        if exists && !cur.configurable {
            if (has("configurable") && flag(self, "configurable"))
                || (has("enumerable") && flag(self, "enumerable") != cur.enumerable)
            {
                return reject();
            }
            if !cur.writable {
                if has("writable") && flag(self, "writable") {
                    return reject();
                }
                if has("value") {
                    let nv = self.own_get(desc, "value").unwrap_or(Value::Void);
                    if !Self::same_value(&nv, &old) {
                        return reject();
                    }
                }
            }
        }
        let mut attrs = cur;
        if has("writable") {
            attrs.writable = flag(self, "writable");
        }
        if has("enumerable") {
            attrs.enumerable = flag(self, "enumerable");
        }
        if has("configurable") {
            attrs.configurable = flag(self, "configurable");
        }
        let new_val = if has("value") {
            Some(self.own_get(desc, "value").unwrap_or(Value::Void))
        } else if !exists {
            Some(Value::Void)
        } else {
            None
        };
        if let Some(val) = new_val {
            self.own_set_force(target, name, val)?;
        }
        self.set_prop_attrs(target, name, attrs);
        Ok(())
    }

    pub fn collect_rt(&self, roots: &[Value]) -> (usize, usize) {
        let Some(heap) = &self.rt else { return (0, 0) };
        let mut refs = Vec::new();
        fn gather(v: &Value, refs: &mut Vec<u32>, seen: &mut Vec<u32>) {
            match v {
                Value::ObjRt { rref, .. } => {
                    if !seen.contains(rref) {
                        seen.push(*rref);
                        refs.push(*rref);
                    }
                }
                Value::Arr(a) => {
                    let b = a.borrow();
                    for x in b.elems.iter() {
                        gather(x, refs, seen);
                    }
                    for (_, x) in b.props.iter() {
                        gather(x, refs, seen);
                    }
                }
                Value::Obj { fields, .. } => {
                    for x in fields.borrow().iter() {
                        gather(x, refs, seen);
                    }
                }
                _ => {}
            }
        }
        let mut seen = Vec::new();
        for r in roots {
            gather(r, &mut refs, &mut seen);
        }
        heap.borrow_mut().collect(&refs)
    }

    pub fn rt_live_count(&self) -> usize {
        self.rt
            .as_ref()
            .map(|h| h.borrow().live_count())
            .unwrap_or(0)
    }

    fn rt_encode(&mut self, rref: anagama_rt::CageRef, idx: u32, v: &Value) {
        let heap = self.rt.clone().unwrap();
        let mut h = heap.borrow_mut();
        match v {
            Value::Num(n) => {
                self.rt_side.remove(&(rref, idx));
                h.set_slot(rref, idx as usize, n.to_bits());
            }
            Value::Bool(b) => {
                self.rt_side.remove(&(rref, idx));
                h.set_slot(rref, idx as usize, if *b { 1 } else { 0 });
            }
            Value::Str(s) => {
                self.rt_side.remove(&(rref, idx));
                let id = h.strings.intern(s);
                h.set_slot(rref, idx as usize, id as u64);
            }
            Value::ObjRt { rref: nested, .. } => {
                self.rt_side.remove(&(rref, idx));
                h.set_slot(rref, idx as usize, *nested as u64);
            }
            other => {
                self.rt_side.insert((rref, idx), other.clone());
                h.set_slot(rref, idx as usize, 0);
            }
        }
    }

    /// Store a full T0 value in the field side table (used for dynamic
    /// (`Any`/union) field types and untyped writes, whose runtime kind
    /// cannot be reconstructed from the raw arena slot).
    fn rt_store_dyn(&mut self, rref: anagama_rt::CageRef, idx: u32, v: &Value) {
        let heap = self.rt.clone().unwrap();
        heap.borrow_mut().set_slot(rref, idx as usize, 0);
        self.rt_side.insert((rref, idx), v.clone());
    }

    fn rt_encode_typed(&mut self, rref: anagama_rt::CageRef, idx: u32, v: &Value, ty: &Ty) {
        if matches!(ty, Ty::Any | Ty::Union(_)) {
            self.rt_store_dyn(rref, idx, v);
        } else {
            self.rt_encode(rref, idx, v);
        }
    }

    fn rt_decode(&self, rref: anagama_rt::CageRef, idx: u32, ty: &Ty) -> Value {
        if let Some(v) = self.rt_side.get(&(rref, idx)) {
            return v.clone();
        }
        let heap = self.rt.clone().unwrap();
        let h = heap.borrow();
        let slot = h.get_slot(rref, idx as usize);
        match ty {
            Ty::Num => Value::Num(f64::from_bits(slot)),
            Ty::Bool => Value::Bool(slot != 0),
            Ty::Str => match h.strings.resolve(slot as u32) {
                Some(s) => Value::Str(s.to_string()),
                None => Value::Void,
            },
            Ty::Obj(tid) => Value::ObjRt {
                heap: heap.clone(),
                rref: slot as u32,
                shape: Rc::new(Cell::new(*tid)),
            },
            _ => Value::Void,
        }
    }

    pub fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        if self.depth > 4096 {
            return Err("call depth exceeded".into());
        }
        self.thrown = None;
        let f = self
            .module
            .function(name)
            .ok_or_else(|| format!("no function {name}"))?
            .clone();
        self.depth += 1;
        let r = self.exec_function(&f, args, None);
        self.depth -= 1;
        r
    }

    fn frame_label(&self, f: &anagama_tir::Function) -> String {
        if f.name == "main" || f.name.starts_with("__nested_") {
            return "<anonymous>".to_string();
        }
        f.name.clone()
    }

    fn exec_function(
        &mut self,
        f: &anagama_tir::Function,
        args: &[Value],
        rest_tail: Option<&[Value]>,
    ) -> Result<Value, String> {
        self.call_stack.push(CallFrame {
            label: self.frame_label(f),
            loc: None,
        });
        let r = self.exec_function_inner(f, args, rest_tail);
        self.call_stack.pop();
        r
    }

    fn exec_function_inner(
        &mut self,
        f: &anagama_tir::Function,
        args: &[Value],
        rest_tail: Option<&[Value]>,
    ) -> Result<Value, String> {
        let mut vals: Vec<Value> = vec![Value::Void; f.value_count as usize];
        let n = args.len().min(f.value_count as usize);
        for (i, a) in args.iter().take(n).enumerate() {
            vals[i] = a.clone();
        }
        if let Some(ri) = f.rest {
            let tail: Vec<Value> = match rest_tail {
                Some(t) => t.to_vec(),
                None if args.len() > ri => args[ri..].to_vec(),
                None => Vec::new(),
            };
            vals[ri] = Value::Arr(Rc::new(RefCell::new(ArrVal::new(tail))));
        }
        let mut slots: Vec<Value> = vec![Value::Void; f.slots as usize];
        let mut handlers = HandlerStack::default();
        let mut caught: Option<Value> = None;
        let mut block_idx: usize = 0;
        let mut partial_line = PrintLine::default();
        let mut steps: u64 = 0;
        'outer: loop {
            steps += 1;
            if let Some(budget) = self.step_budget
                && steps > budget
            {
                return Err("step budget exceeded".into());
            }
            let block = &f.blocks[block_idx];
            for inst in &block.insts {
                if let Err(e) = self.exec_inst(
                    inst,
                    &mut vals,
                    &mut slots,
                    &mut caught,
                    &mut handlers,
                    &mut partial_line,
                ) {
                    let tv = self.thrown.take().unwrap_or_else(|| Value::Str(e.clone()));
                    match resume_completion(&mut handlers, &mut caught, Completion::Throw(tv))? {
                        Resume::Block(b) => {
                            block_idx = b;
                            continue 'outer;
                        }
                        Resume::Return(v) => {
                            if !partial_line.text.is_empty() {
                                self.output.push(std::mem::take(&mut partial_line.text));
                            }
                            return Ok(v);
                        }
                        Resume::Abort(v) => {
                            let msg = self.error_display(&v);
                            self.thrown = Some(v);
                            return Err(msg);
                        }
                    }
                }
            }
            let resume = match &block.term {
                Terminator::Return(v) => {
                    let val = v.map(|id| vals[id as usize].clone());
                    resume_completion(&mut handlers, &mut caught, Completion::Return(val))?
                }
                Terminator::Branch(t) => {
                    let argvals: Vec<Value> =
                        t.args.iter().map(|id| vals[*id as usize].clone()).collect();
                    let ids = f.blocks[t.block].param_ids.clone();
                    for (id, v) in ids.iter().zip(argvals) {
                        vals[*id as usize] = v;
                    }
                    block_idx = t.block;
                    continue;
                }
                Terminator::CondBranch { cond, then, els } => {
                    let take_then = vals[*cond as usize].truthy();
                    let t = if take_then { then } else { els };
                    let argvals: Vec<Value> =
                        t.args.iter().map(|id| vals[*id as usize].clone()).collect();
                    let ids = f.blocks[t.block].param_ids.clone();
                    for (id, v) in ids.iter().zip(argvals) {
                        vals[*id as usize] = v;
                    }
                    block_idx = t.block;
                    continue;
                }
                Terminator::Throw(v) => {
                    let val = v.map(|id| vals[id as usize].clone()).unwrap_or(Value::Void);
                    resume_completion(&mut handlers, &mut caught, Completion::Throw(val))?
                }
                Terminator::JumpFinally { target, unwind_to } => resume_completion(
                    &mut handlers,
                    &mut caught,
                    Completion::Jump {
                        target: *target,
                        unwind_to: *unwind_to,
                    },
                )?,
                Terminator::EndFinally { site, normal } => {
                    match handlers.take_pending(*site).unwrap_or(Completion::Normal) {
                        Completion::Normal => {
                            block_idx = *normal;
                            continue;
                        }
                        other => resume_completion(&mut handlers, &mut caught, other)?,
                    }
                }
            };
            match resume {
                Resume::Block(b) => block_idx = b,
                Resume::Return(v) => {
                    if !partial_line.text.is_empty() {
                        self.output.push(std::mem::take(&mut partial_line.text));
                    }
                    return Ok(v);
                }
                Resume::Abort(v) => {
                    let msg = self.error_display(&v);
                    self.thrown = Some(v);
                    return Err(msg);
                }
            }
        }
    }

    /// Effective frame count from `Error.stackTraceLimit` (Node/V8:
    /// truncate, non-positive or NaN yields zero frames).
    fn stack_limit(&self) -> usize {
        let n = self.stack_trace_limit;
        if n.is_nan() || n <= 0.0 {
            0
        } else if n.is_infinite() {
            self.call_stack.len()
        } else {
            let f = n.trunc();
            if f >= usize::MAX as f64 {
                self.call_stack.len()
            } else {
                f as usize
            }
        }
    }

    /// Format `head` plus up to `Error.stackTraceLimit` active frames,
    /// innermost first, skipping frames through `ctor` when provided.
    fn format_stack_text(&self, head: &str, ctor: Option<&str>) -> String {
        let mut frames: Vec<&CallFrame> = self.call_stack.iter().rev().collect();
        if let Some(cname) = ctor
            && let Some(pos) = frames.iter().position(|f| f.label == cname)
        {
            frames.drain(..=pos);
        }
        let limit = self.stack_limit();
        let mut out = head.to_string();
        for (rendered, frame) in frames.into_iter().enumerate() {
            if rendered >= limit {
                break;
            }
            let mut label = frame.label.clone();
            if label == "<anonymous>" && !self.module.is_module && self.module.file.is_some() {
                label = "Object.<anonymous>".to_string();
            }
            out.push_str("\n    at ");
            out.push_str(&label);
            if let Some((line, column)) = frame.loc
                && let Some(file) = &self.module.file
            {
                out.push_str(&format!(" ({file}:{line}:{column})"));
            }
        }
        out
    }

    fn error_head(name: &str, msg: &str) -> String {
        if msg.is_empty() {
            name.to_string()
        } else {
            format!("{name}: {msg}")
        }
    }

    /// Write a string into an object field (the `captureStackTrace`
    /// target's `stack` slot).
    fn set_obj_field(&mut self, target: &Value, offset: u32, val: Value) -> Result<(), String> {
        match target {
            Value::ObjRt { rref, .. } => {
                self.rt_encode(*rref, offset, &val);
                Ok(())
            }
            Value::Obj { fields, .. } => {
                let mut f = fields.borrow_mut();
                if (offset as usize) >= f.len() {
                    return Err("captureStackTrace target field out of range".into());
                }
                f[offset as usize] = val;
                Ok(())
            }
            _ => Err("Error.captureStackTrace on non-object".into()),
        }
    }

    /// Human-readable text for an escaping thrown value. Error-shaped
    /// objects render as `Name: message` like Node; everything else uses
    /// the ordinary value display.
    fn error_display(&mut self, v: &Value) -> String {
        let is_error = |module: &Module, shape: u32| {
            module
                .shapes
                .get(shape as usize)
                .map(|s| s.name == "Error")
                .unwrap_or(false)
        };
        match v {
            Value::Obj { shape, fields } if is_error(self.module, shape.get()) => {
                let f = fields.borrow();
                let name = f.first().map(|x| x.to_display()).unwrap_or_default();
                let msg = f.get(1).map(|x| x.to_display()).unwrap_or_default();
                if msg.is_empty() {
                    name
                } else {
                    format!("{name}: {msg}")
                }
            }
            Value::ObjRt { rref, shape, .. } if is_error(self.module, shape.get()) => {
                let name = self.rt_decode(*rref, 0, &Ty::Str).to_display();
                let msg = self.rt_decode(*rref, 1, &Ty::Str).to_display();
                if msg.is_empty() {
                    name
                } else {
                    format!("{name}: {msg}")
                }
            }
            other => other.to_display(),
        }
    }

    /// D9: UTF-16 code-unit search helpers (the same canonical
    /// helpers the LIR host fns use; position is f64 from TIR,
    /// clamped like the LIR host fns).
    fn str_clamp_pos(pos: f64, len: usize) -> usize {
        if pos.is_nan() || pos <= 0.0 {
            0
        } else if pos >= len as f64 {
            len
        } else {
            pos.trunc() as usize
        }
    }

    fn str_index_of(s: &str, needle: &str, pos: f64) -> i64 {
        let len = utf16_len(s);
        let p = Self::str_clamp_pos(pos, len);
        utf16_index_of(s, needle, p)
    }

    fn str_last_index_of(s: &str, needle: &str, pos: f64) -> i64 {
        let len = utf16_len(s);
        // Batch PAH3 (sealed sweep D10): NaN position means +inf
        // (search from the end), unlike indexOf where it means 0.
        let p = if pos.is_nan() {
            len
        } else {
            Self::str_clamp_pos(pos, len)
        };
        utf16_last_index_of(s, needle, p)
    }

    fn str_starts_with(s: &str, needle: &str, pos: f64) -> bool {
        let len = utf16_len(s);
        let p = Self::str_clamp_pos(pos, len);
        utf16_starts_with(s, needle, p)
    }

    fn str_ends_with(s: &str, needle: &str, pos: f64) -> bool {
        let len = utf16_len(s);
        let p = Self::str_clamp_pos(pos, len);
        utf16_ends_with(s, needle, p)
    }

    fn exec_inst(
        &mut self,
        inst: &Inst,
        vals: &mut [Value],
        slots: &mut [Value],
        caught: &mut Option<Value>,
        handlers: &mut HandlerStack,
        partial: &mut PrintLine,
    ) -> Result<(), String> {
        let dst = inst.dst;
        let set = |v: Value, vals: &mut [Value]| {
            if let Some(d) = dst {
                vals[d as usize] = v;
            }
        };
        match &inst.op {
            Op::ConstNull => set(Value::Null, vals),
            Op::ConstUndef => set(Value::Void, vals),
            Op::ConstNum(n) => set(Value::Num(*n), vals),
            Op::ConstBool(b) => set(Value::Bool(*b), vals),
            Op::ConstStr(s) => set(Value::Str(s.clone()), vals),
            Op::BinOp(op, a, b) => {
                let (x, y) = (vals[*a as usize].clone(), vals[*b as usize].clone());
                let r = match op {
                    BinOp::Add => {
                        if let (Value::Str(s), t) = (&x, &y) {
                            Value::Str(js_concat(s, &dyn_to_string(t)))
                        } else if let (s, Value::Str(t)) = (&x, &y) {
                            Value::Str(js_concat(&dyn_to_string(s), t))
                        } else if let (Ok(xn), Ok(yn)) = (x.as_num(), y.as_num()) {
                            Value::Num(xn + yn)
                        } else {
                            dyn_js_binop(BinOp::Add, &x, &y)?
                        }
                    }
                    BinOp::Sub => match (x.as_num(), y.as_num()) {
                        (Ok(xn), Ok(yn)) => Value::Num(xn - yn),
                        _ => dyn_js_binop(BinOp::Sub, &x, &y)?,
                    },
                    BinOp::Mul => match (x.as_num(), y.as_num()) {
                        (Ok(xn), Ok(yn)) => Value::Num(xn * yn),
                        _ => dyn_js_binop(BinOp::Mul, &x, &y)?,
                    },
                    BinOp::Div => match (x.as_num(), y.as_num()) {
                        (Ok(xn), Ok(yn)) => Value::Num(xn / yn),
                        _ => dyn_js_binop(BinOp::Div, &x, &y)?,
                    },
                    BinOp::Rem => match (x.as_num(), y.as_num()) {
                        (Ok(xn), Ok(yn)) => Value::Num(xn % yn),
                        _ => dyn_js_binop(BinOp::Rem, &x, &y)?,
                    },
                    // Batch PAH3 (D11): JS-exact pow.
                    BinOp::Pow => match (x.as_num(), y.as_num()) {
                        (Ok(xn), Ok(yn)) => Value::Num(js_pow(xn, yn)),
                        _ => dyn_js_binop(BinOp::Pow, &x, &y)?,
                    },
                    BinOp::BitOr => Value::Num((to_int32_js(&x) | to_int32_js(&y)) as f64),
                    BinOp::BitAnd => Value::Num((to_int32_js(&x) & to_int32_js(&y)) as f64),
                    BinOp::BitXor => Value::Num((to_int32_js(&x) ^ to_int32_js(&y)) as f64),
                    BinOp::Shl => {
                        Value::Num((to_int32_js(&x) << (to_int32_js(&y) as u32 & 31)) as f64)
                    }
                    BinOp::Shr => {
                        Value::Num((to_int32_js(&x) >> (to_int32_js(&y) as u32 & 31)) as f64)
                    }
                    BinOp::UShr => Value::Num(
                        ((to_int32_js(&x) as u32) >> (to_int32_js(&y) as u32 & 31)) as f64,
                    ),
                };
                set(r, vals);
            }
            Op::Cmp(op, a, b) => {
                let (x, y) = (vals[*a as usize].clone(), vals[*b as usize].clone());
                let r = match (&x, &y) {
                    (Value::Str(s), Value::Str(t)) => {
                        let ord = js_string_cmp(s, t);
                        match op {
                            CmpOp::Eq => ord.is_eq(),
                            CmpOp::Ne => !ord.is_eq(),
                            CmpOp::Lt => ord.is_lt(),
                            CmpOp::Le => ord.is_le(),
                            CmpOp::Gt => ord.is_gt(),
                            CmpOp::Ge => ord.is_ge(),
                        }
                    }
                    // PAH53: the undefined sentinel (codePointAt OOB)
                    // compares by identity for ===/!== and is false in
                    // relational position, as in JS. Without this it
                    // would reach the numeric coercion below and Err.
                    (Value::Void, _) | (_, Value::Void) => match op {
                        CmpOp::Eq => matches!((&x, &y), (Value::Void, Value::Void)),
                        CmpOp::Ne => !matches!((&x, &y), (Value::Void, Value::Void)),
                        _ => false,
                    },
                    _ => match (x.as_num(), y.as_num()) {
                        (Ok(m), Ok(n)) => match op {
                            CmpOp::Eq => m == n,
                            CmpOp::Ne => m != n,
                            CmpOp::Lt => m < n,
                            CmpOp::Le => m <= n,
                            CmpOp::Gt => m > n,
                            CmpOp::Ge => m >= n,
                        },
                        _ => match op {
                            CmpOp::Eq => Self::strict_eq_value(&x, &y),
                            CmpOp::Ne => !Self::strict_eq_value(&x, &y),
                            _ => dyn_js_cmp(*op, &x, &y),
                        },
                    },
                };
                set(Value::Bool(r), vals);
            }
            Op::Neg(a) => {
                let v = vals[*a as usize].clone();
                let n = match v.as_num() {
                    Ok(n) => n,
                    Err(_) => dyn_to_number(&v),
                };
                set(Value::Num(-n), vals);
            }
            Op::CanonNan(a) => {
                // PAH56: only a numeric NaN payload is rewritten; the
                // canonical NaN keeps comparisons and display exact.
                let v = match &vals[*a as usize] {
                    Value::Num(n) if n.is_nan() => Value::Num(anagama_tir::canon_nan()),
                    other => other.clone(),
                };
                set(v, vals);
            }
            Op::Not(a) => {
                let v = vals[*a as usize].truthy();
                set(Value::Bool(!v), vals);
            }
            Op::ToInt(a) => {
                let v = vals[*a as usize].clone();
                let n = match v.as_num() {
                    Ok(n) => n,
                    Err(_) => dyn_to_number(&v),
                };
                set(Value::Num(n.trunc()), vals);
            }
            Op::Guard { kind, value } => {
                let v = vals[*value as usize].clone();
                if kind != "any" && v.kind_name() != kind {
                    return Err(format!(
                        "guard failed: expected {kind}, got {}",
                        v.kind_name()
                    ));
                }
                set(v, vals);
            }
            Op::Call { func, args } => {
                let argv: Vec<Value> = args.iter().map(|id| vals[*id as usize].clone()).collect();
                let r = self.call(func, &argv)?;
                set(r, vals);
            }
            // Batch PW: Object.keys/values/entries over the static
            // shape (canonical order, __sym_ skipped).
            Op::ObjectKeys { obj, shape, mode } => {
                let ov = vals[*obj as usize].clone();
                let fields = self
                    .module
                    .shapes
                    .get(*shape as usize)
                    .map(|s| s.fields.clone())
                    .unwrap_or_default();
                fn canon(s: &str) -> Option<u64> {
                    if s.is_empty()
                        || (s.len() > 1 && s.starts_with('0'))
                        || !s.bytes().all(|b| b.is_ascii_digit())
                    {
                        return None;
                    }
                    s.parse::<u64>().ok().filter(|n| *n < 4_294_967_295)
                }
                let mut idx: Vec<usize> = (0..fields.len()).collect();
                idx.sort_by_key(|&i| canon(&fields[i].0).map(|n| (0, n)).unwrap_or((1, 0)));
                let mut keys: Vec<Value> = Vec::new();
                let mut fvals: Vec<Value> = Vec::new();
                for i in idx {
                    let (name, fty) = &fields[i];
                    if name.starts_with("__sym_") {
                        continue;
                    }
                    // Batch PAH48: non-enumerable own properties are not
                    // keys/values/entries.
                    if !self.prop_attrs_of(&ov, name).enumerable {
                        continue;
                    }
                    let v = match &ov {
                        Value::ObjRt { rref, .. } => self.rt_decode(*rref, i as u32, fty),
                        Value::Obj { fields: fl, .. } => {
                            fl.borrow().get(i).cloned().unwrap_or(Value::Void)
                        }
                        _ => return Err("Object.keys/values/entries on non-object".into()),
                    };
                    keys.push(Value::Str(name.clone()));
                    fvals.push(v);
                }
                let out = match mode {
                    0 => keys,
                    1 => fvals,
                    _ => keys
                        .into_iter()
                        .zip(fvals)
                        .map(|(k, v)| Value::Arr(Rc::new(RefCell::new(ArrVal::new(vec![k, v])))))
                        .collect(),
                };
                set(Value::Arr(Rc::new(RefCell::new(ArrVal::new(out)))), vals);
            }
            Op::ObjectIntegrity { mode, obj } => {
                let target = vals[*obj as usize].clone();
                let is_obj = Self::obj_key(&target).is_some();
                let result = match *mode {
                    anagama_tir::OBJECT_INTEGRITY_FREEZE => {
                        if is_obj {
                            self.set_integrity(&target, true);
                        }
                        target.clone()
                    }
                    anagama_tir::OBJECT_INTEGRITY_IS_FROZEN => {
                        Value::Bool(self.integrity_status(&target, true))
                    }
                    anagama_tir::OBJECT_INTEGRITY_SEAL => {
                        if is_obj {
                            self.set_integrity(&target, false);
                        }
                        target.clone()
                    }
                    anagama_tir::OBJECT_INTEGRITY_IS_SEALED => {
                        Value::Bool(self.integrity_status(&target, false))
                    }
                    anagama_tir::OBJECT_INTEGRITY_PREVENT_EXTENSIONS => {
                        if is_obj {
                            self.prevent_extensions(&target);
                        }
                        target.clone()
                    }
                    anagama_tir::OBJECT_INTEGRITY_IS_EXTENSIBLE => {
                        Value::Bool(is_obj && self.is_extensible(&target))
                    }
                    _ => return Err("bad object integrity mode".into()),
                };
                set(result, vals);
            }
            Op::ObjectDefineProperties {
                target,
                props,
                shape,
            } => {
                let t = vals[*target as usize].clone();
                if matches!(t, Value::Null | Value::Void) {
                    return Err(
                        "TypeError: Object.defineProperties called on null or undefined".into(),
                    );
                }
                let p = vals[*props as usize].clone();
                let names: Vec<String> = self
                    .module
                    .shapes
                    .get(*shape as usize)
                    .map(|s| s.fields.iter().map(|(n, _)| n.clone()).collect())
                    .unwrap_or_default();
                for n in names {
                    if n.starts_with("__sym_") || !self.prop_attrs_of(&p, &n).enumerable {
                        continue;
                    }
                    let Some(desc) = self.own_get(&p, &n) else {
                        continue;
                    };
                    if !matches!(
                        desc,
                        Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
                    ) {
                        return Err("TypeError: property descriptor is not an object".into());
                    }
                    self.define_own_property(&t, &n, &desc)?;
                }
                set(t, vals);
            }
            Op::FieldGet { obj, shape, offset } => {
                let ov = vals[*obj as usize].clone();
                let v = match &ov {
                    Value::ObjRt { rref, .. } => {
                        let fty = self
                            .module
                            .shapes
                            .get(*shape as usize)
                            .and_then(|s| s.fields.get(*offset as usize))
                            .map(|(_, ty)| ty.clone())
                            .unwrap_or(Ty::Any);
                        self.rt_decode(*rref, *offset, &fty)
                    }
                    Value::Obj { fields, .. } => fields
                        .borrow()
                        .get(*offset as usize)
                        .cloned()
                        .unwrap_or(Value::Void),
                    _ => return Err("field get on non-object".into()),
                };
                set(v, vals);
            }
            Op::FieldSet {
                obj,
                shape,
                offset,
                val,
            } => {
                let ov = vals[*obj as usize].clone();
                // Batch PAH48: a non-writable own property ignores the
                // write (sloppy mode; strictness is not tracked).
                if let Some(name) = self
                    .module
                    .shapes
                    .get(*shape as usize)
                    .and_then(|s| s.fields.get(*offset as usize))
                    .map(|(n, _)| n.as_str())
                    && !self.prop_attrs_of(&ov, name).writable
                {
                    return Ok(());
                }
                match &ov {
                    Value::ObjRt { rref, .. } => {
                        let v = vals[*val as usize].clone();
                        let fty = self
                            .module
                            .shapes
                            .get(*shape as usize)
                            .and_then(|s| s.fields.get(*offset as usize))
                            .map(|(_, ty)| ty.clone())
                            .unwrap_or(Ty::Any);
                        self.rt_encode_typed(*rref, *offset, &v, &fty);
                    }
                    Value::Obj { fields, .. } => {
                        fields.borrow_mut()[*offset as usize] = vals[*val as usize].clone();
                    }
                    _ => return Err("field set on non-object".into()),
                }
            }
            Op::ObjectNew { shape, values } => {
                if self.rt.is_some() && self.rt_layouts.contains_key(shape) {
                    let heap = self.rt.clone().unwrap();
                    let lid = self.rt_layouts[shape];
                    let rref = heap.borrow_mut().alloc_obj(lid);
                    let field_tys: Vec<Ty> = self.module.shapes[*shape as usize]
                        .fields
                        .iter()
                        .map(|(_, ty)| ty.clone())
                        .collect();
                    let vals_in: Vec<Value> =
                        values.iter().map(|id| vals[*id as usize].clone()).collect();
                    for (i, v) in vals_in.iter().enumerate() {
                        let fty = field_tys.get(i).cloned().unwrap_or(Ty::Any);
                        self.rt_encode_typed(rref, i as u32, v, &fty);
                    }
                    set(
                        Value::ObjRt {
                            heap: heap.clone(),
                            rref,
                            shape: Rc::new(Cell::new(*shape)),
                        },
                        vals,
                    );
                } else {
                    let fs: Vec<Value> =
                        values.iter().map(|id| vals[*id as usize].clone()).collect();
                    set(
                        Value::Obj {
                            shape: Rc::new(Cell::new(*shape)),
                            fields: Rc::new(RefCell::new(fs)),
                        },
                        vals,
                    );
                }
            }
            Op::ArrayNew { values } => {
                let fs: Vec<Value> = values.iter().map(|id| vals[*id as usize].clone()).collect();
                set(Value::Arr(Rc::new(RefCell::new(ArrVal::new(fs)))), vals);
            }
            Op::ArrayGet { arr, idx } => {
                // Batch NF: canonical indices read elements;
                // other keys read the named property (never a
                // saturating `as usize` cast of -1.0).
                let idxv = vals[*idx as usize].clone();
                let Value::Arr(a) = &vals[*arr as usize] else {
                    return Err("index on non-array".into());
                };
                let v = match array_index_of(&idxv) {
                    Some(i) => a.borrow().elems.get(i).cloned().unwrap_or(Value::Void),
                    None => {
                        if matches!(&idxv, Value::Str(s) if s == "length") {
                            Value::Num(a.borrow().elems.len() as f64)
                        } else {
                            let name = match &idxv {
                                Value::Str(s) => s.clone(),
                                Value::Num(n) => js_num_to_string(*n),
                                other => other.to_display(),
                            };
                            a.borrow().prop(&name).unwrap_or(Value::Void)
                        }
                    }
                };
                set(v, vals);
            }
            Op::ArraySet { arr, idx, val } => {
                // Batch NF: canonical indices write elements
                // (T0 keeps its explicit OOB Err); other keys
                // write the named property.
                let idxv = vals[*idx as usize].clone();
                let arrv = vals[*arr as usize].clone();
                let Value::Arr(a) = &arrv else {
                    return Err("index set on non-array".into());
                };
                // Batch PAH48: frozen/sealed elements and non-extensible
                // additions are ignored (sloppy mode).
                let name = match &idxv {
                    Value::Str(s) => s.clone(),
                    Value::Num(n) => js_num_to_string(*n),
                    other => other.to_display(),
                };
                if !self.prop_attrs_of(&arrv, &name).writable {
                    return Ok(());
                }
                if !self.is_extensible(&arrv) && !self.own_prop_exists(&arrv, &name) {
                    return Ok(());
                }
                match array_index_of(&idxv) {
                    Some(i) => {
                        let mut b = a.borrow_mut();
                        if i >= b.elems.len() {
                            return Err(format!(
                                "array index {i} out of bounds (len {})",
                                b.elems.len()
                            ));
                        }
                        b.elems[i] = vals[*val as usize].clone();
                    }
                    None => {
                        let name = match &idxv {
                            Value::Str(s) if s == "length" => {
                                let n = vals[*val as usize].as_num()?;
                                if n < 0.0 || n != n.trunc() || n > 4_294_967_295.0 {
                                    return Err("RangeError: Invalid array length".into());
                                }
                                // Batch PAF: length-extension writes holes.
                                a.borrow_mut().elems.resize(n as usize, Value::Hole);
                                return Ok(());
                            }
                            Value::Str(s) => s.clone(),
                            Value::Num(n) => js_num_to_string(*n),
                            other => other.to_display(),
                        };
                        a.borrow_mut().set_prop(&name, vals[*val as usize].clone());
                    }
                }
            }
            Op::ArrayLen(a) => {
                let n = match &vals[*a as usize] {
                    Value::Arr(v) => v.borrow().elems.len() as f64,
                    Value::Str(s) => utf16_len(s) as f64,
                    _ => return Err("length on non-array/string".into()),
                };
                set(Value::Num(n), vals);
            }
            Op::IterInit { coll } => {
                let c = vals[*coll as usize].clone();
                let it = self.open_iter(&c)?;
                set(it, vals);
            }
            Op::IterToArray(v) => {
                let value = vals[*v as usize].clone();
                let items = self.iter_default_items(&value)?;
                set(Value::Arr(Rc::new(RefCell::new(ArrVal::new(items)))), vals);
            }
            Op::IterStep { iter } => {
                let it = Self::iter_of(&vals[*iter as usize])
                    .ok_or_else(|| "iterator step on non-iterator".to_string())?;
                let done = self.step_iter(&it)?;
                set(Value::Bool(done), vals);
            }
            Op::IterValue { iter } => {
                let it = Self::iter_of(&vals[*iter as usize])
                    .ok_or_else(|| "iterator value on non-iterator".to_string())?;
                let v = it.borrow().current.clone();
                set(v, vals);
            }
            Op::IterClose { iter } => {
                // PAH52: built-in array/string iterators have no
                // `return`, so IteratorClose is a no-op for them.
                // PAH53: a user iterator is closed only on abrupt exit
                // (break); normal exhaustion (done) does not call it.
                if let Some(it) = Self::iter_of(&vals[*iter as usize]) {
                    self.close_iter(&it)?;
                }
            }
            Op::MapNew { init } | Op::WeakMapNew { init } => {
                let weak = matches!(&inst.op, Op::WeakMapNew { .. });
                let mut entries: Vec<(Value, Value)> = Vec::new();
                if let Some(id) = init {
                    let v = vals[*id as usize].clone();
                    self.for_each_iter_item(&v, |vm, item| {
                        // Spec: each item is an entry object; read "0"/"1"
                        // (arrays are the common case, plain objects work).
                        let (k, val) = match &item {
                            Value::Arr(p) => {
                                let p = p.borrow();
                                if p.elems.len() < 2 {
                                    return Err(
                                        "TypeError: Iterator value is not an entry object".into()
                                    );
                                }
                                (p.elems[0].clone(), p.elems[1].clone())
                            }
                            Value::Obj { .. } | Value::ObjRt { .. } => (
                                vm.get_field(&item, "0")?.unwrap_or(Value::Void),
                                vm.get_field(&item, "1")?.unwrap_or(Value::Void),
                            ),
                            other => {
                                return Err(format!(
                                    "TypeError: Iterator value {} is not an entry object",
                                    other.kind_name()
                                ));
                            }
                        };
                        match entries
                            .iter_mut()
                            .find(|(ek, _)| Self::same_value_zero(ek, &k))
                        {
                            Some(e) => e.1 = val,
                            None => entries.push((k, val)),
                        }
                        Ok(())
                    })?;
                }
                set(
                    Value::Map(Rc::new(RefCell::new(MapVal { entries, weak }))),
                    vals,
                );
            }
            Op::SetNew { init } | Op::WeakSetNew { init } => {
                let weak = matches!(&inst.op, Op::WeakSetNew { .. });
                let mut entries: Vec<Value> = Vec::new();
                if let Some(id) = init {
                    let v = vals[*id as usize].clone();
                    self.for_each_iter_item(&v, |_, item| {
                        if !entries.iter().any(|e| Self::same_value_zero(e, &item)) {
                            entries.push(item);
                        }
                        Ok(())
                    })?;
                }
                set(
                    Value::Set(Rc::new(RefCell::new(SetVal { entries, weak }))),
                    vals,
                );
            }
            Op::CollSize(c) => {
                let v = vals[*c as usize].clone();
                let n = match &v {
                    // WeakMap/WeakSet have no `size` (undefined, not 0).
                    Value::Map(m) if m.borrow().weak => {
                        set(Value::Void, vals);
                        return Ok(());
                    }
                    Value::Set(s) if s.borrow().weak => {
                        set(Value::Void, vals);
                        return Ok(());
                    }
                    Value::Map(m) => m.borrow().entries.len(),
                    Value::Set(s) => s.borrow().entries.len(),
                    other => {
                        return Err(format!("TypeError: .size on {}", other.kind_name()));
                    }
                };
                set(Value::Num(n as f64), vals);
            }
            Op::MapGet { map, key } => {
                let mv = vals[*map as usize].clone();
                let kv = vals[*key as usize].clone();
                let Value::Map(m) = &mv else {
                    return Err("Map.get called on non-Map".into());
                };
                let r = m
                    .borrow()
                    .entries
                    .iter()
                    .find(|(k, _)| Self::same_value_zero(k, &kv))
                    .map(|(_, v)| v.clone())
                    .unwrap_or(Value::Void);
                set(r, vals);
            }
            Op::MapSet { map, key, val } => {
                let mv = vals[*map as usize].clone();
                let kv = vals[*key as usize].clone();
                let vv = vals[*val as usize].clone();
                let Value::Map(m) = &mv else {
                    return Err("Map.set called on non-Map".into());
                };
                let mut b = m.borrow_mut();
                match b
                    .entries
                    .iter_mut()
                    .find(|(k, _)| Self::same_value_zero(k, &kv))
                {
                    Some(e) => e.1 = vv,
                    None => b.entries.push((kv, vv)),
                }
                drop(b);
                set(mv, vals);
            }
            Op::MapHas { map, key } => {
                let mv = vals[*map as usize].clone();
                let kv = vals[*key as usize].clone();
                let Value::Map(m) = &mv else {
                    return Err("Map.has called on non-Map".into());
                };
                let r = m
                    .borrow()
                    .entries
                    .iter()
                    .any(|(k, _)| Self::same_value_zero(k, &kv));
                set(Value::Bool(r), vals);
            }
            Op::MapDelete { map, key } => {
                let mv = vals[*map as usize].clone();
                let kv = vals[*key as usize].clone();
                let Value::Map(m) = &mv else {
                    return Err("Map.delete called on non-Map".into());
                };
                let mut b = m.borrow_mut();
                let r = match b
                    .entries
                    .iter()
                    .position(|(k, _)| Self::same_value_zero(k, &kv))
                {
                    Some(i) => {
                        b.entries.remove(i);
                        true
                    }
                    None => false,
                };
                drop(b);
                set(Value::Bool(r), vals);
            }
            Op::SetAdd { set: sv, val } => {
                let v = vals[*sv as usize].clone();
                let item = vals[*val as usize].clone();
                let Value::Set(s) = &v else {
                    return Err("Set.add called on non-Set".into());
                };
                let mut b = s.borrow_mut();
                if !b.entries.iter().any(|e| Self::same_value_zero(e, &item)) {
                    b.entries.push(item);
                }
                drop(b);
                set(v, vals);
            }
            Op::SetHas { set: sv, val } => {
                let v = vals[*sv as usize].clone();
                let item = vals[*val as usize].clone();
                let Value::Set(s) = &v else {
                    return Err("Set.has called on non-Set".into());
                };
                let r = s
                    .borrow()
                    .entries
                    .iter()
                    .any(|e| Self::same_value_zero(e, &item));
                set(Value::Bool(r), vals);
            }
            Op::SetDelete { set: sv, val } => {
                let v = vals[*sv as usize].clone();
                let item = vals[*val as usize].clone();
                let Value::Set(s) = &v else {
                    return Err("Set.delete called on non-Set".into());
                };
                let mut b = s.borrow_mut();
                let r = match b
                    .entries
                    .iter()
                    .position(|e| Self::same_value_zero(e, &item))
                {
                    Some(i) => {
                        b.entries.remove(i);
                        true
                    }
                    None => false,
                };
                drop(b);
                set(Value::Bool(r), vals);
            }
            Op::CollIter { coll, mode } => {
                let c = vals[*coll as usize].clone();
                if matches!(&c, Value::Map(m) if m.borrow().weak)
                    || matches!(&c, Value::Set(s) if s.borrow().weak)
                {
                    return Err(
                        "TypeError: WeakMap/WeakSet is not iterable (no entries method)".into(),
                    );
                }
                let target = match &c {
                    Value::Map(m) => IterTarget::Map(
                        m.clone(),
                        match *mode {
                            anagama_tir::COLL_ITER_KEYS => IterMode::Keys,
                            anagama_tir::COLL_ITER_VALUES => IterMode::Values,
                            _ => IterMode::Entries,
                        },
                    ),
                    Value::Set(s) => IterTarget::Set(
                        s.clone(),
                        match *mode {
                            anagama_tir::COLL_ITER_ENTRIES => IterMode::Entries,
                            _ => IterMode::Values,
                        },
                    ),
                    other => {
                        return Err(format!("TypeError: {} is not a Map/Set", other.kind_name()));
                    }
                };
                set(
                    Value::Iter(Rc::new(RefCell::new(IterVal {
                        target,
                        index: 0,
                        current: Value::Void,
                        done: false,
                    }))),
                    vals,
                );
            }
            Op::CollMethodDyn { coll, method, args } => {
                let recv = vals[*coll as usize].clone();
                let argv: Vec<Value> = args.iter().map(|id| vals[*id as usize].clone()).collect();
                // An `any` slot routed here may hold a Map/Set or a plain
                // object with a callable method of the same name.
                let r = if matches!(recv, Value::Map(_) | Value::Set(_)) {
                    self.coll_method(&recv, method, &argv)?
                } else {
                    let f = self.get_field(&recv, method)?.unwrap_or(Value::Void);
                    self.call_fn_value(&f, &argv, Some(&recv))?
                };
                set(r, vals);
            }
            Op::ArrConcat { arr, items } => {
                let base = vals[*arr as usize].clone();
                let Value::Arr(a) = &base else {
                    return Err("concat called on non-array".into());
                };
                let mut out = a.borrow().elems.clone();
                for id in items {
                    match vals[*id as usize].clone() {
                        Value::Arr(x) => out.extend(x.borrow().elems.iter().cloned()),
                        other => out.push(other),
                    }
                }
                set(Value::Arr(Rc::new(RefCell::new(ArrVal::new(out)))), vals);
            }
            Op::FnRef { name } => {
                // PAH53: canonical function value for a TIR function.
                let idx = self
                    .module
                    .functions
                    .iter()
                    .position(|f| &f.name == name)
                    .ok_or_else(|| format!("no function {name}"))? as u32;
                let cl = match self.fn_cache.get(&idx) {
                    Some(cl) => cl.clone(),
                    None => {
                        let cl = Rc::new(ClosureVal {
                            func: idx,
                            proto: Rc::new(RefCell::new(None)),
                            props: Rc::new(RefCell::new(Vec::new())),
                            captures: Rc::new(RefCell::new(Vec::new())),
                            source: self.module.functions[idx as usize].source.clone(),
                        });
                        self.fn_cache.insert(idx, cl.clone());
                        cl
                    }
                };
                set(Value::Fn(cl), vals);
            }
            Op::ClosureNew { name, captures } => {
                // A function expression evaluates to a fresh function value
                // carrying its boxed captures (JS identity per evaluation).
                let idx = self
                    .module
                    .functions
                    .iter()
                    .position(|f| &f.name == name)
                    .ok_or_else(|| format!("no function {name}"))? as u32;
                let caps: Vec<Value> = captures
                    .iter()
                    .map(|id| vals[*id as usize].clone())
                    .collect();
                let cl = Rc::new(ClosureVal {
                    func: idx,
                    proto: Rc::new(RefCell::new(None)),
                    props: Rc::new(RefCell::new(Vec::new())),
                    captures: Rc::new(RefCell::new(caps)),
                    source: self.module.functions[idx as usize].source.clone(),
                });
                set(Value::Fn(cl), vals);
            }
            Op::CallValue { func, args, this } => {
                let f = vals[*func as usize].clone();
                let argv: Vec<Value> = args.iter().map(|id| vals[*id as usize].clone()).collect();
                let this_v = this.map(|id| vals[id as usize].clone());
                let r = self.call_fn_value(&f, &argv, this_v.as_ref())?;
                set(r, vals);
            }
            Op::CallValueApply { func, array, this } => {
                let f = vals[*func as usize].clone();
                let mut argv: Vec<Value> = Vec::new();
                if let Some(a) = array {
                    match &vals[*a as usize] {
                        Value::Arr(arr) => argv.extend(arr.borrow().elems.iter().cloned()),
                        Value::Void => {}
                        other => {
                            return Err(format!(
                                "TypeError: Function.apply arguments must be an array, got {}",
                                other.kind_name()
                            ));
                        }
                    }
                }
                let this_v = this.map(|id| vals[id as usize].clone());
                let r = self.call_fn_value(&f, &argv, this_v.as_ref())?;
                set(r, vals);
            }
            Op::BindFn { func, args, this } => {
                let f = vals[*func as usize].clone();
                let f = match f {
                    Value::Cell(c) => c.borrow().clone(),
                    other => other,
                };
                let Value::Fn(target) = f else {
                    return Err(format!(
                        "TypeError: bind called on non-function {}",
                        f.kind_name()
                    ));
                };
                let bound_args: Vec<Value> =
                    args.iter().map(|id| vals[*id as usize].clone()).collect();
                let bound_this = this
                    .map(|id| vals[id as usize].clone())
                    .unwrap_or(Value::Void);
                let wrapper = Rc::new(ClosureVal {
                    func: target.func,
                    proto: Rc::new(RefCell::new(None)),
                    props: Rc::new(RefCell::new(Vec::new())),
                    captures: Rc::new(RefCell::new(Vec::new())),
                    source: Some("function () { [native code] }".into()),
                });
                let key = Rc::as_ptr(&wrapper) as usize;
                self.bound_fns.insert(
                    key,
                    (
                        wrapper.clone(),
                        BoundFn {
                            target,
                            this: bound_this,
                            args: bound_args,
                        },
                    ),
                );
                set(Value::Fn(wrapper), vals);
            }
            Op::StrConcat(a, b) => {
                let (x, y) = (vals[*a as usize].clone(), vals[*b as usize].clone());
                set(
                    Value::Str(format!("{}{}", dyn_to_string(&x), dyn_to_string(&y))),
                    vals,
                );
            }
            // Batch OT: string search (byte-indexed, mirroring
            // RefVm; values via to_display like StrEq).
            Op::NumToStr(x) => {
                // PAH53: a Void reaching a numeric string conversion is
                // JS undefined, e.g. codePointAt OOB in T0.
                let s = match &vals[*x as usize] {
                    Value::Void => "undefined".to_string(),
                    v => js_num_to_string(v.as_num()?),
                };
                set(Value::Str(s), vals);
            }
            Op::BoolToStr(x) => {
                let b = vals[*x as usize].as_num()? != 0.0;
                set(
                    Value::Str(if b { "true" } else { "false" }.to_string()),
                    vals,
                );
            }
            Op::StrReplace {
                src,
                needle,
                repl,
                global,
            } => {
                let s = vals[*src as usize].to_display();
                let n = vals[*needle as usize].to_display();
                let r = vals[*repl as usize].to_display();
                set(Value::Str(str_replace(&s, &n, &r, *global)), vals);
            }
            // Batch PAA: sealed array search/join (T0 exec).
            Op::ArrIndexOf { arr, needle, from } => {
                let elems = match &vals[*arr as usize] {
                    Value::Arr(a) => a.borrow().elems.clone(),
                    _ => return Err("array indexOf on non-array".into()),
                };
                let needle_v = vals[*needle as usize].clone();
                let fpos = match from {
                    Some(x) => vals[*x as usize].as_num()? as i64,
                    None => 0,
                };
                let len = elems.len() as i64;
                let start = if fpos < 0 {
                    (len + fpos).max(0)
                } else {
                    fpos.min(len)
                } as usize;
                let mut found: i64 = -1;
                for (i, e) in elems.iter().enumerate().skip(start) {
                    if arr_search_hit(e, &needle_v, false) {
                        found = i as i64;
                        break;
                    }
                }
                set(Value::Num(found as f64), vals);
            }
            Op::ArrIncludes { arr, needle, from } => {
                let elems = match &vals[*arr as usize] {
                    Value::Arr(a) => a.borrow().elems.clone(),
                    _ => return Err("array includes on non-array".into()),
                };
                let needle_v = vals[*needle as usize].clone();
                let fpos = match from {
                    Some(x) => vals[*x as usize].as_num()? as i64,
                    None => 0,
                };
                let len = elems.len() as i64;
                let start = if fpos < 0 {
                    (len + fpos).max(0)
                } else {
                    fpos.min(len)
                } as usize;
                let hit = elems
                    .iter()
                    .skip(start)
                    .any(|e| arr_search_hit(e, &needle_v, true));
                set(Value::Bool(hit), vals);
            }
            Op::ArrJoin { arr, sep } => {
                let sep_s = match sep {
                    Some(x) => vals[*x as usize].to_display(),
                    None => ",".to_string(),
                };
                let s = arr_join_render(&vals[*arr as usize].clone(), &sep_s, true);
                set(Value::Str(s), vals);
            }
            Op::StrSplit { src, sep, limit } => {
                let s = vals[*src as usize].to_display();
                let n = vals[*sep as usize].to_display();
                let lim = match limit {
                    Some(x) => vals[*x as usize].as_num()? as i64,
                    None => -1,
                };
                let parts: Vec<Value> =
                    str_split(&s, &n, lim).into_iter().map(Value::Str).collect();
                set(
                    Value::Arr(std::rc::Rc::new(std::cell::RefCell::new(ArrVal::new(
                        parts,
                    )))),
                    vals,
                );
            }
            Op::StrSubstring { src, a, b, substr } => {
                let s = vals[*src as usize].to_display();
                let x = vals[*a as usize].as_num()? as i64;
                let y = match b {
                    Some(bid) => vals[*bid as usize].as_num()? as i64,
                    None => i64::MAX,
                };
                let out = if *substr {
                    utf16_substr(&s, x, y)
                } else {
                    utf16_substring(&s, x, y)
                };
                set(Value::Str(out), vals);
            }
            Op::StrAt { src, idx } => {
                let s = vals[*src as usize].to_display();
                let i = vals[*idx as usize].as_num()? as i64;
                // D9: at() is a UTF-16 code-unit index (negative from
                // the end). OOB is the real undefined value (Void), so
                // typeof/=== agree with Node and D0; a trailing
                // surrogate half stays "" (unrepresentable, recorded).
                let len = utf16_len(&s) as i64;
                let i = if i < 0 { len + i } else { i };
                let out = if i < 0 || i >= len {
                    Value::Void
                } else {
                    Value::Str(utf16_char_at(&s, i as usize).unwrap_or_default())
                };
                set(out, vals);
            }
            Op::StrUpper(src) => {
                let s = vals[*src as usize].to_display();
                set(Value::Str(s.to_uppercase()), vals);
            }
            Op::StrLower(src) => {
                let s = vals[*src as usize].to_display();
                set(Value::Str(s.to_lowercase()), vals);
            }
            Op::StrTrim(src) => {
                let s = vals[*src as usize].to_display();
                set(Value::Str(s.trim().to_string()), vals);
            }
            Op::StrSliceT { src, start, end } => {
                let s = vals[*src as usize].to_display();
                let st = match start {
                    Some(x) => vals[*x as usize].as_num()? as i64,
                    None => 0,
                };
                let en = match end {
                    Some(x) => vals[*x as usize].as_num()? as i64,
                    None => i64::MAX,
                };
                set(
                    Value::Str({
                        // D9: slice positions and result are UTF-16 code units.
                        let total = utf16_len(&s) as i64;
                        let norm = |v: i64| -> usize {
                            let v = if v < 0 { total + v } else { v };
                            v.clamp(0, total) as usize
                        };
                        let lo = norm(st);
                        let hi = if en == i64::MAX {
                            total as usize
                        } else {
                            norm(en)
                        };
                        utf16_slice(&s, lo, hi).to_string()
                    }),
                    vals,
                );
            }
            Op::StrTrimStart(src) => {
                let s = vals[*src as usize].to_display();
                set(Value::Str(str_trim_start(&s)), vals);
            }
            Op::StrTrimEnd(src) => {
                let s = vals[*src as usize].to_display();
                set(Value::Str(str_trim_end(&s)), vals);
            }
            Op::StrChar { src, idx } => {
                let s = vals[*src as usize].to_display();
                let i = vals[*idx as usize].as_num()? as i64;
                // D9: UTF-16 code-unit index; the leading unit of a pair
                // reads the whole scalar and its trailing unit reads ""
                // (a lone surrogate is unrepresentable).
                let out = if i < 0 {
                    String::new()
                } else {
                    utf16_char_at(&s, i as usize).unwrap_or_default()
                };
                set(Value::Str(out), vals);
            }
            Op::StrPad {
                src,
                target,
                pad,
                start,
            } => {
                let s = vals[*src as usize].to_display();
                let n = vals[*target as usize].as_num()? as i64;
                // Batch PAB4 (S4): omitted pad defaults to " "
                // (JS + LIR lowering parity; was a t0 panic).
                let p = match pad {
                    Some(id) => vals[*id as usize].to_display(),
                    None => " ".to_string(),
                };
                set(Value::Str(utf16_pad(&s, n, &p, *start)), vals);
            }
            Op::StrCharCode { src, idx, mode } => {
                let s = vals[*src as usize].to_display();
                let i = vals[*idx as usize].as_num()? as i64;
                // PAH53: codePointAt OOB is the real undefined (Void) in
                // T0, matching Node/D0/D1. charCodeAt (mode 1) stays NaN
                // and the legacy compare (mode 0) is unchanged; the F64
                // helper keeps NaN for the LIR op either way.
                if *mode == 2 && (i < 0 || i >= utf16_len(&s) as i64) {
                    set(Value::Void, vals);
                } else {
                    let n = match mode {
                        1 => utf16_char_code_at(&s, i),
                        2 => utf16_code_point_at(&s, i),
                        _ => str_char_code_at(&s, i),
                    };
                    set(Value::Num(n), vals);
                }
            }
            Op::StrRepeat { src, count } => {
                let s = vals[*src as usize].to_display();
                let n = vals[*count as usize].as_num()? as i64;
                set(Value::Str(str_repeat(&s, n)), vals);
            }
            Op::ParseNum { src, radix, mode } => {
                let s = vals[*src as usize].to_display();
                let r = match radix {
                    Some(r) => vals[*r as usize].as_num()? as i64,
                    None => 0,
                };
                set(Value::Num(parse_str_to_num(&s, *mode as u32, r)), vals);
            }
            Op::StrIncludes { recv, needle, from } => {
                let s = vals[*recv as usize].to_display();
                let n = vals[*needle as usize].to_display();
                // Batch PAC: fromIndex via the indexOf helper
                // (clamps; empty needle hits at clamped pos).
                let hit = match from {
                    Some(f) => {
                        let pos = vals[*f as usize].as_num()?;
                        Self::str_index_of(&s, &n, pos) >= 0
                    }
                    None => utf16_includes(&s, &n, 0),
                };
                set(Value::Bool(hit), vals);
            }
            Op::StrIndexOf { recv, needle, from } => {
                let s = vals[*recv as usize].to_display();
                let n = vals[*needle as usize].to_display();
                let pos = match from {
                    Some(f) => vals[*f as usize].as_num()?,
                    None => 0.0,
                };
                set(Value::Num(Self::str_index_of(&s, &n, pos) as f64), vals);
            }
            Op::StrLastIndexOf { recv, needle, from } => {
                let s = vals[*recv as usize].to_display();
                let n = vals[*needle as usize].to_display();
                let pos = match from {
                    Some(f) => vals[*f as usize].as_num()?,
                    None => f64::INFINITY,
                };
                set(
                    Value::Num(Self::str_last_index_of(&s, &n, pos) as f64),
                    vals,
                );
            }
            Op::StrStartsWith { recv, needle, from } => {
                let s = vals[*recv as usize].to_display();
                let n = vals[*needle as usize].to_display();
                let pos = match from {
                    Some(f) => vals[*f as usize].as_num()?,
                    None => 0.0,
                };
                set(Value::Bool(Self::str_starts_with(&s, &n, pos)), vals);
            }
            Op::StrEndsWith { recv, needle, from } => {
                let s = vals[*recv as usize].to_display();
                let n = vals[*needle as usize].to_display();
                let pos = match from {
                    Some(f) => vals[*f as usize].as_num()?,
                    None => f64::INFINITY,
                };
                set(Value::Bool(Self::str_ends_with(&s, &n, pos)), vals);
            }
            Op::StrEq(a, b) => {
                // undefined (Void) is only === itself, never the real
                // string "undefined" (PAH52, matches the Ptr sentinel
                // on the compiled tiers).
                let (x, y) = (&vals[*a as usize], &vals[*b as usize]);
                let r = match (x, y) {
                    (Value::Void, Value::Void) => true,
                    (Value::Void, _) | (_, Value::Void) => false,
                    _ => x.to_display() == y.to_display(),
                };
                set(Value::Bool(r), vals);
            }
            Op::ObjectIsNum(a, b) => {
                let x = vals[*a as usize].as_num()?;
                let y = vals[*b as usize].as_num()?;
                let r = (x.is_nan() && y.is_nan())
                    || (x == y && (x != 0.0 || x.is_sign_positive() == y.is_sign_positive()));
                set(Value::Bool(r), vals);
            }
            // PAH56: the codePointAt undefined marker. T0 keeps the real
            // Void sentinel for OOB, so both encodings are accepted here;
            // every other NaN is canonical and is a plain number.
            Op::UndefNumFlag(a) => {
                let r = match &vals[*a as usize] {
                    Value::Void => true,
                    Value::Num(n) => n.to_bits() == UNDEF_NUM_BITS,
                    _ => false,
                };
                set(Value::Bool(r), vals);
            }
            Op::SameBits(a, b) => {
                // PAH56: exact bit comparison. `Void` is the T0 shape of
                // the compiled undefined marker, so it compares equal to
                // the marker constant and to nothing else.
                let bits = |v: &Value| -> Option<u64> {
                    match v {
                        Value::Num(n) => Some(n.to_bits()),
                        Value::Void => Some(UNDEF_NUM_BITS),
                        Value::Null => Some(0),
                        Value::Bool(b) => Some(*b as u64),
                        _ => None,
                    }
                };
                let x = bits(&vals[*a as usize]);
                let y = bits(&vals[*b as usize]);
                set(Value::Bool(x.is_some() && x == y), vals);
            }
            // Batch OQ: numeric predicates on the f64 operand
            // (strict forms; TIR NumPred only carries codes 0-3).
            Op::NumPred(a, pred) => {
                let x = vals[*a as usize].as_num()?;
                let r = match *pred {
                    anagama_tir::NUMPRED_IS_NAN => x.is_nan(),
                    anagama_tir::NUMPRED_IS_FINITE => x.is_finite(),
                    anagama_tir::NUMPRED_IS_INTEGER => x.is_finite() && x.trunc() == x,
                    _ => x.is_finite() && x.trunc() == x && x.abs() <= 9_007_199_254_740_991.0,
                };
                set(Value::Bool(r), vals);
            }
            Op::PtrEq(a, b) => {
                let (x, y) = (&vals[*a as usize], &vals[*b as usize]);
                let r = match (x, y) {
                    (
                        Value::ObjRt {
                            heap: h1, rref: r1, ..
                        },
                        Value::ObjRt {
                            heap: h2, rref: r2, ..
                        },
                    ) => std::rc::Rc::ptr_eq(h1, h2) && r1 == r2,
                    (
                        Value::Obj {
                            shape: s1,
                            fields: f1,
                        },
                        Value::Obj {
                            shape: s2,
                            fields: f2,
                        },
                    ) => std::rc::Rc::ptr_eq(s1, s2) && std::rc::Rc::ptr_eq(f1, f2),
                    (Value::Arr(a), Value::Arr(b)) => std::rc::Rc::ptr_eq(a, b),
                    (Value::Fn(a), Value::Fn(b)) => std::rc::Rc::ptr_eq(a, b),
                    (Value::Null, Value::Null) => true,
                    // Ptr sentinel equality: at() OOB is the real undefined.
                    (Value::Void, Value::Void) => true,
                    _ => false,
                };
                set(Value::Bool(r), vals);
            }
            Op::JsonDecodeInto { shape, src, dst } => {
                let text = match &vals[*src as usize] {
                    Value::Str(s) => s.clone(),
                    _ => return Err("decodeInto source must be string".into()),
                };
                let obj = vals[*dst as usize].clone();
                if let Value::ObjRt { rref, .. } = &obj {
                    let rref = *rref;
                    let root = parse_json(&text)?;
                    let map = match &root {
                        Json::Obj(m) => m,
                        _ => return Err("guard failed: JSON root is not an object".into()),
                    };
                    let sh = self.module.shapes.get(*shape as usize).ok_or("bad shape")?;
                    for (i, (name, ty)) in sh.fields.iter().enumerate() {
                        if let Some(v) = map.get(name) {
                            let val = match (ty, v) {
                                (Ty::Num, Json::Num(n)) => Value::Num(*n),
                                (Ty::Str, Json::Str(s)) => Value::Str(s.clone()),
                                (Ty::Bool, Json::Bool(bb)) => Value::Bool(*bb),
                                (Ty::Any, _) => json_to_value(v),
                                (t2, _) => {
                                    return Err(format!(
                                        "guard failed: field {name} expected {t2:?}, got {}",
                                        v.kind()
                                    ));
                                }
                            };
                            self.rt_encode_typed(rref, i as u32, &val, ty);
                        }
                    }
                    set(obj.clone(), vals);
                    return Ok(());
                }
                let Value::Obj { fields, .. } = &obj else {
                    return Err("decodeInto destination is not an object".into());
                };
                let root = parse_json(&text)?;
                let map = match &root {
                    Json::Obj(m) => m,
                    _ => return Err("guard failed: JSON root is not an object".into()),
                };
                let sh = self.module.shapes.get(*shape as usize).ok_or("bad shape")?;
                let mut b = fields.borrow_mut();
                for (i, (name, ty)) in sh.fields.iter().enumerate() {
                    // Missing fields are unchanged (decode-into semantics).
                    if let Some(v) = map.get(name) {
                        b[i] = match (ty, v) {
                            (Ty::Num, Json::Num(n)) => Value::Num(*n),
                            (Ty::Str, Json::Str(s)) => Value::Str(s.clone()),
                            (Ty::Bool, Json::Bool(bb)) => Value::Bool(*bb),
                            (Ty::Any, _) => json_to_value(v),
                            (t, _) => {
                                return Err(format!(
                                    "guard failed: field {name} expected {t:?}, got {}",
                                    v.kind()
                                ));
                            }
                        };
                    }
                }
                drop(b);
                set(obj, vals);
            }
            Op::HostCall { kind, args } => {
                let host = self
                    .host
                    .as_mut()
                    .ok_or("no host bound (capability unavailable)")?;
                let v = match *kind {
                    anagama_host::HOST_NOW_MS => Value::Num(host.now_ms() as f64),
                    anagama_host::HOST_RANDOM => Value::Num(host.random_f64()),
                    anagama_host::HOST_READ_FILE => {
                        let Value::Str(p) = &vals[args[0] as usize] else {
                            return Err("readTextFile path must be string".into());
                        };
                        Value::Str(js_encode_str(&host.read_file(p)?))
                    }
                    _ => return Err("bad host call kind".into()),
                };
                set(v, vals);
            }
            Op::Intrinsic { kind, args } => {
                let k = anagama_std::IntrinsicKind::from_code(*kind).ok_or("bad intrinsic kind")?;
                let mut argv = Vec::new();
                for a in args {
                    argv.push(vals[*a as usize].as_num()?);
                }
                set(Value::Num(anagama_std::eval(k, &argv)), vals);
            }
            Op::JsonParse { shape, src } => {
                let text = match &vals[*src as usize] {
                    Value::Str(s) => s.clone(),
                    _ => return Err("JSON.parse source must be string".into()),
                };
                let v = decode_json(&text, *shape, self.module)?;
                let v = if self.rt.is_some() {
                    match &v {
                        Value::Obj { fields, .. } => {
                            let heap = self.rt.clone().unwrap();
                            let lid = self.rt_layouts[shape];
                            let rref = heap.borrow_mut().alloc_obj(lid);
                            let fv: Vec<Value> = fields.borrow().clone();
                            let ftys: Vec<Ty> = self
                                .module
                                .shapes
                                .get(*shape as usize)
                                .map(|s| s.fields.iter().map(|(_, t)| t.clone()).collect())
                                .unwrap_or_default();
                            for (i, fv2) in fv.iter().enumerate() {
                                let fty = ftys.get(i).cloned().unwrap_or(Ty::Any);
                                self.rt_encode_typed(rref, i as u32, fv2, &fty);
                            }
                            Value::ObjRt {
                                heap: heap.clone(),
                                rref,
                                shape: Rc::new(Cell::new(*shape)),
                            }
                        }
                        other => other.clone(),
                    }
                } else {
                    v
                };
                set(v, vals);
            }
            Op::Print { value, newline } => {
                let s = js_decode_lossy(&vals[*value as usize].to_display());
                if partial.has_arg {
                    partial.text.push(' ');
                }
                partial.text.push_str(&s);
                partial.has_arg = true;
                if *newline {
                    let line = std::mem::take(&mut partial.text);
                    partial.has_arg = false;
                    if let Some(h) = self.host.as_mut() {
                        h.print(&line);
                    } else {
                        self.output.push(line);
                    }
                }
            }
            Op::TryBegin {
                catch,
                finally,
                site,
            } => {
                if let Some(b) = catch {
                    handlers.push(Handler::Catch { block: *b });
                } else if let Some(b) = finally {
                    handlers.push(Handler::Finally {
                        block: *b,
                        site: *site,
                    });
                } else {
                    return Err("try region with no handler".into());
                }
            }
            Op::TryEnd => {
                handlers
                    .pop()
                    .ok_or_else(|| "try end without handler".to_string())?;
            }
            Op::EnterFinally { site } => match handlers.pop() {
                Some(Handler::Finally { .. }) => {
                    handlers.set_pending(*site, Completion::Normal);
                }
                _ => return Err("enter finally without a finally handler".into()),
            },
            Op::CatchValue => set(caught.take().unwrap_or(Value::Void), vals),
            Op::SlotGet { slot } => {
                let v = slots
                    .get(*slot as usize)
                    .cloned()
                    .ok_or_else(|| format!("slot {slot} out of range"))?;
                set(v, vals);
            }
            Op::SlotSet { slot, value } => {
                let v = vals[*value as usize].clone();
                let s = slots
                    .get_mut(*slot as usize)
                    .ok_or_else(|| format!("slot {slot} out of range"))?;
                *s = v;
            }
            Op::FieldGetDyn { obj, name } => {
                let v = vals[*obj as usize].clone();
                let r = match (&v, name.as_str()) {
                    // VM errors caught as strings still expose the Error
                    // surface that catch handlers read.
                    (Value::Str(s), "message") => Value::Str(s.clone()),
                    (Value::Str(_), "name") => Value::Str("Error".into()),
                    _ => self.get_field(&v, name)?.unwrap_or(Value::Void),
                };
                set(r, vals);
            }
            Op::FieldSetDyn { obj, name, val } => {
                let ov = vals[*obj as usize].clone();
                let vv = vals[*val as usize].clone();
                self.set_field(&ov, name, vv)?;
            }
            Op::IndexGetDyn { obj, key } => {
                let ov = vals[*obj as usize].clone();
                let kv = vals[*key as usize].clone();
                let r = self.dyn_key_get(&ov, &kv)?;
                set(r, vals);
            }
            Op::IndexSetDyn { obj, key, val } => {
                let ov = vals[*obj as usize].clone();
                let kv = vals[*key as usize].clone();
                let vv = vals[*val as usize].clone();
                self.dyn_key_set(&ov, &kv, vv)?;
            }
            Op::TruthyDyn(a) => {
                let mut v = vals[*a as usize].clone();
                while let Value::Cell(c) = &v {
                    let inner = c.borrow().clone();
                    v = inner;
                }
                set(Value::Bool(v.truthy()), vals);
            }
            Op::DynArith { op, a, b } => {
                let x = vals[*a as usize].clone();
                let y = vals[*b as usize].clone();
                let r = dyn_js_binop(*op, &x, &y)?;
                set(r, vals);
            }
            Op::DynCmp { op, a, b } => {
                let x = vals[*a as usize].clone();
                let y = vals[*b as usize].clone();
                set(Value::Bool(dyn_js_cmp(*op, &x, &y)), vals);
            }
            Op::ObjectKeysDyn { obj, mode } => {
                let ov = vals[*obj as usize].clone();
                let entries = self.dyn_own_entries(&ov)?;
                let out: Vec<Value> = match *mode {
                    0 => entries.into_iter().map(|(k, _)| Value::Str(k)).collect(),
                    1 => entries.into_iter().map(|(_, v)| v).collect(),
                    _ => entries
                        .into_iter()
                        .map(|(k, v)| {
                            Value::Arr(Rc::new(RefCell::new(ArrVal::new(vec![Value::Str(k), v]))))
                        })
                        .collect(),
                };
                set(Value::Arr(Rc::new(RefCell::new(ArrVal::new(out)))), vals);
            }
            Op::TypeOfDyn(a) => {
                let v = &vals[*a as usize];
                let is_undef = match v {
                    Value::Void | Value::Tdz | Value::Hole => true,
                    Value::Num(n) => n.to_bits() == UNDEF_NUM_BITS,
                    _ => false,
                };
                let name = if is_undef { "undefined" } else { v.kind_name() };
                set(Value::Str(name.to_string()), vals);
            }
            Op::BoxDyn { value, .. } => {
                // T0 Values already carry their kind; the tag is a sealed
                // LIR representation detail.
                set(vals[*value as usize].clone(), vals);
            }
            Op::EqDyn(a, b) | Op::SameValueDyn(a, b) => {
                let undef_like = |v: &Value| match v {
                    Value::Void | Value::Hole => true,
                    Value::Num(n) => n.to_bits() == UNDEF_NUM_BITS,
                    _ => false,
                };
                let x = &vals[*a as usize];
                let y = &vals[*b as usize];
                let r = match (undef_like(x), undef_like(y)) {
                    (true, true) => true,
                    (true, false) | (false, true) => false,
                    _ if matches!(&inst.op, Op::EqDyn(..)) => Self::strict_eq_value(x, y),
                    _ => Self::same_value(x, y),
                };
                set(Value::Bool(r), vals);
            }
            Op::LooseEqDyn(a, b) => {
                let x = vals[*a as usize].clone();
                let y = vals[*b as usize].clone();
                set(Value::Bool(dyn_loose_eq(&x, &y)), vals);
            }
            Op::DynIndex { obj, idx } => {
                let o = vals[*obj as usize].clone();
                let i = vals[*idx as usize].as_num()?;
                let r = self.dyn_key_get(&o, &Value::Num(i))?;
                set(r, vals);
            }
            Op::SetLoc { line, column } => {
                if let Some(frame) = self.call_stack.last_mut() {
                    frame.loc = Some((*line, *column));
                }
            }
            Op::ErrorStack { name, msg } => {
                let name_v = vals[*name as usize].clone();
                let msg_v = vals[*msg as usize].clone();
                let nm = if matches!(name_v, Value::Void) {
                    "Error".to_string()
                } else {
                    name_v.to_display()
                };
                let m = if matches!(msg_v, Value::Void) {
                    String::new()
                } else {
                    msg_v.to_display()
                };
                let head = Self::error_head(&nm, &m);
                let text = self.format_stack_text(&head, None);
                set(Value::Str(text), vals);
            }
            Op::GetStackTraceLimit => {
                set(Value::Num(self.stack_trace_limit), vals);
            }
            Op::SetStackTraceLimit(v) => {
                let Value::Num(n) = vals[*v as usize] else {
                    return Err("Error.stackTraceLimit expects a number".into());
                };
                self.stack_trace_limit = n;
            }
            Op::CaptureStackTrace {
                target,
                shape,
                offset,
                ctor,
            } => {
                let target_v = vals[*target as usize].clone();
                // Head uses the target's current name/message fields when
                // its static shape carries them (Node formats lazily).
                let fields = self
                    .module
                    .shapes
                    .get(*shape as usize)
                    .map(|s| s.fields.clone())
                    .unwrap_or_default();
                let read_field = |name: &str| -> Option<Value> {
                    let idx = fields.iter().position(|(n, _)| n == name)?;
                    match &target_v {
                        Value::Obj { fields: fl, .. } => fl.borrow().get(idx).cloned(),
                        Value::ObjRt { rref, .. } => {
                            Some(self.rt_decode(*rref, idx as u32, &fields[idx].1))
                        }
                        _ => None,
                    }
                };
                let nm = match read_field("name") {
                    Some(v) if !matches!(v, Value::Void) => {
                        let s = v.to_display();
                        if s.is_empty() { "Error".to_string() } else { s }
                    }
                    _ => "Error".to_string(),
                };
                let m = match read_field("message") {
                    Some(v) if !matches!(v, Value::Void) => v.to_display(),
                    _ => String::new(),
                };
                let head = Self::error_head(&nm, &m);
                let ctor_name = ctor.map(|c| match &vals[c as usize] {
                    Value::Fn(cl) => self
                        .module
                        .functions
                        .get(cl.func as usize)
                        .map(|f| self.frame_label(f))
                        .unwrap_or_else(|| "<anonymous>".to_string()),
                    _ => "<anonymous>".to_string(),
                });
                let text = self.format_stack_text(&head, ctor_name.as_deref());
                self.set_obj_field(&target_v, *offset, Value::Str(text))?;
            }
            Op::IsError(v) => {
                // T0 builtin Error identity: the Error shape is the
                // prototype stand-in (all Error constructors share it).
                let val = match &vals[*v as usize] {
                    Value::Cell(c) => c.borrow().clone(),
                    other => other.clone(),
                };
                let is_error = match &val {
                    Value::Obj { shape, .. } | Value::ObjRt { shape, .. } => self
                        .module
                        .shapes
                        .get(shape.get() as usize)
                        .map(|s| s.name == "Error")
                        .unwrap_or(false),
                    _ => false,
                };
                set(Value::Bool(is_error), vals);
            }
        }
        Ok(())
    }
}

pub fn decode_json(text: &str, shape: u32, module: &Module) -> Result<Value, String> {
    let root = parse_json(text)?;
    let obj = match &root {
        Json::Obj(m) => m,
        _ => return Err("guard failed: JSON root is not an object".into()),
    };
    let sh = module.shapes.get(shape as usize).ok_or("bad shape")?;
    let mut fields = Vec::new();
    for (name, ty) in &sh.fields {
        // Missing field -> undefined (Void); present JSON null ->
        // Null only for Null-typed fields (distinguished Batch CT).
        let v = match obj.get(name) {
            None => Json::Void,
            Some(jv) => jv.clone(),
        };
        let present = obj.contains_key(name);
        let val = match (ty, &v) {
            (_, _) if !present => Value::Void,
            (Ty::Num, Json::Num(n)) => Value::Num(*n),
            (Ty::Str, Json::Str(s)) => Value::Str(s.clone()),
            (Ty::Bool, Json::Bool(b)) => Value::Bool(*b),
            (Ty::Any, _) => json_to_value(&v),
            (Ty::Null, Json::Void) => Value::Null,
            (_, Json::Void) => Value::Void,
            (Ty::Obj(_), Json::Obj(_)) => Value::Void,
            (t, _) => {
                return Err(format!(
                    "guard failed: field {name} expected {t:?}, got {}",
                    v.kind()
                ));
            }
        };
        fields.push(val);
    }
    Ok(Value::Obj {
        shape: Rc::new(Cell::new(shape)),
        fields: Rc::new(RefCell::new(fields)),
    })
}

fn json_to_value(j: &Json) -> Value {
    match j {
        Json::Num(n) => Value::Num(*n),
        Json::Bool(b) => Value::Bool(*b),
        Json::Str(s) => Value::Str(s.clone()),
        Json::Arr(a) => Value::Arr(Rc::new(RefCell::new(ArrVal::new(
            a.iter().map(json_to_value).collect(),
        )))),
        Json::Obj(m) => Value::Obj {
            shape: Rc::new(Cell::new(0)),
            fields: Rc::new(RefCell::new(m.values().map(json_to_value).collect())),
        },
        Json::Void => Value::Null,
    }
}

#[derive(Debug, Clone)]
pub enum Json {
    Num(f64),
    Bool(bool),
    Str(String),
    Arr(Vec<Json>),
    Obj(JsonObj),
    Void,
}

/// Insertion-ordered JSON object. Source key order is observable
/// (package.json condition matching, `JSON.parse` key order), so a
/// `HashMap` is not enough. `insert` replaces a duplicate key in place,
/// matching `JSON.parse` (last value wins, first position kept).
#[derive(Debug, Clone, Default)]
pub struct JsonObj {
    entries: Vec<(String, Json)>,
    index: std::collections::HashMap<String, usize>,
}

impl JsonObj {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn get(&self, key: &str) -> Option<&Json> {
        self.index
            .get(key)
            .and_then(|&i| self.entries.get(i))
            .map(|(_, v)| v)
    }
    pub fn contains_key(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }
    pub fn insert(&mut self, key: String, value: Json) {
        match self.index.get(&key) {
            Some(&i) => {
                if let Some((_, v)) = self.entries.get_mut(i) {
                    *v = value;
                }
            }
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push((key, value));
            }
        }
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.iter().map(|(k, _)| k)
    }
    pub fn values(&self) -> impl Iterator<Item = &Json> {
        self.entries.iter().map(|(_, v)| v)
    }
}

impl<'a> IntoIterator for &'a JsonObj {
    type Item = &'a (String, Json);
    type IntoIter = std::slice::Iter<'a, (String, Json)>;
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

impl Json {
    pub fn kind(&self) -> &'static str {
        match self {
            Json::Num(_) => "number",
            Json::Bool(_) => "boolean",
            Json::Str(_) => "string",
            Json::Arr(_) => "array",
            Json::Obj(_) => "object",
            Json::Void => "undefined",
        }
    }
}

/// JS ToPrimitive default hint for T0 runtime values: objects, arrays,
/// functions and collections stringify (`to_display`); primitives stay.
fn dyn_to_primitive(v: &Value) -> Value {
    match v {
        Value::Cell(c) => dyn_to_primitive(&c.borrow()),
        Value::Fn(cl) => Value::Str(closure_source(cl)),
        Value::Obj { .. }
        | Value::ObjRt { .. }
        | Value::Arr(_)
        | Value::Map(_)
        | Value::Set(_)
        | Value::Iter(_) => Value::Str(v.to_display()),
        other => other.clone(),
    }
}

/// JS ToNumber on a T0 runtime value (used by the dynamic op family).
fn dyn_to_number(v: &Value) -> f64 {
    match v {
        Value::Cell(c) => dyn_to_number(&c.borrow()),
        Value::Num(n) => {
            if n.to_bits() == anagama_tir::UNDEF_MARKER_BITS {
                f64::NAN
            } else {
                *n
            }
        }
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Null => 0.0,
        Value::Void | Value::Hole | Value::Tdz => f64::NAN,
        Value::Str(s) => parse_str_to_num(s, 0, 10),
        Value::Arr(a) => {
            let joined = a
                .borrow()
                .elems
                .iter()
                .map(|e| match e {
                    Value::Void | Value::Hole => String::new(),
                    other => dyn_to_string(other),
                })
                .collect::<Vec<_>>()
                .join(",");
            parse_str_to_num(&joined, 0, 10)
        }
        Value::BigInt(b) => b.to_decimal_string().parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// JS ToString on a T0 runtime value.
fn dyn_to_string(v: &Value) -> String {
    match v {
        Value::Cell(c) => dyn_to_string(&c.borrow()),
        Value::Num(n) if n.to_bits() == anagama_tir::UNDEF_MARKER_BITS => "undefined".into(),
        Value::Fn(cl) => closure_source(cl),
        other => other.to_display(),
    }
}

fn closure_source(cl: &ClosureVal) -> String {
    cl.source.clone().unwrap_or_else(|| "function".to_string())
}

fn dyn_normalize_undef(v: &Value) -> Value {
    match v {
        Value::Cell(c) => dyn_normalize_undef(&c.borrow()),
        Value::Num(n) if n.to_bits() == anagama_tir::UNDEF_MARKER_BITS => Value::Void,
        other => other.clone(),
    }
}

/// JS Abstract Equality (`==`) on T0 dynamic values.
fn dyn_loose_eq(x: &Value, y: &Value) -> bool {
    let a = dyn_normalize_undef(x);
    let b = dyn_normalize_undef(y);
    let nullish = |v: &Value| matches!(v, Value::Null | Value::Void | Value::Hole | Value::Tdz);
    if nullish(&a) || nullish(&b) {
        return nullish(&a) && nullish(&b);
    }
    match (&a, &b) {
        (Value::Num(n), Value::Str(s)) => *n == parse_str_to_num(s, 0, 10),
        (Value::Str(s), Value::Num(n)) => parse_str_to_num(s, 0, 10) == *n,
        (Value::Bool(ba), _) => dyn_loose_eq(&Value::Num(if *ba { 1.0 } else { 0.0 }), &b),
        (_, Value::Bool(bb)) => dyn_loose_eq(&a, &Value::Num(if *bb { 1.0 } else { 0.0 })),
        (
            Value::Num(_) | Value::Str(_) | Value::BigInt(_),
            Value::Obj { .. }
            | Value::ObjRt { .. }
            | Value::Arr(_)
            | Value::Fn(_)
            | Value::Map(_)
            | Value::Set(_)
            | Value::Iter(_),
        ) => {
            let p = dyn_to_primitive(&b);
            dyn_loose_eq(&a, &p)
        }
        (
            Value::Obj { .. }
            | Value::ObjRt { .. }
            | Value::Arr(_)
            | Value::Fn(_)
            | Value::Map(_)
            | Value::Set(_)
            | Value::Iter(_),
            Value::Num(_) | Value::Str(_) | Value::BigInt(_),
        ) => {
            let p = dyn_to_primitive(&a);
            dyn_loose_eq(&p, &b)
        }
        _ => Vm::strict_eq_value(&a, &b),
    }
}

/// Dynamic arithmetic for `any`/function-union T0 values: JS ToPrimitive
/// for `+` (string concatenation when either side becomes a string) and
/// ToNumber for the other operators.
fn dyn_js_binop(op: BinOp, x: &Value, y: &Value) -> Result<Value, String> {
    match op {
        BinOp::Add => {
            let px = dyn_to_primitive(x);
            let py = dyn_to_primitive(y);
            if matches!(px, Value::Str(_)) || matches!(py, Value::Str(_)) {
                Ok(Value::Str(format!(
                    "{}{}",
                    dyn_to_string(&px),
                    dyn_to_string(&py)
                )))
            } else {
                Ok(Value::Num(dyn_to_number(&px) + dyn_to_number(&py)))
            }
        }
        BinOp::Sub => Ok(Value::Num(dyn_to_number(x) - dyn_to_number(y))),
        BinOp::Mul => Ok(Value::Num(dyn_to_number(x) * dyn_to_number(y))),
        BinOp::Div => Ok(Value::Num(dyn_to_number(x) / dyn_to_number(y))),
        BinOp::Rem => Ok(Value::Num(dyn_to_number(x) % dyn_to_number(y))),
        BinOp::Pow => Ok(Value::Num(js_pow(dyn_to_number(x), dyn_to_number(y)))),
        BinOp::BitOr => Ok(Value::Num((to_int32_js(x) | to_int32_js(y)) as f64)),
        BinOp::BitAnd => Ok(Value::Num((to_int32_js(x) & to_int32_js(y)) as f64)),
        BinOp::BitXor => Ok(Value::Num((to_int32_js(x) ^ to_int32_js(y)) as f64)),
        BinOp::Shl => Ok(Value::Num(
            (to_int32_js(x) << (to_int32_js(y) as u32 & 31)) as f64,
        )),
        BinOp::Shr => Ok(Value::Num(
            (to_int32_js(x) >> (to_int32_js(y) as u32 & 31)) as f64,
        )),
        BinOp::UShr => Ok(Value::Num(
            ((to_int32_js(x) as u32) >> (to_int32_js(y) as u32 & 31)) as f64,
        )),
    }
}

/// Dynamic relational comparison for `any`/function-union T0 values
/// (JS abstract relational comparison; NaN comparisons are false).
fn dyn_js_cmp(op: CmpOp, x: &Value, y: &Value) -> bool {
    let px = dyn_to_primitive(x);
    let py = dyn_to_primitive(y);
    let ord = match (&px, &py) {
        (Value::Str(a), Value::Str(b)) => Some(js_string_cmp(a, b)),
        _ => {
            let (a, b) = (dyn_to_number(&px), dyn_to_number(&py));
            if a.is_nan() || b.is_nan() {
                None
            } else if a < b {
                Some(std::cmp::Ordering::Less)
            } else if a > b {
                Some(std::cmp::Ordering::Greater)
            } else {
                Some(std::cmp::Ordering::Equal)
            }
        }
    };
    match op {
        CmpOp::Lt => ord.is_some_and(|o| o.is_lt()),
        CmpOp::Le => ord.is_some_and(|o| o.is_le()),
        CmpOp::Gt => ord.is_some_and(|o| o.is_gt()),
        CmpOp::Ge => ord.is_some_and(|o| o.is_ge()),
        CmpOp::Eq => {
            matches!((&px, &py), (Value::Str(a), Value::Str(b)) if js_string_cmp(a, b).is_eq())
                || (!matches!((&px, &py), (Value::Str(_), _) | (_, Value::Str(_)))
                    && dyn_to_number(&px) == dyn_to_number(&py))
        }
        CmpOp::Ne => !dyn_js_cmp(CmpOp::Eq, x, y),
    }
}

/// JS ToInt32: ToNumber(value) mod 2^32 into signed range;
/// non-finite/NaN -> 0. Strings parse JS-style; arrays stringify
/// (comma join) first; objects/functions -> NaN -> 0.
pub fn to_int32_js(v: &Value) -> i32 {
    fn num_to_i32(n: f64) -> i32 {
        if !n.is_finite() {
            return 0;
        }
        let m = n % 4294967296.0;
        let m = if m >= 2147483648.0 {
            m - 4294967296.0
        } else if m < -2147483648.0 {
            m + 4294967296.0
        } else {
            m
        };
        m as i32
    }
    fn str_to_num(s: &str) -> f64 {
        let t = s.trim();
        if t.is_empty() {
            return 0.0;
        }
        // Batch PAD: 0x/0b/0o via f64 accumulation (no i64 overflow).
        let radix = if t.starts_with("0x") || t.starts_with("0X") {
            Some((&t[2..], 16))
        } else if t.starts_with("0b") || t.starts_with("0B") {
            Some((&t[2..], 2))
        } else if t.starts_with("0o") || t.starts_with("0O") {
            Some((&t[2..], 8))
        } else {
            None
        };
        if let Some((digits, radix)) = radix {
            if digits.is_empty() {
                return f64::NAN;
            }
            let mut acc = 0.0f64;
            for c in digits.chars() {
                match c.to_digit(radix) {
                    Some(d) => acc = acc * radix as f64 + d as f64,
                    None => return f64::NAN,
                }
            }
            return acc;
        }
        if t == "Infinity" || t == "+Infinity" {
            return f64::INFINITY;
        }
        if t == "-Infinity" {
            return f64::NEG_INFINITY;
        }
        t.parse::<f64>().unwrap_or(f64::NAN)
    }
    match v {
        Value::Num(n) => num_to_i32(*n),
        Value::Bool(b) => {
            if *b {
                1
            } else {
                0
            }
        }
        Value::Str(s) => num_to_i32(str_to_num(s)),
        Value::Arr(a) => {
            let joined = a
                .borrow()
                .elems
                .iter()
                .map(|e| match e {
                    Value::Void => String::new(),
                    other => other.to_display(),
                })
                .collect::<Vec<_>>()
                .join(",");
            num_to_i32(str_to_num(&joined))
        }
        Value::Cell(c) => to_int32_js(&c.borrow().clone()),
        _ => 0,
    }
}

const MAX_JSON_DEPTH: usize = 512;

pub fn parse_json(s: &str) -> Result<Json, String> {
    parse_json_impl(s, false).map(|(v, _)| v)
}

/// Raw source text of each primitive token, in parse-tree shape. Used by
/// the ES2026 JSON.parse reviver context `source` property.
#[derive(Debug, Clone, Default)]
pub enum JsonSrc {
    Raw(String),
    Arr(Vec<JsonSrc>),
    Obj(Vec<(String, JsonSrc)>),
    #[default]
    None,
}

impl JsonSrc {
    pub fn get(&self, key: &str) -> &JsonSrc {
        match self {
            JsonSrc::Obj(entries) => entries
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v)
                .unwrap_or(&JsonSrc::None),
            _ => &JsonSrc::None,
        }
    }
    pub fn at(&self, index: usize) -> &JsonSrc {
        match self {
            JsonSrc::Arr(items) => items.get(index).unwrap_or(&JsonSrc::None),
            _ => &JsonSrc::None,
        }
    }
    pub fn raw(&self) -> Option<&str> {
        match self {
            JsonSrc::Raw(s) => Some(s),
            _ => None,
        }
    }
}

/// Parse JSON while also recording each primitive token's raw source text.
pub fn parse_json_with_source(s: &str) -> Result<(Json, JsonSrc), String> {
    parse_json_impl(s, true)
}

fn parse_json_impl(s: &str, with_source: bool) -> Result<(Json, JsonSrc), String> {
    let decoded = js_json_text(s);
    let mut p = JsonParser {
        b: decoded.as_bytes(),
        i: 0,
        depth: 0,
        source: with_source,
    };
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() {
        return Err("trailing characters in JSON".into());
    }
    Ok(v)
}

/// Strict JSON number grammar: `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`.
pub fn is_json_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    let int_start = i;
    if b.get(i) == Some(&b'0') {
        i += 1;
        if b.get(i).is_some_and(u8::is_ascii_digit) {
            return false;
        }
    } else {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if i == int_start {
        return false;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        let frac_start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if matches!(b.get(i), Some(&b'e') | Some(&b'E')) {
        i += 1;
        if matches!(b.get(i), Some(&b'+') | Some(&b'-')) {
            i += 1;
        }
        let exp_start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == b.len()
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
    source: bool,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Result<u8, String> {
        self.ws();
        self.b
            .get(self.i)
            .copied()
            .ok_or_else(|| "unexpected end of JSON".to_string())
    }
    fn value(&mut self) -> Result<(Json, JsonSrc), String> {
        match self.peek()? {
            b'{' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting too deep".into());
                }
                self.depth += 1;
                self.i += 1;
                let mut m = JsonObj::new();
                let mut src_entries: Vec<(String, JsonSrc)> = Vec::new();
                let mut src_index: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                if self.peek()? == b'}' {
                    self.i += 1;
                    self.depth -= 1;
                    let src = if self.source {
                        JsonSrc::Obj(src_entries)
                    } else {
                        JsonSrc::None
                    };
                    return Ok((Json::Obj(m), src));
                }
                loop {
                    let k = match self.value()?.0 {
                        Json::Str(s) => s,
                        _ => return Err("JSON object key must be string".into()),
                    };
                    if self.peek()? != b':' {
                        return Err("expected : in JSON object".into());
                    }
                    self.i += 1;
                    let (v, vsrc) = self.value()?;
                    if self.source {
                        if let Some(&i) = src_index.get(&k) {
                            src_entries[i].1 = vsrc;
                        } else {
                            src_index.insert(k.clone(), src_entries.len());
                            src_entries.push((k.clone(), vsrc));
                        }
                    }
                    m.insert(k, v);
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err("expected , or } in JSON object".into()),
                    }
                }
                self.depth -= 1;
                let src = if self.source {
                    JsonSrc::Obj(src_entries)
                } else {
                    JsonSrc::None
                };
                Ok((Json::Obj(m), src))
            }
            b'[' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting too deep".into());
                }
                self.depth += 1;
                self.i += 1;
                let mut a = Vec::new();
                let mut srcs = Vec::new();
                if self.peek()? == b']' {
                    self.i += 1;
                    self.depth -= 1;
                    let src = if self.source {
                        JsonSrc::Arr(srcs)
                    } else {
                        JsonSrc::None
                    };
                    return Ok((Json::Arr(a), src));
                }
                loop {
                    let (v, vsrc) = self.value()?;
                    a.push(v);
                    if self.source {
                        srcs.push(vsrc);
                    }
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            break;
                        }
                        _ => return Err("expected , or ] in JSON array".into()),
                    }
                }
                self.depth -= 1;
                let src = if self.source {
                    JsonSrc::Arr(srcs)
                } else {
                    JsonSrc::None
                };
                Ok((Json::Arr(a), src))
            }
            b'"' => {
                let start = self.i;
                let text = self.string()?;
                let src = if self.source {
                    JsonSrc::Raw(
                        std::str::from_utf8(&self.b[start..self.i])
                            .map_err(|_| "bad utf8")?
                            .to_string(),
                    )
                } else {
                    JsonSrc::None
                };
                Ok((Json::Str(text), src))
            }
            b't' => self.lit("true", Json::Bool(true)),
            b'f' => self.lit("false", Json::Bool(false)),
            b'n' => self.lit("null", Json::Void),
            _ => {
                let start = self.i;
                while self.i < self.b.len()
                    && matches!(
                        self.b[self.i],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.i += 1;
                }
                let txt = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| "bad utf8")?;
                if !is_json_number(txt) {
                    return Err(format!("invalid JSON number: {txt}"));
                }
                let n = txt
                    .parse::<f64>()
                    .map_err(|e| format!("bad JSON number: {e}"))?;
                let src = if self.source {
                    JsonSrc::Raw(txt.to_string())
                } else {
                    JsonSrc::None
                };
                Ok((Json::Num(n), src))
            }
        }
    }
    fn lit(&mut self, word: &str, v: Json) -> Result<(Json, JsonSrc), String> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            let start = self.i;
            self.i += word.len();
            let src = if self.source {
                JsonSrc::Raw(
                    std::str::from_utf8(&self.b[start..self.i])
                        .map_err(|_| "bad utf8")?
                        .to_string(),
                )
            } else {
                JsonSrc::None
            };
            Ok((v, src))
        } else {
            Err(format!("expected {word}"))
        }
    }
    fn string(&mut self) -> Result<String, String> {
        // assumes peek == '"'
        self.i += 1;
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = *self
                .b
                .get(self.i)
                .ok_or_else(|| "unterminated JSON string".to_string())?;
            if c < 0x20 {
                return Err("control character in JSON string".into());
            }
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self
                        .b
                        .get(self.i)
                        .ok_or_else(|| "unterminated escape".to_string())?;
                    self.i += 1;
                    match e {
                        b'n' => units.push('\n' as u16),
                        b't' => units.push('\t' as u16),
                        b'r' => units.push('\r' as u16),
                        b'"' => units.push('"' as u16),
                        b'\\' => units.push('\\' as u16),
                        b'/' => units.push('/' as u16),
                        b'b' => units.push(0x08),
                        b'f' => units.push(0x0C),
                        b'u' => {
                            let hex = self
                                .b
                                .get(self.i..self.i + 4)
                                .ok_or_else(|| "bad escape".to_string())?;
                            let cp = u32::from_str_radix(
                                std::str::from_utf8(hex).map_err(|_| "bad utf8")?,
                                16,
                            )
                            .map_err(|_| "bad \\u")?;
                            self.i += 4;
                            // Surrogate escapes stay code units; a valid
                            // pair combines, a lone half is preserved.
                            units.push(cp as u16);
                        }
                        _ => return Err("bad JSON escape".into()),
                    }
                }
                _ => {
                    // collect one UTF-8 char
                    let start = self.i - 1;
                    let len = if c < 0x80 {
                        1
                    } else if c >= 0xF0 {
                        4
                    } else if c >= 0xE0 {
                        3
                    } else {
                        2
                    };
                    let end = (start + len).min(self.b.len());
                    let txt = std::str::from_utf8(&self.b[start..end])
                        .map_err(|_| "bad utf8 in JSON string")?;
                    let mut buf = [0u16; 2];
                    for ch in txt.chars() {
                        units.extend_from_slice(ch.encode_utf16(&mut buf));
                    }
                    self.i = end;
                }
            }
        }
        Ok(js_from_units(&units))
    }
}

/// Convenience: run `main` (or named entry) capturing printed lines.
pub fn run_entry(module: &Module, entry: &str) -> Result<(Value, Vec<String>), String> {
    let mut vm = Vm::new(module);
    let v = vm.call(entry, &[])?;
    Ok((v, vm.output))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run_src(src: &str) -> (Value, Vec<String>) {
        try_run_src(src).unwrap_or_else(|e| panic!("run: {e}"))
    }
    fn try_run_src(src: &str) -> Result<(Value, Vec<String>), String> {
        // T0 shares the index-loop for-of desugar (no iterator protocol).
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m =
            anagama_lower::lower_module(&out.module, &resolved).unwrap_or_else(|e| panic!("{e:?}"));
        run_entry(&m, "main")
    }
    #[test]
    fn hello_and_fib() {
        let (_, lines) = run_src("console.log(\"hello\");\n");
        assert_eq!(lines, vec!["hello"]);
        let (_, lines) = run_src(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(15));\n",
        );
        assert_eq!(lines, vec!["610"]);
    }
    #[test]
    fn dynamic_function_values_through_any_slots() {
        let (_, lines) = run_src(
            "const o: any = {};\n\
             o.f = (x: number): number => x + 1;\n\
             const k: string = \"f\";\n\
             console.log(o.f(2), o[k](3));\n\
             const arr: any[] = [1, (x: number): number => x + 2];\n\
             console.log(arr[1](3));\n\
             arr[0] = (x: number): number => x * 4;\n\
             console.log(arr[0](5));\n\
             function apply(cb: any, v: number): any { if (cb) { return cb(v); } return v; }\n\
             console.log(apply((x: number): number => x + 5, 1));\n\
             console.log(apply(null, 7));\n\
             const p: any = null;\n\
             const q = p || ((x: number): number => x * 3);\n\
             console.log(q(4));\n",
        );
        assert_eq!(lines, vec!["3 4", "5", "20", "6", "7", "12"]);
    }

    #[test]
    fn dynamic_function_ops_arithmetic_typeof_optional_and_keys() {
        let (_, lines) = run_src(
            "type NF = ((x: number) => number) | number;\n\
             const flag: boolean = true;\n\
             const y: NF = flag ? 9 : (x: number): number => x + 1;\n\
             console.log(y + 1, y > 5);\n\
             const z: NF = (x: number): number => x + 1;\n\
             console.log(z - 1, z > 5);\n\
             const u: NF = flag ? (x: number): number => x + 1 : 9;\n\
             console.log(typeof u, typeof y, u !== null);\n\
             const f: any = (x: number): number => x + 1;\n\
             const g: any = f;\n\
             const h: any = (x: number): number => x + 1;\n\
             console.log(typeof f, f === g, f === h);\n\
             function run(cb?: (x: number) => number): number {\n\
               return cb ? cb(4) : -1;\n\
             }\n\
             console.log(run((x: number): number => x * 2));\n\
             console.log(run());\n\
             function opt(cb?: (x: number) => number): string { return typeof cb; }\n\
             console.log(opt((x: number): number => x));\n\
             console.log(opt());\n\
             const o: any = { b: 1 };\n\
             o.a = 2;\n\
             o.c = (x: number): number => x + 1;\n\
             console.log(Object.keys(o).join(\",\"));\n\
             console.log(Object.keys(o).length, Object.values(o).length, Object.entries(o).length);\n",
        );
        assert_eq!(
            lines,
            vec![
                "10 true",
                "NaN false",
                "function number true",
                "function true false",
                "8",
                "-1",
                "function",
                "undefined",
                "b,a,c",
                "3 3 3",
            ]
        );
    }

    #[test]
    fn dynamic_any_length_and_numeric_key_properties() {
        let (_, lines) = run_src(
            "const s: any = \"hello\";\n\
             const arr: any = [1, 2, 3];\n\
             const o: any = { \"1\": \"one\", \"2.5\": \"mid\", \"-1\": \"neg\", length: 42 };\n\
             const plain: any = { a: 1 };\n\
             const t: any = { \"true\": \"yes\" };\n\
             const k1: any = 1;\n\
             const k2: any = 2.5;\n\
             const k3: any = -1;\n\
             const kb: any = true;\n\
             const kk: number = 1;\n\
             const kf: number = 2.5;\n\
             console.log(s.length, arr.length, o.length, plain.length);\n\
             console.log(s[\"length\"], arr[\"length\"]);\n\
             console.log(s[k1], arr[k1], o[k1], o[k2], o[k3]);\n\
             console.log(t[kb], plain[kb]);\n\
             console.log(s[kk], arr[kk], o[kk], o[kf]);\n",
        );
        assert_eq!(
            lines,
            vec![
                "5 3 42 undefined",
                "5 3",
                "e 2 one mid neg",
                "yes undefined",
                "e 2 one mid",
            ]
        );
    }

    #[test]
    fn dynamic_any_array_length_assignment() {
        let (_, lines) = run_src(
            "const arr: any = [1, 2, 3];\n\
             console.log(arr.length, arr[2]);\n\
             arr.length = 2;\n\
             console.log(arr.length, arr[2]);\n\
             arr.length = 4;\n\
             console.log(arr.length, arr[3]);\n\
             const a2: any = [\"a\", \"b\"];\n\
             const k: any = \"length\";\n\
             a2[k] = 1;\n\
             console.log(a2.length);\n",
        );
        assert_eq!(
            lines,
            vec!["3 3", "2 undefined", "4 undefined", "1"]
        );
    }

    #[test]
    fn dynamic_loose_equality_any_slots_and_collection_keys() {
        let (_, lines) = run_src(
            "const a: any = 1;\n\
             const b: any = \"1\";\n\
             const t: any = true;\n\
             const n: any = null;\n\
             const u: any = undefined;\n\
             console.log(a == b, a != b, a === b, t == a, n == u, n == 0, u == 0);\n\
             const arr: any = [1, 2];\n\
             console.log(arr == \"1,2\");\n\
             const obj: any = { x: 1 };\n\
             console.log(obj == obj, obj == { x: 1 });\n\
             const s: any = \"hi\";\n\
             console.log(s + \"!\", s + 1, s > 3, s * 2, s - 1, +s, -s);\n\
             const numStr: any = \"6\";\n\
             console.log(numStr * 2, numStr > 5, -numStr, +numStr);\n\
             const f = (x) => x + 1;\n\
             const g: any = f;\n\
             console.log(f + \"!\", \"pre:\" + g, g + 1);\n\
             const xs = [10, 20];\n\
             console.log(Object.keys(xs).join(\",\"), Object.values(xs).join(\",\"), Object.entries(xs).join(\"|\"));\n\
             const m = new Map();\n\
             console.log(Object.keys(m).length, Object.values(m).length, Object.entries(m).length);\n",
        );
        assert_eq!(
            lines,
            vec![
                "true false false true true false false",
                "true",
                "true false",
                "hi! hi1 false NaN NaN NaN NaN",
                "12 true -6 6",
                "(x) => x + 1! pre:(x) => x + 1 (x) => x + 11",
                "0,1 10,20 0,10|1,20",
                "0 0 0",
            ]
        );
    }

    #[test]
    fn parse_json_surrogate_escapes() {
        // A high/low surrogate escape pair is one supplementary scalar;
        // a lone surrogate survives as an exact UTF-16 code unit.
        let Json::Str(s) = parse_json("\"\\ud83d\\udca5\"").unwrap() else {
            panic!("expected string");
        };
        assert_eq!(s, "💥");
        assert_eq!(s.encode_utf16().count(), 2);
        let Json::Str(s) = parse_json("\"\\ud800\\udc00\"").unwrap() else {
            panic!("expected string");
        };
        assert_eq!(s, "𐀀");
        let Json::Str(s) = parse_json("\"\\ud800\"").unwrap() else {
            panic!("expected string");
        };
        assert_eq!(js_units(&s), vec![0xD800]);
    }
    #[test]
    fn decode_null_vs_missing() {
        // Present JSON null into a Null field -> Null; missing field
        // -> Void (undefined). Distinct in the sealed decode path.
        let module = anagama_tir::Module {
            shapes: vec![anagama_tir::Shape {
                name: "R".into(),
                fields: vec![("v".into(), anagama_tir::Ty::Null)],
            }],
            functions: vec![],
            file: None,
            is_module: false,
        };
        let present = decode_json("{\"v\":null}", 0, &module).unwrap();
        let Value::Obj { fields, .. } = &present else {
            panic!("expected object");
        };
        assert!(matches!(fields.borrow()[0], Value::Null));
        let missing = decode_json("{}", 0, &module).unwrap();
        let Value::Obj { fields, .. } = &missing else {
            panic!("expected object");
        };
        assert!(matches!(fields.borrow()[0], Value::Void));
    }

    #[test]
    fn wedge_decode_into_no_alloc_cert() {
        let src = "export type Rec = {a: number, b: number, c: number};\nexport function handleOne(s: string, o: Rec): number { decodeInto(s, o); return o.a + o.b + o.c; }\nlet total: number = 0;\nconst scratch: Rec = {a: 0, b: 0, c: 0};\nfor (let i: number = 0; i < 100; i++) { total = total + handleOne(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"c\\\":3}\", scratch); }\nconsole.log(total);\nconsole.log(scratch.a);\n";
        let out = anagama_syntax::parse_source(src);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let certs = anagama_tir::certificates(m.function("handleOne").unwrap());
        assert!(certs.contains(&"no-alloc".to_string()), "certs={certs:?}");
        assert!(
            certs.contains(&"schema-directed-decode".to_string()),
            "certs={certs:?}"
        );
        let (_, lines) = run_entry(&m, "main").unwrap();
        assert_eq!(lines, vec!["600", "1"]);
        // Allocating JSON.parse version must NOT earn no-alloc.
        let src2 = "export function h(s: string): number { const o = JSON.parse(s) as {a: number}; return o.a; }\nconsole.log(h(\"{\\\"a\\\": 7}\"));\n";
        let out2 = anagama_syntax::parse_source(src2);
        let m2 = anagama_lower::lower_module(
            &out2.module,
            &anagama_types::from_syntax(&out2.module, "test"),
        )
        .unwrap();
        assert!(
            !anagama_tir::certificates(m2.function("h").unwrap()).contains(&"no-alloc".to_string())
        );
    }
    #[test]
    fn rt_mode_matches_and_collects() {
        let src = "export type P = {x: number, y: number, s: string};\nexport function calc(): number { const p: P = {x: 6, y: 7, s: \"hi\"}; p.x = p.x + p.y; return p.x; }\nconsole.log(calc());\nconst o = JSON.parse(\"{\\\"x\\\":1,\\\"y\\\":2,\\\"s\\\":\\\"z\\\"}\") as P;\nconsole.log(o.x + o.y);\nconsole.log(o.s);\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let (_, lines_plain) = run_entry(&m, "main").unwrap();
        let mut vm = Vm::new(&m).with_rt();
        let _ = vm.call("main", &[]).unwrap();
        let lines_rt = vm.output.clone();
        assert_eq!(lines_plain, lines_rt);
        assert_eq!(lines_rt, vec!["13", "3", "z"]);
        assert!(vm.rt_live_count() >= 2, "objects allocated in rt arena");
        let (marked, freed) = vm.collect_rt(&[]);
        assert_eq!(marked, 0);
        assert!(freed >= 2, "unrooted rt objects collected: freed={freed}");
        assert_eq!(vm.rt_live_count(), 0);
    }
    #[test]
    fn utf16_astral_string_ops() {
        // Astral scalars occupy two UTF-16 code units. indexOf,
        // charCodeAt, codePointAt, indexing, charAt, slice/substring/
        // substr and pad must address code units, agreeing with D0 and
        // Node. A lone surrogate half is one code unit, and padding
        // truncates the fill to the exact remaining units.
        let (_, lines) = run_src(
            "const s = \"a\\u{1F600}b\";\n\
             console.log(s.length);\n\
             console.log(s.indexOf(\"b\"));\n\
             console.log(s.indexOf(\"\\u{1F600}\"));\n\
             console.log(s.lastIndexOf(\"a\"));\n\
             console.log(s.includes(\"b\"));\n\
             console.log(s.startsWith(\"\\u{1F600}\", 1));\n\
             console.log(s.endsWith(\"b\"));\n\
             console.log(s.charCodeAt(0));\n\
             console.log(s.charCodeAt(1));\n\
             console.log(s.charCodeAt(2));\n\
             console.log(s.charCodeAt(3));\n\
             console.log(s.codePointAt(0));\n\
             console.log(s.codePointAt(1));\n\
             console.log(s.codePointAt(2));\n\
             console.log(s.codePointAt(3));\n\
             console.log(s.slice(1, 3));\n\
             console.log(s.substring(0, 3));\n\
             console.log(s.substr(1, 2));\n\
             console.log(s.charAt(3));\n\
             console.log(s.charAt(1).length);\n\
             console.log(s.charAt(2).length);\n\
             console.log(s.at(-1));\n\
             console.log(s.padEnd(6, \"\\u{1F600}\").length);\n\
             console.log(\"x\".padStart(4, \"\\u{1F600}\").length);\n",
        );
        assert_eq!(
            lines,
            vec![
                "4", "3", "1", "0", "true", "true", "true", "97", "55357", "56832", "98", "97",
                "128512", "56832", "98", "😀", "a😀", "😀", "b", "1", "1", "b", "6", "4",
            ]
        );
    }
    #[test]
    fn utf16_string_length_and_forof() {
        // D9: JS string length is UTF-16 code units, not scalars or bytes.
        // Node: "é" 1, "🙂" 2, "a🙂b" 4 (see docs/array-string-boundaries.md).
        let (_, lines) = run_src(
            "console.log(\"é\".length);\nconsole.log(\"🙂\".length);\nconsole.log(\"a🙂b\".length);\nfunction f(): void { let n: number = 0; for (const c of \"a🙂b\") { n = n + 1; } console.log(n); }\nf();\n",
        );
        assert_eq!(lines, vec!["1", "2", "4", "3"]);
    }
    #[test]
    fn throw_catch_finally_completions() {
        // T0 exception regions: catch sees writes made before the throw,
        // finally runs on every exit, and a finally completion overrides
        // return/break/continue (the D0 completion rules).
        let (_, lines) = run_src(
            "let out = \"\";\n\
             try { throw 1; } catch (e) { out = out + \"c\"; } finally { out = out + \"f\"; }\n\
             console.log(out);\n\
             function f(): number { try { return 1; } finally { return 2; } }\n\
             console.log(f());\n\
             function g(): number { let x = 0; try { x = 5; throw 1; } catch (e) { console.log(x); } finally { console.log(\"fin\"); } return x; }\n\
             console.log(g());\n\
             function h(): string { let log = \"\"; for (let i = 0; i < 3; i++) { try { if (i === 1) { continue; } if (i === 2) { break; } log = log + \"b\"; } finally { log = log + \"f\"; } } return log; }\n\
             console.log(h());\n\
             function n(): string { let log = \"\"; try { try { throw 1; } finally { log = log + \"i\"; } } catch (e) { log = log + \"c\"; } finally { log = log + \"o\"; } return log; }\n\
             console.log(n());\n",
        );
        assert_eq!(lines, vec!["cf", "2", "5", "fin", "5", "bfff", "ico"]);
    }

    #[test]
    fn throw_error_object_surface() {
        let (_, lines) = run_src(
            "try { throw new Error(\"x\"); } catch (e) { console.log(e.message); console.log(e.name); } finally { console.log(\"fin\"); }\n\
             function boom(): void { throw new Error(\"y\"); }\n\
             try { boom(); } catch (e) { console.log(e.message); }\n",
        );
        assert_eq!(lines, vec!["x", "Error", "fin", "y"]);
    }

    #[test]
    fn error_prototype_surface() {
        // T0 gives Error its expressible prototype surface: identity
        // (`instanceof Error`), `stack` (the head line) and `cause`.
        let (_, lines) = run_src(
            "const e = new Error(\"x\");\n\
             console.log(e.message);\n\
             console.log(e.name);\n\
             console.log(e instanceof Error);\n\
             console.log(typeof e.stack);\n\
             console.log(e.stack.split(\"\\n\")[0]);\n\
             console.log(e.cause);\n\
             const c = new Error(\"outer\", { cause: new Error(\"inner\") });\n\
             console.log(c.cause instanceof Error);\n\
             console.log(c.cause.message);\n\
             try { throw new Error(\"boom\"); } catch (err) { console.log(err.message); console.log(err instanceof Error); }\n\
             try { throw 1; } catch (err) { console.log(err instanceof Error); }\n",
        );
        assert_eq!(
            lines,
            vec![
                "x",
                "Error",
                "true",
                "string",
                "Error: x",
                "undefined",
                "true",
                "inner",
                "boom",
                "true",
                "false"
            ]
        );
    }

    #[test]
    fn try_region_let_shadow_keeps_outer_slot() {
        // A `let` inside a try body that collides with a slot-backed outer
        // name (a `var` from an earlier sibling block) must not write the
        // outer slot. Node prints 1 for both lines.
        let (_, lines) = run_src(
            "function f(): void {\n\
             { var x = 1; }\n\
             try { let x = 2; throw 1; } catch (e) { }\n\
             console.log(x);\n\
             }\n\
             f();\n",
        );
        assert_eq!(lines, vec!["1"]);
    }

    #[test]
    fn try_region_var_hoisting() {
        // `var` is function-scoped: declarations in a try body/finally are
        // visible to catch/finally and after the statement.
        let (_, lines) = run_src(
            "try { var y = 5; throw 1 } catch (e) { console.log(typeof y); console.log(y); }\n\
             console.log(y);\n\
             try { try { var q = 3; throw 1 } finally { console.log(typeof q); console.log(q); } } catch (e) { }\n\
             try { try { throw 1 } finally { var w = 9; } } catch (e) { }\n\
             console.log(typeof w);\n\
             console.log(w);\n",
        );
        assert_eq!(
            lines,
            vec!["number", "5", "5", "number", "3", "number", "9"]
        );
    }

    #[test]
    fn throw_runs_finally_then_aborts() {
        let out =
            anagama_syntax::parse_source("try { throw 1; } finally { console.log(\"fin\"); }\n");
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let mut vm = Vm::new(&m);
        let err = vm.call("main", &[]).unwrap_err();
        assert_eq!(err, "1");
        assert_eq!(vm.output, vec!["fin"]);
    }

    fn run_src_native(src: &str) -> (Value, Vec<String>) {
        let out = anagama_syntax::parse_source_with_for_of(
            src,
            anagama_syntax::ForOfLowering::NativeProtocol,
        );
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m =
            anagama_lower::lower_module(&out.module, &resolved).unwrap_or_else(|e| panic!("{e:?}"));
        run_entry(&m, "main").unwrap()
    }
    #[test]
    fn for_of_native_iterator_protocol() {
        // PAH52: T0 drives for-of through native iterator ops. Arrays,
        // strings (code points, a surrogate pair is one item), break
        // (close runs after the loop), destructuring and nesting all
        // match the protocol's observable order.
        let (_, lines) = run_src_native(
            "let sum: number = 0;\n\
             for (const x of [10, 20, 30]) { sum = sum + x; }\n\
             console.log(sum);\n\
             let chars: number = 0;\n\
             let last: string = \"\";\n\
             for (const c of \"a🙂b\") { chars = chars + 1; last = c; }\n\
             console.log(chars);\n\
             console.log(last);\n\
             let n: number = 0;\n\
             for (const x of [1, 2, 3, 4]) { if (x === 3) { break; } n = n + x; }\n\
             console.log(n);\n\
             let s: number = 0;\n\
             for (const [a, b] of [[1, 2], [3, 4]]) { s = s + a * b; }\n\
             console.log(s);\n\
             let t: number = 0;\n\
             for (const row of [[1, 2], [3, 4]]) { for (const v of row) { t = t + v; } }\n\
             console.log(t);\n",
        );
        assert_eq!(lines, vec!["60", "3", "b", "3", "14", "10"]);
    }
    #[test]
    fn for_of_user_iterator_protocol() {
        // PAH53: user iterables. `[Symbol.iterator]` is represented as
        // the internal `__sym_iterator` shape field in T0, and iterator
        // objects expose function-valued `next`/`return` fields (T0
        // function references: no closures, no `this`). `return` runs on
        // `break` but not on normal exhaustion; a missing `return` is a
        // no-op close.
        let (_, lines) = run_src_native(
            "function next(): { value: number; done: boolean } { console.log(\"next\"); return { value: 7, done: false }; }\n\
             function ret(): { value: number; done: boolean } { console.log(\"closed\"); return { value: 0, done: true }; }\n\
             function makeIter(): any { return { next: next, return: ret }; }\n\
             const iterable = { [Symbol.iterator]: makeIter };\n\
             for (const v of iterable) { console.log(v); break; }\n\
             function nextDone(): { value: number; done: boolean } { console.log(\"nextDone\"); return { value: 9, done: true }; }\n\
             function ret2(): { value: number; done: boolean } { console.log(\"closed2\"); return { value: 0, done: true }; }\n\
             function makeIter2(): any { return { next: nextDone, return: ret2 }; }\n\
             const iterable2 = { [Symbol.iterator]: makeIter2 };\n\
             for (const v of iterable2) { console.log(\"body\"); }\n\
             function next3(): { value: number; done: boolean } { console.log(\"next3\"); return { value: 1, done: false }; }\n\
             function makeIter3(): any { return { next: next3 }; }\n\
             const iterable3 = { [Symbol.iterator]: makeIter3 };\n\
             for (const v of iterable3) { break; }\n\
             console.log(\"after\");\n",
        );
        assert_eq!(
            lines,
            vec!["next", "7", "closed", "nextDone", "next3", "after"]
        );
    }
    #[test]
    fn for_of_method_shorthand_this_state() {
        // PAH54: object-literal method shorthand for the iterator protocol.
        // The sealed tier has no function-value expression, so T0 hoists the
        // methods to top-level functions; protocol methods receive the
        // iterator/iterable as `this`, so state lives in object fields.
        let (_, lines) = run_src_native(
            "const iterable = {\n\
               [Symbol.iterator]() {\n\
                 return {\n\
                   i: 0,\n\
                   next() { this.i = this.i + 1; return { value: this.i, done: this.i > 3 }; },\n\
                   return() { console.log(\"close\"); return { value: 0, done: true }; }\n\
                 };\n\
               }\n\
             };\n\
             for (const v of iterable) { console.log(v); if (v === 2) { break; } }\n\
             const plain = { m() { return 41; } };\n\
             console.log(plain.m() + 1);\n",
        );
        assert_eq!(lines, vec!["1", "2", "close", "42"]);
    }
    #[test]
    fn for_of_protocol_plain_fn_keeps_no_args() {
        // PAH54: only hoisted methods take the receiver. A plain `next`
        // function reference is called with no arguments like JS, so its
        // parameter is undefined rather than the iterator.
        let (_, lines) = run_src_native(
            "function next(step: number): any { console.log(step); return { value: 7, done: false }; }\n\
             function makeIter(): any { return { next: next }; }\n\
             const iterable = { [Symbol.iterator]: makeIter };\n\
             for (const v of iterable) { console.log(v); break; }\n",
        );
        assert_eq!(lines, vec!["undefined", "7"]);
    }
    #[test]
    fn for_of_close_on_body_return() {
        // PAH54: a `return` out of the for-of body closes the iterator (the
        // desugar inserts the close before the return); nested loops close
        // innermost first. Normal exhaustion does not call `return`.
        let (_, lines) = run_src_native(
            "function run(): void {\n\
               const outer = { [Symbol.iterator]() { return { i: 0, next() { this.i = this.i + 1; return { value: this.i, done: false }; }, return() { console.log(\"outer\"); return { done: true }; } }; } };\n\
               const inner = { [Symbol.iterator]() { return { j: 0, next() { this.j = this.j + 1; return { value: this.j, done: false }; }, return() { console.log(\"inner\"); return { done: true }; } }; } };\n\
               for (const a of outer) { for (const b of inner) { if (b === 1) { return; } } }\n\
             }\n\
             run();\n\
             const simple = { [Symbol.iterator]() { return { k: 0, next() { this.k = this.k + 1; return { value: this.k, done: this.k > 1 }; }, return() { console.log(\"exhaust-close\"); return { done: true }; } }; } };\n\
             for (const v of simple) { console.log(v); }\n\
             console.log(\"after\");\n",
        );
        assert_eq!(lines, vec!["inner", "outer", "1", "after"]);
    }
    #[test]
    fn for_of_close_on_body_throw() {
        // IteratorClose also runs when the body throws: the loop close is
        // now a finally, so an exception unwinds through it.
        let (_, lines) = run_src_native(
            "const it = {\n\
               i: 0,\n\
               log: \"\",\n\
               next() { this.i = this.i + 1; return { value: this.i, done: this.i > 3 }; },\n\
               return() { this.log = this.log + \"close\"; return { done: true }; },\n\
               [Symbol.iterator]() { return this; }\n\
             };\n\
             try { for (const v of it) { throw 1; } } catch (e) { console.log(\"caught\"); }\n\
             console.log(it.log);\n",
        );
        assert_eq!(lines, vec!["caught", "close"]);
    }
    #[test]
    fn for_of_non_iterable_object_errs() {
        // An object without a callable @@iterator is a TypeError in JS;
        // T0 reports it as an explicit Err (no throw surface).
        let out = anagama_syntax::parse_source_with_for_of(
            "const o = { a: 1 };\nfor (const v of o) { console.log(v); }\n",
            anagama_syntax::ForOfLowering::NativeProtocol,
        );
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let e = run_entry(&m, "main").unwrap_err();
        assert!(e.contains("not iterable"), "{e}");
    }
    #[test]
    fn lone_surrogate_unit_reads() {
        // Lone surrogate halves are preserved: indexing/slicing a pair
        // yields the exact half, matching Node.
        let (_, lines) = run_src(
            r#"const s: string = "\u{1F600}";
console.log(s[0] === "\ud83d");
console.log(s[1] === "\ude00");
console.log(s[0].length, s[1].length);
console.log(s.charCodeAt(0));
console.log(s.charCodeAt(1));
console.log(s.charCodeAt(2));
console.log(s.codePointAt(0));
console.log(s.codePointAt(1));
console.log(s.slice(0, 1).charCodeAt(0));
console.log(s.slice(1).charCodeAt(0));
console.log(s.substring(1).charCodeAt(0));
console.log(s[0].charCodeAt(0), s[1].charCodeAt(0));
const t: string = "a\u{1F600}b";
console.log(t[1] === "\ud83d");
console.log(t[2] === "\ude00");
console.log(t.charCodeAt(2));
console.log(t.codePointAt(1));
"#,
        );
        assert_eq!(
            lines,
            vec![
                "true",
                "true",
                "1 1",
                "55357",
                "56832",
                "NaN",
                "128512",
                "56832",
                "55357",
                "56832",
                "56832",
                "55357 56832",
                "true",
                "true",
                "56832",
                "128512",
            ]
        );
    }
    #[test]
    fn at_out_of_range_is_undefined() {
        // T0 at() OOB yields the real undefined value (Void), not the
        // literal "undefined" text. Observed at the interp value level:
        // at()'s TIR type is Str, so source-level consumers either fold
        // statically (typeof) or coerce numerically (Cmp/length) and
        // cannot see the runtime Void.
        let out = anagama_syntax::parse_source(
            "function f(): string { return \"abc\".at(9); }\n\
             function g(): string { return \"abc\".at(0); }\n",
        );
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        assert!(matches!(run_entry(&m, "f").unwrap().0, Value::Void));
        assert!(matches!(run_entry(&m, "g").unwrap().0, Value::Str(ref s) if s == "a"));
    }
    #[test]
    fn code_point_at_out_of_range_is_undefined() {
        // PAH53: codePointAt OOB is the real undefined value (Void),
        // matching Node/D0/D1; charCodeAt stays NaN and in-range code
        // points stay numbers. typeof branches at run time for the
        // sentinel (compiled tiers keep their F64 "number").
        let (_, lines) = run_src(
            "console.log(\"a\".codePointAt(9));\n\
             console.log(\"a\".codePointAt(0));\n\
             console.log(\"a\".codePointAt(-1));\n\
             console.log(typeof \"a\".codePointAt(9));\n\
             console.log(typeof \"a\".codePointAt(0));\n\
             console.log(\"a\".codePointAt(9) === undefined);\n\
             console.log(\"a\".codePointAt(9) !== undefined);\n\
             console.log(\"a\".codePointAt(0) === 97);\n\
             console.log(\"a\".codePointAt(9) === null);\n\
             console.log(\"a\".charCodeAt(9));\n\
             console.log(\"a\".charCodeAt(0));\n",
        );
        assert_eq!(
            lines,
            vec![
                "undefined",
                "97",
                "undefined",
                "undefined",
                "number",
                "true",
                "false",
                "true",
                "false",
                "NaN",
                "97",
            ]
        );
    }
    #[test]
    fn code_point_at_oob_value_is_marker() {
        // PAH53/56: the OOB sentinel is carried as the reserved quiet-NaN
        // marker (uniform across tiers so bare F64 slots can store it);
        // it still displays as undefined, in-range stays Num and
        // charCodeAt OOB stays NaN.
        let out = anagama_syntax::parse_source(
            "function f(): number { return \"abc\".codePointAt(9); }\n\
             function g(): number { return \"abc\".codePointAt(1); }\n\
             function h(): number { return \"abc\".charCodeAt(9); }\n",
        );
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let f = run_entry(&m, "f").unwrap().0;
        assert!(matches!(f, Value::Num(n) if n.to_bits() == anagama_tir::UNDEF_MARKER_BITS));
        // The raw word is a NaN; the lowered typeof/=== consumers decode
        // the marker, so kind_name/to_display stay the numeric ones.
        assert_eq!(f.kind_name(), "number");
        assert!(matches!(run_entry(&m, "g").unwrap().0, Value::Num(n) if n == 98.0));
        let h = run_entry(&m, "h").unwrap().0;
        assert!(matches!(h, Value::Num(n) if n.is_nan()));
    }
    #[test]
    fn object_integrity_statics_matrix() {
        // Batch PAH48: T0 counterpart of the D0 integrity matrix over the
        // sealed static-shape subset (existing fields only). Expected
        // output verified against Node 26.
        let (_, lines) = run_src(
            "const o = {a: 1, b: 2};\n\
             Object.freeze(o);\n\
             o.a = 9;\n\
             console.log(o.a);\n\
             console.log(Object.isFrozen(o));\n\
             console.log(Object.isFrozen({}));\n\
             console.log(Object.isFrozen(Object.freeze({})));\n\
             const s = {a: 1};\n\
             Object.seal(s);\n\
             s.a = 5;\n\
             console.log(s.a);\n\
             console.log(Object.isSealed(s));\n\
             console.log(Object.isSealed({}));\n\
             const p = {a: 1};\n\
             Object.preventExtensions(p);\n\
             console.log(Object.isExtensible(p));\n\
             console.log(Object.isExtensible({}));\n\
             console.log(Object.isExtensible(1));\n\
             console.log(Object.isFrozen(1));\n\
             console.log(Object.isSealed(1));\n\
             const arr = [1, 2];\n\
             Object.freeze(arr);\n\
             arr[0] = 9;\n\
             console.log(arr.length);\n\
             console.log(arr[0]);\n\
             console.log(Object.isFrozen(arr));\n\
             const d = {a: 1, b: 2};\n\
             Object.defineProperties(d, {a: {value: 10, enumerable: false}, b: {value: 20, writable: false}});\n\
             console.log(Object.keys(d).join(','));\n\
             console.log(d.a);\n\
             console.log(d.b);\n\
             d.b = 99;\n\
             console.log(d.b);\n",
        );
        assert_eq!(
            lines,
            vec![
                "1", "true", "false", "true", "5", "true", "false", "false", "true", "false",
                "true", "true", "2", "1", "true", "b", "10", "20", "20",
            ]
        );
    }

    #[test]
    fn object_define_properties_null_is_type_error() {
        let err = try_run_src("Object.defineProperties(null, {});").unwrap_err();
        assert!(err.contains("TypeError"), "{err}");
    }

    #[test]
    fn object_define_properties_rejects_frozen_redefinition() {
        let err = try_run_src(
            "const o = {a: 1};\nObject.freeze(o);\nObject.defineProperties(o, {a: {configurable: true}});\n",
        )
        .unwrap_err();
        assert!(err.contains("Cannot redefine property"), "{err}");
    }

    #[test]
    fn json_guard() {
        let (_, lines) = run_src(
            "export function dec(s: string): number { const o = JSON.parse(s) as {a: number, b: number}; return o.a + o.b; }\nconsole.log(dec(\"{\\\"a\\\": 40, \\\"b\\\": 2}\"));\n",
        );
        assert_eq!(lines, vec!["42"]);
    }

    #[test]
    fn map_member_surface() {
        // Map: size, set (returns the map, later write wins), get (missing
        // is undefined), has and delete.
        let (_, lines) = run_src_native(
            "const m = new Map<string, number>();\n\
             m.set(\"a\", 1);\n\
             m.set(\"b\", 2);\n\
             console.log(m.set(\"a\", 3).size);\n\
             console.log(m.get(\"a\"));\n\
             console.log(m.get(\"zz\"));\n\
             console.log(m.has(\"b\"));\n\
             console.log(m.delete(\"b\"));\n\
             console.log(m.has(\"b\"));\n\
             console.log(m.delete(\"b\"));\n\
             console.log(m.size);\n",
        );
        assert_eq!(
            lines,
            vec!["2", "3", "undefined", "true", "true", "false", "false", "1"]
        );
    }

    #[test]
    fn set_member_surface() {
        // Set: add dedupes and returns the set, has/delete report presence.
        let (_, lines) = run_src_native(
            "const s = new Set<number>();\n\
             s.add(1);\n\
             s.add(2);\n\
             console.log(s.add(1).size);\n\
             console.log(s.has(2));\n\
             console.log(s.delete(1));\n\
             console.log(s.size);\n\
             console.log(s.delete(1));\n",
        );
        assert_eq!(lines, vec!["2", "true", "true", "1", "false"]);
    }

    #[test]
    fn map_set_key_equality() {
        // SameValueZero: NaN matches NaN, +0 matches -0, objects by identity.
        let (_, lines) = run_src_native(
            "const m = new Map();\n\
             m.set(NaN, \"nan\");\n\
             m.set(0, \"zero\");\n\
             const o = {};\n\
             const p = {};\n\
             m.set(o, \"obj\");\n\
             console.log(m.get(NaN));\n\
             console.log(m.get(-0));\n\
             console.log(m.get(o));\n\
             console.log(m.get(p));\n\
             const s = new Set();\n\
             s.add(NaN);\n\
             s.add(NaN);\n\
             s.add(0);\n\
             s.add(-0);\n\
             console.log(s.size);\n",
        );
        assert_eq!(lines, vec!["nan", "zero", "obj", "undefined", "2"]);
    }

    #[test]
    fn console_log_joins_arguments_with_spaces() {
        // Node joins console.log arguments with one space, including the
        // last one before the newline.
        let (_, lines) = run_src_native(
            "console.log(1, 2, \"x\");\nconsole.log(\"a\");\nconsole.log(\"p\", \"q\");\nconsole.log(\"\", \"x\");\nconsole.log(\"a\", \"\", \"b\");\nconsole.log(\"\", \"\");\nconsole.log();\n",
        );
        assert_eq!(lines, vec!["1 2 x", "a", "p q", " x", "a  b", " ", ""]);
    }

    #[test]
    fn weakmap_weakset_subset() {
        // WeakMap/WeakSet: member ops work, size is undefined and there is
        // no iteration (Node's WeakMap prototype has neither).
        let (_, lines) = run_src_native(
            "const k = {};\n\
             const wm = new WeakMap();\n\
             wm.set(k, 42);\n\
             console.log(wm.get(k));\n\
             console.log(wm.has(k));\n\
             console.log(wm.size);\n\
             wm.delete(k);\n\
             console.log(wm.has(k));\n\
             const ws = new WeakSet();\n\
             ws.add(k);\n\
             console.log(ws.has(k));\n\
             console.log(String(wm));\n\
             console.log(String(ws));\n",
        );
        assert_eq!(
            lines,
            vec![
                "42",
                "true",
                "undefined",
                "false",
                "true",
                "[object WeakMap]",
                "[object WeakSet]"
            ]
        );
    }

    #[test]
    fn map_set_construction_and_for_of() {
        // Array-of-pairs construction, entry iteration with destructuring,
        // the keys/values/entries iterators and Set dedupe.
        let (_, lines) = run_src_native(
            "const m = new Map([[\"a\", 1], [\"b\", 2]]);\n\
             console.log(m.size);\n\
             for (const [k, v] of m) { console.log(k); console.log(v); }\n\
             for (const k of m.keys()) { console.log(k); }\n\
             for (const v of m.values()) { console.log(v); }\n\
             for (const [k, v] of m.entries()) { console.log(k); console.log(v); }\n\
             const s = new Set([1, 2, 2, 3]);\n\
             console.log(s.size);\n\
             for (const x of s) { console.log(x); }\n\
             for (const [a, b] of s.entries()) { console.log(a); console.log(b); }\n",
        );
        assert_eq!(
            lines,
            vec![
                "2", "a", "1", "b", "2", "a", "b", "1", "2", "a", "1", "b", "2", "3", "1", "2",
                "3", "1", "1", "2", "2", "3", "3",
            ]
        );
    }

    #[test]
    fn map_set_copy_and_string_init() {
        // A Map/Set init copies through the source's default iterator;
        // a string init for Set yields code points.
        let (_, lines) = run_src_native(
            "const a = new Map([[\"x\", 1]]);\n\
             const b = new Map(a);\n\
             b.set(\"y\", 2);\n\
             console.log(a.size);\n\
             console.log(b.size);\n\
             console.log(b.get(\"x\"));\n\
             const s = new Set(\"a🙂\");\n\
             console.log(s.size);\n\
             const t = new Set(s);\n\
             t.add(1);\n\
             console.log(t.size);\n",
        );
        assert_eq!(lines, vec!["1", "2", "1", "2", "3"]);
    }

    #[test]
    fn map_set_any_dispatch_clear_foreach() {
        // PAH60: a Map/Set that flowed through `any` keeps its method
        // surface (dispatch on the runtime value), and clear/forEach
        // join the T0 subset.
        let (_, lines) = run_src_native(
            "function identity(v: any): any { return v; }\n\
             function show(v: any, k: any): void { console.log(k); console.log(v); }\n\
             const m = new Map([[\"a\", 1], [\"b\", 2]]);\n\
             const m2 = identity(m);\n\
             console.log(m2.size);\n\
             m2.set(\"c\", 3);\n\
             console.log(m2.get(\"b\"));\n\
             console.log(m2.has(\"c\"));\n\
             console.log(m2.delete(\"a\"));\n\
             console.log(m2.size);\n\
             m.forEach(show);\n\
             console.log(m.clear());\n\
             console.log(m.size);\n\
             const s = new Set([1, 2, 2]);\n\
             const s2 = identity(s);\n\
             s2.add(3);\n\
             console.log(s2.has(3));\n\
             console.log(s2.size);\n\
             s.forEach(show);\n\
             s.clear();\n\
             console.log(s.size);\n",
        );
        assert_eq!(
            lines,
            vec![
                "2",
                "2",
                "true",
                "true",
                "2",
                "b",
                "2",
                "c",
                "3",
                "undefined",
                "0",
                "true",
                "3",
                "1",
                "1",
                "2",
                "2",
                "3",
                "3",
                "0",
            ]
        );
    }

    #[test]
    fn map_set_spread_and_string() {
        // PAH60: `[...x]` goes through the default iterator (Map yields
        // entry pairs, Set values) and Map/Set stringify to their
        // [object ...] tags.
        let (_, lines) = run_src_native(
            "const m = new Map([[\"a\", 1], [\"b\", 2]]);\n\
             const pairs = [...m];\n\
             console.log(pairs.length);\n\
             for (const p of pairs) { console.log(p.length); }\n\
             for (const k of [...m.keys()]) { console.log(k); }\n\
             const s = new Set([7, 8]);\n\
             const sv = [...s];\n\
             console.log(sv.length);\n\
             for (const x of sv) { console.log(x); }\n\
             console.log(String(m));\n\
             console.log(`${s}`);\n",
        );
        assert_eq!(
            lines,
            vec![
                "2",
                "2",
                "2",
                "a",
                "b",
                "2",
                "7",
                "8",
                "[object Map]",
                "[object Set]",
            ]
        );
    }

    #[test]
    fn internal_encoding_is_collision_free() {
        // Real U+E000..U+E7FF characters and lone surrogate halves
        // round-trip distinctly through the escape encoding.
        let units = vec![
            0xE000, 0xE800, 0xEFFF, 0xD800, 0xE000, 0xDC00, 0xE7FF, 0xE001,
        ];
        let s = js_from_units(&units);
        assert_eq!(js_units(&s), units);
        assert_eq!(utf16_len(&s), units.len());
        assert_eq!(js_from_units(&[0xE000]), "\u{E000}\u{E000}");
        assert_eq!(js_from_units(&[0xD800]), "\u{E000}\u{E800}");
        assert_eq!(js_from_units(&[0xDFFF]), "\u{E000}\u{EFFF}");
        assert_eq!(js_code_points(&s).len(), 8);
        assert_eq!(
            js_code_points(&js_from_units(&[0xD83D, 0xDE00])),
            vec!["😀"]
        );
        assert_eq!(
            js_encode_str("a\u{E000}\u{E7FF}"),
            "a\u{E000}\u{E000}\u{E7FF}"
        );
        assert_eq!(
            js_decode_lossy(&s),
            "\u{E000}\u{E800}\u{EFFF}\u{FFFD}\u{E000}\u{FFFD}\u{E7FF}\u{E001}"
        );
    }

    #[test]
    fn map_set_user_iterator_init() {
        // PAH60: the constructors consume a user iterable through the
        // same @@iterator/next protocol for-of drives.
        let (_, lines) = run_src_native(
            "const iterable = {\n\
               [Symbol.iterator]() {\n\
                 return {\n\
                   i: 0,\n\
                   next() { this.i = this.i + 1; return { value: this.i, done: this.i > 3 }; }\n\
                 };\n\
               }\n\
             };\n\
             const s = new Set(iterable);\n\
             console.log(s.size);\n\
             for (const x of s) { console.log(x); }\n\
             const mapIterable = {\n\
               [Symbol.iterator]() {\n\
                 return {\n\
                   i: 0,\n\
                   next() { this.i = this.i + 1; return { value: [this.i, this.i * 10], done: this.i > 2 }; }\n\
                 };\n\
               }\n\
             };\n\
             const m = new Map(mapIterable);\n\
             console.log(m.size);\n\
             console.log(m.get(2));\n",
        );
        assert_eq!(lines, vec!["3", "1", "2", "3", "2", "20"]);
    }
}

#[cfg(test)]
mod fuzz_tests {
    use super::*;
    use anagama_tir::{Block, Function, Inst, Module, Op, Shape, Terminator, Ty};

    struct FuzzRng(u64);

    impl FuzzRng {
        fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        }
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn below(&mut self, n: u32) -> u32 {
            (self.next() % u64::from(n)) as u32
        }
        fn coin(&mut self) -> bool {
            self.next() & 1 == 1
        }
    }

    fn random_kind(rng: &mut FuzzRng) -> String {
        const KINDS: &[&str] = &[
            "any",
            "number",
            "string",
            "boolean",
            "object",
            "undefined",
            "function",
            "object",
            "",
            "Number",
            "💥",
        ];
        if rng.coin() {
            KINDS[rng.below(KINDS.len() as u32) as usize].to_string()
        } else {
            let n = rng.below(10);
            (0..n)
                .map(|_| char::from(b'a' + rng.below(26) as u8))
                .collect()
        }
    }

    fn module_with(
        insts: Vec<Inst>,
        term: Terminator,
        value_count: u32,
        shapes: Vec<Shape>,
    ) -> Module {
        Module {
            shapes,
            functions: vec![Function {
                name: "main".into(),
                params: vec![],
                ret: Ty::Void,
                blocks: vec![Block {
                    params: vec![],
                    param_ids: vec![],
                    insts,
                    term,
                }],
                value_count,
                slots: 0,
                rest: None,
                source: None,
            }],
            file: None,
            is_module: false,
        }
    }

    #[test]
    fn fuzz_validated_tir_execution_never_panics() {
        for seed in 0..600u64 {
            let mut rng = FuzzRng::new(seed ^ 0x5EED);
            let shape_count = rng.below(3);
            let shapes: Vec<Shape> = (0..shape_count)
                .map(|i| Shape {
                    name: format!("S{i}"),
                    fields: (0..rng.below(3))
                        .map(|j| {
                            let ty = match rng.below(5) {
                                0 => Ty::Num,
                                1 => Ty::Str,
                                2 => Ty::Bool,
                                3 => Ty::Any,
                                _ => Ty::Arr(Box::new(Ty::Num)),
                            };
                            (format!("f{j}"), ty)
                        })
                        .collect(),
                })
                .collect();
            let vc = 2 + rng.below(5);
            let id = |r: &mut FuzzRng| r.below(vc + 1);
            let insts: Vec<Inst> = (0..rng.below(5))
                .map(|_| {
                    let dst = Some(rng.below(vc + 1));
                    let op = match rng.below(16) {
                        0 => Op::ConstNum(f64::from(rng.below(9)) / 2.0),
                        1 => Op::ConstStr(if rng.coin() { "s" } else { "" }.into()),
                        2 => Op::ConstBool(rng.coin()),
                        3 => Op::ConstNull,
                        4 => Op::ConstUndef,
                        5 => Op::Guard {
                            kind: random_kind(&mut rng),
                            value: id(&mut rng),
                        },
                        6 => Op::FieldGet {
                            obj: id(&mut rng),
                            shape: rng.below(shape_count + 1),
                            offset: rng.below(4),
                        },
                        7 => Op::FieldSet {
                            obj: id(&mut rng),
                            shape: rng.below(shape_count + 1),
                            offset: rng.below(4),
                            val: id(&mut rng),
                        },
                        8 => Op::ObjectNew {
                            shape: rng.below(shape_count + 1),
                            values: (0..rng.below(3)).map(|_| id(&mut rng)).collect(),
                        },
                        9 => Op::ArrayNew {
                            values: (0..rng.below(3)).map(|_| id(&mut rng)).collect(),
                        },
                        10 => Op::ArrayGet {
                            arr: id(&mut rng),
                            idx: id(&mut rng),
                        },
                        11 => Op::JsonParse {
                            shape: rng.below(shape_count + 1),
                            src: id(&mut rng),
                        },
                        12 => Op::Print {
                            value: id(&mut rng),
                            newline: rng.coin(),
                        },
                        13 => Op::BinOp(anagama_tir::BinOp::Add, id(&mut rng), id(&mut rng)),
                        14 => Op::TypeOfDyn(id(&mut rng)),
                        _ => Op::ArrayLen(id(&mut rng)),
                    };
                    Inst { dst, op }
                })
                .collect();
            let term = if rng.coin() {
                Terminator::Return(Some(id(&mut rng)))
            } else {
                Terminator::Return(None)
            };
            let m = module_with(insts, term, vc, shapes);
            let validated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                anagama_tir::validate(&m).is_ok()
            }));
            assert!(validated.is_ok(), "seed {seed}: TIR validator panicked");
            if !validated.unwrap() {
                continue;
            }
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = Vm::new(&m);
                let _ = vm.call("main", &[]);
            }));
            assert!(run.is_ok(), "seed {seed}: T0 panicked on validated TIR");
        }
    }

    #[test]
    fn fuzz_guard_kinds_never_panic_and_enforce_types() {
        for seed in 0..300u64 {
            let mut rng = FuzzRng::new(seed ^ 0x6A4D);
            let (value_op, expected_kind) = match rng.below(5) {
                0 => (Op::ConstNum(1.5), "number"),
                1 => (Op::ConstStr("x".into()), "string"),
                2 => (Op::ConstBool(true), "boolean"),
                3 => (Op::ConstNull, "object"),
                _ => (Op::ConstUndef, "undefined"),
            };
            let kind = random_kind(&mut rng);
            let m = module_with(
                vec![
                    Inst {
                        dst: Some(0),
                        op: value_op,
                    },
                    Inst {
                        dst: Some(1),
                        op: Op::Guard {
                            kind: kind.clone(),
                            value: 0,
                        },
                    },
                ],
                Terminator::Return(Some(1)),
                2,
                vec![],
            );
            assert!(anagama_tir::validate(&m).is_ok());
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = Vm::new(&m);
                vm.call("main", &[])
            }));
            let result = run.unwrap_or_else(|_| panic!("seed {seed}: guard panicked"));
            let should_pass = kind == "any" || kind == expected_kind;
            assert_eq!(
                result.is_ok(),
                should_pass,
                "seed {seed}: guard kind {kind:?} against {expected_kind} returned {result:?}"
            );
        }
    }

    #[test]
    fn parse_json_deep_nesting_is_bounded() {
        let deep = format!("{}{}", "[".repeat(20_000), "]".repeat(20_000));
        assert!(parse_json(&deep).is_err());
        let ok = format!("{}{}", "[".repeat(128), "]".repeat(128));
        assert!(parse_json(&ok).is_ok());
    }

    fn ssa_fresh(next: &mut u32) -> u32 {
        let id = *next;
        *next += 1;
        id
    }

    fn ssa_emit(insts: &mut Vec<Inst>, avail: &mut Vec<u32>, next: &mut u32, op: Op) -> u32 {
        let d = ssa_fresh(next);
        insts.push(Inst { dst: Some(d), op });
        avail.push(d);
        d
    }

    fn ssa_safe_op(rng: &mut FuzzRng, avail: &[u32]) -> Op {
        if avail.is_empty() {
            return match rng.below(3) {
                0 => Op::ConstNum(f64::from(rng.below(9)) - 4.0),
                1 => Op::ConstStr("s".into()),
                _ => Op::ConstBool(rng.coin()),
            };
        }
        let pick = |r: &mut FuzzRng| avail[r.below(avail.len() as u32) as usize];
        match rng.below(13) {
            0 => Op::BinOp(anagama_tir::BinOp::Add, pick(rng), pick(rng)),
            1 => Op::Cmp(anagama_tir::CmpOp::Lt, pick(rng), pick(rng)),
            2 => Op::ConstNum(f64::from(rng.below(9)) - 4.0),
            3 => Op::ConstBool(rng.coin()),
            4 => Op::Guard {
                kind: random_kind(rng),
                value: pick(rng),
            },
            5 => Op::Print {
                value: pick(rng),
                newline: rng.coin(),
            },
            6 => Op::ArrayNew {
                values: vec![pick(rng)],
            },
            7 => Op::ArrayGet {
                arr: pick(rng),
                idx: pick(rng),
            },
            8 => Op::Neg(pick(rng)),
            9 => Op::ToInt(pick(rng)),
            10 => Op::NumPred(pick(rng), rng.below(4) as u8),
            11 => Op::BoxDyn {
                kind: rng.below(7) as u8,
                value: pick(rng),
            },
            _ => Op::TypeOfDyn(pick(rng)),
        }
    }

    fn random_ssa_loop_module(rng: &mut FuzzRng) -> Module {
        let mut next = 0u32;
        let mut entry_insts = Vec::new();
        let mut entry_avail = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let op = ssa_safe_op(rng, &entry_avail);
            ssa_emit(&mut entry_insts, &mut entry_avail, &mut next, op);
        }
        let cond = ssa_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            Op::ConstBool(true),
        );
        let exit_val = ssa_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            Op::ConstNum(1.0),
        );
        let body_param = ssa_fresh(&mut next);
        let exit_param = ssa_fresh(&mut next);
        let mut body_insts = Vec::new();
        let mut body_avail = entry_avail.clone();
        body_avail.push(body_param);
        for _ in 0..1 + rng.below(2) {
            let op = ssa_safe_op(rng, &body_avail);
            ssa_emit(&mut body_insts, &mut body_avail, &mut next, op);
        }
        let body_cond = ssa_emit(
            &mut body_insts,
            &mut body_avail,
            &mut next,
            Op::ConstBool(rng.coin()),
        );
        let body_val = ssa_emit(
            &mut body_insts,
            &mut body_avail,
            &mut next,
            Op::ConstNum(2.0),
        );
        let mut exit_insts = Vec::new();
        let mut exit_avail = entry_avail.clone();
        exit_avail.push(exit_param);
        for _ in 0..rng.below(2) {
            let op = ssa_safe_op(rng, &exit_avail);
            ssa_emit(&mut exit_insts, &mut exit_avail, &mut next, op);
        }
        Module {
            shapes: vec![],
            file: None,
            is_module: false,
            functions: vec![Function {
                name: "main".into(),
                params: vec![],
                ret: Ty::Num,
                blocks: vec![
                    Block {
                        params: vec![],
                        param_ids: vec![],
                        insts: entry_insts,
                        term: Terminator::CondBranch {
                            cond,
                            then: anagama_tir::BranchTarget {
                                block: 1,
                                args: vec![cond],
                            },
                            els: anagama_tir::BranchTarget {
                                block: 2,
                                args: vec![exit_val],
                            },
                        },
                    },
                    Block {
                        params: vec![Ty::Bool],
                        param_ids: vec![body_param],
                        insts: body_insts,
                        term: Terminator::CondBranch {
                            cond: body_cond,
                            then: anagama_tir::BranchTarget {
                                block: 1,
                                args: vec![body_cond],
                            },
                            els: anagama_tir::BranchTarget {
                                block: 2,
                                args: vec![body_val],
                            },
                        },
                    },
                    Block {
                        params: vec![Ty::Num],
                        param_ids: vec![exit_param],
                        insts: exit_insts,
                        term: Terminator::Return(Some(exit_param)),
                    },
                ],
                value_count: next,
                slots: 0,
                rest: None,
                source: None,
            }],
        }
    }

    #[test]
    fn fuzz_ssa_tir_loop_execution_never_panics() {
        for seed in 0..400u64 {
            let mut rng = FuzzRng::new(seed ^ 0x1005);
            let m = random_ssa_loop_module(&mut rng);
            anagama_tir::validate(&m)
                .unwrap_or_else(|e| panic!("seed {seed}: generated SSA loop rejected: {e:?}"));
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = Vm::new(&m).with_step_budget(Some(64));
                let _ = vm.call("main", &[]);
            }));
            assert!(
                run.is_ok(),
                "seed {seed}: T0 panicked on validated SSA loop"
            );
        }
    }

    #[test]
    fn fuzz_numeric_casts_and_boxing_never_panic() {
        const FLOATS: &[f64] = &[
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            10.5,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MAX,
            f64::MIN_POSITIVE,
            5e-324,
            1e21,
            -9e15,
        ];
        for seed in 0..500u64 {
            let mut rng = FuzzRng::new(seed ^ 0xCA57);
            let mut next = 0u32;
            let mut insts = Vec::new();
            let mut avail = Vec::new();
            for _ in 0..2 + rng.below(2) {
                let op = match rng.below(4) {
                    0 => Op::ConstNum(FLOATS[rng.below(FLOATS.len() as u32) as usize]),
                    1 => Op::ConstStr(format!("{}", rng.below(97))),
                    2 => Op::ConstBool(rng.coin()),
                    _ => Op::ConstNum(f64::from(rng.below(97)) / 7.0),
                };
                ssa_emit(&mut insts, &mut avail, &mut next, op);
            }
            let pick = |r: &mut FuzzRng, avail: &[u32]| avail[r.below(avail.len() as u32) as usize];
            for _ in 0..4 + rng.below(5) {
                let a = pick(&mut rng, &avail);
                let b = pick(&mut rng, &avail);
                let op = match rng.below(20) {
                    0 => Op::Neg(a),
                    1 => Op::Not(a),
                    2 => Op::ToInt(a),
                    3 => Op::BinOp(anagama_tir::BinOp::Div, a, b),
                    4 => Op::BinOp(anagama_tir::BinOp::Rem, a, b),
                    5 => Op::BinOp(anagama_tir::BinOp::Pow, a, b),
                    6 => Op::Cmp(anagama_tir::CmpOp::Lt, a, b),
                    7 => Op::NumPred(a, rng.below(8) as u8),
                    8 => Op::NumToStr(a),
                    9 => Op::ParseNum {
                        mode: rng.below(3) as u8,
                        src: a,
                        radix: rng.coin().then_some(b),
                    },
                    10 => Op::ObjectIsNum(a, b),
                    11 => Op::SameBits(a, b),
                    12 => Op::UndefNumFlag(a),
                    13 => Op::CanonNan(a),
                    14 => Op::BoxDyn {
                        kind: rng.below(7) as u8,
                        value: a,
                    },
                    15 => Op::EqDyn(a, b),
                    16 => Op::SameValueDyn(a, b),
                    17 => Op::TypeOfDyn(a),
                    18 => Op::Guard {
                        kind: random_kind(&mut rng),
                        value: a,
                    },
                    _ => Op::DynIndex { obj: a, idx: b },
                };
                ssa_emit(&mut insts, &mut avail, &mut next, op);
            }
            let ret = avail[rng.below(avail.len() as u32) as usize];
            let m = module_with(insts, Terminator::Return(Some(ret)), next, vec![]);
            anagama_tir::validate(&m)
                .unwrap_or_else(|e| panic!("seed {seed}: cast module rejected: {e:?}"));
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = Vm::new(&m).with_step_budget(Some(256));
                let _ = vm.call("main", &[]);
            }));
            assert!(
                run.is_ok(),
                "seed {seed}: T0 panicked on numeric cast/boxing module"
            );
        }
    }

    #[test]
    fn fuzz_json_parse_and_decode_paths_never_panic() {
        const SEEDS: &[&str] = &[
            "{\"a\":1,\"b\":\"x\"}",
            "{\"a\":1e999,\"b\":\"\"}",
            "[1,2,3]",
            "{\"a\":\"\\uD83D\\uDCA5\"}",
            "\"hello\"",
            "123",
            "{\"a\":01}",
            "{\"a\":1e}",
            "{\"a\":-0,\"b\":\"\\u0000\"}",
            "{\"a\":true,\"b\":null}",
        ];
        const CHARS: &[char] = &[
            '{', '}', '[', ']', '"', ':', ',', '\\', 'u', '0', '1', '9', 'e', '.', '-', '+', ' ',
            '\n', '\0', 'é', '💥',
        ];
        let shapes = vec![Shape {
            name: "S".into(),
            fields: vec![("a".into(), Ty::Num), ("b".into(), Ty::Str)],
        }];
        for seed in 0..400u64 {
            let mut rng = FuzzRng::new(seed ^ 0x1504);
            let mut src: Vec<char> = SEEDS[(seed as usize) % SEEDS.len()].chars().collect();
            for _ in 0..rng.below(5) {
                match rng.below(3) {
                    0 => {
                        let at = rng.below(src.len() as u32 + 1) as usize;
                        src.insert(at, CHARS[rng.below(CHARS.len() as u32) as usize]);
                    }
                    1 if !src.is_empty() => {
                        let at = rng.below(src.len() as u32) as usize;
                        src.remove(at);
                    }
                    _ if !src.is_empty() => {
                        let at = rng.below(src.len() as u32) as usize;
                        src[at] = CHARS[rng.below(CHARS.len() as u32) as usize];
                    }
                    _ => {}
                }
            }
            let src: String = src.into_iter().collect();
            let direct = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = parse_json(&src);
            }));
            assert!(
                direct.is_ok(),
                "seed {seed}: parse_json panicked on {src:?}"
            );
            let mut next = 0u32;
            let mut insts = Vec::new();
            let mut avail = Vec::new();
            let s = ssa_emit(&mut insts, &mut avail, &mut next, Op::ConstStr(src.clone()));
            let parsed = ssa_emit(
                &mut insts,
                &mut avail,
                &mut next,
                Op::JsonParse { shape: 0, src: s },
            );
            let into = ssa_emit(
                &mut insts,
                &mut avail,
                &mut next,
                Op::JsonDecodeInto {
                    shape: 0,
                    src: s,
                    dst: parsed,
                },
            );
            let _ = ssa_emit(
                &mut insts,
                &mut avail,
                &mut next,
                Op::Guard {
                    kind: "object".into(),
                    value: into,
                },
            );
            let m = Module {
                shapes: shapes.clone(),
                file: None,
                is_module: false,
                functions: vec![Function {
                    name: "main".into(),
                    params: vec![],
                    ret: Ty::Void,
                    blocks: vec![Block {
                        params: vec![],
                        param_ids: vec![],
                        insts,
                        term: Terminator::Return(None),
                    }],
                    value_count: next,
                    slots: 0,
                    rest: None,
                    source: None,
                }],
            };
            anagama_tir::validate(&m)
                .unwrap_or_else(|e| panic!("seed {seed}: JSON module rejected: {e:?}"));
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = Vm::new(&m);
                let _ = vm.call("main", &[]);
            }));
            assert!(
                run.is_ok(),
                "seed {seed}: T0 panicked on JSON path for {src:?}"
            );
        }
    }
}
