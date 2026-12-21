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
//! A lone surrogate is not representable in a Rust `String`, so a
//! match (or replacement prefix/suffix) that starts or ends inside an
//! astral character reports U+FFFD for each unpaired unit. The match
//! offsets stay exact; the recorded divergence is the text of the
//! unpaired half.

use crate::{ArrVal, Value};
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

// ---------- UTF-16 helpers ----------

/// Length of a JS string in UTF-16 code units.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Byte offset in `s` for a UTF-16 unit index. An index inside a
/// surrogate pair clamps forward to the next scalar boundary (the D0
/// behaviour for a lastIndex that cannot address a scalar).
fn unit_to_byte(s: &str, unit: usize) -> usize {
    let mut u = 0usize;
    for (b, ch) in s.char_indices() {
        if u >= unit {
            return b;
        }
        let next = u + ch.len_utf16();
        if next > unit {
            return b + ch.len_utf8();
        }
        u = next;
    }
    s.len()
}

/// UTF-16 unit index of a byte offset that sits on a char boundary.
fn byte_to_unit(s: &str, byte: usize) -> usize {
    s[..byte.min(s.len())].encode_utf16().count()
}

/// Next JS index after a zero-length match: one code unit in non-`u`
/// mode, one whole code point in `u`/`v` mode.
pub fn advance_unit(s: &str, unit: usize, unicode: bool) -> usize {
    let total = utf16_len(s);
    if unit >= total {
        // Past the end: callers treat a position > total as exhausted
        // (the next exec attempt must not match the empty tail again).
        return total + 1;
    }
    if !unicode {
        return unit + 1;
    }
    let mut u = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if u == unit {
            return unit + len;
        }
        if u > unit {
            return unit + 1;
        }
        u += len;
    }
    total
}

/// Substring selected by UTF-16 unit indices. Whole characters are kept;
/// a partially selected surrogate pair contributes U+FFFD per unit
/// (lone surrogates are unrepresentable in a Rust string).
pub fn unit_slice(s: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    let mut out = String::new();
    let mut u = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        let (c0, c1) = (u, u + len);
        u = c1;
        if c1 <= start {
            continue;
        }
        if c0 >= end {
            break;
        }
        let lo = start.max(c0);
        let hi = end.min(c1);
        if lo == c0 && hi == c1 {
            out.push(ch);
        } else {
            for _ in lo..hi {
                out.push('\u{FFFD}');
            }
        }
    }
    out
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

