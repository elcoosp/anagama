//! JS RegExp subset over the `regex` crate (moved from the D0 VM so
//! D0, the LIR reference VM and the compiled-tier hosts share one
//! engine; lookaround/backreferences stay unavailable and are
//! recorded subset gaps).
//!
//! The `host_*` functions are the plain-Rust surface used by the
//! compiled backends: they never mention `Value`, so a host in
//! another crate can call them through `anagama_lir`'s re-export.
//!
//! # Non-`u` matching is over UTF-16 code units
//!
//! Without the `u`/`v` flag, JS RegExp operates on UTF-16 code units:
//! `.` consumes one unit (so an astral character needs two), classes
//! such as `[\uD800-\uDBFF]` match surrogate halves, and quantifiers
//! count units. The `regex` crate matches Unicode scalar values, so a
//! pattern like `/./` over `"😀"` matched the whole astral character
//! instead of one surrogate half.
//!
//! We keep scalar semantics for `u`/`v`, and for the non-unicode case
//! match against a lossless code-unit view: every UTF-16 code unit is
//! encoded as exactly one `char` (surrogates move to the Plane 15
//! private-use block, which is caseless, non-word and not whitespace),
//! and the pattern is translated so its atoms, classes, ranges and
//! quantifiers apply to that view. Results are decoded back to strings
//! and offsets are reported as UTF-16 code-unit indices, as JS does.
//!
//! A lone surrogate is not representable in a Rust `String`. In the
//! code-unit view each UTF-16 unit, surrogate or not, occupies exactly
//! one private-use char, so no real scalar is ever encoded there. In the
//! scalar (`u`/`v`) view a subject containing a lone surrogate routes
//! through the backtracking engine, which matches UTF-16 code units
//! directly (including surrogates) without any sentinel alphabet, so
//! real scalars in U+F0000..U+F07FF cannot collide with surrogate units.

mod props;

use crate::{ArrVal, Value};
use props::Property;
use std::cell::RefCell;
use std::rc::Rc;

/// Validate/normalize JS RegExp flags: only d g i m s u v y,
/// no duplicates, and u/v are mutually exclusive (ECMA-262
/// 22.2.3.2); result is the canonical sorted order used by
/// `RegExp.prototype.flags`.
pub fn normalize_flags(flags: &str) -> Result<String, String> {
    const ORDER: &str = "dgimsuvy";
    let mut seen = String::new();
    for c in flags.chars() {
        let dup = seen.contains(c);
        let uv = (c == 'u' && seen.contains('v')) || (c == 'v' && seen.contains('u'));
        if !ORDER.contains(c) || dup || uv {
            return Err(format!(
                "SyntaxError: Invalid flags supplied to RegExp constructor '{flags}'"
            ));
        }
        seen.push(c);
    }
    Ok(ORDER.chars().filter(|c| seen.contains(*c)).collect())
}

/// Decode the internal JS string representation of a pattern into
/// valid Rust text: real scalars stay, and a lone surrogate unit is
/// written as its `\uXXXX` escape (the regex grammar treats both forms
/// as the same pattern character in non-unicode mode).
fn decode_pattern(pattern: &str) -> String {
    let units = crate::js_units(pattern);
    let mut out = String::with_capacity(pattern.len());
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

// ---------- UTF-16 helpers ----------

/// Length of a JS string in UTF-16 code units.
pub fn utf16_len(s: &str) -> usize {
    crate::js_units(s).len()
}

/// A `u`/`v` lastIndex inside the low half of a surrogate pair aligns
/// back to the pair's first unit (RegExpBuiltinExec).
pub fn align_start_unit(s: &str, unit: usize, unicode: bool) -> usize {
    if !unicode || unit == 0 {
        return unit;
    }
    let units = crate::js_units(s);
    if unit < units.len()
        && (0xDC00..=0xDFFF).contains(&units[unit])
        && (0xD800..=0xDBFF).contains(&units[unit - 1])
    {
        return unit - 1;
    }
    unit
}

/// Next JS index after a zero-length match: one code unit in non-`u`
/// mode, one whole code point in `u`/`v` mode.
pub fn advance_unit(s: &str, unit: usize, unicode: bool) -> usize {
    let units = crate::js_units(s);
    let total = units.len();
    if unit >= total {
        // Past the end: callers treat a position > total as exhausted
        // (the next exec attempt must not match the empty tail again).
        return total + 1;
    }
    if !unicode {
        return unit + 1;
    }
    if (0xD800..=0xDBFF).contains(&units[unit])
        && unit + 1 < total
        && (0xDC00..=0xDFFF).contains(&units[unit + 1])
    {
        unit + 2
    } else {
        unit + 1
    }
}

/// Substring selected by UTF-16 unit indices. Whole characters are kept;
/// a partially selected surrogate pair contributes U+FFFD per unit
/// (lone surrogates are unrepresentable in a Rust string).
pub fn unit_slice(s: &str, start: usize, end: usize) -> String {
    let units = crate::js_units(s);
    let start = start.min(units.len());
    let end = end.min(units.len());
    if start >= end {
        return String::new();
    }
    crate::js_from_units(&units[start..end])
}

// ---------- lossless code-unit view ----------

/// Base of the Plane 15 private-use block used for surrogate units.
/// Private use is caseless, non-word and not whitespace, matching the
/// JS classification of a surrogate code unit.
const SURROGATE_VIEW_BASE: u32 = 0xF0000;

/// Zero-width line-boundary markers used by multiline `^`/`$` in the
/// code-unit view. They live in the Plane 16 private-use area, which no
/// UTF-16 unit encoding can produce, so a pattern can never match them
/// by accident (every universal atom excludes them explicitly).
const MARK_START: char = '\u{10FFFD}';
const MARK_END: char = '\u{10FFFE}';

fn is_line_terminator(u: u16) -> bool {
    matches!(u, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// Members of a JS `\d`/`\w`/`\s` (or negated) class in non-`u` mode.
/// In non-`u` mode these escapes are ASCII/code-unit sets, not the
/// regex crate's Unicode classes. Negations are the complement within
/// the code-unit view alphabet (BMP units plus the surrogate block),
/// so the marker chars above are never members.
fn class_escape_members(e: char) -> &'static str {
    match e {
        'd' => "\\x{30}-\\x{39}",
        'D' => "\\x{0}-\\x{2F}\\x{3A}-\\x{D7FF}\\x{E000}-\\x{FFFF}\\x{F0000}-\\x{F07FF}",
        'w' => "\\x{30}-\\x{39}\\x{41}-\\x{5A}\\x{5F}\\x{61}-\\x{7A}",
        'W' => {
            "\\x{0}-\\x{2F}\\x{3A}-\\x{40}\\x{5B}-\\x{5E}\\x{60}\\x{7B}-\\x{D7FF}\\x{E000}-\\x{FFFF}\\x{F0000}-\\x{F07FF}"
        }
        's' => {
            "\\x{9}-\\x{D}\\x{20}\\x{A0}\\x{1680}\\x{2000}-\\x{200A}\\x{2028}\\x{2029}\\x{202F}\\x{205F}\\x{3000}\\x{FEFF}"
        }
        'S' => {
            "\\x{0}-\\x{8}\\x{E}-\\x{1F}\\x{21}-\\x{9F}\\x{A1}-\\x{167F}\\x{1681}-\\x{1FFF}\\x{200B}-\\x{2027}\\x{202A}-\\x{202E}\\x{2030}-\\x{205E}\\x{2060}-\\x{2FFF}\\x{3001}-\\x{D7FF}\\x{E000}-\\x{FEFE}\\x{FF00}-\\x{FFFF}\\x{F0000}-\\x{F07FF}"
        }
        _ => unreachable!("not a class escape"),
    }
}

fn encode_unit(u: u16) -> char {
    let cp = if (0xD800..=0xDFFF).contains(&u) {
        SURROGATE_VIEW_BASE + (u as u32 - 0xD800)
    } else {
        u as u32
    };
    char::from_u32(cp).unwrap()
}

fn push_unit_escape(out: &mut String, u: u16) {
    out.push_str(&format!("\\x{{{:X}}}", encode_unit(u) as u32));
}

/// Code-unit case variants under non-`u` `i`: ASCII letters pair with
/// their other case, non-ASCII letters pair within non-ASCII only (a
/// non-ASCII character whose case maps into ASCII does not fold).
fn unit_case_variants(u: u16, icase: bool) -> Vec<u16> {
    let mut vs = vec![u];
    if !icase {
        return vs;
    }
    if u < 128 {
        let c = u as u8 as char;
        if c.is_ascii_alphabetic() {
            for v in [c.to_ascii_lowercase() as u16, c.to_ascii_uppercase() as u16] {
                if !vs.contains(&v) {
                    vs.push(v);
                }
            }
        }
        return vs;
    }
    let Some(ch) = char::from_u32(u as u32) else {
        return vs;
    };
    let mut push = |v: char| {
        let vu = v as u32;
        if vu > 0xFFFF || v.is_ascii() {
            return;
        }
        let vu = vu as u16;
        if !vs.contains(&vu) {
            vs.push(vu);
        }
    };
    let mut lo_it = ch.to_lowercase();
    let lo = lo_it.next().unwrap_or(ch);
    if lo_it.next().is_none() {
        push(lo);
    }
    let mut up_it = ch.to_uppercase();
    let up = up_it.next().unwrap_or(ch);
    if up_it.next().is_none() {
        push(up);
    }
    vs
}

/// Emit one code-unit atom, closing its case variants under `i`.
fn push_unit_atom(out: &mut String, u: u16, icase: bool) {
    let vs = unit_case_variants(u, icase);
    if vs.len() > 1 {
        out.push('[');
        for v in vs {
            push_unit_escape(out, v);
        }
        out.push(']');
    } else {
        push_unit_escape(out, u);
    }
}

fn push_unit_range_icase(out: &mut String, a: u16, b: u16, icase: bool) {
    push_unit_range(out, a, b);
    if icase {
        for u in a..=b {
            if u < 128 && (u as u8 as char).is_ascii_alphabetic() {
                let c = u as u8 as char;
                push_unit_escape(out, c.to_ascii_lowercase() as u16);
                push_unit_escape(out, c.to_ascii_uppercase() as u16);
            }
        }
    }
}

fn push_unit_in_class(out: &mut String, u: u16, icase: bool) {
    let vs = unit_case_variants(u, icase);
    for v in vs {
        push_unit_escape(out, v);
    }
}

/// Emit the image of the unit range `a..=b` as one or more regex class
/// members. The encoding is identity outside the surrogate block and a
/// shifted private-use block inside it, so a range is split at the
/// surrogate boundaries to stay monotone within each segment.
fn push_unit_range(out: &mut String, a: u16, b: u16) {
    if a > b {
        // Invalid JS range: emit an out-of-order Rust range so the
        // compiler raises a SyntaxError instead of silently dropping it.
        push_unit_escape(out, a);
        out.push('-');
        push_unit_escape(out, b);
        return;
    }
    for (lo, hi) in [(0u32, 0xD7FFu32), (0xD800, 0xDFFF), (0xE000, 0xFFFF)] {
        let x = (a as u32).max(lo);
        let y = (b as u32).min(hi);
        if x > y {
            continue;
        }
        let ex = encode_unit(x as u16) as u32;
        let ey = encode_unit(y as u16) as u32;
        if ex == ey {
            out.push_str(&format!("\\x{{{ex:X}}}"));
        } else {
            out.push_str(&format!("\\x{{{ex:X}}}-\\x{{{ey:X}}}"));
        }
    }
}

fn push_literal_units(out: &mut String, ch: char) {
    let mut buf = [0u16; 2];
    for u in ch.encode_utf16(&mut buf) {
        push_unit_escape(out, *u);
    }
}

fn hex4(chars: &[char], at: usize) -> Option<u16> {
    if at + 4 > chars.len() || !chars[at..at + 4].iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let s: String = chars[at..at + 4].iter().collect();
    u16::from_str_radix(&s, 16).ok()
}

fn hex2(chars: &[char], at: usize) -> Option<u16> {
    if at + 2 > chars.len() || !chars[at..at + 2].iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let s: String = chars[at..at + 2].iter().collect();
    u16::from_str_radix(&s, 16).ok()
}

enum ClassTok {
    Unit(u16),
    Set(String),
    Dash,
}

/// Parse a v-flag class containing `\q{...}` string items (and no nested
/// class). Returns the flattened string alternatives, the remaining class
/// text (other members, still in class syntax), and the index just past
/// the closing `]`. `None` for a negated or nested set, or no `\q`.
fn v_class_strings(chars: &[char], start: usize) -> Option<(Vec<String>, String, usize)> {
    let mut i = start + 1;
    if chars.get(i) == Some(&'^') {
        return None;
    }
    let mut alts: Vec<String> = Vec::new();
    let mut rest = String::new();
    let mut any = false;
    while i < chars.len() {
        match chars[i] {
            ']' => {
                return any.then_some((alts, rest, i + 1));
            }
            '[' => return None,
            '\\' => {
                if chars.get(i + 1) == Some(&'q') && chars.get(i + 2) == Some(&'{') {
                    any = true;
                    i += 3;
                    let mut cur = String::new();
                    while i < chars.len() && chars[i] != '}' {
                        if chars[i] == '\\' && i + 1 < chars.len() {
                            cur.push(match chars[i + 1] {
                                'n' => '\n',
                                'r' => '\r',
                                't' => '\t',
                                e => e,
                            });
                            i += 2;
                        } else if chars[i] == '|' {
                            alts.push(std::mem::take(&mut cur));
                            i += 1;
                        } else {
                            cur.push(chars[i]);
                            i += 1;
                        }
                    }
                    if i >= chars.len() {
                        return None;
                    }
                    alts.push(cur);
                    i += 1; // `}`
                } else {
                    rest.push(chars[i]);
                    if let Some(c) = chars.get(i + 1) {
                        rest.push(*c);
                    }
                    i += 2;
                }
            }
            c => {
                rest.push(c);
                i += 1;
            }
        }
    }
    None
}

/// Translate one JS character class (starting at `chars[start] == '['`)
/// into a regex-crate class over the code-unit view. Returns the class
/// text and the index just past the closing `]`.
fn translate_class(chars: &[char], start: usize, icase: bool) -> (String, usize) {
    let mut i = start + 1;
    let negated = i < chars.len() && chars[i] == '^';
    if negated {
        i += 1;
    }
    // `[]` and `[^]` are the empty and universal classes in JS: the `]`
    // right after `[`/`[^` closes the class.
    if i < chars.len() && chars[i] == ']' {
        // `[^]` is universal over the encoded view (markers excluded);
        // `[]` matches nothing.
        let cls = if negated {
            "[^\\x{10FFFD}\\x{10FFFE}]"
        } else {
            "[^\\x{0}-\\x{D7FF}\\x{E000}-\\x{10FFFF}]"
        };
        return (cls.to_string(), i + 1);
    }
    let mut toks: Vec<ClassTok> = Vec::new();
    while i < chars.len() && chars[i] != ']' {
        let c = chars[i];
        if c == '\\' {
            i += 1;
            if i >= chars.len() {
                break;
            }
            let e = chars[i];
            match e {
                'u' => {
                    if let Some(v) = hex4(chars, i + 1) {
                        toks.push(ClassTok::Unit(v));
                        i += 5;
                    } else {
                        toks.push(ClassTok::Unit('u' as u16));
                        i += 1;
                    }
                }
                'x' => {
                    if let Some(v) = hex2(chars, i + 1) {
                        toks.push(ClassTok::Unit(v));
                        i += 3;
                    } else {
                        toks.push(ClassTok::Unit('x' as u16));
                        i += 1;
                    }
                }
                'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                    toks.push(ClassTok::Set(class_escape_members(e).to_string()));
                    i += 1;
                }
                'b' => {
                    toks.push(ClassTok::Unit(0x08));
                    i += 1;
                }
                'n' => {
                    toks.push(ClassTok::Unit(0x0A));
                    i += 1;
                }
                'r' => {
                    toks.push(ClassTok::Unit(0x0D));
                    i += 1;
                }
                't' => {
                    toks.push(ClassTok::Unit(0x09));
                    i += 1;
                }
                'f' => {
                    toks.push(ClassTok::Unit(0x0C));
                    i += 1;
                }
                'v' => {
                    toks.push(ClassTok::Unit(0x0B));
                    i += 1;
                }
                'c' => {
                    if i + 1 < chars.len() && chars[i + 1].is_ascii_alphabetic() {
                        toks.push(ClassTok::Unit((chars[i + 1] as u16) % 32));
                        i += 2;
                    } else {
                        toks.push(ClassTok::Unit('c' as u16));
                        i += 1;
                    }
                }
                '0'..='7' => {
                    // Annex B legacy octal escape: up to three digits.
                    let mut v: u16 = 0;
                    let mut n = 0;
                    while n < 3 && i < chars.len() && ('0'..='7').contains(&chars[i]) {
                        v = v * 8 + (chars[i] as u16 - '0' as u16);
                        i += 1;
                        n += 1;
                    }
                    toks.push(ClassTok::Unit(v & 0xFF));
                }
                _ => {
                    // Identity escape, including \p/\P in non-`u` mode.
                    toks.push(ClassTok::Unit(e as u16));
                    i += 1;
                }
            }
            continue;
        }
        if c == '-' {
            toks.push(ClassTok::Dash);
            i += 1;
            continue;
        }
        // A literal, including `[` (literal inside a JS class) and an
        // astral character (two class atoms in non-`u` mode).
        let mut buf = [0u16; 2];
        for u in c.encode_utf16(&mut buf) {
            toks.push(ClassTok::Unit(*u));
        }
        i += 1;
    }
    // Consume the closing `]`.
    if i < chars.len() && chars[i] == ']' {
        i += 1;
    }
    let mut out = String::new();
    out.push('[');
    if negated {
        out.push('^');
    }
    let mut k = 0;
    while k < toks.len() {
        if k + 2 < toks.len()
            && let (ClassTok::Unit(a), ClassTok::Dash, ClassTok::Unit(b)) =
                (&toks[k], &toks[k + 1], &toks[k + 2])
        {
            push_unit_range_icase(&mut out, *a, *b, icase);
            k += 3;
            continue;
        }
        match &toks[k] {
            ClassTok::Unit(u) => push_unit_in_class(&mut out, *u, icase),
            ClassTok::Set(s) => out.push_str(s),
            // A dash that is not between two single units is a literal
            // (JS: `[a-\w]` is `a`, `-`, `\w`), not a range.
            ClassTok::Dash => push_unit_escape(&mut out, '-' as u16),
        }
        k += 1;
    }
    if negated {
        // Markers are not code units: a negated class must not match
        // them even though they appear in the encoded subject.
        out.push_str("\\x{10FFFD}\\x{10FFFE}");
    }
    out.push(']');
    (out, i)
}

/// Number of capturing groups in a JS pattern (used to tell a
/// backreference from an Annex B octal escape).
fn count_captures(chars: &[char]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '[' => {
                i += 1;
                if i < chars.len() && chars[i] == '^' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            '(' => {
                let named = chars.get(i + 1) == Some(&'?')
                    && chars.get(i + 2) == Some(&'<')
                    && !matches!(chars.get(i + 3), Some('=') | Some('!'));
                if chars.get(i + 1) != Some(&'?') || named {
                    n += 1;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    n
}

/// Translate a non-`u` JS pattern into an equivalent pattern over the
/// code-unit view. Structure (groups, alternation, quantifiers,
/// anchors) is preserved; atoms expand to their UTF-16 units, so a
/// quantifier binds to the last unit exactly as in JS.
///
/// Returns the translated pattern and whether it uses the line-start /
/// line-end markers (multiline `^`/`$`).
fn translate_code_unit_pattern(
    pattern: &str,
    multiline: bool,
    dot_all: bool,
    icase: bool,
) -> (String, bool, bool) {
    let chars: Vec<char> = pattern.chars().collect();
    let ncaptures = count_captures(&chars);
    let mut out = String::new();
    let mut uses_start_mark = false;
    let mut uses_end_mark = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            i += 1;
            if i >= chars.len() {
                out.push('\\');
                break;
            }
            let e = chars[i];
            match e {
                'u' => {
                    if let Some(v) = hex4(&chars, i + 1) {
                        push_unit_atom(&mut out, v, icase);
                        i += 5;
                    } else {
                        push_unit_atom(&mut out, 'u' as u16, icase);
                        i += 1;
                    }
                }
                'x' => {
                    if let Some(v) = hex2(&chars, i + 1) {
                        push_unit_atom(&mut out, v, icase);
                        i += 3;
                    } else {
                        push_unit_atom(&mut out, 'x' as u16, icase);
                        i += 1;
                    }
                }
                'c' => {
                    if i + 1 < chars.len() && chars[i + 1].is_ascii_alphabetic() {
                        push_unit_atom(&mut out, (chars[i + 1] as u16) % 32, icase);
                        i += 2;
                    } else {
                        push_unit_atom(&mut out, 'c' as u16, icase);
                        i += 1;
                    }
                }
                'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                    // Non-`u` JS defines these over code units (ASCII
                    // for \d/\w); disable `i` so Unicode case folding
                    // cannot widen the already case-closed sets.
                    out.push_str("(?-i:[");
                    out.push_str(class_escape_members(e));
                    out.push_str("])");
                    i += 1;
                }
                'b' | 'B' => {
                    // JS word boundaries use the ASCII word definition.
                    out.push_str("(?-u:\\");
                    out.push(e);
                    out.push(')');
                    i += 1;
                }
                'p' | 'P' => {
                    // No `u` flag: \p is an identity escape for `p`.
                    push_unit_atom(&mut out, e as u16, icase);
                    i += 1;
                }
                'k' => {
                    // Without named groups, Annex B `\k` is an identity
                    // escape for `k` (u mode keeps the escape and the
                    // regex crate rejects it).
                    push_unit_atom(&mut out, 'k' as u16, icase);
                    i += 1;
                }
                '1'..='9' => {
                    // Decimal escape: a backreference when it names an
                    // existing group (recorded gap), otherwise Annex B
                    // legacy octal (\101 = "A") or an identity escape
                    // for \8/\9.
                    let mut j = i;
                    let mut v: u32 = 0;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        v = v
                            .saturating_mul(10)
                            .saturating_add(chars[j] as u32 - '0' as u32);
                        j += 1;
                    }
                    if v >= 1 && (v as usize) <= ncaptures {
                        out.push('\\');
                        out.push(e);
                        i += 1;
                    } else if e <= '7' {
                        let max = if e <= '3' { 3 } else { 2 };
                        let mut v: u16 = 0;
                        let mut n = 0;
                        while n < max && i < chars.len() && ('0'..='7').contains(&chars[i]) {
                            v = v * 8 + (chars[i] as u16 - '0' as u16);
                            i += 1;
                            n += 1;
                        }
                        push_unit_atom(&mut out, v & 0xFF, icase);
                    } else {
                        push_unit_atom(&mut out, e as u16, icase);
                        i += 1;
                    }
                }
                '0' => {
                    // \0 is NUL unless an octal digit follows (Annex B).
                    if i + 1 < chars.len() && ('0'..='7').contains(&chars[i + 1]) {
                        let mut v: u16 = 0;
                        let mut n = 0;
                        while n < 3 && i < chars.len() && ('0'..='7').contains(&chars[i]) {
                            v = v * 8 + (chars[i] as u16 - '0' as u16);
                            i += 1;
                            n += 1;
                        }
                        push_unit_atom(&mut out, v & 0xFF, icase);
                    } else {
                        push_unit_atom(&mut out, 0, icase);
                        i += 1;
                    }
                }
                'n' | 'r' | 't' | 'f' | 'v' => {
                    out.push('\\');
                    out.push(e);
                    i += 1;
                }
                _ => {
                    // Identity escape (Annex B), e.g. \/ \. \- \a.
                    push_unit_atom(&mut out, e as u16, icase);
                    i += 1;
                }
            }
            continue;
        }
        match c {
            '[' => {
                let (cls, next) = translate_class(&chars, i, icase);
                out.push_str(&cls);
                i = next;
            }
            '(' => {
                out.push('(');
                i += 1;
                if i < chars.len() && chars[i] == '?' {
                    out.push('?');
                    i += 1;
                    if i < chars.len() && chars[i] == '<' {
                        out.push('<');
                        i += 1;
                        if i < chars.len() && (chars[i] == '=' || chars[i] == '!') {
                            out.push(chars[i]);
                            i += 1;
                        } else {
                            while i < chars.len() && chars[i] != '>' {
                                out.push(chars[i]);
                                i += 1;
                            }
                            if i < chars.len() {
                                out.push('>');
                                i += 1;
                            }
                        }
                    } else if i + 1 < chars.len() && chars[i] == 'P' && chars[i + 1] == '<' {
                        out.push_str("P<");
                        i += 2;
                        while i < chars.len() && chars[i] != '>' {
                            out.push(chars[i]);
                            i += 1;
                        }
                        if i < chars.len() {
                            out.push('>');
                            i += 1;
                        }
                    } else {
                        // Inline flags or a non-capturing/lookaround
                        // prefix: copy through the delimiter verbatim.
                        while i < chars.len() && !matches!(chars[i], ':' | ')' | '=' | '!') {
                            out.push(chars[i]);
                            i += 1;
                        }
                        if i < chars.len() {
                            out.push(chars[i]);
                            i += 1;
                        }
                    }
                }
            }
            '{' => {
                // Copy a valid quantifier `{n}`, `{n,}`, `{n,m}` verbatim;
                // otherwise `{` is a literal in non-`u` mode.
                let mut j = i + 1;
                let d0 = j;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let valid = if j == d0 {
                    false
                } else if j < chars.len() && chars[j] == '}' {
                    true
                } else if j < chars.len() && chars[j] == ',' {
                    j += 1;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    j < chars.len() && chars[j] == '}'
                } else {
                    false
                };
                if valid {
                    for c2 in &chars[i..=j] {
                        out.push(*c2);
                    }
                    i = j + 1;
                } else {
                    push_unit_escape(&mut out, '{' as u16);
                    i += 1;
                }
            }
            '.' => {
                // JS `.` excludes every LineTerminator, and in the unit
                // view it consumes exactly one unit (markers excluded).
                if dot_all {
                    out.push_str("[^\\x{10FFFD}\\x{10FFFE}]");
                } else {
                    out.push_str("[^\\x{A}\\x{D}\\x{2028}\\x{2029}\\x{10FFFD}\\x{10FFFE}]");
                }
                i += 1;
            }
            '^' | '$' if multiline => {
                // A run of anchors is their conjunction; canonicalize it
                // so one marker per anchor kind suffices.
                let mut caret = false;
                let mut dollar = false;
                while i < chars.len() && (chars[i] == '^' || chars[i] == '$') {
                    if chars[i] == '^' {
                        caret = true;
                    } else {
                        dollar = true;
                    }
                    i += 1;
                }
                if caret {
                    // At a boundary that is both a line end and a line
                    // start the view holds E S E, so `^` may skip one E.
                    out.push_str("(?:\\x{10FFFE}?\\x{10FFFD})");
                    uses_start_mark = true;
                }
                if dollar {
                    out.push_str("\\x{10FFFE}");
                    uses_end_mark = true;
                }
            }
            '^' | '$' | '|' | ')' | '*' | '+' | '?' | '}' => {
                if c == '}' {
                    push_unit_escape(&mut out, '}' as u16);
                } else {
                    out.push(c);
                }
                i += 1;
            }
            ']' => {
                out.push_str("\\]");
                i += 1;
            }
            _ => {
                if icase && c.len_utf16() == 1 {
                    push_unit_atom(&mut out, c as u16, true);
                } else {
                    push_literal_units(&mut out, c);
                }
                i += 1;
            }
        }
    }
    (out, uses_start_mark, uses_end_mark)
}

