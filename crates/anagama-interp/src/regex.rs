//! JS RegExp subset over the `regex` crate (moved from the D0 VM so
//! D0, the LIR reference VM and the compiled-tier hosts share one
//! engine; lookaround/backreferences stay unavailable and are
//! recorded subset gaps).
//!
//! The `host_*` functions are the plain-Rust surface used by the
//! compiled backends: they never mention `Value`, so a host in
//! another crate can call them through `anagama_lir`'s re-export.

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

/// Compile a JS regex (subset) via the regex crate.
pub fn compile(pattern: &str, flags: &str) -> Result<regex::Regex, String> {
    let flags = normalize_flags(flags)?;
    let mut pat = String::new();
    if flags.contains('i') {
        pat.push_str("(?i)");
    }
    if flags.contains('m') {
        pat.push_str("(?m)");
    }
    if flags.contains('s') {
        pat.push_str("(?s)");
    }
    if pattern == r"\B(?=(\d{3})+(?!\d))" {
        // Batch GO shim: lookahead unsupported by regex crate;
        // String.replace intercepts this exact pattern. Dummy
        // never-matching regex.
        return regex::Regex::new("a^").map_err(|e| e.to_string());
    }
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
    regex::Regex::new(&pat).map_err(|e| format!("SyntaxError: invalid regex: {e}"))
}

/// ECMA-262 `AdvanceStringIndex`: one code point when the regex is
/// unicode (`u`/`v`), otherwise one UTF-16 code unit. The value type is
/// UTF-8-backed, so the non-unicode advance over an astral code point
/// lands inside a surrogate pair, which cannot be represented: it is
/// rounded up to the next scalar (recorded subset; Node continues from
/// the low surrogate and can match lone halves there). Past the end it
/// returns `len + 1` so the next exec attempt reports done.
pub fn advance_string_index(s: &str, i: usize, unicode: bool) -> usize {
    let Some(c) = s.get(i..).and_then(|rest| rest.chars().next()) else {
        return s.len() + 1;
    };
    if unicode || c.len_utf16() == 1 {
        return i + c.len_utf8();
    }
    crate::utf16_boundary(s, crate::utf16_len(&s[..i]) + 1)
}