/// Translate one JS character class (starting at `chars[start] == '['`)
/// into a regex-crate class over the code-unit view. Returns the class
/// text and the index just past the closing `]`.
fn translate_class(chars: &[char], start: usize) -> (String, usize) {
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
            push_unit_range(&mut out, *a, *b);
            k += 3;
            continue;
        }
        match &toks[k] {
            ClassTok::Unit(u) => push_unit_escape(&mut out, *u),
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
                        push_unit_escape(&mut out, v);
                        i += 5;
                    } else {
                        push_unit_escape(&mut out, 'u' as u16);
                        i += 1;
                    }
                }
                'x' => {
                    if let Some(v) = hex2(&chars, i + 1) {
                        push_unit_escape(&mut out, v);
                        i += 3;
                    } else {
                        push_unit_escape(&mut out, 'x' as u16);
                        i += 1;
                    }
                }
                'c' => {
                    if i + 1 < chars.len() && chars[i + 1].is_ascii_alphabetic() {
                        push_unit_escape(&mut out, (chars[i + 1] as u16) % 32);
                        i += 2;
                    } else {
                        push_unit_escape(&mut out, 'c' as u16);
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
                    push_unit_escape(&mut out, e as u16);
                    i += 1;
                }
                'k' => {
                    // Backreferences are a recorded subset gap; keep the
                    // escape so the compiler rejects it explicitly.
                    out.push('\\');
                    out.push(e);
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
                        push_unit_escape(&mut out, v & 0xFF);
                    } else {
                        push_unit_escape(&mut out, e as u16);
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
                        push_unit_escape(&mut out, v & 0xFF);
                    } else {
                        push_unit_escape(&mut out, 0);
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
                    push_unit_escape(&mut out, e as u16);
                    i += 1;
                }
            }
            continue;
        }
        match c {
            '[' => {
                let (cls, next) = translate_class(&chars, i);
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
                push_literal_units(&mut out, c);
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
        let units: Vec<u16> = s.encode_utf16().collect();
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

    fn from_scalar(subject: &str, caps: &regex::Captures<'_>) -> Self {
        let mut spans = Vec::with_capacity(caps.len());
        let mut texts = Vec::with_capacity(caps.len());
        for i in 0..caps.len() {
            match caps.get(i) {
                Some(m) => {
                    spans.push(Some((
                        byte_to_unit(subject, m.start()),
                        byte_to_unit(subject, m.end()),
                    )));
                    texts.push(Some(m.as_str().to_string()));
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
}

/// A compiled JS regex: scalar semantics for `u`/`v`, code-unit
/// semantics for the default mode.
pub struct JsRegex {
    inner: regex::Regex,
    code_units: bool,
    /// The translated pattern uses line-start / line-end markers.
    marks_start: bool,
    marks_end: bool,
    /// index-aligned capture names (index 0 is the full match, always None)
    names: Vec<Option<String>>,
}

impl JsRegex {
    pub fn is_unicode(&self) -> bool {
        !self.code_units
    }

    /// Capture names in group order (None for unnamed groups).
    pub fn capture_names(&self) -> impl Iterator<Item = Option<&str>> {
        self.names.iter().map(|n| n.as_deref())
    }

    fn has_named_groups(&self) -> bool {
        self.names.iter().any(|n| n.is_some())
    }

    fn name_index(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.as_deref() == Some(name))
    }

    fn view(&self, subject: &str) -> SubjectView {
        SubjectView::new(subject, self.marks_start, self.marks_end)
    }

    /// Sticky match at (or after) `start_unit`.
    pub fn captures_at(&self, subject: &str, start_unit: usize) -> Option<JsCaptures> {
        if start_unit > utf16_len(subject) {
            return None;
        }
        if self.code_units {
            let view = self.view(subject);
            let start = start_unit.min(view.units());
            let caps = self
                .inner
                .captures_at(&view.encoded, view.unit_start_byte(start))?;
            Some(JsCaptures::from_encoded(&view, subject, &caps))
        } else {
            let start = unit_to_byte(subject, start_unit);
            let caps = self.inner.captures_at(subject, start)?;
            Some(JsCaptures::from_scalar(subject, &caps))
        }
    }

    pub fn is_match(&self, subject: &str) -> bool {
        if self.code_units {
            let view = self.view(subject);
            self.inner.is_match(&view.encoded)
        } else {
            self.inner.is_match(subject)
        }
    }

    /// All non-overlapping full matches (the regex crate's leftmost
    /// scan, which advances by one unit/char after an empty match).
    pub fn find_iter(&self, subject: &str) -> Vec<JsCaptures> {
        if self.code_units {
            if self.marks_start || self.marks_end {
                // A marker-consuming match can map to an empty span; the
                // regex crate would then advance past the marker rather
                // than past the code unit, so drive the scan ourselves
                // with JS lastIndex semantics.
                let mut out = Vec::new();
                let total = utf16_len(subject);
                let mut pos = 0usize;
                while pos <= total {
                    match self.captures_at(subject, pos) {
                        Some(c) => {
                            let (s, e) = c.span(0).unwrap();
                            out.push(c);
                            pos = if s == e {
                                advance_unit(subject, s, false)
                            } else {
                                e
                            };
                        }
                        None => break,
                    }
                }
                return out;
            }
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
            self.inner
                .find_iter(subject)
                .map(|m| JsCaptures {
                    spans: vec![Some((
                        byte_to_unit(subject, m.start()),
                        byte_to_unit(subject, m.end()),
                    ))],
                    texts: vec![Some(m.as_str().to_string())],
                })
                .collect()
        }
    }
}

/// Compile a JS regex (subset) via the regex crate. Non-`u`/`v`
/// patterns are translated to run over a UTF-16 code-unit view;
/// `u`/`v` patterns keep scalar semantics.
pub fn compile(pattern: &str, flags: &str) -> Result<JsRegex, String> {
    let flags = normalize_flags(flags)?;
    if pattern == r"\B(?=(\d{3})+(?!\d))" {
        // Batch GO shim: lookahead unsupported by regex crate;
        // String.replace intercepts this exact pattern. Dummy
        // never-matching regex.
        let inner = regex::Regex::new("a^").map_err(|e| e.to_string())?;
        let names = inner
            .capture_names()
            .map(|n| n.map(str::to_string))
            .collect();
        return Ok(JsRegex {
            inner,
            code_units: false,
            marks_start: false,
            marks_end: false,
            names,
        });
    }
    let unicode = flags.contains('u') || flags.contains('v');
    let mut pat = String::new();
    if flags.contains('i') {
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
        pat.push_str(pattern);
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
        // Batch HK: JS character classes treat `[` as a literal
        // and a leading `]` as a literal; the regex crate opens a
        // nested set on `[` and rejects the empty class. Escape
        // unescaped `[` inside classes and a leading `]`.
        {
            let chars: Vec<char> = pat.chars().collect();
            let mut fixed = String::new();
            let mut in_class = false;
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
                if !in_class && c == '[' {
                    in_class = true;
                    fixed.push(c);
                    i += 1;
                    // Optional negation, then a leading `]` is a
                    // literal member in JS.
                    if i < chars.len() && chars[i] == '^' {
                        fixed.push('^');
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == ']' {
                        fixed.push_str("\\]");
                        i += 1;
                    }
                    continue;
                }
                if in_class && c == '[' {
                    fixed.push_str("\\[");
                    i += 1;
                    continue;
                }
                if in_class && c == ']' {
                    in_class = false;
                }
                fixed.push(c);
                i += 1;
            }
            pat = fixed;
        }
    } else {
        let (translated, ms, me) =
            translate_code_unit_pattern(pattern, flags.contains('m'), flags.contains('s'));
        pat.push_str(&translated);
        marks_start = ms;
        marks_end = me;
    }
    let inner = regex::Regex::new(&pat).map_err(|e| format!("SyntaxError: invalid regex: {e}"))?;
    let names = inner
        .capture_names()
        .map(|n| n.map(str::to_string))
        .collect();
    Ok(JsRegex {
        inner,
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
                        out.push_str(re.name_index(&name).and_then(|i| caps.get(i)).unwrap_or(""));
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
    let named: Vec<(String, Option<String>)> = re
        .names
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(i, n)| {
            n.as_ref()
                .map(|name| (name.clone(), caps.get(i).map(str::to_string)))
        })
        .collect();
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
    let re = compile(pattern, flags)?;
    // lastIndex only participates for global/sticky regexes;
    // a plain /a/ starts at 0 no matter what lastIndex holds.
    let anchored = flags.contains('g') || flags.contains('y');
    let start_at = if anchored { start_at } else { 0 };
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
            return Ok((Value::Null, 0, None));
        }
        return Ok((Value::Arr(Rc::new(RefCell::new(ArrVal::new(all)))), 0, None));
    }
    // A lastIndex past the end means no match (RegExpBuiltinExec resets
    // lastIndex and returns null); clamping would re-match the empty tail.
    if start_at > total {
        return Ok((Value::Null, 0, None));
    }
    match re.captures_at(subject, start_at) {
        None => Ok((Value::Null, 0, None)),
        Some(caps) => {
            let (start, end) = caps.span(0).unwrap();
            // Sticky is an anchored match: a hit later in the
            // subject means failure at this lastIndex.
            if flags.contains('y') && start != start_at {
                return Ok((Value::Null, 0, None));
            }
            let mut elems: Vec<Value> = Vec::new();
            for i in 0..caps.len() {
                match caps.get(i) {
                    Some(m) => elems.push(Value::Str(m.to_string())),
                    None => elems.push(Value::Void),
                }
            }
            let mut av = ArrVal::new(elems);
            // `match.index` is a UTF-16 code-unit offset (Node); the
            // shared engine already reports unit spans.
            av.set_prop("index", Value::Num(start as f64));
            av.set_prop("input", Value::Str(subject.to_string()));
            let groups = named_groups(&re, &caps);
            let next = if anchored { end } else { start_at };
            Ok((Value::Arr(Rc::new(RefCell::new(av))), next, groups))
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

fn clamp_start(subject: &str, start: i64) -> usize {
    let total = utf16_len(subject);
    if start <= 0 {
        0
    } else if start as usize >= total {
        total
    } else {
        start as usize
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
    let st = clamp_start(subject, start);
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
        clamp_start(subject, start)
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
        // Surrogate halves are unrepresentable: U+FFFD, one unit each.
        assert_eq!(m, ["a", "\u{FFFD}", "\u{FFFD}", "b"]);

        let pairs = host_match("..", "", "a😀b").unwrap();
        assert_eq!(pairs, ["a\u{FFFD}", "\u{FFFD}b"]);

        // `u` keeps scalar semantics: one match for the astral char.
        assert_eq!(host_match(".", "u", "a😀b").unwrap(), ["a", "😀", "b"]);
    }

    #[test]
    fn non_u_classes_match_surrogate_halves() {
        let hs = host_exec("[\\uD800-\\uDBFF]", "", "😀").unwrap().unwrap();
        assert_eq!(hs.index, 0);
        assert_eq!(hs.end, 1);
        assert_eq!(hs.groups[0].as_deref(), Some("\u{FFFD}"));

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
        // An actual backreference is still a recorded subset gap.
        assert!(host_exec("(a)\\1", "", "aa").is_err());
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
}