/// Encoded subject plus the mapping back to UTF-16 unit indices.
///
/// Multiline anchors insert zero-width marker chars at line boundaries
/// (the regex crate only treats one configured byte as a line
/// terminator, while JS has four). Markers occupy no original unit, so
/// the mapping tracks the unit index at every encoded char boundary.
struct SubjectView {
    encoded: String,
    /// `bounds[j]` is the original unit index at encoded char boundary
    /// `j`; markers keep the same index on both sides.
    bounds: Vec<usize>,
    /// `byte_bounds[j]` is the byte offset of encoded char boundary `j`.
    byte_bounds: Vec<usize>,
}

impl SubjectView {
    fn new(s: &str, start_marks: bool, end_marks: bool) -> Self {
        let units: Vec<u16> = crate::js_units(s);
        let total = units.len();
        let mut encoded = String::new();
        let mut bounds = vec![0usize];
        let mut byte_bounds = vec![0usize];
        fn push(
            ch: char,
            unit: usize,
            encoded: &mut String,
            bounds: &mut Vec<usize>,
            byte_bounds: &mut Vec<usize>,
        ) {
            encoded.push(ch);
            bounds.push(unit);
            byte_bounds.push(encoded.len());
        }
        for k in 0..=total {
            let is_start = k == 0 || is_line_terminator(units[k - 1]);
            let is_end = k == total || is_line_terminator(units[k]);
            if is_start && is_end {
                // A boundary that is both a line end and a line start:
                // E S E lets `$`, `^` and `^$` all match.
                if end_marks {
                    push(MARK_END, k, &mut encoded, &mut bounds, &mut byte_bounds);
                }
                if start_marks {
                    push(MARK_START, k, &mut encoded, &mut bounds, &mut byte_bounds);
                }
                if end_marks {
                    push(MARK_END, k, &mut encoded, &mut bounds, &mut byte_bounds);
                }
            } else if is_start && start_marks {
                push(MARK_START, k, &mut encoded, &mut bounds, &mut byte_bounds);
            } else if is_end && end_marks {
                push(MARK_END, k, &mut encoded, &mut bounds, &mut byte_bounds);
            }
            if k < total {
                push(
                    encode_unit(units[k]),
                    k + 1,
                    &mut encoded,
                    &mut bounds,
                    &mut byte_bounds,
                );
            }
        }
        Self {
            encoded,
            bounds,
            byte_bounds,
        }
    }

    fn units(&self) -> usize {
        *self.bounds.last().unwrap_or(&0)
    }

    /// Encoded byte offset of the boundary before original unit `unit`.
    fn unit_start_byte(&self, unit: usize) -> usize {
        let j = self.bounds.partition_point(|&b| b < unit);
        self.byte_bounds[j.min(self.byte_bounds.len() - 1)]
    }

    fn unit_of_byte(&self, byte: usize) -> usize {
        // byte_bounds is strictly increasing and `byte` is a boundary.
        let j = self.byte_bounds.partition_point(|&b| b <= byte) - 1;
        self.bounds[j]
    }
}

/// Valid-Unicode view of an internal JS subject for the scalar (`u`/`v`)
/// regex-crate path. Subjects with lone surrogates normally take the
/// backtracking engine instead; this view is only used when that
/// fallback cannot be built.
struct ScalarView {
    text: String,
    /// Original UTF-16 unit offset at each scalar-view char.
    unit_bounds: Vec<usize>,
    /// Encoded byte offset of each scalar-view char.
    byte_bounds: Vec<usize>,
    total_units: usize,
}

impl ScalarView {
    fn new(s: &str) -> Self {
        let units = crate::js_units(s);
        let mut text = String::with_capacity(units.len());
        let mut unit_bounds = Vec::new();
        let mut byte_bounds = Vec::new();
        let mut u = 0usize;
        let mut i = 0;
        while i < units.len() {
            unit_bounds.push(u);
            byte_bounds.push(text.len());
            let unit = units[i];
            if (0xD800..=0xDBFF).contains(&unit)
                && i + 1 < units.len()
                && (0xDC00..=0xDFFF).contains(&units[i + 1])
            {
                let cp =
                    0x10000 + (((unit as u32) - 0xD800) << 10) + ((units[i + 1] as u32) - 0xDC00);
                text.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                u += 2;
                i += 2;
            } else if (0xD800..=0xDFFF).contains(&unit) {
                text.push(encode_unit(unit));
                u += 1;
                i += 1;
            } else {
                text.push(char::from_u32(unit as u32).unwrap_or('\u{FFFD}'));
                u += 1;
                i += 1;
            }
        }
        Self {
            text,
            unit_bounds,
            byte_bounds,
            total_units: u,
        }
    }

    fn units(&self) -> usize {
        self.total_units
    }

    /// Byte offset of the char containing `unit` (aligns a position
    /// inside a surrogate pair back to the pair start).
    fn unit_start_byte(&self, unit: usize) -> usize {
        if unit >= self.total_units || self.unit_bounds.is_empty() {
            return self.text.len();
        }
        let idx = self
            .unit_bounds
            .partition_point(|&b| b <= unit)
            .saturating_sub(1);
        if idx < self.byte_bounds.len() {
            self.byte_bounds[idx]
        } else {
            self.text.len()
        }
    }

    /// UTF-16 unit offset of a byte boundary in the scalar view.
    fn unit_of_byte(&self, byte: usize) -> usize {
        match self.byte_bounds.binary_search(&byte) {
            Ok(i) => self.unit_bounds[i],
            Err(i) => {
                if i >= self.unit_bounds.len() {
                    self.units()
                } else {
                    self.unit_bounds[i]
                }
            }
        }
    }
}

// ---------- match results ----------

/// Captures of one match. Spans are UTF-16 unit indices; texts are the
/// decoded JS strings (U+FFFD for an unpaired surrogate half).
#[derive(Debug, Clone, PartialEq)]
pub struct JsCaptures {
    spans: Vec<Option<(usize, usize)>>,
    texts: Vec<Option<String>>,
}

impl JsCaptures {
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Matched text of group `i` (None when the group did not participate).
    pub fn get(&self, i: usize) -> Option<&str> {
        self.texts.get(i).and_then(|t| t.as_deref())
    }

    /// UTF-16 unit span of group `i`.
    pub fn span(&self, i: usize) -> Option<(usize, usize)> {
        self.spans.get(i).copied().flatten()
    }

    fn from_scalar(view: &ScalarView, subject: &str, caps: &regex::Captures<'_>) -> Self {
        let mut spans = Vec::with_capacity(caps.len());
        let mut texts = Vec::with_capacity(caps.len());
        for i in 0..caps.len() {
            match caps.get(i) {
                Some(m) => {
                    let s = view.unit_of_byte(m.start());
                    let e = view.unit_of_byte(m.end());
                    spans.push(Some((s, e)));
                    texts.push(Some(unit_slice(subject, s, e)));
                }
                None => {
                    spans.push(None);
                    texts.push(None);
                }
            }
        }
        Self { spans, texts }
    }

    fn from_encoded(view: &SubjectView, subject: &str, caps: &regex::Captures<'_>) -> Self {
        let mut spans = Vec::with_capacity(caps.len());
        let mut texts = Vec::with_capacity(caps.len());
        for i in 0..caps.len() {
            match caps.get(i) {
                Some(m) => {
                    let s = view.unit_of_byte(m.start());
                    let e = view.unit_of_byte(m.end());
                    spans.push(Some((s, e)));
                    texts.push(Some(unit_slice(subject, s, e)));
                }
                None => {
                    spans.push(None);
                    texts.push(None);
                }
            }
        }
        Self { spans, texts }
    }

    /// Captures from the backtracking engine's slots (symbol positions)
    /// mapped back to UTF-16 unit spans.
    fn from_slots(subject: &str, slots: &[Option<usize>], units: &[usize], ngroups: usize) -> Self {
        let mut spans = Vec::with_capacity(ngroups);
        let mut texts = Vec::with_capacity(ngroups);
        let last = units.len().saturating_sub(1);
        for g in 0..ngroups {
            match (slots[2 * g], slots[2 * g + 1]) {
                (Some(s), Some(e)) => {
                    let su = units[s.min(last)];
                    let eu = units[e.min(last)];
                    spans.push(Some((su, eu)));
                    texts.push(Some(unit_slice(subject, su, eu)));
                }
                _ => {
                    spans.push(None);
                    texts.push(None);
                }
            }
        }
        Self { spans, texts }
    }
}

/// A compiled JS regex: scalar semantics for `u`/`v`, code-unit
/// semantics for the default mode. `bt` is set when the pattern uses
/// lookaround or backreferences (the `regex` crate cannot express
/// them); `inner` is then an unused never-matching placeholder.
pub struct JsRegex {
    inner: regex::Regex,
    bt: Option<BtProgram>,
    /// Pattern source for building the backtracking program on demand
    /// when a `u`/`v` subject contains lone surrogates.
    bt_source: Option<BtSource>,
    bt_fallback: RefCell<Option<Option<BtProgram>>>,
    code_units: bool,
    /// The translated pattern uses line-start / line-end markers.
    marks_start: bool,
    marks_end: bool,
    /// index-aligned capture names (index 0 is the full match, always None)
    names: Vec<Option<String>>,
}

impl JsRegex {
    /// Number of capturing groups in the pattern (excluding the full
    /// match at index 0).
    pub fn capture_count(&self) -> usize {
        self.names.len().saturating_sub(1)
    }
}

/// Everything needed to rebuild the backtracking program for a fast-path
/// `u`/`v` pattern. Used when a subject contains a lone surrogate, which
/// the `regex` crate cannot represent collision-free.
struct BtSource {
    chars: Vec<char>,
    unicode: bool,
    vflag: bool,
    icase: bool,
    dot_all: bool,
    multiline: bool,
    total_groups: usize,
    names: Vec<Option<String>>,
}

fn build_bt_program(src: &BtSource) -> Result<BtProgram, String> {
    let mut p = BtParser {
        chars: &src.chars,
        i: 0,
        unicode: src.unicode,
        vflag: src.vflag,
        icase: src.icase,
        dot_all: src.dot_all,
        multiline: src.multiline,
        total_groups: src.total_groups,
        next_group: 1,
        names: src.names.clone(),
        subs: Vec::new(),
        next_scratch: 0,
        depth: 0,
    };
    let ast = p.parse()?;
    let base = 2 * p.names.len();
    let mut next = p.next_scratch;
    let insts = bt_compile_main(&ast, base, &mut next);
    let slots = base + next;
    let names = std::mem::take(&mut p.names);
    Ok(BtProgram {
        insts,
        subs: p.subs,
        ngroups: names.len(),
        slots,
    })
}

/// Does the subject contain a lone surrogate code unit?
fn subject_has_lone_surrogate(subject: &str) -> bool {
    let units = crate::js_units(subject);
    let mut i = 0usize;
    while i < units.len() {
        let u = units[i];
        if (0xD800..=0xDBFF).contains(&u) {
            if i + 1 < units.len() && (0xDC00..=0xDFFF).contains(&units[i + 1]) {
                i += 2;
                continue;
            }
            return true;
        }
        if (0xDC00..=0xDFFF).contains(&u) {
            return true;
        }
        i += 1;
    }
    false
}

impl JsRegex {
    pub fn is_unicode(&self) -> bool {
        !self.code_units
    }

    /// True when this fast-path `u`/`v` regex has a backtracking fallback
    /// ready for lone-surrogate subjects (built lazily, once).
    fn ensure_bt_fallback(&self) -> bool {
        let mut cell = self.bt_fallback.borrow_mut();
        if cell.is_none() {
            let built = self
                .bt_source
                .as_ref()
                .and_then(|src| build_bt_program(src).ok());
            *cell = Some(built);
        }
        cell.as_ref().is_some_and(Option::is_some)
    }

    /// Capture names in group order (None for unnamed groups).
    pub fn capture_names(&self) -> impl Iterator<Item = Option<&str>> {
        self.names.iter().map(|n| n.as_deref())
    }

    fn has_named_groups(&self) -> bool {
        self.names.iter().any(|n| n.is_some())
    }

    fn view(&self, subject: &str) -> SubjectView {
        SubjectView::new(subject, self.marks_start, self.marks_end)
    }

    /// Sticky match at (or after) `start_unit`.
    pub fn captures_at(&self, subject: &str, start_unit: usize) -> Option<JsCaptures> {
        if start_unit > utf16_len(subject) {
            return None;
        }
        if let Some(bt) = &self.bt {
            return bt.captures_at(subject, start_unit, self.is_unicode());
        }
        if !self.code_units && subject_has_lone_surrogate(subject) && self.ensure_bt_fallback() {
            let cell = self.bt_fallback.borrow();
            if let Some(Some(bt)) = cell.as_ref() {
                return bt.captures_at(subject, start_unit, true);
            }
        }
        if self.code_units {
            let view = self.view(subject);
            let start = start_unit.min(view.units());
            let caps = self
                .inner
                .captures_at(&view.encoded, view.unit_start_byte(start))?;
            Some(JsCaptures::from_encoded(&view, subject, &caps))
        } else {
            let view = ScalarView::new(subject);
            let start = view.unit_start_byte(start_unit);
            let caps = self.inner.captures_at(&view.text, start)?;
            Some(JsCaptures::from_scalar(&view, subject, &caps))
        }
    }

    pub fn is_match(&self, subject: &str) -> bool {
        if let Some(bt) = &self.bt {
            return bt.captures_at(subject, 0, self.is_unicode()).is_some();
        }
        if !self.code_units && subject_has_lone_surrogate(subject) && self.ensure_bt_fallback() {
            let cell = self.bt_fallback.borrow();
            if let Some(Some(bt)) = cell.as_ref() {
                return bt.captures_at(subject, 0, true).is_some();
            }
        }
        if self.code_units {
            let view = self.view(subject);
            self.inner.is_match(&view.encoded)
        } else {
            let view = ScalarView::new(subject);
            self.inner.is_match(&view.text)
        }
    }

    /// All non-overlapping full matches (the regex crate's leftmost
    /// scan, which advances by one unit/char after an empty match).
    pub fn find_iter(&self, subject: &str) -> Vec<JsCaptures> {
        let lone_surrogate_bt =
            !self.code_units && subject_has_lone_surrogate(subject) && self.ensure_bt_fallback();
        if self.bt.is_some()
            || lone_surrogate_bt
            || (self.code_units && (self.marks_start || self.marks_end))
        {
            // A backtracking or marker-consuming match can map to an empty
            // span; the regex crate would then advance past the marker
            // rather than past the code unit, so drive the scan ourselves
            // with JS lastIndex semantics.
            let mut out = Vec::new();
            let total = utf16_len(subject);
            let mut pos = 0usize;
            while pos <= total {
                match self.captures_at(subject, pos) {
                    Some(c) => {
                        let (s, e) = match c.span(0) {
                            Some(span) => span,
                            None => break,
                        };
                        out.push(c);
                        pos = if s == e {
                            advance_unit(subject, s, self.is_unicode())
                        } else {
                            e
                        };
                    }
                    None => break,
                }
            }
            return out;
        }
        if self.code_units {
            let view = self.view(subject);
            self.inner
                .find_iter(&view.encoded)
                .map(|m| {
                    let s = view.unit_of_byte(m.start());
                    let e = view.unit_of_byte(m.end());
                    JsCaptures {
                        spans: vec![Some((s, e))],
                        texts: vec![Some(unit_slice(subject, s, e))],
                    }
                })
                .collect()
        } else {
            let view = ScalarView::new(subject);
            self.inner
                .find_iter(&view.text)
                .map(|m| {
                    let s = view.unit_of_byte(m.start());
                    let e = view.unit_of_byte(m.end());
                    JsCaptures {
                        spans: vec![Some((s, e))],
                        texts: vec![Some(unit_slice(subject, s, e))],
                    }
                })
                .collect()
        }
    }
}

/// JS `\d`/`\w`/`\s` sets over Unicode scalar values. In `u`/`v`
/// mode these stay ASCII/whitespace-defined (the regex crate's
/// Unicode `\d`/`\w` are wider, so the fast path rewrites them).
fn unicode_set_ranges(e: char) -> Vec<(u32, u32)> {
    match e.to_ascii_lowercase() {
        'd' => vec![(0x30, 0x39)],
        'w' => vec![(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)],
        's' => JS_SPACE.to_vec(),
        _ => unreachable!("not a class escape"),
    }
}

fn push_cp_ranges(out: &mut String, ranges: &[(u32, u32)]) {
    for &(a, b) in ranges {
        if a == b {
            out.push_str(&format!("\\x{{{a:X}}}"));
        } else {
            out.push_str(&format!("\\x{{{a:X}}}-\\x{{{b:X}}}"));
        }
    }
}