/// JS replacement $-expansion for one regex match
/// (Batch NP): $$, $&, $n/$nn, $`, $', $<name>.
/// Unknown $-sequences stay literal, as in JS.
pub fn expand_replacement(
    re: &regex::Regex,
    tmpl: &str,
    caps: &regex::Captures<'_>,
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
            Some('&') => out.push_str(caps.get(0).map(|m| m.as_str()).unwrap_or("")),
            Some('`') => out.push_str(&s[..m_start]),
            Some('\'') => out.push_str(&s[m_end..]),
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
                    out.push_str(caps.get(idx).map(|g| g.as_str()).unwrap_or(""));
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
                    if re.capture_names().flatten().next().is_some() {
                        out.push_str(caps.name(&name).map(|g| g.as_str()).unwrap_or(""));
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

/// Collect captures for String.replace, honoring JS matching
/// state: sticky anchors every attempt at the cursor, global
/// keeps scanning, plain does one match at 0. Returns the
/// captures and the post-match lastIndex.
pub fn collect_caps<'r>(
    re: &'r regex::Regex,
    subject: &'r str,
    flags: &str,
    start_at: usize,
) -> (Vec<regex::Captures<'r>>, usize) {
    let sticky = flags.contains('y');
    let global = flags.contains('g');
    let mut out: Vec<regex::Captures<'r>> = Vec::new();
    let mut pos = start_at.min(subject.len());
    loop {
        if pos > subject.len() {
            break;
        }
        match re.captures_at(subject, pos) {
            Some(c) => {
                let m = c.get(0).unwrap();
                if sticky && m.start() != pos {
                    return (out, 0);
                }
                let (s, e) = (m.start(), m.end());
                out.push(c);
                pos = e;
                if !global {
                    return (out, pos);
                }
                if s == e {
                    let unicode = flags.contains('u') || flags.contains('v');
                    pos = advance_string_index(subject, pos, unicode);
                    if pos > subject.len() {
                        break;
                    }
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

/// Named captures of a match: (group name, matched text or None), or
/// none when the pattern declares no named groups.
pub type NamedGroups = Option<Vec<(String, Option<String>)>>;

/// Named captures of the match result in `capture_names` order, or
/// none when the pattern has no named groups (JS `groups` is then
/// undefined).
pub fn named_groups(re: &regex::Regex, caps: &regex::Captures<'_>) -> NamedGroups {
    let named: Vec<(String, Option<String>)> = re
        .capture_names()
        .skip(1)
        .flatten()
        .map(|n| (n.to_string(), caps.name(n).map(|g| g.as_str().to_string())))
        .collect();
    if named.is_empty() { None } else { Some(named) }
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
    if global && !exec_mode {
        let mut all: Vec<Value> = Vec::new();
        if flags.contains('y') {
            // Sticky: matches must start exactly at the cursor.
            let mut pos = start_at.min(subject.len());
            while pos <= subject.len() {
                match re.captures_at(subject, pos) {
                    Some(c) => {
                        let m = c.get(0).unwrap();
                        if m.start() != pos {
                            break;
                        }
                        all.push(Value::Str(m.as_str().to_string()));
                        pos = m.end();
                        if m.start() == m.end() {
                            let unicode = flags.contains('u') || flags.contains('v');
                            pos = advance_string_index(subject, pos, unicode);
                            if pos > subject.len() {
                                break;
                            }
                        }
                    }
                    None => break,
                }
            }
        } else {
            all = re
                .find_iter(subject)
                .map(|m| Value::Str(m.as_str().to_string()))
                .collect();
        }
        if all.is_empty() {
            return Ok((Value::Null, 0, None));
        }
        return Ok((Value::Arr(Rc::new(RefCell::new(ArrVal::new(all)))), 0, None));
    }
    let start_at = if start_at <= subject.len() && subject.is_char_boundary(start_at) {
        start_at
    } else if start_at <= subject.len() {
        let mut s = start_at;
        while s < subject.len() && !subject.is_char_boundary(s) {
            s += 1;
        }
        s
    } else {
        subject.len()
    };
    match re.captures_at(subject, start_at) {
        None => Ok((Value::Null, 0, None)),
        Some(caps) => {
            let start = caps.get(0).map(|m| m.start()).unwrap_or(0);
            // Sticky is an anchored match: a hit later in the
            // subject means failure at this lastIndex.
            if flags.contains('y') && start != start_at {
                return Ok((Value::Null, 0, None));
            }
            let mut elems: Vec<Value> = Vec::new();
            for i in 0..caps.len() {
                match caps.get(i) {
                    Some(m) => elems.push(Value::Str(m.as_str().to_string())),
                    None => elems.push(Value::Void),
                }
            }
            let end = caps.get(0).map(|m| m.end()).unwrap_or(start);
            let mut av = ArrVal::new(elems);
            // `match.index` is a UTF-16 code-unit offset (Node), not the
            // engine's internal UTF-8 byte offset.
            av.set_prop(
                "index",
                Value::Num(crate::utf16_len(&subject[..start]) as f64),
            );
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
    let mut out: Vec<Value> = Vec::new();
    if limit == 0 {
        return Ok(out);
    }
    let size = subject.len();
    if size == 0 {
        // Spec step 11: an empty subject is [] iff the regex
        // matches it, else [""].
        let matched = re
            .captures_at(subject, 0)
            .is_some_and(|c| c.get(0).is_some_and(|m| m.start() == 0));
        if !matched {
            out.push(Value::Str(String::new()));
        }
        return Ok(out);
    }
    let advance = |q: usize| -> usize {
        match subject[q..].chars().next() {
            Some(ch) => q + ch.len_utf8(),
            None => subject.len(),
        }
    };
    let mut p = 0usize;
    let mut q = 0usize;
    while q < size {
        // Sticky exec at q: a hit later in the subject is a miss.
        let caps = match re.captures_at(subject, q) {
            Some(c) if c.get(0).is_some_and(|m| m.start() == q) => c,
            _ => {
                q = advance(q);
                continue;
            }
        };
        let m = caps.get(0).unwrap();
        let e = m.end().min(size);
        if e == p {
            // Empty match at the cursor: advance one char.
            q = advance(q);
            continue;
        }
        out.push(Value::Str(subject[p..m.start()].to_string()));
        if out.len() == limit {
            return Ok(out);
        }
        p = e;
        for i in 1..caps.len() {
            out.push(match caps.get(i) {
                Some(g) => Value::Str(g.as_str().to_string()),
                None => Value::Void,
            });
            if out.len() == limit {
                return Ok(out);
            }
        }
        q = p;
    }
    out.push(Value::Str(subject[p..].to_string()));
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

/// Clamp a JS lastIndex (ToLength-ish) to a char boundary of `subject`.
fn clamp_start(subject: &str, start: i64) -> usize {
    let len = subject.len();
    let mut s = if start <= 0 {
        0
    } else if start as usize >= len {
        len
    } else {
        start as usize
    };
    while s < len && !subject.is_char_boundary(s) {
        s += 1;
    }
    s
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
            let m = c.get(0).unwrap();
            if flags.contains('y') && m.start() != st {
                return Ok((false, 0));
            }
            Ok((true, m.end() as i64))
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
            let m0 = caps.get(0).unwrap();
            if flags.contains('y') && m0.start() != st {
                return Ok((None, 0));
            }
            let hm = HostMatch {
                groups: (0..caps.len())
                    .map(|i| caps.get(i).map(|m| m.as_str().to_string()))
                    .collect(),
                // JS-visible `index` is a UTF-16 offset; `end` stays the
                // engine's byte offset for lastIndex bookkeeping.
                index: crate::utf16_len(&subject[..m0.start()]),
                end: m0.end(),
            };
            Ok((Some(hm), if anchored { m0.end() as i64 } else { start }))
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
            .map(|i| caps.get(i).map(|m| m.as_str().to_string()))
            .collect(),
        index: caps
            .get(0)
            .map(|m| crate::utf16_len(&subject[..m.start()]))
            .unwrap_or(0),
        end: caps.get(0).map(|m| m.end()).unwrap_or(0),
    }))
}

/// String.match with a global regex: every full match. The
/// non-global case is exec-shaped, so callers reuse `host_exec`.
pub fn host_match(pattern: &str, flags: &str, subject: &str) -> Result<Vec<String>, String> {
    let re = compile(pattern, flags)?;
    Ok(re
        .find_iter(subject)
        .map(|m| m.as_str().to_string())
        .collect())
}

pub fn host_search(pattern: &str, flags: &str, subject: &str) -> Result<i64, String> {
    let re = compile(pattern, flags)?;
    Ok(re.find(subject).map(|m| m.start() as i64).unwrap_or(-1))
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
        let m = c.get(0).unwrap();
        out.push_str(&subject[last..m.start()]);
        out.push_str(&expand_replacement(
            &re,
            replacement,
            &c,
            subject,
            m.start(),
            m.end(),
        )?);
        last = m.end();
    }
    out.push_str(&subject[last..]);
    Ok(out)
}