/// Rewrite `\d`/`\w`/`\s` (and complements) in a `u`/`v` pattern to
/// explicit JS ranges, and ASCII word boundaries to `(?-u:\b)`.
fn rewrite_unicode_classes(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_class = false;
    let mut depth = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if chars.get(i + 1) == Some(&'q') && chars.get(i + 2) == Some(&'{') {
                out.push_str("\\q{");
                i += 3;
                while i < chars.len() && chars[i] != '}' {
                    out.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() {
                    out.push('}');
                    i += 1;
                }
                continue;
            }
            if let Some(&e) = chars.get(i + 1) {
                if matches!(e, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                    let ranges = unicode_set_ranges(e);
                    if in_class {
                        if e.is_ascii_uppercase() {
                            push_cp_ranges(&mut out, &complement_ranges(&ranges, 0x10FFFF));
                        } else {
                            push_cp_ranges(&mut out, &ranges);
                        }
                    } else {
                        out.push('[');
                        if e.is_ascii_uppercase() {
                            out.push('^');
                        }
                        push_cp_ranges(&mut out, &ranges);
                        out.push(']');
                    }
                    i += 2;
                    continue;
                }
                if !in_class && (e == 'b' || e == 'B') {
                    out.push_str("(?-u:\\");
                    out.push(e);
                    out.push(')');
                    i += 2;
                    continue;
                }
                out.push(c);
                out.push(e);
                i += 2;
                continue;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if c == '[' {
            in_class = true;
            depth += 1;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ']' && in_class {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                in_class = false;
            }
            out.push(c);
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Whether a v-mode pattern needs the backtracking engine on syntax
/// grounds: an empty class `[]`/`[^]` (the regex crate rejects empty
/// classes), or a `\q{...}` string class (the backtracking engine
/// implements longest-string matching and reports set operations on
/// string classes explicitly).
fn has_empty_v_class(chars: &[char]) -> bool {
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if chars.get(i + 1) == Some(&'q') && chars.get(i + 2) == Some(&'{') {
                    return true;
                }
                i += 2;
            }
            '[' => {
                let mut j = i + 1;
                if chars.get(j) == Some(&'^') {
                    j += 1;
                }
                if chars.get(j) == Some(&']') {
                    return true;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    false
}

/// End index just past a quantifier starting at `i`, if one starts there.
fn quantifier_end(chars: &[char], i: usize) -> Option<usize> {
    match chars.get(i)? {
        '*' | '+' | '?' => Some(i + 1),
        '{' => {
            let mut j = i + 1;
            let start = j;
            while chars.get(j).is_some_and(|c| c.is_ascii_digit()) {
                j += 1;
            }
            if j == start {
                return None;
            }
            if chars.get(j) == Some(&',') {
                j += 1;
                while chars.get(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
            }
            (chars.get(j) == Some(&'}')).then_some(j + 1)
        }
        _ => None,
    }
}

/// Token kinds for v-flag class syntax validation.
#[derive(Clone, Copy, PartialEq)]
enum VTokKind {
    Single,
    Set,
    Dash,
    And,
    Sub,
}

/// Read a group name (up to `>`, not consumed) with JS `\u` escapes
/// decoded. Used by the prescan, the backtracking parser and duplicate
/// name checking.
fn read_group_name(chars: &[char], i: &mut usize) -> String {
    let mut name = String::new();
    while *i < chars.len() && chars[*i] != '>' {
        if chars[*i] == '\\' && chars.get(*i + 1) == Some(&'u') {
            if chars.get(*i + 2) == Some(&'{') {
                let mut j = *i + 3;
                let mut v: u32 = 0;
                let mut any = false;
                while j < chars.len() && chars[j].is_ascii_hexdigit() {
                    v = v
                        .saturating_mul(16)
                        .saturating_add(chars[j].to_digit(16).unwrap_or(0));
                    j += 1;
                    any = true;
                }
                if any && chars.get(j) == Some(&'}') {
                    if let Some(ch) = char::from_u32(v) {
                        name.push(ch);
                    }
                    *i = j + 1;
                    continue;
                }
            } else if let Some(h) = hex4(chars, *i + 2) {
                if let Some(ch) = char::from_u32(h as u32) {
                    name.push(ch);
                }
                *i += 6;
                continue;
            }
        }
        name.push(chars[*i]);
        *i += 1;
    }
    name
}

/// Whether any named group declaration contains an escape in its name
/// (the regex crate cannot compile those directly, so force the
/// backtracking parser which decodes them).
fn group_name_has_escape(chars: &[char]) -> bool {
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '[' => {
                i += 1;
                if chars.get(i) == Some(&'^') {
                    i += 1;
                }
                if chars.get(i) == Some(&']') {
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            '(' if chars.get(i + 1) == Some(&'?')
                && chars.get(i + 2) == Some(&'<')
                && !matches!(chars.get(i + 3), Some('=') | Some('!')) =>
            {
                let mut j = i + 3;
                while j < chars.len() && chars[j] != '>' {
                    if chars[j] == '\\' {
                        return true;
                    }
                    j += 1;
                }
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    false
}

/// Reserved double punctuators in v-mode class sets (ECMA-262
/// ClassSetReservedDoublePunctuator, minus the `&&`/`--` operators).
fn v_reserved_double_punct(c: char) -> bool {
    matches!(
        c,
        '!' | '#'
            | '$'
            | '%'
            | '&'
            | '*'
            | '+'
            | ','
            | '.'
            | '/'
            | ':'
            | ';'
            | '<'
            | '='
            | '>'
            | '?'
            | '@'
            | '`'
            | '{'
            | '|'
            | '}'
            | '~'
    )
}

/// Escapes permitted inside a `\q{...}` class string disjunction.
fn v_q_escape_ok(e: char) -> bool {
    matches!(
        e,
        'b' | 'f'
            | 'n'
            | 'r'
            | 't'
            | 'v'
            | '0'
            | 'u'
            | 'x'
            | 'c'
            | '-'
            | '.'
            | '\\'
            | '|'
            | '/'
            | '?'
            | '+'
            | '*'
            | '^'
            | '$'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | ','
            | ':'
            | ';'
            | '!'
            | '@'
            | '#'
            | '%'
            | '&'
            | '='
            | '<'
            | '>'
            | '~'
            | '`'
    )
}

/// Validate one class starting at `start` (`chars[start] == '['`) and
/// return the index just past its closing `]`.
fn validate_class_syntax(
    chars: &[char],
    start: usize,
    unicode: bool,
    vflag: bool,
) -> Result<usize, String> {
    let mut i = start + 1;
    if chars.get(i) == Some(&'^') {
        i += 1;
    }
    if chars.get(i) == Some(&']') {
        return Ok(i + 1);
    }
    let mut toks: Vec<VTokKind> = Vec::new();
    while i < chars.len() {
        match chars[i] {
            ']' => {
                let mut k = 0;
                while k < toks.len() {
                    if vflag
                        && matches!(toks[k], VTokKind::And | VTokKind::Sub)
                        && (k == 0
                            || k + 1 == toks.len()
                            || matches!(toks[k - 1], VTokKind::And | VTokKind::Sub)
                            || matches!(toks[k + 1], VTokKind::And | VTokKind::Sub))
                    {
                        return Err(
                            "SyntaxError: invalid set operation in character class".to_string()
                        );
                    }
                    k += 1;
                }
                if vflag {
                    let mut kind: Option<bool> = None;
                    let mut run_len = 0usize;
                    let mut any_op = false;
                    for t in &toks {
                        match t {
                            VTokKind::And | VTokKind::Sub => {
                                let k_and = *t == VTokKind::And;
                                if let Some(prev) = kind
                                    && prev != k_and
                                {
                                    return Err(
                                        "SyntaxError: invalid set operation in character class"
                                            .to_string(),
                                    );
                                }
                                if run_len != 1 {
                                    return Err(
                                        "SyntaxError: invalid set operation in character class"
                                            .to_string(),
                                    );
                                }
                                kind = Some(k_and);
                                run_len = 0;
                                any_op = true;
                            }
                            _ => run_len += 1,
                        }
                    }
                    if any_op && run_len != 1 {
                        return Err(
                            "SyntaxError: invalid set operation in character class".to_string()
                        );
                    }
                    let mut k = 0;
                    while k < toks.len() {
                        match toks[k] {
                            VTokKind::Dash => {
                                let ok = k > 0
                                    && k + 1 < toks.len()
                                    && toks[k - 1] == VTokKind::Single
                                    && toks[k + 1] == VTokKind::Single;
                                if !ok {
                                    return Err(
                                        "SyntaxError: invalid character in character class"
                                            .to_string(),
                                    );
                                }
                                k += 1;
                            }
                            VTokKind::Single
                                if k + 2 < toks.len()
                                    && toks[k + 1] == VTokKind::Dash
                                    && toks[k + 2] == VTokKind::Single =>
                            {
                                if (k > 0 && matches!(toks[k - 1], VTokKind::And | VTokKind::Sub))
                                    || (k + 3 < toks.len()
                                        && matches!(toks[k + 3], VTokKind::And | VTokKind::Sub))
                                {
                                    return Err(
                                        "SyntaxError: invalid set operation in character class"
                                            .to_string(),
                                    );
                                }
                                k += 3;
                            }
                            _ => k += 1,
                        }
                    }
                } else if unicode {
                    // u mode still forbids a class escape as a range bound.
                    for (k, t) in toks.iter().enumerate() {
                        if *t == VTokKind::Dash {
                            let prev = k.checked_sub(1).map(|p| toks[p]);
                            let next = toks.get(k + 1).copied();
                            if prev == Some(VTokKind::Set) || next == Some(VTokKind::Set) {
                                return Err(
                                    "SyntaxError: invalid character class range".to_string()
                                );
                            }
                        }
                    }
                }
                return Ok(i + 1);
            }
            '\\' => {
                i += 1;
                let Some(&e) = chars.get(i) else {
                    return Err("SyntaxError: \\ at end of pattern".to_string());
                };
                if e == 'q' && vflag && chars.get(i + 1) == Some(&'{') {
                    i += 2;
                    let mut prev: Option<char> = None;
                    while i < chars.len() && chars[i] != '}' {
                        let c = chars[i];
                        if c == '\\' {
                            i += 1;
                            let Some(&esc) = chars.get(i) else {
                                return Err("SyntaxError: \\ at end of pattern".to_string());
                            };
                            if !v_q_escape_ok(esc) {
                                return Err(
                                    "SyntaxError: invalid escape in class string".to_string()
                                );
                            }
                            i += 1;
                            if (esc == 'u' || esc == 'x') && chars.get(i) == Some(&'{') {
                                while i < chars.len() && chars[i] != '}' {
                                    i += 1;
                                }
                                i += 1;
                            } else if esc == 'u' || esc == 'x' {
                                i += if esc == 'u' { 4 } else { 2 };
                            } else if esc == 'c' {
                                i += 1;
                            }
                            prev = None;
                            continue;
                        }
                        if matches!(c, '(' | ')' | '-' | '/' | '[' | ']' | '{') {
                            return Err(
                                "SyntaxError: invalid character in class string".to_string()
                            );
                        }
                        if matches!(c, '}' | '\\') {
                            return Err(
                                "SyntaxError: invalid character in class string".to_string()
                            );
                        }
                        if c != '|' && v_reserved_double_punct(c) && chars.get(i + 1) == Some(&c) {
                            return Err("SyntaxError: invalid class string punctuator".to_string());
                        }
                        if c == '^' && prev == Some('^') {
                            return Err("SyntaxError: invalid class string punctuator".to_string());
                        }
                        prev = Some(c);
                        i += 1;
                    }
                    i += 1;
                    toks.push(VTokKind::Set);
                } else if e == 'p' || e == 'P' {
                    i += 1;
                    if unicode && chars.get(i) == Some(&'{') {
                        while i < chars.len() && chars[i] != '}' {
                            i += 1;
                        }
                        i += 1;
                    }
                    toks.push(VTokKind::Set);
                } else if matches!(e, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                    i += 1;
                    toks.push(VTokKind::Set);
                } else {
                    i += 1;
                    if e == 'u' && chars.get(i) == Some(&'{') {
                        while i < chars.len() && chars[i] != '}' {
                            i += 1;
                        }
                        i += 1;
                    } else if e == 'u' || e == 'x' {
                        i += if e == 'u' { 4 } else { 2 };
                    } else if e == 'c' {
                        i += 1;
                    }
                    if unicode {
                        let syntax_escape = matches!(
                            e,
                            'b' | 'f'
                                | 'n'
                                | 'r'
                                | 't'
                                | 'v'
                                | '0'
                                | '-'
                                | '.'
                                | '\\'
                                | '|'
                                | '/'
                                | '?'
                                | '+'
                                | '*'
                                | '^'
                                | '$'
                                | '('
                                | ')'
                                | '['
                                | ']'
                                | '{'
                                | '}'
                                | 'u'
                                | 'x'
                                | 'c'
                                | 'k'
                        ) || (vflag
                            && matches!(
                                e,
                                ',' | ':'
                                    | ';'
                                    | '!'
                                    | '@'
                                    | '#'
                                    | '%'
                                    | '&'
                                    | '='
                                    | '<'
                                    | '>'
                                    | '~'
                            ));
                        if !syntax_escape {
                            return Err(
                                "SyntaxError: invalid escape in character class".to_string()
                            );
                        }
                    }
                    toks.push(VTokKind::Single);
                }
            }
            '[' if vflag => {
                i = validate_class_syntax(chars, i, unicode, vflag)?;
                toks.push(VTokKind::Set);
            }
            '&' if vflag && chars.get(i + 1) == Some(&'&') => {
                i += 2;
                toks.push(VTokKind::And);
            }
            '-' if vflag && chars.get(i + 1) == Some(&'-') => {
                i += 2;
                toks.push(VTokKind::Sub);
            }
            '|' if vflag && chars.get(i + 1) == Some(&'|') => {
                return Err("SyntaxError: invalid character in character class".to_string());
            }
            '-' => {
                i += 1;
                toks.push(VTokKind::Dash);
            }
            _ => {
                if vflag {
                    let c = chars[i];
                    if matches!(c, '(' | ')' | '{' | '}' | '/' | '|') {
                        return Err("SyntaxError: invalid character in character class".to_string());
                    }
                    if v_reserved_double_punct(c) && chars.get(i + 1) == Some(&c) {
                        return Err("SyntaxError: invalid character in character class".to_string());
                    }
                }
                i += 1;
                toks.push(VTokKind::Single);
            }
        }
    }
    Err("SyntaxError: unterminated character class".to_string())
}

/// Reject stacked quantifiers ("a**", "a+*") and a quantifier with no
/// atom, honoring a single lazy `?` suffix. The regex crate accepts
/// some redundant repetitions that JS rejects in unicode mode.
fn validate_quantifier_syntax(chars: &[char], unicode: bool, vflag: bool) -> Result<(), String> {
    #[derive(Clone, Copy)]
    struct State {
        atom: bool,
        quant: Option<bool>,
    }
    let mut st = State {
        atom: false,
        quant: None,
    };
    let mut stack: Vec<(State, bool, bool)> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 1;
                if let Some(&e) = chars.get(i) {
                    i += 1;
                    match e {
                        'u' => {
                            if chars.get(i) == Some(&'{') {
                                while i < chars.len() && chars[i] != '}' {
                                    i += 1;
                                }
                                i += usize::from(i < chars.len());
                            } else {
                                i += 4;
                            }
                        }
                        'x' => i += 2,
                        'p' | 'P' | 'q' => {
                            if chars.get(i) == Some(&'{') {
                                while i < chars.len() && chars[i] != '}' {
                                    i += 1;
                                }
                                i += usize::from(i < chars.len());
                            }
                        }
                        'c' => i += 1,
                        'k' if chars.get(i) == Some(&'<') => {
                            while i < chars.len() && chars[i] != '>' {
                                i += 1;
                            }
                            i += usize::from(i < chars.len());
                        }
                        'k' => {}
                        _ => {}
                    }
                }
                st = State {
                    atom: true,
                    quant: None,
                };
            }
            '[' => {
                i = validate_class_syntax(chars, i, unicode, vflag)?;
                st = State {
                    atom: true,
                    quant: None,
                };
            }
            '(' => {
                let mut j = i + 1;
                let mut look = false;
                let mut ahead = false;
                if chars.get(j) == Some(&'?') {
                    j += 1;
                    if chars.get(j) == Some(&'<') {
                        if matches!(chars.get(j + 1), Some('=') | Some('!')) {
                            look = true;
                            j += 2;
                        } else if chars.get(j) == Some(&'<') {
                            while j < chars.len() && chars[j] != '>' {
                                j += 1;
                            }
                            j += usize::from(j < chars.len());
                        }
                    } else if matches!(chars.get(j), Some('=') | Some('!')) {
                        look = true;
                        ahead = true;
                        j += 1;
                    } else {
                        while chars
                            .get(j)
                            .is_some_and(|c| c.is_ascii_alphabetic() || *c == '-')
                        {
                            j += 1;
                        }
                        if chars.get(j) == Some(&':') {
                            j += 1;
                        }
                    }
                }
                stack.push((st, look, ahead));
                st = State {
                    atom: false,
                    quant: None,
                };
                i = j;
            }
            ')' => {
                let (prev, look, ahead) = stack.pop().unwrap_or((
                    State {
                        atom: true,
                        quant: None,
                    },
                    false,
                    false,
                ));
                st = State {
                    atom: !look || (!unicode && ahead),
                    quant: None,
                };
                let _ = prev;
                i += 1;
            }
            '|' => {
                st = State {
                    atom: false,
                    quant: None,
                };
                i += 1;
            }
            '*' | '+' | '?' => {
                if let Some(lazy) = st.quant {
                    if lazy || chars[i] != '?' {
                        return Err("SyntaxError: nothing to repeat".to_string());
                    }
                    st.quant = Some(true);
                } else {
                    if !st.atom {
                        return Err("SyntaxError: nothing to repeat".to_string());
                    }
                    st.quant = Some(false);
                }
                i += 1;
            }
            '{' => {
                if let Some(end) = quantifier_end(chars, i) {
                    if st.quant.is_some() || !st.atom {
                        return Err("SyntaxError: nothing to repeat".to_string());
                    }
                    st.quant = Some(false);
                    i = end;
                } else {
                    st = State {
                        atom: true,
                        quant: None,
                    };
                    i += 1;
                }
            }
            _ => {
                st = State {
                    atom: true,
                    quant: None,
                };
                i += 1;
            }
        }
    }
    Ok(())
}

/// Syntax validation the regex crate is too permissive about (or that
/// our fast path would otherwise let through), plus escapes the
/// backtracking engine must handle (\\c, \\0).
fn validate_regex_syntax(pattern: &str, unicode: bool, vflag: bool) -> Result<bool, String> {
    let chars: Vec<char> = pattern.chars().collect();
    validate_quantifier_syntax(&chars, unicode, vflag)?;
    let mut i = 0usize;
    let mut force_bt = false;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 1;
                let Some(&e) = chars.get(i) else {
                    return Err("SyntaxError: \\ at end of pattern".to_string());
                };
                if e == 'p' || e == 'P' {
                    i += 1;
                    if unicode && chars.get(i) == Some(&'{') {
                        while i < chars.len() && chars[i] != '}' {
                            i += 1;
                        }
                        i += 1;
                    }
                    continue;
                }
                if e == 'q' && unicode {
                    return Err("SyntaxError: invalid escape \\q outside a class".to_string());
                }
                if e == 'u' {
                    i += 1;
                    if chars.get(i) == Some(&'{') {
                        while i < chars.len() && chars[i] != '}' {
                            i += 1;
                        }
                        i += 1;
                    } else {
                        i += 4;
                    }
                    continue;
                }
                if e == 'x' {
                    i += 3;
                    continue;
                }
                if (e == 'c' || e == '0') && unicode {
                    force_bt = true;
                }
                if e == 'b' || e == 'B' {
                    if quantifier_end(&chars, i + 1).is_some() {
                        return Err("SyntaxError: nothing to repeat".to_string());
                    }
                    i += 2;
                    continue;
                }
                if unicode
                    && e != 'k'
                    && !e.is_ascii_digit()
                    && !matches!(
                        e,
                        'b' | 'B'
                            | 'c'
                            | 'd'
                            | 'D'
                            | 'f'
                            | 'n'
                            | 'r'
                            | 's'
                            | 'S'
                            | 't'
                            | 'v'
                            | 'w'
                            | 'W'
                            | '.'
                            | '\\'
                            | '|'
                            | '/'
                            | '?'
                            | '+'
                            | '*'
                            | '^'
                            | '$'
                            | '('
                            | ')'
                            | '['
                            | ']'
                            | '{'
                            | '}'
                    )
                {
                    return Err(format!("SyntaxError: invalid escape \\{e}"));
                }
                i += 1;
            }
            '[' => {
                i = validate_class_syntax(&chars, i, unicode, vflag)?;
            }
            ']' | '}' if unicode => {
                return Err("SyntaxError: lone quantifier bracket".to_string());
            }
            '{' if unicode => {
                if let Some(end) = quantifier_end(&chars, i) {
                    i = end;
                } else {
                    return Err("SyntaxError: lone quantifier bracket".to_string());
                }
            }
            '^' | '$' => {
                if quantifier_end(&chars, i + 1).is_some() {
                    return Err("SyntaxError: nothing to repeat".to_string());
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    Ok(force_bt)
}

/// Validate `\p{...}` / `\P{...}` escapes in a `u`/`v` pattern with the
/// ECMAScript alias rules and report whether the pattern needs the
/// backtracking engine (a property of strings, or a Unicode 17 property
/// the regex crate does not know).
fn validate_properties(pattern: &str, vflag: bool, icase: bool) -> Result<bool, String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    let mut force_bt = false;
    while i < chars.len() {
        if chars[i] != '\\' {
            i += 1;
            continue;
        }
        i += 1;
        let Some(&e) = chars.get(i) else {
            break;
        };
        // A lone surrogate escape (or surrogate pair) in u/v mode needs
        // the backtracking engine: the regex crate cannot express it.
        if e == 'u' {
            if chars.get(i + 1) == Some(&'{') {
                let mut j = i + 2;
                let mut v: u32 = 0;
                while j < chars.len() && chars[j].is_ascii_hexdigit() {
                    v = v
                        .saturating_mul(16)
                        .saturating_add(chars[j].to_digit(16).unwrap_or(0));
                    j += 1;
                }
                if (0xD800..=0xDFFF).contains(&v) {
                    force_bt = true;
                }
            } else if let Some(v) = hex4(&chars, i + 1)
                && (0xD800..=0xDFFF).contains(&v)
            {
                force_bt = true;
            }
            i += 1;
            continue;
        }
        if e != 'p' && e != 'P' {
            i += 1;
            continue;
        }
        let negated = e == 'P';
        i += 1;
        if chars.get(i) != Some(&'{') {
            return Err("SyntaxError: invalid property escape".to_string());
        }
        i += 1;
        let start = i;
        while i < chars.len() && chars[i] != '}' {
            i += 1;
        }
        if i >= chars.len() {
            return Err("SyntaxError: unterminated property escape".to_string());
        }
        let name: String = chars[start..i].iter().collect();
        i += 1;
        let Some(prop) = props::resolve(&name) else {
            return Err(format!(
                "SyntaxError: invalid property name \\{}{{{}}}",
                if negated { 'P' } else { 'p' },
                name
            ));
        };
        match prop {
            Property::CodePoint(_) => {
                // JS closes a negated property escape under `i` before
                // complementing in a way the regex crate does not model.
                if icase && negated {
                    force_bt = true;
                }
            }
            Property::Ranges(_) | Property::RangesWithSurrogates(_) => force_bt = true,
            Property::Strings(_) => {
                if negated {
                    return Err(format!(
                        "SyntaxError: properties of strings cannot be negated: \\P{{{name}}}"
                    ));
                }
                if !vflag {
                    return Err(format!(
                        "SyntaxError: property of strings requires the v flag: \\p{{{name}}}"
                    ));
                }
                force_bt = true;
            }
        }
    }
    Ok(force_bt)
}

/// Clamp quantifier bounds the regex crate cannot compile. Bounds above
/// the crate's expansion budget are treated as a CAP match (a documented
/// subset edge: only strings longer than CAP could tell the difference).
fn clamp_huge_quantifiers(pat: &str) -> String {
    const CAP: u128 = 50_000;
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_class = false;
    let cap_num = |s: &str| -> String {
        match s.parse::<u128>() {
            Ok(v) if v <= CAP => s.to_string(),
            _ => CAP.to_string(),
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            out.push(c);
            if let Some(&e) = chars.get(i + 1) {
                out.push(e);
                let mut j = i + 2;
                if matches!(e, 'u' | 'x' | 'p' | 'P') && chars.get(j) == Some(&'{') {
                    out.push('{');
                    j += 1;
                    while j < chars.len() {
                        out.push(chars[j]);
                        let done = chars[j] == '}';
                        j += 1;
                        if done {
                            break;
                        }
                    }
                }
                i = j;
            } else {
                i += 1;
            }
            continue;
        }
        if c == '[' && !in_class {
            in_class = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ']' && in_class {
            in_class = false;
            out.push(c);
            i += 1;
            continue;
        }
        if !in_class && c == '{' {
            let mut j = i + 1;
            let mut min_s = String::new();
            while j < chars.len() && chars[j].is_ascii_digit() {
                min_s.push(chars[j]);
                j += 1;
            }
            if !min_s.is_empty() {
                let mut max_s = String::new();
                let mut comma = false;
                if chars.get(j) == Some(&',') {
                    comma = true;
                    j += 1;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        max_s.push(chars[j]);
                        j += 1;
                    }
                }
                if chars.get(j) == Some(&'}') {
                    let min_v = min_s.parse::<u128>().ok();
                    let max_v = if max_s.is_empty() {
                        if comma { None } else { min_v }
                    } else {
                        max_s.parse::<u128>().ok()
                    };
                    let over = min_v.is_none_or(|v| v > CAP) || max_v.is_some_and(|v| v > CAP);
                    let ordered = match (min_s.parse::<u128>().ok(), max_s.parse::<u128>().ok()) {
                        (Some(a), Some(b)) => b >= a,
                        _ => true,
                    };
                    if over && ordered {
                        out.push('{');
                        out.push_str(&cap_num(&min_s));
                        if comma {
                            out.push(',');
                            if !max_s.is_empty() {
                                out.push_str(&cap_num(&max_s));
                            }
                        }
                        out.push('}');
                        i = j + 1;
                        continue;
                    }
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Compile a JS regex (subset) via the regex crate. Non-`u`/`v`
/// patterns are translated to run over a UTF-16 code-unit view;
/// `u`/`v` patterns keep scalar semantics. Patterns with lookaround or
/// backreferences go to the bounded backtracking engine instead.
pub fn compile(pattern: &str, flags: &str) -> Result<JsRegex, String> {
    let flags = normalize_flags(flags)?;
    let unicode = flags.contains('u') || flags.contains('v');
    let pattern = decode_pattern(pattern);
    let chars: Vec<char> = pattern.chars().collect();
    let (ncap, names) = prescan_groups(&chars);
    let named = names.iter().any(|n| n.is_some());
    let dup: Vec<String> = {
        let mut d = Vec::new();
        for n in names.iter().flatten() {
            if !d.contains(n) && names.iter().flatten().filter(|m| *m == n).count() > 1 {
                d.push(n.clone());
            }
        }
        d
    };
    if !dup.is_empty() && !duplicate_names_valid(&chars) {
        return Err("SyntaxError: duplicate capture group name".to_string());
    }
    let prop_force_bt = if unicode {
        validate_properties(&pattern, flags.contains('v'), flags.contains('i'))?
    } else {
        false
    };
    let syntax_force_bt = validate_regex_syntax(&pattern, unicode, flags.contains('v'))?;
    let empty_v_class = flags.contains('v') && has_empty_v_class(&chars);
    if bt_needed(&chars, ncap, named)
        || has_repeated_captures(&chars)
        || group_name_has_escape(&chars)
        || prop_force_bt
        || syntax_force_bt
        || empty_v_class
    {
        let mut p = BtParser {
            chars: &chars,
            i: 0,
            unicode,
            vflag: flags.contains('v'),
            icase: flags.contains('i'),
            dot_all: flags.contains('s'),
            multiline: flags.contains('m'),
            total_groups: ncap,
            next_group: 1, // group 0 is the whole match
            names,
            subs: Vec::new(),
            next_scratch: 0,
            depth: 0,
        };
        let ast = p.parse()?;
        let base = 2 * p.names.len();
        let mut next = p.next_scratch;
        let insts = bt_compile_main(&ast, base, &mut next);
        let slots = base + next;
        let names = std::mem::take(&mut p.names);
        let prog = BtProgram {
            insts,
            subs: p.subs,
            ngroups: names.len(),
            slots,
        };
        return Ok(JsRegex {
            // Unused placeholder: every method dispatches on `bt`.
            inner: regex::Regex::new("a^").map_err(|e| e.to_string())?,
            bt: Some(prog),
            bt_source: None,
            bt_fallback: RefCell::new(None),
            code_units: !unicode,
            marks_start: false,
            marks_end: false,
            names,
        });
    }
    let mut pat = String::new();
    // Non-`u` `i` folds only within ASCII / same-script non-ASCII
    // pairs; the code-unit translator closes ASCII case itself so the
    // regex crate's Unicode folding (Kelvin sign, long s) cannot leak.
    if flags.contains('i') && unicode {
        pat.push_str("(?i)");
    }
    if flags.contains('m') && unicode {
        pat.push_str("(?m)");
    }
    if flags.contains('s') && unicode {
        pat.push_str("(?s)");
    }
    let mut marks_start = false;
    let mut marks_end = false;
    if unicode {
        pat.push_str(&pattern);
        // JS \\uD800-\\uDFFF escapes (UTF-16 code units) have no
        // Rust-regex scalar equivalent; degrade to U+FFFD
        // (documented subset — lone surrogates are unrepresentable
        // in our Rust-string values anyway).
        {
            let bytes: Vec<char> = pat.chars().collect();
            let mut out = String::new();
            let mut i = 0;
            while i < bytes.len() {
                if i + 5 < bytes.len()
                    && bytes[i] == '\\'
                    && bytes[i + 1] == 'u'
                    && bytes[i + 2].is_ascii_hexdigit()
                    && bytes[i + 3].is_ascii_hexdigit()
                    && bytes[i + 4].is_ascii_hexdigit()
                    && bytes[i + 5].is_ascii_hexdigit()
                {
                    let hex: String = bytes[i + 2..i + 6].iter().collect();
                    let v = u32::from_str_radix(&hex, 16).unwrap_or(0);
                    if (0xD800..=0xDFFF).contains(&v) {
                        out.push_str("\\u{FFFD}");
                        i += 6;
                        continue;
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            pat = out;
        }
        pat = rewrite_unicode_classes(&pat);
        // Batch HK: JS character classes treat `[` as a literal
        // and a leading `]` as a literal; the regex crate opens a
        // nested set on `[` and rejects the empty class. Escape
        // unescaped `[` inside classes and a leading `]`. In v mode
        // `[` really does open a nested class, so track depth instead.
        {
            let vflag = flags.contains('v');
            let chars: Vec<char> = pat.chars().collect();
            let mut fixed = String::new();
            let mut depth: usize = 0;
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    fixed.push(c);
                    if i + 1 < chars.len() {
                        fixed.push(chars[i + 1]);
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if c == '[' {
                    if depth == 0 {
                        // v-flag `\q{...}` string disjunction: a class
                        // made only of `\q` items is a set of strings,
                        // which the regex crate cannot express as a
                        // class; lower it to an alternation.
                        if vflag && let Some((mut alts, rest, next)) = v_class_strings(&chars, i) {
                            // A class set of strings matches the longest
                            // string that fits, so try longer items first.
                            alts.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));
                            fixed.push_str("(?:");
                            for (k, a) in alts.iter().enumerate() {
                                if k > 0 {
                                    fixed.push('|');
                                }
                                fixed.push_str(&regex::escape(a));
                            }
                            if !rest.is_empty() {
                                fixed.push('|');
                                fixed.push('[');
                                fixed.push_str(&rest);
                                fixed.push(']');
                            }
                            fixed.push(')');
                            i = next;
                            continue;
                        }
                        depth = 1;
                        fixed.push(c);
                        i += 1;
                        // Optional negation, then a leading `]` is a
                        // literal member in JS (invalid in v mode).
                        if i < chars.len() && chars[i] == '^' {
                            fixed.push('^');
                            i += 1;
                        }
                        if i < chars.len() && chars[i] == ']' && !vflag {
                            fixed.push_str("\\]");
                            i += 1;
                        }
                    } else if vflag {
                        depth += 1;
                        fixed.push(c);
                        i += 1;
                    } else {
                        fixed.push_str("\\[");
                        i += 1;
                    }
                    continue;
                }
                if depth > 0 && c == ']' {
                    depth -= 1;
                }
                fixed.push(c);
                i += 1;
            }
            pat = fixed;
        }
    } else {
        let (translated, ms, me) = translate_code_unit_pattern(
            &pattern,
            flags.contains('m'),
            flags.contains('s'),
            flags.contains('i'),
        );
        pat.push_str(&translated);
        marks_start = ms;
        marks_end = me;
    }
    if !dup.is_empty() {
        pat = rename_duplicate_groups(&pat, &dup);
    }
    pat = clamp_huge_quantifiers(&pat);
    let inner = regex::Regex::new(&pat).map_err(|e| format!("SyntaxError: invalid regex: {e}"))?;
    let names = if dup.is_empty() {
        inner
            .capture_names()
            .map(|n| n.map(str::to_string))
            .collect()
    } else {
        names
    };
    Ok(JsRegex {
        inner,
        bt: None,
        bt_source: unicode.then(|| BtSource {
            chars: chars.clone(),
            unicode,
            vflag: flags.contains('v'),
            icase: flags.contains('i'),
            dot_all: flags.contains('s'),
            multiline: flags.contains('m'),
            total_groups: ncap,
            names: names.clone(),
        }),
        bt_fallback: RefCell::new(None),
        code_units: !unicode,
        marks_start,
        marks_end,
        names,
    })
}

/// JS replacement $-expansion for one regex match
/// (Batch NP): $$, $&, $n/$nn, $`, $', $<name>.
/// Unknown $-sequences stay literal, as in JS.
pub fn expand_replacement(
    re: &JsRegex,
    tmpl: &str,
    caps: &JsCaptures,
    s: &str,
    m_start: usize,
    m_end: usize,
) -> Result<String, String> {
    let mut out = String::new();
    let mut it = tmpl.chars().peekable();
    while let Some(c) = it.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('$') => out.push('$'),
            Some('&') => out.push_str(caps.get(0).unwrap_or("")),
            Some('`') => out.push_str(&unit_slice(s, 0, m_start)),
            Some('\'') => out.push_str(&unit_slice(s, m_end, utf16_len(s))),
            Some(d) if d.is_ascii_digit() => {
                // Batch NP fix: $n with n <= group count expands
                // to the group (empty when unmatched); only
                // out-of-range references stay literal.
                let ngroups = caps.len() - 1;
                let mut idx = (d as u32 - '0' as u32) as usize;
                if let Some(&n2) = it.peek()
                    && n2.is_ascii_digit()
                {
                    let two = idx * 10 + (n2 as u32 - '0' as u32) as usize;
                    if two >= 1 && two <= ngroups {
                        idx = two;
                        it.next();
                    }
                }
                if idx == 0 {
                    // JS has no $0: a leading zero stays literal (but
                    // $01 still selects group 1 via the two-digit path).
                    out.push('$');
                    out.push(d);
                } else if idx <= ngroups {
                    out.push_str(caps.get(idx).unwrap_or(""));
                } else {
                    out.push('$');
                    out.push(d);
                }
            }
            Some('<') => {
                let mut name = String::new();
                let mut closed = false;
                for c2 in it.by_ref() {
                    if c2 == '>' {
                        closed = true;
                        break;
                    }
                    name.push(c2);
                }
                if closed {
                    // The groups object exists whenever the pattern has
                    // any named group: a name that is unknown or did not
                    // participate then substitutes empty. With no named
                    // groups at all, $<name> stays literal (Node).
                    if re.has_named_groups() {
                        let hit = re
                            .names
                            .iter()
                            .enumerate()
                            .filter(|(_, n)| n.as_deref() == Some(name.as_str()))
                            .find_map(|(i, _)| caps.get(i));
                        out.push_str(hit.unwrap_or(""));
                    } else {
                        out.push_str("$<");
                        out.push_str(&name);
                        out.push('>');
                    }
                } else {
                    out.push_str("$<");
                    out.push_str(&name);
                }
            }
            Some(other) => {
                out.push('$');
                out.push(other);
            }
            None => out.push('$'),
        }
    }
    Ok(out)
}

/// Named captures of a match: (group name, matched text or None), or
/// none when the pattern declares no named groups.
pub type NamedGroups = Option<Vec<(String, Option<String>)>>;

/// Named captures of the match result in `capture_names` order, or
/// none when the pattern has no named groups (JS `groups` is then
/// undefined).
pub fn named_groups(re: &JsRegex, caps: &JsCaptures) -> NamedGroups {
    let mut named: Vec<(String, Option<String>)> = Vec::new();
    for (i, n) in re.names.iter().enumerate().skip(1) {
        let Some(name) = n else { continue };
        let Some(entry) = named.iter_mut().find(|(k, _)| k == name) else {
            named.push((name.clone(), caps.get(i).map(str::to_string)));
            continue;
        };
        if entry.1.is_none() {
            entry.1 = caps.get(i).map(str::to_string);
        }
    }
    if named.is_empty() { None } else { Some(named) }
}

/// Collect captures for String.replace, honoring JS matching
/// state: sticky anchors every attempt at the cursor, global
/// keeps scanning, plain does one match at 0. Returns the
/// captures and the post-match lastIndex (UTF-16 units).
pub fn collect_caps(
    re: &JsRegex,
    subject: &str,
    flags: &str,
    start_at: usize,
) -> (Vec<JsCaptures>, usize) {
    let sticky = flags.contains('y');
    let global = flags.contains('g');
    let unicode = re.is_unicode();
    let total = utf16_len(subject);
    let mut out: Vec<JsCaptures> = Vec::new();
    let mut pos = start_at.min(total);
    if unicode {
        pos = align_start_unit(subject, pos, true);
    }
    loop {
        if pos > total {
            break;
        }
        match re.captures_at(subject, pos) {
            Some(c) => {
                let (s, e) = c.span(0).unwrap();
                if sticky && s != pos {
                    return (out, 0);
                }
                out.push(c);
                pos = e;
                if !global {
                    return (out, pos);
                }
                if s == e {
                    pos = advance_unit(subject, pos, unicode);
                }
            }
            None => return (out, 0),
        }
    }
    (out, pos)
}

/// exec/test/match core (Batch FT): subject coerced via
/// display for scalars; global exec/match returns all full
/// matches for String.match, first-match captures for exec.
pub fn exec_value(
    pattern: &str,
    flags: &str,
    subject: &str,
    global: bool,
    start_at: usize,
    exec_mode: bool,
) -> Result<(Value, usize), String> {
    exec_value_with_groups(pattern, flags, subject, global, start_at, exec_mode)
        .map(|(v, next, _)| (v, next))
}

/// Like `exec_value`, but also reports the named capture groups so a
/// VM can build the `groups` object (it needs the VM's shape table).
pub fn exec_value_with_groups(
    pattern: &str,
    flags: &str,
    subject: &str,
    global: bool,
    start_at: usize,
    exec_mode: bool,
) -> Result<(Value, usize, NamedGroups), String> {
    let (v, next, named, _, _) =
        exec_value_with_groups_full(pattern, flags, subject, global, start_at, exec_mode)?;
    Ok((v, next, named))
}

/// Full exec result: match value (`indices` attached when the `d`
/// flag is set, with the named `indices.groups` entry left for the VM),
/// next lastIndex, named strings, capture spans and capture names.
pub type ExecFull = (
    Value,
    usize,
    NamedGroups,
    Vec<Option<(usize, usize)>>,
    Vec<Option<String>>,
);

pub fn exec_value_with_groups_full(
    pattern: &str,
    flags: &str,
    subject: &str,
    global: bool,
    start_at: usize,
    exec_mode: bool,
) -> Result<ExecFull, String> {
    let re = compile(pattern, flags)?;
    // lastIndex only participates for global/sticky regexes;
    // a plain /a/ starts at 0 no matter what lastIndex holds.
    let anchored = flags.contains('g') || flags.contains('y');
    let start_at = if anchored { start_at } else { 0 };
    let start_at = align_start_unit(subject, start_at, re.is_unicode());
    let total = utf16_len(subject);
    if global && !exec_mode {
        let mut all: Vec<Value> = Vec::new();
        if flags.contains('y') {
            // Sticky: matches must start exactly at the cursor.
            let mut pos = start_at.min(total);
            while pos <= total {
                match re.captures_at(subject, pos) {
                    Some(c) => {
                        let (s, e) = c.span(0).unwrap();
                        if s != pos {
                            break;
                        }
                        all.push(Value::Str(c.get(0).unwrap_or("").to_string()));
                        pos = e;
                        if s == e {
                            pos = advance_unit(subject, pos, re.is_unicode());
                        }
                    }
                    None => break,
                }
            }
        } else {
            all = re
                .find_iter(subject)
                .into_iter()
                .map(|c| Value::Str(c.get(0).unwrap_or("").to_string()))
                .collect();
        }
        if all.is_empty() {
            return Ok((Value::Null, 0, None, Vec::new(), Vec::new()));
        }
        return Ok((
            Value::Arr(Rc::new(RefCell::new(ArrVal::new(all)))),
            0,
            None,
            Vec::new(),
            Vec::new(),
        ));
    }
    // A lastIndex past the end means no match (RegExpBuiltinExec resets
    // lastIndex and returns null); clamping would re-match the empty tail.
    if start_at > total {
        return Ok((Value::Null, 0, None, Vec::new(), Vec::new()));
    }
    match re.captures_at(subject, start_at) {
        None => Ok((Value::Null, 0, None, Vec::new(), Vec::new())),
        Some(caps) => {
            let (start, end) = caps.span(0).unwrap();
            // Sticky is an anchored match: a hit later in the
            // subject means failure at this lastIndex.
            if flags.contains('y') && start != start_at {
                return Ok((Value::Null, 0, None, Vec::new(), Vec::new()));
            }
            let mut elems: Vec<Value> = Vec::new();
            let mut spans: Vec<Option<(usize, usize)>> = Vec::new();
            for i in 0..caps.len() {
                match caps.get(i) {
                    Some(m) => elems.push(Value::Str(m.to_string())),
                    None => elems.push(Value::Void),
                }
                spans.push(caps.span(i));
            }
            let mut av = ArrVal::new(elems);
            // `match.index` is a UTF-16 code-unit offset (Node); the
            // shared engine already reports unit spans.
            av.set_prop("index", Value::Num(start as f64));
            av.set_prop("input", Value::Str(subject.to_string()));
            let groups = named_groups(&re, &caps);
            av.set_prop("groups", Value::Void);
            if flags.contains('d') {
                let idx_elems: Vec<Value> = spans
                    .iter()
                    .map(|span| match span {
                        Some((s, e)) => Value::Arr(Rc::new(RefCell::new(ArrVal::new(vec![
                            Value::Num(*s as f64),
                            Value::Num(*e as f64),
                        ])))),
                        None => Value::Void,
                    })
                    .collect();
                let mut iav = ArrVal::new(idx_elems);
                iav.set_prop("groups", Value::Void);
                av.set_prop("indices", Value::Arr(Rc::new(RefCell::new(iav))));
            }
            let next = if anchored { end } else { start_at };
            let names = re.names.clone();
            Ok((
                Value::Arr(Rc::new(RefCell::new(av))),
                next,
                groups,
                spans,
                names,
            ))
        }
    }
}

/// `String.prototype.split(RegExp)` (ECMA-262 22.2.5.11):
/// sticky scan from the cursor, segments between matches,
/// capture groups spliced in (undefined for non-participating
/// groups), ToUint32 limit.
pub fn split_value(
    pattern: &str,
    flags: &str,
    subject: &str,
    limit: usize,
) -> Result<Vec<Value>, String> {
    let re = compile(pattern, flags)?;
    let unicode = re.is_unicode();
    let mut out: Vec<Value> = Vec::new();
    if limit == 0 {
        return Ok(out);
    }
    let size = utf16_len(subject);
    if size == 0 {
        // Spec step 11: an empty subject is [] iff the regex
        // matches it, else [""].
        let matched = re
            .captures_at(subject, 0)
            .is_some_and(|c| c.span(0).is_some_and(|(s, _)| s == 0));
        if !matched {
            out.push(Value::Str(String::new()));
        }
        return Ok(out);
    }
    let mut p = 0usize;
    let mut q = 0usize;
    while q < size {
        // Sticky exec at q: a hit later in the subject is a miss.
        let caps = match re.captures_at(subject, q) {
            Some(c) if c.span(0).is_some_and(|(s, _)| s == q) => c,
            _ => {
                q = advance_unit(subject, q, unicode);
                continue;
            }
        };
        let (ms, me) = caps.span(0).unwrap();
        let e = me.min(size);
        if e == p {
            // Empty match at the cursor: advance.
            q = advance_unit(subject, q, unicode);
            continue;
        }
        out.push(Value::Str(unit_slice(subject, p, ms)));
        if out.len() == limit {
            return Ok(out);
        }
        p = e;
        for i in 1..caps.len() {
            out.push(match caps.get(i) {
                Some(g) => Value::Str(g.to_string()),
                None => Value::Void,
            });
            if out.len() == limit {
                return Ok(out);
            }
        }
        q = p;
    }
    out.push(Value::Str(unit_slice(subject, p, size)));
    Ok(out)
}

// ---------- plain-Rust host surface (compiled backends) ----------

/// First match with its capture groups (None = non-participating)
/// and start index.
#[derive(Debug, Clone, PartialEq)]
pub struct HostMatch {
    pub groups: Vec<Option<String>>,
    pub index: usize,
    /// End of the full match (lastIndex after a successful g/y op).
    pub end: usize,
}

/// RegExpBuiltinExec start: negative lastIndex clamps to 0; a lastIndex
/// past the end is rejected by the callers (not clamped to the tail,
/// which would let an empty match slip through).
fn checked_start(subject: &str, start: i64) -> Option<usize> {
    let total = utf16_len(subject) as i64;
    if start > total {
        None
    } else if start <= 0 {
        Some(0)
    } else {
        Some(start as usize)
    }
}

/// `RegExp.prototype.test` honoring lastIndex for global/sticky
/// regexes: returns (matched, next lastIndex). A non-anchored regex
/// ignores lastIndex and leaves it untouched.
pub fn test_at(
    pattern: &str,
    flags: &str,
    subject: &str,
    start: i64,
) -> Result<(bool, i64), String> {
    let re = compile(pattern, flags)?;
    let anchored = flags.contains('g') || flags.contains('y');
    if !anchored {
        return Ok((re.is_match(subject), start));
    }
    let Some(st) = checked_start(subject, start) else {
        return Ok((false, 0));
    };
    let st = align_start_unit(subject, st, re.is_unicode());
    match re.captures_at(subject, st) {
        Some(c) => {
            let (s, e) = c.span(0).unwrap();
            if flags.contains('y') && s != st {
                return Ok((false, 0));
            }
            Ok((true, e as i64))
        }
        None => Ok((false, 0)),
    }
}

/// `RegExp.prototype.exec` honoring lastIndex for global/sticky
/// regexes: returns (match, next lastIndex).
pub fn exec_at(
    pattern: &str,
    flags: &str,
    subject: &str,
    start: i64,
) -> Result<(Option<HostMatch>, i64), String> {
    let re = compile(pattern, flags)?;
    let anchored = flags.contains('g') || flags.contains('y');
    let st = if anchored {
        match checked_start(subject, start) {
            Some(st) => align_start_unit(subject, st, re.is_unicode()),
            None => return Ok((None, 0)),
        }
    } else {
        0
    };
    match re.captures_at(subject, st) {
        None => Ok((None, if anchored { 0 } else { start })),
        Some(caps) => {
            let (s, e) = caps.span(0).unwrap();
            if flags.contains('y') && s != st {
                return Ok((None, 0));
            }
            let hm = HostMatch {
                groups: (0..caps.len())
                    .map(|i| caps.get(i).map(str::to_string))
                    .collect(),
                index: s,
                end: e,
            };
            Ok((Some(hm), if anchored { e as i64 } else { start }))
        }
    }
}

pub fn host_test(pattern: &str, flags: &str, subject: &str) -> Result<bool, String> {
    let re = compile(pattern, flags)?;
    Ok(re.is_match(subject))
}

pub fn host_exec(pattern: &str, flags: &str, subject: &str) -> Result<Option<HostMatch>, String> {
    let re = compile(pattern, flags)?;
    Ok(re.captures_at(subject, 0).map(|caps| HostMatch {
        groups: (0..caps.len())
            .map(|i| caps.get(i).map(str::to_string))
            .collect(),
        index: caps.span(0).map(|(s, _)| s).unwrap_or(0),
        end: caps.span(0).map(|(_, e)| e).unwrap_or(0),
    }))
}

/// String.match with a global regex: every full match. The
/// non-global case is exec-shaped, so callers reuse `host_exec`.
pub fn host_match(pattern: &str, flags: &str, subject: &str) -> Result<Vec<String>, String> {
    let re = compile(pattern, flags)?;
    Ok(re
        .find_iter(subject)
        .into_iter()
        .map(|c| c.get(0).unwrap_or("").to_string())
        .collect())
}

pub fn host_search(pattern: &str, flags: &str, subject: &str) -> Result<i64, String> {
    let re = compile(pattern, flags)?;
    Ok(re
        .captures_at(subject, 0)
        .and_then(|c| c.span(0))
        .map(|(s, _)| s as i64)
        .unwrap_or(-1))
}

pub fn host_split(
    pattern: &str,
    flags: &str,
    subject: &str,
    limit: i64,
) -> Result<Vec<Option<String>>, String> {
    let limit = if limit < 0 {
        usize::MAX
    } else {
        limit as usize
    };
    Ok(split_value(pattern, flags, subject, limit)?
        .into_iter()
        .map(|v| match v {
            Value::Str(s) => Some(s),
            _ => None,
        })
        .collect())
}

pub fn host_replace(
    pattern: &str,
    flags: &str,
    subject: &str,
    replacement: &str,
    global: bool,
) -> Result<String, String> {
    let re = compile(pattern, flags)?;
    let flags_for_state = if global {
        let mut f = flags.to_string();
        if !f.contains('g') {
            f.push('g');
        }
        f
    } else {
        flags.to_string()
    };
    let (caps, _) = collect_caps(&re, subject, &flags_for_state, 0);
    let mut out = String::new();
    let mut last = 0usize;
    for c in caps {
        let (ms, me) = c.span(0).unwrap();
        out.push_str(&unit_slice(subject, last, ms));
        out.push_str(&expand_replacement(&re, replacement, &c, subject, ms, me)?);
        last = me;
    }
    out.push_str(&unit_slice(subject, last, utf16_len(subject)));
    Ok(out)
}

// ---------- bounded backtracking engine ----------

// The `regex` crate has no lookaround and no backreferences, so a
// pattern that uses them is matched by a small depth-first
// backtracking VM instead. It runs over the same symbol space as the
// fast path (UTF-16 code units by default, Unicode scalar values under
// `u`/`v`) and gives JS's leftmost-first alternation and greedy/lazy
// order directly. Everything without those constructs keeps using the
// `regex` crate.
//
// The engine is bounded, never unbounded: one match attempt may run at
// most `BT_STEP_BUDGET` instructions and a bounded repeat may expand
// at most `BT_MAX_REPEAT` copies. Past either bound the attempt
// reports no match (the bound is a recorded subset edge, not a hang).

const BT_STEP_BUDGET: usize = 1_000_000;
const BT_MAX_REPEAT: u32 = 100_000;
/// Maximum group/class nesting accepted by the backtracking parser and
/// the duplicate-name prescan. Deeper patterns return a SyntaxError
/// instead of recursing until the native stack overflows.
const MAX_REGEX_NESTING: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq)]
enum BtLook {
    Ahead,
    AheadNot,
    Behind,
    BehindNot,
}

#[derive(Debug, Clone, Copy)]
enum BtAssertKind {
    Start,
    End,
    Word,
    NotWord,
}

/// An anchor plus the flag state where it appeared (inline `(?m)` can
/// change it mid-pattern).
#[derive(Debug, Clone, Copy)]
struct BtAssert {
    kind: BtAssertKind,
    multiline: bool,
    unicode: bool,
    icase: bool,
}

/// Membership predicate of a v-mode class set expression (nested
/// classes, `&&`, `--`, negation) over code points.
#[derive(Debug, Clone)]
enum ClassExpr {
    Ranges(Vec<(u32, u32)>),
    /// Property escape as (negated, `^\p{Name}$`, positive membership
    /// of a lone surrogate code point).
    Prop(bool, regex::Regex, bool),
    Or(Box<ClassExpr>, Box<ClassExpr>),
    And(Box<ClassExpr>, Box<ClassExpr>),
    Sub(Box<ClassExpr>, Box<ClassExpr>),
    Not(Box<ClassExpr>),
}

impl ClassExpr {
    fn contains(&self, c: u32) -> bool {
        match self {
            ClassExpr::Ranges(r) => r.iter().any(|&(a, b)| a <= c && c <= b),
            ClassExpr::Prop(neg, re, surrogate) => match char::from_u32(c) {
                Some(ch) => {
                    let mut buf = [0u8; 4];
                    re.is_match(ch.encode_utf8(&mut buf)) != *neg
                }
                None => *surrogate != *neg,
            },
            ClassExpr::Or(a, b) => a.contains(c) || b.contains(c),
            ClassExpr::And(a, b) => a.contains(c) && b.contains(c),
            ClassExpr::Sub(a, b) => a.contains(c) && !b.contains(c),
            ClassExpr::Not(a) => !a.contains(c),
        }
    }
}

/// Convert a parsed class (plain union or already an expression) into
/// a membership expression, folding its negation.
fn class_expr_of(c: BtClass) -> ClassExpr {
    if let Some(e) = c.expr {
        return *e;
    }
    let mut e = ClassExpr::Ranges(c.ranges.clone());
    for (neg, re, surrogate) in &c.props {
        e = ClassExpr::Or(
            Box::new(e),
            Box::new(ClassExpr::Prop(*neg, re.clone(), *surrogate)),
        );
    }
    if c.negated {
        ClassExpr::Not(Box::new(e))
    } else {
        e
    }
}

/// Expand property-of-strings tables into raw sequences. The generated
/// Basic_Emoji table compacts runs of single-code-point entries into one
/// string; those entries split back into one sequence per code point
/// (actual Basic_Emoji presentation sequences all carry U+FE0F).
fn push_property_strings(tables: &'static [&'static [&'static str]], out: &mut Vec<Vec<u32>>) {
    for table in tables.iter() {
        let basic = props::is_basic_emoji_table(table);
        for seq in table.iter() {
            if basic && !seq.contains('\u{FE0F}') && seq.chars().count() > 1 {
                for ch in seq.chars() {
                    out.push(vec![ch as u32]);
                }
            } else {
                out.push(seq.chars().map(|c| c as u32).collect());
            }
        }
    }
}

/// A v-mode class set: the union of a single-code-point predicate and
/// a set of string alternatives. Single-code-point strings join the
/// character predicate so `\q{a}` and `[a]` are the same set element.
#[derive(Debug, Clone)]
struct VSet {
    chars: ClassExpr,
    strings: Vec<Vec<u32>>,
}

fn vseq_key(seq: &[u32], icase: bool, unicode: bool) -> Vec<u32> {
    if !icase {
        return seq.to_vec();
    }
    seq.iter()
        .map(|&c| match char::from_u32(c) {
            Some(ch) => bt_fold(ch, unicode) as u32,
            None => c,
        })
        .collect()
}

impl VSet {
    fn empty() -> Self {
        Self {
            chars: ClassExpr::Ranges(Vec::new()),
            strings: Vec::new(),
        }
    }

    fn add_char(&mut self, c: u32) {
        self.chars = ClassExpr::Or(
            Box::new(std::mem::replace(
                &mut self.chars,
                ClassExpr::Ranges(Vec::new()),
            )),
            Box::new(ClassExpr::Ranges(vec![(c, c)])),
        );
    }

    fn add_range(&mut self, a: u32, b: u32) {
        self.chars = ClassExpr::Or(
            Box::new(std::mem::replace(
                &mut self.chars,
                ClassExpr::Ranges(Vec::new()),
            )),
            Box::new(ClassExpr::Ranges(vec![(a, b)])),
        );
    }

    fn add_string(&mut self, seq: Vec<u32>) {
        if seq.len() == 1 {
            self.add_char(seq[0]);
        } else {
            self.strings.push(seq);
        }
    }

    fn from_class(cl: BtClass) -> Self {
        let mut strings = cl.raw_seqs.clone();
        for tables in &cl.seqs {
            push_property_strings(tables, &mut strings);
        }
        let chars = class_expr_of(cl);
        let mut out = Self {
            chars,
            strings: Vec::new(),
        };
        for seq in strings {
            out.add_string(seq);
        }
        out
    }

    fn v_union(mut self, other: Self) -> Self {
        self.chars = ClassExpr::Or(Box::new(self.chars), Box::new(other.chars));
        self.strings.extend(other.strings);
        self
    }

    fn v_and(self, other: Self, icase: bool, unicode: bool) -> Self {
        let right: std::collections::HashSet<Vec<u32>> = other
            .strings
            .iter()
            .map(|s| vseq_key(s, icase, unicode))
            .collect();
        let strings = self
            .strings
            .into_iter()
            .filter(|s| right.contains(&vseq_key(s, icase, unicode)))
            .collect();
        Self {
            chars: ClassExpr::And(Box::new(self.chars), Box::new(other.chars)),
            strings,
        }
    }

    fn v_sub(self, other: Self, icase: bool, unicode: bool) -> Self {
        let right: std::collections::HashSet<Vec<u32>> = other
            .strings
            .iter()
            .map(|s| vseq_key(s, icase, unicode))
            .collect();
        let strings = self
            .strings
            .into_iter()
            .filter(|s| !right.contains(&vseq_key(s, icase, unicode)))
            .collect();
        Self {
            chars: ClassExpr::Sub(Box::new(self.chars), Box::new(other.chars)),
            strings,
        }
    }
}

/// A JS character class in the engine's symbol space: a union of code
/// point ranges and property escapes, optionally negated, or a full
/// predicate expression for v-mode set notation. A v-mode class may
/// also contain properties of strings (emoji sequences); those are
/// matched as multi-symbol alternatives.
#[derive(Debug, Clone)]
struct BtClass {
    negated: bool,
    ranges: Vec<(u32, u32)>,
    /// Property escapes as (negated, `^\p{Name}$`, positive membership
    /// of a lone surrogate code point).
    props: Vec<(bool, regex::Regex, bool)>,
    /// Properties of strings: lists of sequence tables.
    seqs: Vec<&'static [&'static [&'static str]]>,
    /// v-mode `\q{...}` string alternatives as symbol sequences.
    raw_seqs: Vec<Vec<u32>>,
    /// v-mode set expression; when present it is the membership
    /// predicate (and `negated` is already folded in).
    expr: Option<Box<ClassExpr>>,
}

impl BtClass {
    fn empty() -> Self {
        Self {
            negated: false,
            ranges: Vec::new(),
            props: Vec::new(),
            seqs: Vec::new(),
            raw_seqs: Vec::new(),
            expr: None,
        }
    }

    fn raw_contains(&self, c: u32) -> bool {
        if let Some(e) = &self.expr {
            return e.contains(c);
        }
        if self.ranges.iter().any(|&(a, b)| a <= c && c <= b) {
            return true;
        }
        let Some(ch) = char::from_u32(c) else {
            return self.props.iter().any(|(neg, _, surf)| *surf != *neg);
        };
        let mut buf = [0u8; 4];
        let s: &str = ch.encode_utf8(&mut buf);
        self.props.iter().any(|(neg, re, _)| re.is_match(s) != *neg)
    }

    /// Longest property-of-strings sequence matching at `pos` (or
    /// ending at `pos` in reverse). Returns the far end of the span.
    fn seq_end(&self, syms: &[u32], pos: usize, rev: bool) -> Option<usize> {
        let mut best: Option<usize> = None;
        for tables in &self.seqs {
            for table in tables.iter() {
                for seq in table.iter() {
                    let len = seq.chars().count();
                    if len == 0 {
                        continue;
                    }
                    let eq = if rev {
                        pos >= len
                            && seq
                                .chars()
                                .map(|c| c as u32)
                                .eq(syms[pos - len..pos].iter().copied())
                    } else {
                        pos + len <= syms.len()
                            && seq
                                .chars()
                                .map(|c| c as u32)
                                .eq(syms[pos..pos + len].iter().copied())
                    };
                    if !eq {
                        continue;
                    }
                    let far = if rev { pos - len } else { pos + len };
                    best = Some(match best {
                        Some(b) if rev => b.min(far),
                        Some(b) => b.max(far),
                        None => far,
                    });
                }
            }
        }
        for seq in &self.raw_seqs {
            let len = seq.len();
            if len == 0 {
                continue;
            }
            let eq = if rev {
                pos >= len && syms[pos - len..pos].iter().copied().eq(seq.iter().copied())
            } else {
                pos + len <= syms.len()
                    && syms[pos..pos + len].iter().copied().eq(seq.iter().copied())
            };
            if !eq {
                continue;
            }
            let far = if rev { pos - len } else { pos + len };
            best = Some(match best {
                Some(b) if rev => b.min(far),
                Some(b) => b.max(far),
                None => far,
            });
        }
        best
    }

    fn contains(&self, c: u32) -> bool {
        self.raw_contains(c) != self.negated
    }

    /// Membership under `i`: JS canonicalizes the input and tests the
    /// class, so any simple case variant that is a member counts.
    fn matches(&self, c: u32, case: BtCase) -> bool {
        if !case.icase {
            return self.contains(c);
        }
        // Case closure applies to the positive set; a negated class is
        // its complement, so `[^a]` with `i` rejects `A` as well.
        let in_set = bt_case_variants(c, case.unicode)
            .iter()
            .any(|&v| self.raw_contains(v));
        in_set != self.negated
    }
}

/// One-symbol or longer sequence match of a class atom. A class that
/// holds properties of strings prefers the longest matching string.
fn bt_class_atom_end(
    cl: &BtClass,
    case: BtCase,
    syms: &[u32],
    pos: usize,
    rev: bool,
) -> Option<usize> {
    let seq = cl.seq_end(syms, pos, rev);
    let single = if rev {
        pos.checked_sub(1).and_then(|p| {
            let c = *syms.get(p)?;
            cl.matches(c, case).then_some(p)
        })
    } else {
        syms.get(pos)
            .and_then(|&c| cl.matches(c, case).then_some(pos + 1))
    };
    match (seq, single) {
        (Some(a), Some(b)) => Some(if rev { a.min(b) } else { a.max(b) }),
        (a, b) => a.or(b),
    }
}

/// Case-folding mode attached to atoms and backreferences.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BtCase {
    icase: bool,
    unicode: bool,
}

#[derive(Debug, Clone)]
enum BtAtom {
    /// Literal symbol plus the case-matching mode.
    Lit(u32, BtCase),
    Class(BtClass, BtCase),
    Dot(bool),
}

#[derive(Debug, Clone)]
enum BtInst {
    Char(BtAtom),
    /// Reverse-direction atom (lookbehind sub-programs).
    CharRev(BtAtom),
    Split(usize, usize),
    Jmp(usize),
    Save(usize),
    /// Clear capture slots at the start of each repetition iteration.
    Clear(Vec<usize>),
    /// Fail when the current symbol position equals the saved one
    /// (a repetition iteration that consumed nothing).
    Progress(usize),
    Assert(BtAssert),
    Look {
        prog: usize,
        kind: BtLook,
    },
    Backref {
        groups: Vec<usize>,
        case: BtCase,
    },
    BackrefRev {
        groups: Vec<usize>,
        case: BtCase,
    },
    Match,
}

/// AST between parsing and instruction emission.
enum BtNode {
    Empty,
    Atom(BtAtom),
    Assert(BtAssert),
    Look {
        prog: usize,
        kind: BtLook,
    },
    Backref {
        groups: Vec<usize>,
        case: BtCase,
    },
    Seq(Vec<BtNode>),
    Alt(Vec<BtNode>),
    Group(Option<usize>, Box<BtNode>),
    Repeat {
        node: Box<BtNode>,
        min: u32,
        max: Option<u32>,
        greedy: bool,
    },
}

/// Captures while backtracking: slots hold symbol positions (start/end
/// pairs, group 0 is the whole match) and the journal records every
/// write so a failed branch is undone exactly.
struct BtCaps {
    slots: Vec<Option<usize>>,
    journal: Vec<(usize, Option<usize>)>,
}

impl BtCaps {
    fn new(ngroups: usize) -> Self {
        Self {
            slots: vec![None; 2 * ngroups],
            journal: Vec::new(),
        }
    }

    fn fork(&self) -> Self {
        Self {
            slots: self.slots.clone(),
            journal: Vec::new(),
        }
    }

    fn mark(&self) -> usize {
        self.journal.len()
    }

    fn save(&mut self, slot: usize, val: Option<usize>) {
        if slot < self.slots.len() {
            self.journal.push((slot, self.slots[slot]));
            self.slots[slot] = val;
        }
    }

    fn undo(&mut self, mark: usize) {
        while self.journal.len() > mark {
            if let Some((slot, old)) = self.journal.pop() {
                self.slots[slot] = old;
            }
        }
    }

    /// Keep the captures a successful assertion established.
    fn adopt(&mut self, other: &BtCaps) {
        for i in 0..self.slots.len() {
            if self.slots[i] != other.slots[i] {
                self.save(i, other.slots[i]);
            }
        }
    }
}

/// A compiled backtracking pattern: the main instruction list plus the
/// sub-programs of its lookaround assertions (flat, indexed by
/// `BtInst::Look`).
struct BtProgram {
    insts: Vec<BtInst>,
    subs: Vec<Vec<BtInst>>,
    ngroups: usize,
    /// Capture slots plus progress scratch slots (used by `Progress`).
    slots: usize,
}

// ---------- case folding and character predicates ----------

/// Unicode simple case folding, approximated: lowercase plus the few closure
/// points Rust's per-char mapping misses (long s, Kelvin sign, final
/// sigma).
fn bt_fold_u(c: char) -> char {
    match c {
        '\u{017F}' => 's',
        '\u{212A}' => 'k',
        '\u{03C2}' => '\u{03C3}',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Non-`u` JS Canonicalize: map to uppercase when that is a single
/// character, except a non-ASCII character whose uppercase is ASCII
/// (long s, Kelvin sign) stays itself.
fn bt_fold_ascii(c: char) -> char {
    let mut it = c.to_uppercase();
    let up = it.next().unwrap_or(c);
    if it.next().is_some() {
        return c;
    }
    if !c.is_ascii() && up.is_ascii() {
        c
    } else {
        up
    }
}

fn bt_fold(c: char, unicode: bool) -> char {
    if unicode {
        bt_fold_u(c)
    } else {
        bt_fold_ascii(c)
    }
}

fn bt_lit_eq(a: u32, b: u32, case: BtCase) -> bool {
    if a == b {
        return true;
    }
    if !case.icase {
        return false;
    }
    match (char::from_u32(a), char::from_u32(b)) {
        (Some(x), Some(y)) => bt_fold(x, case.unicode) == bt_fold(y, case.unicode),
        _ => false,
    }
}

fn bt_case_variants(c: u32, unicode: bool) -> [u32; 3] {
    let Some(ch) = char::from_u32(c) else {
        return [c, c, c];
    };
    if unicode {
        return [
            c,
            bt_fold_u(ch) as u32,
            ch.to_uppercase().next().unwrap_or(ch) as u32,
        ];
    }
    let mut lo_it = ch.to_lowercase();
    let lo = lo_it.next().unwrap_or(ch);
    let lo_ok = lo_it.next().is_none() && (ch.is_ascii() || !lo.is_ascii());
    let mut up_it = ch.to_uppercase();
    let up = up_it.next().unwrap_or(ch);
    let up_ok = up_it.next().is_none() && (ch.is_ascii() || !up.is_ascii());
    [
        c,
        if lo_ok { lo as u32 } else { c },
        if up_ok { up as u32 } else { c },
    ]
}

fn is_line_terminator_cp(c: u32) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// JS whitespace + line terminators (WhiteSpace and LineTerminator).
const JS_SPACE: &[(u32, u32)] = &[
    (0x09, 0x0D),
    (0x20, 0x20),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
    (0xFEFF, 0xFEFF),
];

/// `\w` membership: JS WordCharacters is ASCII [A-Za-z0-9_] in every
/// mode; under `i` canonicalization can widen it (Kelvin sign / long s
/// under `iu`), which `bt_is_word_at` handles.
fn bt_is_word(c: u32) -> bool {
    c == '_' as u32 || char::from_u32(c).is_some_and(|ch| ch.is_ascii_alphanumeric())
}

fn bt_is_word_at(c: u32, unicode: bool, icase: bool) -> bool {
    if bt_is_word(c) {
        return true;
    }
    if icase {
        return bt_case_variants(c, unicode).iter().any(|&v| bt_is_word(v));
    }
    false
}

fn bt_assert_ok(a: BtAssert, syms: &[u32], pos: usize) -> bool {
    match a.kind {
        BtAssertKind::Start => pos == 0 || (a.multiline && is_line_terminator_cp(syms[pos - 1])),
        BtAssertKind::End => pos == syms.len() || (a.multiline && is_line_terminator_cp(syms[pos])),
        BtAssertKind::Word | BtAssertKind::NotWord => {
            let before = pos > 0 && bt_is_word_at(syms[pos - 1], a.unicode, a.icase);
            let after = pos < syms.len() && bt_is_word_at(syms[pos], a.unicode, a.icase);
            let boundary = before != after;
            match a.kind {
                BtAssertKind::Word => boundary,
                _ => !boundary,
            }
        }
    }
}

/// The complement of `ranges` inside `0..=max`.
fn complement_ranges(ranges: &[(u32, u32)], max: u32) -> Vec<(u32, u32)> {
    let mut sorted: Vec<(u32, u32)> = ranges.to_vec();
    sorted.sort_unstable();
    let mut out = Vec::new();
    let mut next = 0u32;
    for (a, b) in sorted {
        if a > next {
            out.push((next, a - 1));
        }
        next = next.max(b.saturating_add(1));
    }
    if next <= max {
        out.push((next, max));
    }
    out
}

// ---------- pattern parser ----------

enum ClItem {
    Unit(u32),
    Set(BtClass),
    Dash,
}

/// Parses a JS pattern into the backtracking AST. Group numbering
/// matches `count_captures`: lookaround and non-capturing groups do not
/// count, named groups do.
struct BtParser<'a> {
    chars: &'a [char],
    i: usize,
    unicode: bool,
    /// `v` flag: set notation inside classes is rejected rather than
    /// silently mis-parsed (it is a recorded subset).
    vflag: bool,
    icase: bool,
    dot_all: bool,
    multiline: bool,
    total_groups: usize,
    next_group: usize,
    names: Vec<Option<String>>,
    subs: Vec<Vec<BtInst>>,
    next_scratch: usize,
    depth: usize,
}

impl BtParser<'_> {
    fn case(&self) -> BtCase {
        BtCase {
            icase: self.icase,
            unicode: self.unicode,
        }
    }
}

impl<'a> BtParser<'a> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(format!("SyntaxError: expected '{c}' in pattern"))
        }
    }

    /// One literal character: under `u` a single symbol, otherwise one
    /// node per UTF-16 unit (a quantifier then binds to the last unit,
    /// exactly as in JS).
    fn lit(&self, c: char) -> Vec<BtNode> {
        if self.unicode {
            vec![BtNode::Atom(BtAtom::Lit(c as u32, self.case()))]
        } else {
            let mut buf = [0u16; 2];
            c.encode_utf16(&mut buf)
                .iter()
                .map(|u| self.lit_unit(*u))
                .collect()
        }
    }

    fn lit_unit(&self, u: u16) -> BtNode {
        BtNode::Atom(BtAtom::Lit(u as u32, self.case()))
    }

    fn assert(&self, kind: BtAssertKind) -> BtAssert {
        BtAssert {
            kind,
            multiline: self.multiline,
            unicode: self.unicode,
            icase: self.icase,
        }
    }

    fn parse(&mut self) -> Result<BtNode, String> {
        let node = self.parse_alt()?;
        if self.i < self.chars.len() {
            return Err("SyntaxError: unmatched ')' in pattern".to_string());
        }
        Ok(node)
    }

    fn parse_alt(&mut self) -> Result<BtNode, String> {
        let mut alts = vec![self.parse_seq()?];
        while self.eat('|') {
            alts.push(self.parse_seq()?);
        }
        Ok(if alts.len() == 1 {
            match alts.pop() {
                Some(n) => n,
                None => BtNode::Empty,
            }
        } else {
            BtNode::Alt(alts)
        })
    }

    fn parse_seq(&mut self) -> Result<BtNode, String> {
        let mut items: Vec<BtNode> = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => items.extend(self.parse_term()?),
            }
        }
        Ok(match items.len() {
            0 => BtNode::Empty,
            1 => items.pop().unwrap_or(BtNode::Empty),
            _ => BtNode::Seq(items),
        })
    }

    fn parse_term(&mut self) -> Result<Vec<BtNode>, String> {
        let mut atoms = self.parse_atom()?;
        if let Some((min, max, greedy)) = self.parse_quantifier()? {
            if min > BT_MAX_REPEAT || max.is_some_and(|m| m > BT_MAX_REPEAT) {
                return Err(format!(
                    "SyntaxError: repeat exceeds the backtracking limit of {BT_MAX_REPEAT}"
                ));
            }
            let Some(last) = atoms.pop() else {
                return Err("SyntaxError: nothing to repeat".to_string());
            };
            let bad_quantified = match &last {
                BtNode::Assert(_) => true,
                BtNode::Look { kind, .. } => {
                    self.unicode || matches!(kind, BtLook::Behind | BtLook::BehindNot)
                }
                _ => false,
            };
            if bad_quantified {
                return Err("SyntaxError: nothing to repeat".to_string());
            }
            atoms.push(BtNode::Repeat {
                node: Box::new(last),
                min,
                max,
                greedy,
            });
        }
        Ok(atoms)
    }

    fn parse_quantifier(&mut self) -> Result<Option<(u32, Option<u32>, bool)>, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.i += 1;
                (0, None)
            }
            Some('+') => {
                self.i += 1;
                (1, None)
            }
            Some('?') => {
                self.i += 1;
                (0, Some(1))
            }
            Some('{') => {
                let save = self.i;
                self.i += 1;
                let mut min: u32 = 0;
                let mut any = false;
                while let Some(d) = self.peek().filter(char::is_ascii_digit) {
                    min = min.saturating_mul(10).saturating_add(d as u32 - '0' as u32);
                    self.i += 1;
                    any = true;
                }
                if !any {
                    self.i = save;
                    return Ok(None);
                }
                let max = if self.eat(',') {
                    let mut m: u32 = 0;
                    let mut any2 = false;
                    while let Some(d) = self.peek().filter(char::is_ascii_digit) {
                        m = m.saturating_mul(10).saturating_add(d as u32 - '0' as u32);
                        self.i += 1;
                        any2 = true;
                    }
                    if any2 { Some(m) } else { None }
                } else {
                    Some(min)
                };
                if !self.eat('}') {
                    self.i = save;
                    return Ok(None);
                }
                if let Some(m) = max
                    && m < min
                {
                    return Err("SyntaxError: numbers out of order in {} quantifier".to_string());
                }
                (min, max)
            }
            _ => return Ok(None),
        };
        let greedy = !self.eat('?');
        Ok(Some((min, max, greedy)))
    }

    fn parse_atom(&mut self) -> Result<Vec<BtNode>, String> {
        let c = self
            .peek()
            .ok_or_else(|| "SyntaxError: unexpected end of pattern".to_string())?;
        match c {
            '\\' => self.parse_escape(),
            '[' => {
                let cl = self.parse_class()?;
                Ok(vec![BtNode::Atom(BtAtom::Class(cl, self.case()))])
            }
            '.' => {
                self.i += 1;
                Ok(vec![BtNode::Atom(BtAtom::Dot(self.dot_all))])
            }
            '^' => {
                self.i += 1;
                Ok(vec![BtNode::Assert(self.assert(BtAssertKind::Start))])
            }
            '$' => {
                self.i += 1;
                Ok(vec![BtNode::Assert(self.assert(BtAssertKind::End))])
            }
            '(' => self.parse_group(),
            '*' | '+' | '?' => Err("SyntaxError: nothing to repeat".to_string()),
            '}' if self.unicode => Err("SyntaxError: lone quantifier bracket".to_string()),
            _ => {
                self.i += 1;
                Ok(self.lit(c))
            }
        }
    }

    fn read_name(&mut self) -> Result<String, String> {
        let mut j = self.i;
        let name = read_group_name(self.chars, &mut j);
        if self.chars.get(j) != Some(&'>') {
            return Err("SyntaxError: unterminated group name".to_string());
        }
        if name.is_empty() {
            return Err("SyntaxError: empty group name".to_string());
        }
        self.i = j + 1;
        Ok(name)
    }

    fn read_flags(&mut self) -> Result<(String, String), String> {
        let mut add = String::new();
        while let Some(c) = self.peek() {
            if c == '-' || c == ':' || c == ')' {
                break;
            }
            if !"ims".contains(c) {
                return Err(format!("SyntaxError: invalid group flag '{c}'"));
            }
            add.push(c);
            self.i += 1;
        }
        let mut del = String::new();
        if self.eat('-') {
            while let Some(c) = self.peek() {
                if c == ':' || c == ')' {
                    break;
                }
                if !"ims".contains(c) {
                    return Err(format!("SyntaxError: invalid group flag '{c}'"));
                }
                del.push(c);
                self.i += 1;
            }
        }
        Ok((add, del))
    }

    fn apply_flags(&mut self, add: &str, del: &str) {
        if add.contains('i') {
            self.icase = true;
        }
        if del.contains('i') {
            self.icase = false;
        }
        if add.contains('s') {
            self.dot_all = true;
        }
        if del.contains('s') {
            self.dot_all = false;
        }
        if add.contains('m') {
            self.multiline = true;
        }
        if del.contains('m') {
            self.multiline = false;
        }
    }

    fn parse_group(&mut self) -> Result<Vec<BtNode>, String> {
        if self.depth >= MAX_REGEX_NESTING {
            return Err("SyntaxError: regex nesting too deep".to_string());
        }
        self.depth += 1;
        self.i += 1; // '('
        let saved = (self.icase, self.dot_all, self.multiline);
        let node = if self.eat('?') {
            if self.eat(':') {
                let inner = self.parse_alt()?;
                self.expect(')')?;
                BtNode::Group(None, Box::new(inner))
            } else if self.eat('=') {
                let inner = self.parse_alt()?;
                self.expect(')')?;
                let prog = self.compile_sub(inner);
                BtNode::Look {
                    prog,
                    kind: BtLook::Ahead,
                }
            } else if self.eat('!') {
                let inner = self.parse_alt()?;
                self.expect(')')?;
                let prog = self.compile_sub(inner);
                BtNode::Look {
                    prog,
                    kind: BtLook::AheadNot,
                }
            } else if self.eat('<') {
                if self.eat('=') {
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    let prog = self.compile_sub_rev(inner);
                    BtNode::Look {
                        prog,
                        kind: BtLook::Behind,
                    }
                } else if self.eat('!') {
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    let prog = self.compile_sub_rev(inner);
                    BtNode::Look {
                        prog,
                        kind: BtLook::BehindNot,
                    }
                } else {
                    let name = self.read_name()?;
                    let g = self.next_group;
                    self.next_group += 1;
                    if g >= self.names.len() {
                        self.names.resize(g + 1, None);
                    }
                    self.names[g] = Some(name);
                    let inner = self.parse_alt()?;
                    self.expect(')')?;
                    BtNode::Group(Some(g), Box::new(inner))
                }
            } else {
                let (add, del) = self.read_flags()?;
                self.apply_flags(&add, &del);
                if self.eat(')') {
                    // `(?i)` applies to the rest of the enclosing group;
                    // that group's own save/restore unwinds it.
                    self.depth -= 1;
                    return Ok(vec![BtNode::Empty]);
                }
                self.expect(':')?;
                let inner = self.parse_alt()?;
                self.expect(')')?;
                BtNode::Group(None, Box::new(inner))
            }
        } else {
            let g = self.next_group;
            self.next_group += 1;
            let inner = self.parse_alt()?;
            self.expect(')')?;
            BtNode::Group(Some(g), Box::new(inner))
        };
        self.icase = saved.0;
        self.dot_all = saved.1;
        self.multiline = saved.2;
        self.depth -= 1;
        Ok(vec![node])
    }

    fn compile_sub(&mut self, node: BtNode) -> usize {
        let mut insts = Vec::new();
        let base = 2 * self.names.len();
        let mut next = self.next_scratch;
        bt_emit(&node, &mut insts, base, &mut next);
        self.next_scratch = next;
        insts.push(BtInst::Match);
        self.subs.push(insts);
        self.subs.len() - 1
    }

    fn compile_sub_rev(&mut self, node: BtNode) -> usize {
        let mut insts = Vec::new();
        let base = 2 * self.names.len();
        let mut next = self.next_scratch;
        bt_emit_rev(&node, &mut insts, base, &mut next);
        self.next_scratch = next;
        insts.push(BtInst::Match);
        self.subs.push(insts);
        self.subs.len() - 1
    }

    fn parse_escape(&mut self) -> Result<Vec<BtNode>, String> {
        self.i += 1; // '\\'
        let e = self
            .peek()
            .ok_or_else(|| "SyntaxError: \\ at end of pattern".to_string())?;
        match e {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                self.i += 1;
                let cl = self.class_escape(e)?;
                Ok(vec![BtNode::Atom(BtAtom::Class(cl, self.case()))])
            }
            'b' => {
                self.i += 1;
                Ok(vec![BtNode::Assert(self.assert(BtAssertKind::Word))])
            }
            'B' => {
                self.i += 1;
                Ok(vec![BtNode::Assert(self.assert(BtAssertKind::NotWord))])
            }
            'p' | 'P' if self.unicode => {
                let cl = self.property_escape(e == 'P')?;
                Ok(vec![BtNode::Atom(BtAtom::Class(cl, self.case()))])
            }
            'u' | 'x' | 'c' => self.hex_escape(e),
            '0' => self.zero_escape(),
            '1'..='9' => self.decimal_escape(),
            'k' => self.named_backref(),
            'n' => {
                self.i += 1;
                Ok(vec![self.lit_unit(0x0A)])
            }
            'r' => {
                self.i += 1;
                Ok(vec![self.lit_unit(0x0D)])
            }
            't' => {
                self.i += 1;
                Ok(vec![self.lit_unit(0x09)])
            }
            'f' => {
                self.i += 1;
                Ok(vec![self.lit_unit(0x0C)])
            }
            'v' => {
                self.i += 1;
                Ok(vec![self.lit_unit(0x0B)])
            }
            _ => {
                self.i += 1;
                Ok(self.lit(e))
            }
        }
    }

    /// `\u`, `\x` and `\c` escapes; `self.i` is at the escape letter.
    fn hex_escape(&mut self, e: char) -> Result<Vec<BtNode>, String> {
        if e == 'c' {
            if self.i + 1 < self.chars.len() && self.chars[self.i + 1].is_ascii_alphabetic() {
                let v = (self.chars[self.i + 1] as u16) % 32;
                self.i += 2;
                return Ok(vec![self.lit_unit(v)]);
            }
            if self.unicode {
                return Err("SyntaxError: incomplete \\c escape".to_string());
            }
            self.i += 1;
            return Ok(vec![self.lit_unit('c' as u16)]);
        }
        if e == 'x' {
            if let Some(v) = hex2(self.chars, self.i + 1) {
                self.i += 3;
                return Ok(self.code_point_nodes(v as u32));
            }
            self.i += 1;
            return Ok(vec![self.lit_unit('x' as u16)]);
        }
        // 'u'
        if self.unicode && self.chars.get(self.i + 1) == Some(&'{') {
            let mut j = self.i + 2;
            let mut v: u32 = 0;
            let mut any = false;
            while j < self.chars.len() && self.chars[j].is_ascii_hexdigit() {
                v = v
                    .saturating_mul(16)
                    .saturating_add(self.chars[j].to_digit(16).unwrap_or(0));
                j += 1;
                any = true;
            }
            if any && self.chars.get(j) == Some(&'}') && v <= 0x10FFFF {
                self.i = j + 1;
                return Ok(self.code_point_nodes(v));
            }
            return Err("SyntaxError: invalid Unicode escape".to_string());
        }
        if let Some(v) = hex4(self.chars, self.i + 1) {
            if self.unicode && (0xD800..=0xDBFF).contains(&v) {
                let next = self.i + 5;
                if self.chars.get(next) == Some(&'\\')
                    && self.chars.get(next + 1) == Some(&'u')
                    && let Some(lo) = hex4(self.chars, next + 2)
                    && (0xDC00..=0xDFFF).contains(&lo)
                {
                    let cp = 0x10000 + (((v as u32) - 0xD800) << 10) + ((lo as u32) - 0xDC00);
                    self.i = next + 6;
                    return Ok(self.code_point_nodes(cp));
                }
            }
            self.i += 5;
            return Ok(if self.unicode {
                self.code_point_nodes(v as u32)
            } else {
                vec![self.lit_unit(v)]
            });
        }
        self.i += 1;
        Ok(vec![self.lit_unit('u' as u16)])
    }

    /// One atom for a code point in `u` mode. The backtracking engine
    /// runs on UTF-16 symbol units, so a lone surrogate matches its
    /// code unit directly.
    fn code_point_nodes(&self, v: u32) -> Vec<BtNode> {
        vec![BtNode::Atom(BtAtom::Lit(v, self.case()))]
    }

    fn zero_escape(&mut self) -> Result<Vec<BtNode>, String> {
        // `self.i` is at '0'.
        let next_digit = self
            .chars
            .get(self.i + 1)
            .is_some_and(|c| c.is_ascii_digit());
        if next_digit {
            if self.unicode {
                return Err("SyntaxError: invalid decimal escape".to_string());
            }
            let mut oct: u16 = 0;
            let mut n = 0;
            while n < 3 && self.i < self.chars.len() && ('0'..='7').contains(&self.chars[self.i]) {
                oct = oct * 8 + (self.chars[self.i] as u16 - '0' as u16);
                self.i += 1;
                n += 1;
            }
            Ok(vec![self.lit_unit(oct & 0xFF)])
        } else {
            self.i += 1;
            Ok(vec![self.lit_unit(0)])
        }
    }

    fn decimal_escape(&mut self) -> Result<Vec<BtNode>, String> {
        let start = self.i;
        let mut j = self.i;
        let mut v: usize = 0;
        while j < self.chars.len() && self.chars[j].is_ascii_digit() {
            v = v
                .saturating_mul(10)
                .saturating_add(self.chars[j] as usize - '0' as usize);
            j += 1;
        }
        if v >= 1 && v <= self.total_groups {
            self.i = j;
            return Ok(vec![BtNode::Backref {
                groups: vec![v],
                case: self.case(),
            }]);
        }
        if self.unicode {
            return Err("SyntaxError: invalid decimal escape".to_string());
        }
        let first = self.chars[start];
        if ('0'..='7').contains(&first) {
            let max = if first <= '3' { 3 } else { 2 };
            let mut oct: u16 = 0;
            let mut n = 0;
            while n < max && self.i < self.chars.len() && ('0'..='7').contains(&self.chars[self.i])
            {
                oct = oct * 8 + (self.chars[self.i] as u16 - '0' as u16);
                self.i += 1;
                n += 1;
            }
            Ok(vec![self.lit_unit(oct & 0xFF)])
        } else {
            self.i += 1;
            Ok(vec![self.lit_unit(first as u16)])
        }
    }

    fn named_backref(&mut self) -> Result<Vec<BtNode>, String> {
        // `self.i` is at 'k'.
        let named = self.names.iter().any(|n| n.is_some());
        if !named {
            if self.unicode {
                return Err("SyntaxError: \\k without named groups".to_string());
            }
            self.i += 1;
            return Ok(self.lit('k'));
        }
        self.i += 1;
        if !self.eat('<') {
            return Err("SyntaxError: \\k must be followed by a group name".to_string());
        }
        let name = self.read_name()?;
        let groups: Vec<usize> = self
            .names
            .iter()
            .enumerate()
            .filter(|(_, n)| n.as_deref() == Some(name.as_str()))
            .map(|(i, _)| i)
            .collect();
        if groups.is_empty() {
            return Err(format!(
                "SyntaxError: invalid named capture referenced: {name}"
            ));
        }
        Ok(vec![BtNode::Backref {
            groups,
            case: self.case(),
        }])
    }

    fn property_escape(&mut self, negated: bool) -> Result<BtClass, String> {
        // `self.i` is at 'p' or 'P'.
        self.i += 1;
        if !self.eat('{') {
            return Err("SyntaxError: invalid property escape".to_string());
        }
        let mut name = String::new();
        let mut closed = false;
        while let Some(c) = self.peek() {
            self.i += 1;
            if c == '}' {
                closed = true;
                break;
            }
            name.push(c);
        }
        if !closed {
            return Err("SyntaxError: unterminated property escape".to_string());
        }
        let prop = props::resolve(&name)
            .ok_or_else(|| format!("SyntaxError: invalid property escape \\p{{{name}}}"))?;
        let mut cl = BtClass::empty();
        match prop {
            Property::CodePoint(canon) => {
                // In v mode with `i` a negated property complements the
                // case-closed positive set (Node v26); fold that into
                // the predicate so it stays correct inside set algebra.
                let v_neg_i = negated && self.vflag && self.icase;
                let src = if v_neg_i {
                    format!("^(?i)\\p{{{canon}}}$")
                } else {
                    format!("^\\p{{{canon}}}$")
                };
                let re = regex::Regex::new(&src).map_err(|e| {
                    format!("SyntaxError: invalid property escape \\p{{{name}}}: {e}")
                })?;
                let surrogate = matches!(
                    canon,
                    "Any" | "Assigned" | "gc=Other" | "sc=Unknown" | "scx=Unknown"
                );
                cl.props.push((negated, re, surrogate));
            }
            Property::Ranges(ranges) => {
                if negated {
                    cl.ranges = complement_ranges(ranges, 0x10FFFF);
                } else {
                    cl.ranges.extend_from_slice(ranges);
                }
            }
            Property::RangesWithSurrogates(ranges) => {
                let mut all = ranges.to_vec();
                all.push((0xD800, 0xDFFF));
                if negated {
                    cl.ranges = complement_ranges(&all, 0x10FFFF);
                } else {
                    cl.ranges = all;
                }
            }
            Property::Strings(tables) => {
                if negated {
                    return Err(format!(
                        "SyntaxError: properties of strings cannot be negated: \\P{{{name}}}"
                    ));
                }
                if !self.vflag {
                    return Err(format!(
                        "SyntaxError: property of strings requires the v flag: \\p{{{name}}}"
                    ));
                }
                push_property_strings(tables, &mut cl.raw_seqs);
            }
        }
        Ok(cl)
    }

    fn class_escape(&self, e: char) -> Result<BtClass, String> {
        let max = if self.unicode { 0x10FFFF } else { 0xFFFF };
        let mut cl = BtClass::empty();
        match e {
            'd' => cl.ranges.push((0x30, 0x39)),
            'D' => cl.ranges = complement_ranges(&[(0x30, 0x39)], max),
            's' => cl.ranges.extend_from_slice(JS_SPACE),
            'S' => cl.ranges = complement_ranges(JS_SPACE, max),
            'w' => cl.ranges.extend_from_slice(&[
                (0x30, 0x39),
                (0x41, 0x5A),
                (0x5F, 0x5F),
                (0x61, 0x7A),
            ]),
            'W' => {
                cl.ranges = complement_ranges(
                    &[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)],
                    max,
                );
            }
            _ => return Err("SyntaxError: invalid class escape".to_string()),
        }
        Ok(cl)
    }

    /// v-mode character class: nested classes plus `&&` (intersection)
    /// and `--` (subtraction), evaluated over code points and string
    /// sequences.
    fn parse_v_class(&mut self) -> Result<BtClass, String> {
        if self.depth >= MAX_REGEX_NESTING {
            return Err("SyntaxError: regex nesting too deep".to_string());
        }
        self.depth += 1;
        self.i += 1; // '['
        let negated = self.eat('^');
        enum VTok {
            Unit(u32),
            Set(BtClass),
            Strings(Vec<Vec<u32>>),
            Dash,
            And,
            Sub,
        }
        let mut toks: Vec<VTok> = Vec::new();
        loop {
            match self.peek() {
                None => return Err("SyntaxError: unterminated character class".to_string()),
                Some(']') => {
                    self.i += 1;
                    break;
                }
                Some('[') => {
                    let cl = self.parse_v_class()?;
                    toks.push(VTok::Set(cl));
                }
                Some('\\') => {
                    if self.chars.get(self.i + 1) == Some(&'q')
                        && self.chars.get(self.i + 2) == Some(&'{')
                    {
                        self.i += 3; // past '\q{'
                        let mut alts: Vec<Vec<u32>> = Vec::new();
                        let mut cur: Vec<u32> = Vec::new();
                        while let Some(c) = self.peek() {
                            self.i += 1;
                            match c {
                                '}' => {
                                    alts.push(std::mem::take(&mut cur));
                                    break;
                                }
                                '|' => alts.push(std::mem::take(&mut cur)),
                                '\\' => {
                                    let e = self.peek().ok_or_else(|| {
                                        "SyntaxError: \\ at end of pattern".to_string()
                                    })?;
                                    self.i += 1;
                                    let v = match e {
                                        'n' => Some(0x0A),
                                        'r' => Some(0x0D),
                                        't' => Some(0x09),
                                        'f' => Some(0x0C),
                                        'v' => Some(0x0B),
                                        'b' => Some(0x08),
                                        '0' => Some(0x00),
                                        'c' => {
                                            let c2 = self.peek().filter(char::is_ascii_alphabetic);
                                            if let Some(c2) = c2 {
                                                self.i += 1;
                                                Some((c2 as u32) & 0x1F)
                                            } else {
                                                None
                                            }
                                        }
                                        'x' => hex2(self.chars, self.i).map(|h| {
                                            self.i += 2;
                                            h as u32
                                        }),
                                        'u' => {
                                            if self.chars.get(self.i) == Some(&'{') {
                                                let mut j = self.i + 1;
                                                let mut v: u32 = 0;
                                                let mut any = false;
                                                while j < self.chars.len()
                                                    && self.chars[j].is_ascii_hexdigit()
                                                {
                                                    v = v.saturating_mul(16).saturating_add(
                                                        self.chars[j].to_digit(16).unwrap_or(0),
                                                    );
                                                    j += 1;
                                                    any = true;
                                                }
                                                if any && self.chars.get(j) == Some(&'}') {
                                                    self.i = j + 1;
                                                    Some(v)
                                                } else {
                                                    None
                                                }
                                            } else {
                                                hex4(self.chars, self.i).map(|h| {
                                                    self.i += 4;
                                                    h as u32
                                                })
                                            }
                                        }
                                        _ => Some(e as u32),
                                    };
                                    cur.push(v.unwrap_or(e as u32));
                                }
                                c => cur.push(c as u32),
                            }
                        }
                        toks.push(VTok::Strings(alts));
                    } else {
                        self.i += 1;
                        let mut items = Vec::new();
                        self.class_escape_char(&mut items)?;
                        for it in items {
                            match it {
                                ClItem::Unit(u) => toks.push(VTok::Unit(u)),
                                ClItem::Set(c) => toks.push(VTok::Set(c)),
                                ClItem::Dash => toks.push(VTok::Dash),
                            }
                        }
                    }
                }
                Some('&') => {
                    self.i += 1;
                    if !self.eat('&') {
                        return Err(
                            "SyntaxError: invalid set operation in character class".to_string()
                        );
                    }
                    toks.push(VTok::And);
                }
                Some('-') => {
                    self.i += 1;
                    if self.eat('-') {
                        toks.push(VTok::Sub);
                    } else {
                        toks.push(VTok::Dash);
                    }
                }
                Some(c) => {
                    self.i += 1;
                    if self.unicode {
                        toks.push(VTok::Unit(c as u32));
                    } else {
                        let mut buf = [0u16; 2];
                        for u in c.encode_utf16(&mut buf) {
                            toks.push(VTok::Unit(*u as u32));
                        }
                    }
                }
            }
        }
        if toks.is_empty() {
            let chars = ClassExpr::Ranges(Vec::new());
            let chars = if negated {
                ClassExpr::Not(Box::new(chars))
            } else {
                chars
            };
            self.depth -= 1;
            return Ok(BtClass {
                negated: false,
                ranges: Vec::new(),
                props: Vec::new(),
                seqs: Vec::new(),
                raw_seqs: Vec::new(),
                expr: Some(Box::new(chars)),
            });
        }
        // Node rejects multi-code-point strings (or property-of-strings
        // classes) under class negation, but allows single-code-point
        // \q alternatives because they are ordinary set members.
        let has_strings = toks.iter().any(|t| match t {
            VTok::Strings(alts) => alts.iter().any(|a| a.len() != 1),
            VTok::Set(cl) => !cl.seqs.is_empty() || !cl.raw_seqs.is_empty(),
            _ => false,
        });
        if has_strings && negated {
            return Err("SyntaxError: negated character class may contain strings".to_string());
        }
        // Set operators apply to single class-set operands and do not mix
        // `&&` with `--` at the same level (parenthesize with nested
        // brackets), matching the v-mode class grammar.
        let has_op = toks.iter().any(|t| matches!(t, VTok::And | VTok::Sub));
        if has_op {
            let mut kind: Option<bool> = None;
            let mut run_len = 0usize;
            let mut trailing_op = false;
            for t in &toks {
                match t {
                    VTok::And | VTok::Sub => {
                        let k = matches!(t, VTok::And);
                        if let Some(prev) = kind
                            && prev != k
                        {
                            return Err(
                                "SyntaxError: invalid set operation in character class".to_string()
                            );
                        }
                        if run_len != 1 {
                            return Err(
                                "SyntaxError: invalid set operation in character class".to_string()
                            );
                        }
                        kind = Some(k);
                        run_len = 0;
                        trailing_op = true;
                    }
                    _ => {
                        run_len += 1;
                        trailing_op = false;
                    }
                }
            }
            if run_len != 1 || trailing_op {
                return Err("SyntaxError: invalid set operation in character class".to_string());
            }
        }
        let icase = self.icase;
        let unicode = self.unicode;
        let mut result: Option<VSet> = None;
        let mut pending: Option<bool> = None; // true = &&, false = --
        let mut run = VSet::empty();
        let mut run_has = false;
        let mut k = 0;
        while k < toks.len() {
            match &toks[k] {
                VTok::And | VTok::Sub => {
                    if !run_has {
                        return Err(
                            "SyntaxError: invalid set operation in character class".to_string()
                        );
                    }
                    let is_and = matches!(toks[k], VTok::And);
                    let right = std::mem::replace(&mut run, VSet::empty());
                    result = Some(match result.take() {
                        Some(prev) => {
                            if pending.unwrap_or(true) {
                                prev.v_and(right, icase, unicode)
                            } else {
                                prev.v_sub(right, icase, unicode)
                            }
                        }
                        None => right,
                    });
                    pending = Some(is_and);
                    run_has = false;
                    k += 1;
                }
                VTok::Dash => {
                    run.add_char(0x2D);
                    run_has = true;
                    k += 1;
                }
                VTok::Unit(a) => {
                    let a = *a;
                    if k + 2 < toks.len()
                        && matches!(toks[k + 1], VTok::Dash)
                        && let VTok::Unit(b) = toks[k + 2]
                    {
                        if a <= b {
                            run.add_range(a, b);
                        } else if self.unicode {
                            return Err("SyntaxError: range out of order in class".to_string());
                        }
                        k += 3;
                        run_has = true;
                        continue;
                    }
                    run.add_char(a);
                    k += 1;
                    run_has = true;
                }
                VTok::Set(cl) => {
                    let v = VSet::from_class(cl.clone());
                    run = run.v_union(v);
                    run_has = true;
                    k += 1;
                }
                VTok::Strings(alts) => {
                    for alt in alts {
                        run.add_string(alt.clone());
                    }
                    run_has = true;
                    k += 1;
                }
            }
        }
        if !run_has {
            return Err("SyntaxError: invalid set operation in character class".to_string());
        }
        let mut out = match result.take() {
            Some(prev) => {
                if pending.unwrap_or(true) {
                    prev.v_and(run, icase, unicode)
                } else {
                    prev.v_sub(run, icase, unicode)
                }
            }
            None => run,
        };
        let mut chars = out.chars;
        if negated {
            chars = ClassExpr::Not(Box::new(chars));
        }
        let raw_seqs = std::mem::take(&mut out.strings);
        self.depth -= 1;
        Ok(BtClass {
            negated: false,
            ranges: Vec::new(),
            props: Vec::new(),
            seqs: Vec::new(),
            raw_seqs,
            expr: Some(Box::new(chars)),
        })
    }

    fn parse_class(&mut self) -> Result<BtClass, String> {
        if self.vflag {
            return self.parse_v_class();
        }
        self.i += 1; // '['
        let negated = self.eat('^');
        let mut toks: Vec<ClItem> = Vec::new();
        // `[]` and `[^]`: in JS the `]` right after `[`/`[^` closes.
        if !self.eat(']') {
            loop {
                match self.peek() {
                    None => break,
                    Some(']') => {
                        self.i += 1;
                        break;
                    }
                    Some('\\') => {
                        self.i += 1;
                        self.class_escape_char(&mut toks)?;
                    }
                    Some('-') => {
                        self.i += 1;
                        toks.push(ClItem::Dash);
                    }
                    Some(c) => {
                        self.i += 1;
                        if self.vflag && c == '[' {
                            return Err(
                                "SyntaxError: v-flag set notation is not supported".to_string()
                            );
                        }
                        if self.unicode {
                            toks.push(ClItem::Unit(c as u32));
                        } else {
                            let mut buf = [0u16; 2];
                            for u in c.encode_utf16(&mut buf) {
                                toks.push(ClItem::Unit(*u as u32));
                            }
                        }
                    }
                }
            }
        }
        if self.vflag
            && toks.windows(2).any(|w| {
                matches!((&w[0], &w[1]), (ClItem::Unit(0x26), ClItem::Unit(0x26)))
                    || matches!((&w[0], &w[1]), (ClItem::Dash, ClItem::Dash))
            })
        {
            return Err("SyntaxError: v-flag set notation is not supported".to_string());
        }
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut props: Vec<(bool, regex::Regex, bool)> = Vec::new();
        let mut k = 0;
        while k < toks.len() {
            if k + 2 < toks.len()
                && let (ClItem::Unit(a), ClItem::Dash, ClItem::Unit(b)) =
                    (&toks[k], &toks[k + 1], &toks[k + 2])
            {
                if a <= b {
                    ranges.push((*a, *b));
                } else if self.unicode {
                    return Err("SyntaxError: range out of order in class".to_string());
                }
                k += 3;
                continue;
            }
            match &toks[k] {
                ClItem::Unit(u) => ranges.push((*u, *u)),
                ClItem::Set(cl) => {
                    ranges.extend(cl.ranges.iter().copied());
                    props.extend(cl.props.iter().cloned());
                }
                // A dash that is not between two single units is a
                // literal (JS: `[a-\w]` is `a`, `-`, `\w`).
                ClItem::Dash => ranges.push(('-' as u32, '-' as u32)),
            }
            k += 1;
        }
        Ok(BtClass {
            negated,
            ranges,
            props,
            seqs: Vec::new(),
            raw_seqs: Vec::new(),
            expr: None,
        })
    }

    fn class_escape_char(&mut self, toks: &mut Vec<ClItem>) -> Result<(), String> {
        let e = self
            .peek()
            .ok_or_else(|| "SyntaxError: \\ at end of pattern".to_string())?;
        match e {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                self.i += 1;
                toks.push(ClItem::Set(self.class_escape(e)?));
            }
            'p' | 'P' if self.unicode => {
                toks.push(ClItem::Set(self.property_escape(e == 'P')?));
            }
            'b' => {
                self.i += 1;
                toks.push(ClItem::Unit(0x08));
            }
            'B' => {
                if self.unicode {
                    return Err("SyntaxError: invalid escape \\B in class".to_string());
                }
                self.i += 1;
                toks.push(ClItem::Unit('B' as u32));
            }
            'u' | 'x' | 'c' => {
                for node in self.hex_escape(e)? {
                    if let BtNode::Atom(BtAtom::Lit(v, _)) = node {
                        toks.push(ClItem::Unit(v));
                    }
                }
            }
            'n' => {
                self.i += 1;
                toks.push(ClItem::Unit(0x0A));
            }
            'r' => {
                self.i += 1;
                toks.push(ClItem::Unit(0x0D));
            }
            't' => {
                self.i += 1;
                toks.push(ClItem::Unit(0x09));
            }
            'f' => {
                self.i += 1;
                toks.push(ClItem::Unit(0x0C));
            }
            'v' => {
                self.i += 1;
                toks.push(ClItem::Unit(0x0B));
            }
            '0'..='7' => {
                if self.unicode
                    && (e != '0'
                        || self
                            .chars
                            .get(self.i + 1)
                            .is_some_and(|c| c.is_ascii_digit()))
                {
                    return Err("SyntaxError: invalid decimal escape in class".to_string());
                }
                let mut oct: u16 = 0;
                let mut n = 0;
                while n < 3
                    && self.i < self.chars.len()
                    && ('0'..='7').contains(&self.chars[self.i])
                {
                    oct = oct * 8 + (self.chars[self.i] as u16 - '0' as u16);
                    self.i += 1;
                    n += 1;
                }
                toks.push(ClItem::Unit((oct & 0xFF) as u32));
            }
            '8' | '9' => {
                if self.unicode {
                    return Err("SyntaxError: invalid escape in class".to_string());
                }
                self.i += 1;
                toks.push(ClItem::Unit(e as u32));
            }
            _ => {
                self.i += 1;
                if self.unicode {
                    toks.push(ClItem::Unit(e as u32));
                } else {
                    let mut buf = [0u16; 2];
                    for u in e.encode_utf16(&mut buf) {
                        toks.push(ClItem::Unit(*u as u32));
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------- AST -> instructions ----------

/// Capture start/end slots for every group inside `node` (cleared at the
/// start of each repetition iteration, as RepeatMatcher specifies).
fn capture_slots(node: &BtNode, out: &mut Vec<usize>) {
    match node {
        BtNode::Group(Some(g), inner) => {
            out.push(2 * g);
            out.push(2 * g + 1);
            capture_slots(inner, out);
        }
        BtNode::Group(None, inner) => capture_slots(inner, out),
        BtNode::Seq(items) | BtNode::Alt(items) => {
            for item in items {
                capture_slots(item, out);
            }
        }
        BtNode::Repeat { node, .. } => capture_slots(node, out),
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn bt_emit_repeat(
    node: &BtNode,
    out: &mut Vec<BtInst>,
    base: usize,
    next_scratch: &mut usize,
    min: u32,
    max: Option<u32>,
    greedy: bool,
    rev: bool,
) {
    let mut caps = Vec::new();
    capture_slots(node, &mut caps);
    let scratch = base + *next_scratch;
    *next_scratch += 1;
    let body_emit = |out: &mut Vec<BtInst>, next: &mut usize| {
        if rev {
            bt_emit_rev(node, out, base, next);
        } else {
            bt_emit(node, out, base, next);
        }
    };
    for _ in 0..min {
        out.push(BtInst::Clear(caps.clone()));
        body_emit(out, next_scratch);
    }
    match max {
        None => {
            let l1 = out.len();
            out.push(BtInst::Split(0, 0));
            let body = out.len();
            out.push(BtInst::Clear(caps.clone()));
            out.push(BtInst::Save(scratch));
            body_emit(out, next_scratch);
            out.push(BtInst::Progress(scratch));
            out.push(BtInst::Jmp(l1));
            let after = out.len();
            out[l1] = if greedy {
                BtInst::Split(body, after)
            } else {
                BtInst::Split(after, body)
            };
        }
        Some(m) => {
            for _ in 0..(m - min) {
                let sp = out.len();
                out.push(BtInst::Split(0, 0));
                let body = out.len();
                out.push(BtInst::Clear(caps.clone()));
                out.push(BtInst::Save(scratch));
                body_emit(out, next_scratch);
                out.push(BtInst::Progress(scratch));
                let after = out.len();
                out[sp] = if greedy {
                    BtInst::Split(body, after)
                } else {
                    BtInst::Split(after, body)
                };
            }
        }
    }
}

/// Expand a class carrying string properties / `\q` alternatives into
/// an ordered alternation (longest strings first) so the backtracking
/// engine can retry shorter alternatives when the rest of the pattern
/// fails.
fn bt_class_alternation(cl: &BtClass, case: BtCase) -> Option<BtNode> {
    if cl.seqs.is_empty() && cl.raw_seqs.is_empty() {
        return None;
    }
    let mut seqs: Vec<Vec<u32>> = Vec::new();
    for tables in &cl.seqs {
        push_property_strings(tables, &mut seqs);
    }
    seqs.extend(cl.raw_seqs.iter().cloned());
    seqs.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut alts: Vec<BtNode> = seqs
        .into_iter()
        .map(|seq| {
            BtNode::Seq(
                seq.into_iter()
                    .map(|cp| BtNode::Atom(BtAtom::Lit(cp, case)))
                    .collect(),
            )
        })
        .collect();
    if cl.expr.is_some() || !cl.ranges.is_empty() || !cl.props.is_empty() {
        let mut single = cl.clone();
        single.seqs.clear();
        single.raw_seqs.clear();
        alts.push(BtNode::Atom(BtAtom::Class(single, case)));
    }
    Some(match alts.len() {
        0 => BtNode::Empty,
        1 => alts.pop().unwrap_or(BtNode::Empty),
        _ => BtNode::Alt(alts),
    })
}

fn bt_emit(node: &BtNode, out: &mut Vec<BtInst>, base: usize, next_scratch: &mut usize) {
    match node {
        BtNode::Empty => {}
        BtNode::Atom(BtAtom::Class(cl, case)) if !cl.seqs.is_empty() || !cl.raw_seqs.is_empty() => {
            if let Some(alt) = bt_class_alternation(cl, *case) {
                bt_emit(&alt, out, base, next_scratch);
            }
        }
        BtNode::Atom(a) => out.push(BtInst::Char(a.clone())),
        BtNode::Assert(a) => out.push(BtInst::Assert(*a)),
        BtNode::Look { prog, kind } => out.push(BtInst::Look {
            prog: *prog,
            kind: *kind,
        }),
        BtNode::Backref { groups, case } => out.push(BtInst::Backref {
            groups: groups.clone(),
            case: *case,
        }),
        BtNode::Seq(items) => {
            for item in items {
                bt_emit(item, out, base, next_scratch);
            }
        }
        BtNode::Alt(alts) => {
            let mut jumps = Vec::new();
            for (k, alt) in alts.iter().enumerate() {
                if k + 1 < alts.len() {
                    let split = out.len();
                    out.push(BtInst::Split(0, 0));
                    let body = out.len();
                    bt_emit(alt, out, base, next_scratch);
                    jumps.push(out.len());
                    out.push(BtInst::Jmp(0));
                    let next = out.len();
                    out[split] = BtInst::Split(body, next);
                } else {
                    bt_emit(alt, out, base, next_scratch);
                }
            }
            let end = out.len();
            for j in jumps {
                out[j] = BtInst::Jmp(end);
            }
        }
        BtNode::Group(cap, inner) => {
            if let Some(g) = cap {
                out.push(BtInst::Save(2 * g));
                bt_emit(inner, out, base, next_scratch);
                out.push(BtInst::Save(2 * g + 1));
            } else {
                bt_emit(inner, out, base, next_scratch);
            }
        }
        BtNode::Repeat {
            node,
            min,
            max,
            greedy,
        } => bt_emit_repeat(node, out, base, next_scratch, *min, *max, *greedy, false),
    }
}

/// Reverse-direction emission for a lookbehind sub-program: sequences
/// are walked right-to-left, capture starts/ends swap saved slots, and
/// atoms consume the symbol to the left.
fn bt_emit_rev(node: &BtNode, out: &mut Vec<BtInst>, base: usize, next_scratch: &mut usize) {
    match node {
        BtNode::Empty => {}
        BtNode::Atom(BtAtom::Class(cl, case)) if !cl.seqs.is_empty() || !cl.raw_seqs.is_empty() => {
            if let Some(alt) = bt_class_alternation(cl, *case) {
                bt_emit_rev(&alt, out, base, next_scratch);
            }
        }
        BtNode::Atom(a) => out.push(BtInst::CharRev(a.clone())),
        BtNode::Assert(a) => out.push(BtInst::Assert(*a)),
        BtNode::Look { prog, kind } => out.push(BtInst::Look {
            prog: *prog,
            kind: *kind,
        }),
        BtNode::Backref { groups, case } => out.push(BtInst::BackrefRev {
            groups: groups.clone(),
            case: *case,
        }),
        BtNode::Seq(items) => {
            for item in items.iter().rev() {
                bt_emit_rev(item, out, base, next_scratch);
            }
        }
        BtNode::Alt(alts) => {
            let mut jumps = Vec::new();
            for (k, alt) in alts.iter().enumerate() {
                if k + 1 < alts.len() {
                    let split = out.len();
                    out.push(BtInst::Split(0, 0));
                    let body = out.len();
                    bt_emit_rev(alt, out, base, next_scratch);
                    jumps.push(out.len());
                    out.push(BtInst::Jmp(0));
                    let next = out.len();
                    out[split] = BtInst::Split(body, next);
                } else {
                    bt_emit_rev(alt, out, base, next_scratch);
                }
            }
            let end = out.len();
            for j in jumps {
                out[j] = BtInst::Jmp(end);
            }
        }
        BtNode::Group(cap, inner) => {
            if let Some(g) = cap {
                out.push(BtInst::Save(2 * g + 1));
                bt_emit_rev(inner, out, base, next_scratch);
                out.push(BtInst::Save(2 * g));
            } else {
                bt_emit_rev(inner, out, base, next_scratch);
            }
        }
        BtNode::Repeat {
            node,
            min,
            max,
            greedy,
        } => bt_emit_repeat(node, out, base, next_scratch, *min, *max, *greedy, true),
    }
}

fn bt_compile_main(node: &BtNode, base: usize, next_scratch: &mut usize) -> Vec<BtInst> {
    let mut insts = vec![BtInst::Save(0)];
    bt_emit(node, &mut insts, base, next_scratch);
    insts.push(BtInst::Save(1));
    insts.push(BtInst::Match);
    insts
}

// ---------- matcher ----------

fn bt_atom_end(atom: &BtAtom, syms: &[u32], pos: usize) -> Option<usize> {
    if let BtAtom::Class(cl, case) = atom {
        return bt_class_atom_end(cl, *case, syms, pos, false);
    }
    let c = *syms.get(pos)?;
    let ok = match atom {
        BtAtom::Lit(x, case) => bt_lit_eq(c, *x, *case),
        BtAtom::Class(_, _) => unreachable!(),
        BtAtom::Dot(dot_all) => *dot_all || !is_line_terminator_cp(c),
    };
    if ok { Some(pos + 1) } else { None }
}

fn bt_atom_end_rev(atom: &BtAtom, syms: &[u32], pos: usize) -> Option<usize> {
    if let BtAtom::Class(cl, case) = atom {
        return bt_class_atom_end(cl, *case, syms, pos, true);
    }
    let prev = pos.checked_sub(1)?;
    let c = *syms.get(prev)?;
    let ok = match atom {
        BtAtom::Lit(x, case) => bt_lit_eq(c, *x, *case),
        BtAtom::Class(_, _) => unreachable!(),
        BtAtom::Dot(dot_all) => *dot_all || !is_line_terminator_cp(c),
    };
    if ok { Some(prev) } else { None }
}

fn bt_backref_end(
    syms: &[u32],
    pos: usize,
    caps: &BtCaps,
    groups: &[usize],
    case: BtCase,
    rev: bool,
) -> Option<usize> {
    // A duplicate name matches whichever one of its groups
    // participated; if none did, the backreference is empty.
    let mut span = None;
    for &group in groups {
        if let (Some(s), Some(e)) = (
            caps.slots.get(2 * group).copied().flatten(),
            caps.slots.get(2 * group + 1).copied().flatten(),
        ) {
            span = Some((s, e));
            break;
        }
    }
    let Some((s, e)) = span else {
        return Some(pos);
    };
    let len = e - s;
    if rev {
        if pos < len {
            return None;
        }
        let start = pos - len;
        (0..len)
            .all(|k| bt_lit_eq(syms[s + k], syms[start + k], case))
            .then_some(start)
    } else {
        if pos + len > syms.len() {
            return None;
        }
        (0..len)
            .all(|k| bt_lit_eq(syms[s + k], syms[pos + k], case))
            .then_some(pos + len)
    }
}

fn bt_backtrack(
    stack: &mut Vec<(usize, usize, usize)>,
    caps: &mut BtCaps,
    pc: &mut usize,
    pos: &mut usize,
) -> bool {
    match stack.pop() {
        Some((p, q, mark)) => {
            caps.undo(mark);
            *pc = p;
            *pos = q;
            true
        }
        None => false,
    }
}

fn bt_look(
    prog: &BtProgram,
    idx: usize,
    kind: BtLook,
    syms: &[u32],
    pos: usize,
    caps: &mut BtCaps,
    budget: &mut usize,
) -> bool {
    let Some(insts) = prog.subs.get(idx) else {
        return false;
    };
    match kind {
        BtLook::Ahead | BtLook::AheadNot => {
            let mut sub = caps.fork();
            let ok = bt_exec(prog, insts, syms, pos, None, &mut sub, budget);
            if kind == BtLook::AheadNot {
                return !ok;
            }
            if ok {
                caps.adopt(&sub);
            }
            ok
        }
        BtLook::Behind | BtLook::BehindNot => {
            // The sub-program is compiled in reverse: it starts at `pos`
            // and consumes symbols to the left, so greedy/lazy order and
            // alternation match JS lookbehind semantics.
            let mut sub = caps.fork();
            let ok = bt_exec(prog, insts, syms, pos, None, &mut sub, budget);
            match kind {
                BtLook::Behind => {
                    if ok {
                        caps.adopt(&sub);
                    }
                    ok
                }
                BtLook::BehindNot => !ok,
                _ => unreachable!("ahead handled above"),
            }
        }
    }
}

fn bt_exec(
    prog: &BtProgram,
    insts: &[BtInst],
    syms: &[u32],
    start: usize,
    end_required: Option<usize>,
    caps: &mut BtCaps,
    budget: &mut usize,
) -> bool {
    let mut pc = 0usize;
    let mut pos = start;
    let mut stack: Vec<(usize, usize, usize)> = Vec::new();
    loop {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        match &insts[pc] {
            BtInst::Match => {
                if end_required.is_none_or(|e| e == pos) {
                    return true;
                }
                if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                    return false;
                }
            }
            BtInst::Char(atom) => match bt_atom_end(atom, syms, pos) {
                Some(np) => {
                    pos = np;
                    pc += 1;
                }
                None => {
                    if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                        return false;
                    }
                }
            },
            BtInst::CharRev(atom) => match bt_atom_end_rev(atom, syms, pos) {
                Some(np) => {
                    pos = np;
                    pc += 1;
                }
                None => {
                    if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                        return false;
                    }
                }
            },
            BtInst::Split(a, b) => {
                stack.push((*b, pos, caps.mark()));
                pc = *a;
            }
            BtInst::Jmp(t) => pc = *t,
            BtInst::Save(slot) => {
                caps.save(*slot, Some(pos));
                pc += 1;
            }
            BtInst::Clear(slots) => {
                for &slot in slots {
                    caps.save(slot, None);
                }
                pc += 1;
            }
            BtInst::Progress(slot) => {
                let same = caps
                    .slots
                    .get(*slot)
                    .copied()
                    .flatten()
                    .is_some_and(|p| p == pos);
                if !same {
                    pc += 1;
                } else if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                    return false;
                }
            }
            BtInst::Assert(a) => {
                if bt_assert_ok(*a, syms, pos) {
                    pc += 1;
                } else if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                    return false;
                }
            }
            BtInst::Backref { groups, case } | BtInst::BackrefRev { groups, case } => {
                let rev = matches!(insts[pc], BtInst::BackrefRev { .. });
                match bt_backref_end(syms, pos, caps, groups, *case, rev) {
                    Some(np) => {
                        pos = np;
                        pc += 1;
                    }
                    None => {
                        if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                            return false;
                        }
                    }
                }
            }
            BtInst::Look { prog: idx, kind } => {
                if bt_look(prog, *idx, *kind, syms, pos, caps, budget) {
                    pc += 1;
                } else if !bt_backtrack(&mut stack, caps, &mut pc, &mut pos) {
                    return false;
                }
            }
        }
    }
}

/// Subject as engine symbols plus the UTF-16 unit index of every symbol
/// boundary (`units[k]` is the unit offset before symbol `k`).
fn bt_symbols(subject: &str, unicode: bool) -> (Vec<u32>, Vec<usize>) {
    let subject_units = crate::js_units(subject);
    let mut syms = Vec::new();
    let mut units = vec![0usize];
    let mut u = 0usize;
    let mut i = 0;
    if !unicode {
        for unit in subject_units {
            syms.push(unit as u32);
            u += 1;
            units.push(u);
        }
        return (syms, units);
    }
    while i < subject_units.len() {
        let unit = subject_units[i];
        if (0xD800..=0xDBFF).contains(&unit)
            && i + 1 < subject_units.len()
            && (0xDC00..=0xDFFF).contains(&subject_units[i + 1])
        {
            let cp = 0x10000
                + (((unit as u32) - 0xD800) << 10)
                + ((subject_units[i + 1] as u32) - 0xDC00);
            syms.push(cp);
            u += 2;
            units.push(u);
            i += 2;
        } else {
            syms.push(unit as u32);
            u += 1;
            units.push(u);
            i += 1;
        }
    }
    (syms, units)
}

impl BtProgram {
    fn captures_at(&self, subject: &str, start_unit: usize, unicode: bool) -> Option<JsCaptures> {
        let (syms, units) = bt_symbols(subject, unicode);
        let start = if unicode {
            // A lastIndex pointing at the low half of a surrogate pair
            // aligns back to the pair start, like the fast path.
            units
                .partition_point(|&u| u <= start_unit)
                .saturating_sub(1)
        } else {
            start_unit.min(syms.len())
        };
        let mut budget = BT_STEP_BUDGET;
        for pos in start..=syms.len() {
            let mut caps = BtCaps::new(self.slots);
            if bt_exec(self, &self.insts, &syms, pos, None, &mut caps, &mut budget) {
                return Some(JsCaptures::from_slots(
                    subject,
                    &caps.slots,
                    &units,
                    self.ngroups,
                ));
            }
            if budget == 0 {
                return None;
            }
        }
        None
    }
}

/// Whether any capturing group sits inside a quantified group. JS
/// clears those captures at each iteration; the regex crate keeps a
/// stale participating value, so such patterns run on the backtracking
/// engine which implements the clearing.
fn has_repeated_captures(chars: &[char]) -> bool {
    struct Frame {
        capture: bool,
        inner: bool,
    }
    let mut stack: Vec<Frame> = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '[' => {
                i += 1;
                if i < chars.len() && chars[i] == '^' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            '(' => {
                let capture = if chars.get(i + 1) == Some(&'?') {
                    chars.get(i + 2) == Some(&'<')
                        && !matches!(chars.get(i + 3), Some('=') | Some('!'))
                } else {
                    true
                };
                stack.push(Frame {
                    capture,
                    inner: false,
                });
                i += 1;
            }
            ')' => {
                let f = stack.pop().unwrap_or(Frame {
                    capture: false,
                    inner: false,
                });
                let repeated = match chars.get(i + 1).copied() {
                    Some('*') | Some('+') | Some('?') => true,
                    Some('{') => {
                        let mut j = i + 2;
                        let d0 = j;
                        while j < chars.len() && chars[j].is_ascii_digit() {
                            j += 1;
                        }
                        if j == d0 {
                            false
                        } else if chars.get(j) == Some(&'}') {
                            true
                        } else if chars.get(j) == Some(&',') {
                            j += 1;
                            while j < chars.len() && chars[j].is_ascii_digit() {
                                j += 1;
                            }
                            chars.get(j) == Some(&'}')
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                let holds_capture = f.capture || f.inner;
                if repeated && holds_capture {
                    return true;
                }
                if let Some(parent) = stack.last_mut()
                    && holds_capture
                {
                    parent.inner = true;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    false
}

/// Decide whether a pattern needs the backtracking engine: a
/// lookaround, a numeric backreference that names an existing group, or
/// `\k<name>` when named groups exist.
fn bt_needed(chars: &[char], ncaptures: usize, named: bool) -> bool {
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => match chars.get(i + 1).copied() {
                Some(d) if d.is_ascii_digit() => {
                    let mut j = i + 1;
                    let mut v = 0usize;
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        v = v
                            .saturating_mul(10)
                            .saturating_add(chars[j] as usize - '0' as usize);
                        j += 1;
                    }
                    if v >= 1 && v <= ncaptures {
                        return true;
                    }
                    i = j;
                }
                Some('k') if named => return true,
                Some(_) => i += 2,
                None => i += 1,
            },
            '[' => {
                i += 1;
                if i < chars.len() && chars[i] == '^' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            '(' => {
                if chars.get(i + 1) == Some(&'?') {
                    match chars.get(i + 2) {
                        Some('=') | Some('!') => return true,
                        Some('<') if matches!(chars.get(i + 3), Some('=') | Some('!')) => {
                            return true;
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    false
}

enum VItem {
    Group(Option<String>, VAlts),
}

struct VAlts(Vec<Vec<VItem>>);

fn parse_v_alts_depth(chars: &[char], i: &mut usize, depth: usize, overflow: &mut bool) -> VAlts {
    let mut alts: Vec<Vec<VItem>> = Vec::new();
    if depth >= MAX_REGEX_NESTING {
        *overflow = true;
        *i = chars.len();
        alts.push(Vec::new());
        return VAlts(alts);
    }
    let mut cur: Vec<VItem> = Vec::new();
    while *i < chars.len() {
        match chars[*i] {
            '|' => {
                alts.push(std::mem::take(&mut cur));
                *i += 1;
            }
            ')' => break,
            '\\' => *i += 2,
            '[' => {
                *i += 1;
                if *i < chars.len() && chars[*i] == '^' {
                    *i += 1;
                }
                if *i < chars.len() && chars[*i] == ']' {
                    *i += 1;
                }
                while *i < chars.len() && chars[*i] != ']' {
                    if chars[*i] == '\\' {
                        *i += 1;
                    }
                    *i += 1;
                }
                *i += 1;
            }
            '(' => {
                *i += 1;
                let mut name = None;
                if chars.get(*i) == Some(&'?') {
                    *i += 1;
                    if chars.get(*i) == Some(&'<')
                        && !matches!(chars.get(*i + 1), Some('=') | Some('!'))
                    {
                        *i += 1;
                        let n = read_group_name(chars, i);
                        if *i < chars.len() {
                            *i += 1;
                        }
                        name = Some(n);
                    } else {
                        while *i < chars.len() && !matches!(chars[*i], ':' | ')' | '=' | '!') {
                            *i += 1;
                        }
                        if *i < chars.len() {
                            *i += 1;
                        }
                    }
                }
                let body = parse_v_alts_depth(chars, i, depth + 1, overflow);
                if *i < chars.len() && chars[*i] == ')' {
                    *i += 1;
                }
                cur.push(VItem::Group(name, body));
            }
            _ => *i += 1,
        }
    }
    alts.push(cur);
    VAlts(alts)
}

fn collect_v_names(
    v: &VAlts,
    path: &mut Vec<(usize, usize)>,
    next_id: &mut usize,
    out: &mut Vec<(String, Vec<(usize, usize)>)>,
) {
    let id = if v.0.len() > 1 {
        let id = *next_id;
        *next_id += 1;
        Some(id)
    } else {
        None
    };
    for (k, alt) in v.0.iter().enumerate() {
        if let Some(id) = id {
            path.push((id, k));
        }
        for item in alt {
            let VItem::Group(name, body) = item;
            if let Some(n) = name {
                out.push((n.clone(), path.clone()));
            }
            collect_v_names(body, path, next_id, out);
        }
        if id.is_some() {
            path.pop();
        }
    }
}

/// Duplicate group names are valid only when the two groups sit in
/// different branches of some disjunction (ES2025 duplicate named
/// capturing groups).
fn duplicate_names_valid(chars: &[char]) -> bool {
    let mut i = 0usize;
    let mut overflow = false;
    let tree = parse_v_alts_depth(chars, &mut i, 0, &mut overflow);
    if overflow {
        return false;
    }
    let mut path = Vec::new();
    let mut next_id = 0usize;
    let mut names = Vec::new();
    collect_v_names(&tree, &mut path, &mut next_id, &mut names);
    for a in 0..names.len() {
        for b in (a + 1)..names.len() {
            if names[a].0 != names[b].0 {
                continue;
            }
            let disjoint = names[a]
                .1
                .iter()
                .any(|&(id, br)| names[b].1.iter().any(|&(id2, br2)| id == id2 && br != br2));
            if !disjoint {
                return false;
            }
        }
    }
    true
}

/// Rewrite duplicate named group declarations to unique internal names
/// in the regex-crate pattern (the JS-visible names stay in `JsRegex`).
fn rename_duplicate_groups(pat: &str, dup: &[String]) -> String {
    let chars: Vec<char> = pat.chars().collect();
    let mut out = String::new();
    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut i = 0usize;
    let mut in_class = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            out.push(c);
            if let Some(&e) = chars.get(i + 1) {
                out.push(e);
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if c == '[' && !in_class {
            in_class = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == ']' && in_class {
            in_class = false;
            out.push(c);
            i += 1;
            continue;
        }
        if !in_class && c == '(' && chars.get(i + 1) == Some(&'?') {
            let p = chars.get(i + 2).copied();
            let (is_named, name_start) =
                if p == Some('<') && !matches!(chars.get(i + 3), Some('=') | Some('!')) {
                    (true, i + 3)
                } else if p == Some('P') && chars.get(i + 3) == Some(&'<') {
                    (true, i + 4)
                } else {
                    (false, 0)
                };
            if is_named {
                let mut j = name_start;
                let mut name = String::new();
                while j < chars.len() && chars[j] != '>' {
                    name.push(chars[j]);
                    j += 1;
                }
                let prefix: String = chars[i..name_start].iter().collect();
                out.push_str(&prefix);
                let seen = counts.iter_mut().find(|(n, _)| *n == name);
                let idx = if let Some((_, idx)) = seen {
                    *idx += 1;
                    *idx
                } else {
                    counts.push((name.clone(), 0));
                    0
                };
                if idx > 0 && dup.contains(&name) {
                    out.push_str(&format!("{name}__anadup{idx}"));
                } else {
                    out.push_str(&name);
                }
                if j < chars.len() {
                    out.push('>');
                }
                i = j + usize::from(j < chars.len());
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Count capturing groups and record their names (index 0 is the
/// whole match, always unnamed). Mirrors `count_captures`.
fn prescan_groups(chars: &[char]) -> (usize, Vec<Option<String>>) {
    let mut n = 0usize;
    let mut names: Vec<Option<String>> = vec![None];
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '[' => {
                i += 1;
                if i < chars.len() && chars[i] == '^' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                while i < chars.len() && chars[i] != ']' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            '(' => {
                let named = chars.get(i + 1) == Some(&'?')
                    && chars.get(i + 2) == Some(&'<')
                    && !matches!(chars.get(i + 3), Some('=') | Some('!'));
                if chars.get(i + 1) != Some(&'?') || named {
                    n += 1;
                    if named {
                        let mut j = i + 3;
                        let name = read_group_name(chars, &mut j);
                        names.push(Some(name));
                        i = j;
                    } else {
                        names.push(None);
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    (n, names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(v: &[&str]) -> Vec<usize> {
        v.iter().map(|s| utf16_len(s)).collect()
    }

    #[test]
    fn non_u_dot_consumes_one_code_unit() {
        let m = host_match(".", "", "a😀b").unwrap();
        assert_eq!(m.len(), 4);
        assert_eq!(
            units(&m.iter().map(|s| s.as_str()).collect::<Vec<_>>()),
            [1, 1, 1, 1]
        );
        // Lone halves round-trip as internal markers, one unit each.
        let hs = crate::js_lone_surrogate_string(0xD83D);
        let ls = crate::js_lone_surrogate_string(0xDE00);
        assert_eq!(m, ["a", hs.as_str(), ls.as_str(), "b"]);

        let pairs = host_match("..", "", "a😀b").unwrap();
        let hl = format!("a{hs}");
        let lr = format!("{ls}b");
        assert_eq!(pairs, [hl.as_str(), lr.as_str()]);

        // `u` keeps scalar semantics: one match for the astral char.
        assert_eq!(host_match(".", "u", "a😀b").unwrap(), ["a", "😀", "b"]);
    }

    #[test]
    fn non_u_classes_match_surrogate_halves() {
        let hs = host_exec("[\\uD800-\\uDBFF]", "", "😀").unwrap().unwrap();
        assert_eq!(hs.index, 0);
        assert_eq!(hs.end, 1);
        let hs_ch = crate::js_lone_surrogate_string(0xD83D);
        assert_eq!(hs.groups[0].as_deref(), Some(hs_ch.as_str()));

        let ls = host_exec("[\\uDE00]", "", "a😀b").unwrap().unwrap();
        assert_eq!((ls.index, ls.end), (2, 3));

        // An astral literal in a class is two separate class atoms.
        assert_eq!(host_match("[😀]", "", "😀").unwrap().len(), 2);
        // A range crossing the surrogate block still matches the half.
        assert!(host_exec("[\\uD7FF-\\uE000]", "", "😀").unwrap().is_some());
        // `[]` never matches, `[^]` matches every unit.
        assert!(host_match("[]", "", "😀").unwrap().is_empty());
        assert_eq!(host_match("[^]", "", "😀").unwrap().len(), 2);
    }

    #[test]
    fn non_u_quantifiers_and_anchors_count_units() {
        // 😀+ is HS LS+ : both astral chars match in full.
        let plus = host_match("😀+", "", "😀😀").unwrap();
        assert_eq!(plus, ["😀", "😀"]);
        // 😀{2} is HS LS{2}: the second unit is another HS, so no match.
        assert!(host_match("😀{2}", "", "😀😀").unwrap().is_empty());

        assert_eq!(host_search("^", "", "😀"), Ok(0));
        assert_eq!(host_search("$", "", "😀"), Ok(2));
        assert_eq!(host_search("$", "u", "😀"), Ok(2));
    }

    #[test]
    fn non_u_offsets_are_utf16_indices() {
        // exec /./g twice: the second match starts at unit 1 (the low half).
        let (m1, next1) = exec_at(".", "g", "a😀b", 0).unwrap();
        let m1 = m1.unwrap();
        assert_eq!((m1.index, m1.end, next1), (0, 1, 1));
        let (m2, next2) = exec_at(".", "g", "a😀b", next1).unwrap();
        let m2 = m2.unwrap();
        assert_eq!((m2.index, m2.end, next2), (1, 2, 2));

        assert_eq!(host_search("b", "", "a😀b"), Ok(3));
        assert_eq!(host_search("b", "u", "a😀b"), Ok(3));
        assert_eq!(host_exec("(.)(.)", "", "😀").unwrap().unwrap().index, 0);
    }

    #[test]
    fn non_u_replace_and_split_use_unit_spans() {
        assert_eq!(host_replace(".", "", "a😀b", "X", true), Ok("XXXX".into()));
        assert_eq!(host_replace("..", "", "a😀b", "X", true), Ok("XX".into()));
        let parts = host_split(".", "", "a😀b", -1).unwrap();
        assert_eq!(parts.len(), 5);
        assert!(parts.iter().all(|p| p.as_deref() == Some("")));

        // Group captures splice in, with unit-exact segments.
        let parts = host_split("(.)", "", "a😀", -1).unwrap();
        assert_eq!(parts.len(), 7);
    }

    #[test]
    fn non_u_class_escapes_are_ascii_unit_sets() {
        assert_eq!(host_match("\\w", "g", "a1 é").unwrap(), ["a", "1"]);
        assert_eq!(host_match("\\d", "g", "1٢").unwrap(), ["1"]);
        assert_eq!(
            host_match("\\s", "g", "a b\u{a0}").unwrap(),
            [" ", "\u{a0}"]
        );
        // U+0085 is not JS whitespace; U+FEFF is.
        assert!(host_match("\\s", "", "\u{85}").unwrap().is_empty());
        assert_eq!(host_match("\\s", "", "\u{feff}").unwrap(), ["\u{feff}"]);
        // Negations stay inside the unit alphabet.
        assert_eq!(host_match("\\W", "g", "é_").unwrap(), ["é"]);
        assert_eq!(host_match("\\D", "g", "1٢").unwrap(), ["٢"]);
        assert_eq!(host_match("\\S", "g", "a b").unwrap(), ["a", "b"]);
        // `\w` under `i` does not pick up Unicode case folds.
        assert!(host_match("\\w", "i", "ſ").unwrap().is_empty());
        // `[^\w]` must not match a surrogate half either.
        assert_eq!(host_match("[^\\w]", "g", "😀").unwrap().len(), 2);
    }

    #[test]
    fn non_u_dot_and_multiline_anchors_cover_all_line_terminators() {
        for t in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            let s = format!("x{t}y");
            assert_eq!(
                host_match(".", "g", &s).unwrap(),
                ["x", "y"],
                "dot over {t:?}"
            );
            assert_eq!(
                host_exec("^y", "m", &s).unwrap().unwrap().index,
                2,
                "^ after {t:?}"
            );
            assert_eq!(
                host_exec("x$", "m", &s).unwrap().unwrap().index,
                0,
                "$ before {t:?}"
            );
            assert_eq!(
                host_exec("x.y", "", &s).unwrap(),
                None,
                "dot does not cross {t:?}"
            );
        }
        // CRLF is two terminators: the position between them is both.
        assert_eq!(host_match("^$", "m", "a\r\nb").unwrap(), [""]);
        assert_eq!(host_match("^", "gm", "a\r\nb").unwrap().len(), 3);
        // dotAll matches terminators (but never the internal markers).
        assert_eq!(host_match(".", "gs", "x\ry").unwrap().len(), 3);
    }

    #[test]
    fn non_u_annexb_octal_escapes() {
        assert_eq!(host_match("\\101", "", "A").unwrap(), ["A"]);
        assert_eq!(host_match("\\08", "", "\u{0}8").unwrap(), ["\u{0}8"]);
        assert_eq!(host_match("\\18", "", "\u{1}8").unwrap(), ["\u{1}8"]);
        assert_eq!(host_match("\\8", "", "8").unwrap(), ["8"]);
        assert_eq!(host_match("\\9", "", "9").unwrap(), ["9"]);
        // With one group \18 is octal 1 then "8", not a backreference.
        let m = host_exec("(a)\\18", "", "a\u{1}8").unwrap().unwrap();
        assert_eq!(m.groups[0].as_deref(), Some("a\u{1}8"));
        // A real backreference now matches through the backtracking engine.
        let m = host_exec("(a)\\1", "", "aa").unwrap().unwrap();
        assert_eq!(m.groups[0].as_deref(), Some("aa"));
        assert_eq!(m.groups[1].as_deref(), Some("a"));
        // Two groups make \12 a backreference to group 12 only if it exists;
        // with two groups it stays octal.
        assert!(host_exec("(a)(b)\\12", "", "ab\n").unwrap().is_some());
    }

    #[test]
    fn non_u_class_escapes_in_ranges_and_case() {
        assert_eq!(host_match("[a-\\w]", "g", "a-b").unwrap(), ["a", "-", "b"]);
        assert_eq!(
            host_match("[\\w-\\d]", "g", "a-1").unwrap(),
            ["a", "-", "1"]
        );
        // Astral halves never match an ASCII letter range under `i`.
        assert_eq!(host_match("[a-z]", "gi", "a😀b").unwrap(), ["a", "b"]);
        assert!(host_match("[\\w]", "g", "😀").unwrap().is_empty());
        assert!(host_match("[\\w]", "", "é").unwrap().is_empty());
    }

    #[test]
    fn non_u_multiline_anchors_in_replace_and_split() {
        assert_eq!(
            host_replace("^", "gm", "a\rb", "X", true),
            Ok("Xa\rXb".into())
        );
        assert_eq!(
            host_replace("$", "gm", "a\u{2028}b", "X", true),
            Ok("aX\u{2028}bX".into())
        );
        let parts = host_split("^", "m", "a\nb", -1).unwrap();
        assert_eq!(parts, [Some("a\n".into()), Some("b".into())]);
    }

    #[test]
    fn lookahead_and_lookbehind() {
        // Positive and negative lookahead.
        let m = host_exec("\\d+(?=px)", "", "12px 34em").unwrap().unwrap();
        assert_eq!(m.groups[0].as_deref(), Some("12"));
        // `\d+` backtracks from "12" to "1" so the negative check holds.
        let m = host_exec("\\d+(?!px)", "", "12px").unwrap().unwrap();
        assert_eq!(m.groups[0].as_deref(), Some("1"));
        assert!(host_exec("x(?!y)", "", "xy").unwrap().is_none());
        assert!(host_exec("x(?!y)", "", "xz").unwrap().is_some());
        // A capture inside a positive lookahead persists.
        let m = host_exec("(?=(\\d+))\\d", "", "42").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("42"));
        // A negative lookahead does not leak its capture.
        let m = host_exec("(?!(x))(.)", "", "y").unwrap().unwrap();
        assert_eq!(m.groups[0].as_deref(), Some("y"));
        assert_eq!(m.groups[1], None);
        // Fixed and variable-length lookbehind.
        let m = host_exec("(?<=\\$)\\d+", "", "cost $12").unwrap().unwrap();
        assert_eq!(m.index, 6);
        assert!(host_exec("(?<!\\$)\\d", "", "$1").unwrap().is_none());
        // The run after the `$` is blocked, the next digit is not.
        let m = host_exec("(?<!\\$)\\d+", "", "$12").unwrap().unwrap();
        assert_eq!(m.index, 2);
        let m = host_exec("(?<=ab+)c", "", "abbbc").unwrap().unwrap();
        assert_eq!(m.index, 4);
        // Anchors and word boundaries inside assertions.
        assert!(host_exec("(?<=^)a", "", "ab").unwrap().is_some());
        assert!(host_exec("(?<!^)a", "", "ba").unwrap().is_some());
        assert!(host_exec("a(?=$)", "", "a").unwrap().is_some());
        assert!(host_exec("(?<=\\b)x", "", " x").unwrap().is_some());
        // Nested assertions.
        assert!(host_exec("(?=(?=a)a)", "", "a").unwrap().is_some());
    }

    #[test]
    fn backreferences() {
        let m = host_exec("(a)\\1", "", "aa").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("a"));
        assert_eq!(
            host_match("(\\w+)\\s+\\1", "g", "hey hey ho ho").unwrap(),
            ["hey hey", "ho ho"]
        );
        // Alternation backtracks into the earlier group.
        let m = host_exec("(a|ab)c", "", "abc").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("ab"));
        // A group that did not participate makes the reference empty.
        assert!(host_exec("(a)?\\1b", "", "b").unwrap().is_some());
        // Named reference.
        let m = host_exec("(?<x>ab)\\k<x>", "", "abab").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("ab"));
        // Case-insensitive reference compares folded text.
        assert!(host_exec("(a)\\1", "i", "aA").unwrap().is_some());
        // Across code units without `u`, and as scalars with it.
        assert!(host_exec("(😀)\\1", "", "😀😀").unwrap().is_some());
        assert!(host_exec("(😀)\\1", "u", "😀😀").unwrap().is_some());
        // Forward reference to a group that has not matched yet.
        assert!(host_exec("\\1(a)", "", "a").unwrap().is_some());
    }

    #[test]
    fn backtracking_in_code_unit_mode() {
        // Astral char = two units: a lookahead can sit between the halves.
        let m = host_exec("(.)(?=.)", "", "😀").unwrap().unwrap();
        assert_eq!((m.index, m.end), (0, 1));
        // Lazy quantifier plus lookahead.
        let m = host_exec("(a+?)(?=a)", "", "aaa").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("a"));
        // A match inside a lookahead still maps to unit offsets.
        let m = host_exec("(?=(.))", "", "😀").unwrap().unwrap();
        assert_eq!((m.index, m.end), (0, 0));
        let hs_ch = crate::js_lone_surrogate_string(0xD83D);
        assert_eq!(m.groups[1].as_deref(), Some(hs_ch.as_str()));
        // Bounded repeat and lazy order.
        let m = host_exec("(a{2,3}?)b", "", "aaab").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("aaa"));
        let m = host_exec("(a{2,3})b", "", "aaab").unwrap().unwrap();
        assert_eq!(m.groups[1].as_deref(), Some("aaa"));
    }

    #[test]
    fn backtracking_scan_and_replace() {
        // Global scan keeps JS lastIndex semantics, including empty hits.
        assert_eq!(host_match("a*(?=b)", "g", "aaab").unwrap(), ["aaa", ""]);
        assert_eq!(host_match("(?=a)", "g", "aa").unwrap(), ["", ""]);
        // replace with a lookbehind and a backreference in the replacement.
        assert_eq!(
            host_replace("(?<=a)b", "", "abab", "X", true),
            Ok("aXaX".into())
        );
        assert_eq!(
            host_replace("(\\w)\\1", "g", "aabbc", "[$1]", true),
            Ok("[a][b]c".into())
        );
        // split on a lookahead.
        let parts = host_split("(?=b)", "", "ab", -1).unwrap();
        assert_eq!(parts, [Some("a".into()), Some("b".into())]);
        // Multiline anchors inside an assertion.
        let m = host_exec("(?<=^)b", "m", "a\nb").unwrap().unwrap();
        assert_eq!(m.index, 2);
        // Sticky exec at a lookahead position.
        let (m, next) = exec_at("(?=b)b", "y", "ab", 1).unwrap();
        assert_eq!(m.unwrap().index, 1);
        assert_eq!(next, 2);
        // Inline flags around an assertion.
        assert!(host_exec("(?i:a)(?=B)", "", "aB").unwrap().is_some());
        assert!(host_exec("(?i)(?=A)a", "", "aA").unwrap().is_some());
    }

    #[test]
    fn u_scalar_lone_surrogates_do_not_collide_with_plane15() {
        let lone = crate::js_lone_surrogate_string(0xD83D);
        let real = "\u{F003D}";
        // A real scalar in the old sentinel block must not match a lone
        // surrogate, and vice versa.
        assert!(
            host_exec("\\u{F003D}", "u", lone.as_str())
                .unwrap()
                .is_none()
        );
        assert!(
            host_exec("[\\u{F0000}-\\u{F07FF}]", "u", lone.as_str())
                .unwrap()
                .is_none()
        );
        assert!(host_exec("\\p{Co}", "u", lone.as_str()).unwrap().is_none());
        assert!(host_exec("\\u{F003D}", "u", real).unwrap().is_some());
        // Surrogate classification under properties (Node v26).
        assert!(host_exec("\\P{Co}", "u", lone.as_str()).unwrap().is_some());
        assert!(
            host_exec("\\p{Assigned}", "u", lone.as_str())
                .unwrap()
                .is_some()
        );
        assert!(host_exec("\\p{Any}", "u", lone.as_str()).unwrap().is_some());
        assert!(host_exec("\\P{Any}", "u", lone.as_str()).unwrap().is_none());
        assert!(
            host_exec("\\p{sc=Unknown}", "u", lone.as_str())
                .unwrap()
                .is_some()
        );
        assert!(
            host_exec("\\P{sc=Unknown}", "u", lone.as_str())
                .unwrap()
                .is_none()
        );
        assert!(
            host_exec("\\p{gc=Other}", "u", lone.as_str())
                .unwrap()
                .is_some()
        );
        assert!(host_exec("\\P{L}", "u", lone.as_str()).unwrap().is_some());
        // Lone surrogates still match generic atoms and keep unit offsets.
        let m = host_exec(".", "u", lone.as_str()).unwrap().unwrap();
        assert_eq!((m.index, m.end), (0, 1));
        assert!(host_exec("[^a]", "u", lone.as_str()).unwrap().is_some());
        let mixed = format!("a{lone}b");
        let m = host_exec("a.b", "u", &mixed).unwrap().unwrap();
        assert_eq!((m.index, m.end), (0, 3));
        assert_eq!(
            host_match(".", "gu", &mixed).unwrap(),
            ["a", lone.as_str(), "b"]
        );
        // The default code-unit view never encodes a real scalar there.
        assert!(host_exec("\u{F003D}", "", lone.as_str()).unwrap().is_none());
    }

    #[test]
    fn unicode_syntax_rejects_invalid_escapes_and_stacked_quantifiers() {
        for pat in ["\\a", "\\-", "[\\a]", "a**", "a+*", "a{1}*"] {
            assert!(
                compile(pat, "u").is_err(),
                "pattern {pat:?} must be rejected"
            );
        }
        assert!(compile("[\\-]", "u").is_ok());
        assert!(compile("\\-", "").is_ok());
        assert!(compile("a*?", "u").is_ok());
        assert!(compile("a??", "u").is_ok());
        assert!(compile("a{1,2}?", "u").is_ok());
        assert!(compile("(?<x>a)*", "u").is_ok());
        assert!(compile("a**", "").is_err());
        // `\` escapes for reserved v-class punctuators are accepted.
        assert!(compile("[\\&]", "v").is_ok());
        assert!(compile("[\\&]", "u").is_err());
        assert!(compile("\\cA", "u").is_ok());
        assert!(compile("\\d\\w\\s", "u").is_ok());
    }

    #[test]
    fn backtracking_repeat_bound_and_v_negated_single_char_q() {
        // Bounds above the backtracking expansion limit surface as an
        // explicit SyntaxError (Node accepts the pattern: recorded
        // divergence, pinned here so the bound stays visible).
        let e = match compile("a{100001}(?=b)", "") {
            Err(e) => e,
            Ok(_) => panic!("repeat above the backtracking limit must Err"),
        };
        assert!(
            e.contains("repeat exceeds the backtracking limit"),
            "unexpected error: {e}"
        );
        assert!(compile("a{2,1}", "").is_err());
        // Negated v-class with single-code-point \q alternatives is
        // valid: matches every single code point except 'a'.
        assert!(compile("[^\\q{a}]", "v").is_ok());
        assert!(compile("[^[\\q{a}]]", "v").is_ok());
        assert!(compile("[^\\q{ab}]", "v").is_err());
        assert!(compile("[^\\p{Basic_Emoji}]", "v").is_err());
        assert!(!host_test("[^\\q{a}]", "v", "a").unwrap());
        assert!(host_test("[^\\q{a}]", "v", "b").unwrap());
    }

    struct RegexFuzzRng(u64);

    impl RegexFuzzRng {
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

    fn gen_regex_atom(rng: &mut RegexFuzzRng, depth: u32) -> String {
        if depth == 0 {
            const ATOMS: &[&str] = &[
                "a",
                "b",
                "0",
                ".",
                "\\d",
                "\\w",
                "\\s",
                "\\D",
                "\\W",
                "\\S",
                "\\b",
                "\\B",
                "^",
                "$",
                "[a-c]",
                "[^b]",
                "[\\u0041-\\u005A]",
                "[\\u{1F600}-\\u{1F64F}]",
                "😀",
                "é",
                "\\u0041",
                "\\x41",
                "\\0",
                "\\1",
                "(?:)",
                "(?=a)",
                "(?!b)",
                "(?<=a)",
                "(?<!b)",
            ];
            return ATOMS[rng.below(ATOMS.len() as u32) as usize].to_string();
        }
        let inner = gen_regex_pattern(rng, depth - 1);
        let body = match rng.below(7) {
            0 => format!("(?:{inner})"),
            1 => format!("({inner})"),
            2 => format!("(?<g{depth}>{inner})"),
            3 => format!("(?:{inner}|{})", gen_regex_atom(rng, depth - 1)),
            4 => format!("(?i:{inner})"),
            5 => format!("(?={inner})"),
            _ => format!("(?!{inner})"),
        };
        const QUANT: &[&str] = &["", "", "?", "*", "+", "{0,2}", "{1,3}", "??", "*?", "+?"];
        format!("{body}{}", QUANT[rng.below(QUANT.len() as u32) as usize])
    }

    fn gen_regex_pattern(rng: &mut RegexFuzzRng, depth: u32) -> String {
        let parts = 1 + rng.below(3);
        let mut out = String::new();
        for _ in 0..parts {
            out.push_str(&gen_regex_atom(rng, depth));
            if rng.below(4) == 0 {
                out.push('|');
            }
        }
        if rng.below(6) == 0 {
            out.push('\\');
            out.push_str(&format!("{}", rng.below(3)));
        }
        out
    }

    fn regex_fuzz_subject(rng: &mut RegexFuzzRng) -> String {
        const SEEDS: &[&str] = &[
            "",
            "a",
            "ab",
            "aaa",
            "abc123",
            "A",
            "a😀b",
            "😀😀",
            "a\nb",
            "\0a",
            "éé",
            "xxxxxxxxxxxx",
        ];
        if rng.coin() {
            return SEEDS[rng.below(SEEDS.len() as u32) as usize].to_string();
        }
        const CHARS: &[char] = &['a', 'b', 'c', '0', '1', 'A', ' ', '\n', '\0', 'é', '😀'];
        let len = rng.below(10);
        (0..len)
            .map(|_| CHARS[rng.below(CHARS.len() as u32) as usize])
            .collect()
    }

    fn regex_fuzz_replacement(rng: &mut RegexFuzzRng) -> String {
        const PARTS: &[&str] = &["", "x", "$&", "$1", "$<g1>", "$$", "$`", "$'", "\\$1", "💥"];
        let n = rng.below(3);
        (0..n)
            .map(|_| PARTS[rng.below(PARTS.len() as u32) as usize])
            .collect()
    }

    #[test]
    fn fuzz_regex_compile_and_match_never_panics() {
        const FLAG_CHARS: &[&str] = &[
            "", "g", "i", "m", "s", "u", "v", "y", "d", "gi", "gu", "gv", "misy", "dgimsuy", "uu",
            "uv", "x", "gg",
        ];
        for seed in 0..350u64 {
            let mut rng = RegexFuzzRng::new(seed ^ 0xBE60_1A5E);
            let depth = 1 + rng.below(2);
            let pattern = gen_regex_pattern(&mut rng, depth);
            let raw_flags = FLAG_CHARS[rng.below(FLAG_CHARS.len() as u32) as usize];
            let subject = regex_fuzz_subject(&mut rng);
            let replacement = regex_fuzz_replacement(&mut rng);
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let normalized = match normalize_flags(raw_flags) {
                    Ok(f) => f,
                    Err(_) => {
                        assert!(compile(&pattern, raw_flags).is_err());
                        return;
                    }
                };
                let Ok(re) = compile(&pattern, &normalized) else {
                    return;
                };
                let _ = re.capture_count();
                let _ = re.is_unicode();
                let _ = re.captures_at(&subject, rng.below(4) as usize);
                let _ = re.is_match(&subject);
                let _ = re.find_iter(&subject);
                let _ = host_test(&pattern, &normalized, &subject);
                let _ = host_exec(&pattern, &normalized, &subject);
                let _ = host_match(&pattern, &normalized, &subject);
                let _ = host_search(&pattern, &normalized, &subject);
                let _ = host_split(&pattern, &normalized, &subject, rng.below(6) as i64);
                let _ = host_replace(&pattern, &normalized, &subject, &replacement, rng.coin());
                let _ = exec_at(&pattern, &normalized, &subject, rng.below(6) as i64);
                let _ = test_at(&pattern, &normalized, &subject, rng.below(6) as i64);
            }));
            assert!(
                run.is_ok(),
                "seed {seed}: regex panicked on pattern {pattern:?} flags {raw_flags:?} subject {subject:?}"
            );
        }
    }

    #[test]
    fn fuzz_regex_mutated_patterns_never_panic() {
        const SEEDS: &[&str] = &[
            "(a+)+b",
            "(?<x>a)\\k<x>",
            "(?<=a)b",
            "[\\u{1F600}-\\u{1F64F}]",
            "(?:a|b)*?c",
            "(?i:a)(?=B)",
            "\\p{Letter}+",
            "[^\\q{a}]",
        ];
        const CHARS: &[char] = &[
            '(', ')', '[', ']', '{', '}', '\\', '/', '?', '<', '>', '=', '!', ':', '|', '*', '+',
            '-', '^', '$', '.', ',', 'a', 'b', '0', '1', 'u', 'd', 'w', 's', 'k', 'p', 'q', 'é',
            '💥', '\0',
        ];
        for seed in 0..500u64 {
            let mut rng = RegexFuzzRng::new(seed ^ 0xBAD_5EED);
            let base = SEEDS[(seed as usize) % SEEDS.len()];
            let mut chars: Vec<char> = base.chars().collect();
            for _ in 0..1 + rng.below(5) {
                match rng.below(3) {
                    0 => {
                        let at = rng.below(chars.len() as u32 + 1) as usize;
                        chars.insert(at, CHARS[rng.below(CHARS.len() as u32) as usize]);
                    }
                    1 if !chars.is_empty() => {
                        let at = rng.below(chars.len() as u32) as usize;
                        chars.remove(at);
                    }
                    _ if !chars.is_empty() => {
                        let at = rng.below(chars.len() as u32) as usize;
                        chars[at] = CHARS[rng.below(CHARS.len() as u32) as usize];
                    }
                    _ => {}
                }
            }
            let pattern: String = chars.into_iter().collect();
            let subject = regex_fuzz_subject(&mut rng);
            let flags = if rng.coin() { "u" } else { "" };
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if compile(&pattern, flags).is_ok() {
                    let _ = host_exec(&pattern, flags, &subject);
                    let _ = host_replace(&pattern, flags, &subject, "$1$x$", true);
                    let _ = host_split(&pattern, flags, &subject, 8);
                }
            }));
            assert!(
                run.is_ok(),
                "seed {seed}: mutated regex panicked on pattern {pattern:?} flags {flags:?}"
            );
        }
    }

    #[test]
    fn backtracking_quantifier_bombs_are_budget_bounded() {
        // Patterns that would take super-linear backtracking on a long
        // non-matching subject must return promptly via the step budget.
        let subject = format!("{}!", "a".repeat(5000));
        for pat in [
            "(a+)+$",
            "(a|aa)+$",
            "(a*)*b",
            "(a+)+b",
            "((a+)+)+$",
            "(?=(a+)+$)",
            "(a+\\1?){1,2}b",
        ] {
            let r = host_exec(pat, "", &subject).unwrap();
            assert!(r.is_none(), "pattern {pat:?} unexpectedly matched");
        }
        // Same bomb with a backreference on a shorter non-matching subject.
        let short = format!("{}!", "a".repeat(61));
        assert!(host_exec("(a+)\\1$", "", &short).unwrap().is_none());
        // A normal backtracking match still works after the bomb paths.
        assert!(host_exec("(a+)+$", "", &"a".repeat(40)).unwrap().is_some());
    }
}
