//! Host runtime called from JIT/AOT code. No GC this session (ADR-8 Q4):
//! allocations are leaked for the process lifetime — honest bump-only model.

use std::io::Write as _;
use std::sync::{Arc, Mutex};

/// Optional print capture for tests: when set, anagama_print_* append to the
/// buffer instead of stdout. Default (None) preserves stdout behavior.
static PRINT_CAPTURE: Mutex<Option<Arc<Mutex<String>>>> = Mutex::new(None);
static PRINT_LINE: Mutex<String> = Mutex::new(String::new());
static PRINT_LINE_HAS_ARG: Mutex<bool> = Mutex::new(false);

pub fn capture_prints() -> Arc<Mutex<String>> {
    let buf = Arc::new(Mutex::new(String::new()));
    *PRINT_CAPTURE.lock().unwrap() = Some(buf.clone());
    PRINT_LINE.lock().unwrap().clear();
    *PRINT_LINE_HAS_ARG.lock().unwrap() = false;
    buf
}

pub fn stop_capture() {
    *PRINT_CAPTURE.lock().unwrap() = None;
    PRINT_LINE.lock().unwrap().clear();
    *PRINT_LINE_HAS_ARG.lock().unwrap() = false;
}

/// LIR print ops are line fragments: arguments are separated by one
/// space and a literal "\n" fragment flushes the buffered line. This
/// mirrors the LIR reference VM's `push_out`, which the sealed LIR
/// lowering relies on for multi-argument `console.log`.
fn emit_print(text: &str) {
    let cap = PRINT_CAPTURE.lock().unwrap().clone();
    let mut line = PRINT_LINE.lock().unwrap();
    if text == "\n" {
        let mut out = std::mem::take(&mut *line);
        out.push('\n');
        *PRINT_LINE_HAS_ARG.lock().unwrap() = false;
        drop(line);
        match cap {
            Some(buf) => buf.lock().unwrap().push_str(&out),
            None => {
                print!("{out}");
                let _ = std::io::stdout().flush();
            }
        }
    } else {
        let mut has_arg = PRINT_LINE_HAS_ARG.lock().unwrap();
        if *has_arg {
            line.push(' ');
        }
        line.push_str(text);
        *has_arg = true;
    }
}

pub fn alloc_str_bytes(bytes: &[u8]) -> i64 {
    let mut v: Vec<u8> = Vec::with_capacity(8 + bytes.len());
    v.extend_from_slice(&(bytes.len() as i64).to_le_bytes());
    v.extend_from_slice(bytes);
    let boxed = v.into_boxed_slice();
    let ptr = Box::leak(boxed).as_mut_ptr();
    ptr as i64
}

pub fn make_string(s: &str) -> i64 {
    alloc_str_bytes(s.as_bytes())
}

unsafe fn str_bytes(ptr: i64) -> Vec<u8> {
    if ptr == anagama_lir::UNDEF_STR {
        // Undefined renders as its JS text through legacy string
        // consumers; STR_EQ and typeof special-case it by identity.
        return b"undefined".to_vec();
    }
    if ptr == 0 {
        return Vec::new();
    }
    unsafe {
        let p = ptr as *const u8;
        let len = i64::from_le_bytes(std::slice::from_raw_parts(p, 8).try_into().unwrap());
        std::slice::from_raw_parts(p.add(8), len as usize).to_vec()
    }
}

unsafe fn str_len(ptr: i64) -> i64 {
    if ptr == anagama_lir::UNDEF_STR {
        return 9;
    }
    if ptr == 0 {
        return 0;
    }
    unsafe {
        let p = ptr as *const u8;
        i64::from_le_bytes(std::slice::from_raw_parts(p, 8).try_into().unwrap())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_alloc_obj(n: i64) -> i64 {
    let v = vec![0i64; n.max(0) as usize].into_boxed_slice();
    Box::leak(v).as_mut_ptr() as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_alloc_arr(n: i64) -> i64 {
    let mut v = vec![0i64; n.max(0) as usize + 1];
    v[0] = n;
    Box::leak(v.into_boxed_slice()).as_mut_ptr() as i64
}

/// Free an array returned by `anagama_alloc_arr`. Only called for
/// frames the compiler owns and never lets escape (D1 locals arrays),
/// so the bump-only lifetime of other heap values is unchanged.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_free_arr(ptr: i64) {
    if ptr == 0 {
        return;
    }
    unsafe {
        let p = ptr as *mut i64;
        let n = *p as usize;
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, n + 1)));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_concat(a: i64, b: i64) -> i64 {
    let x = String::from_utf8_lossy(&unsafe { str_bytes(a) }).into_owned();
    let y = String::from_utf8_lossy(&unsafe { str_bytes(b) }).into_owned();
    alloc_str_bytes(anagama_lir::js_concat(&x, &y).as_bytes())
}

/// D9: JavaScript string length in UTF-16 code units. The representation
/// is UTF-8 bytes behind a byte-length header, so the header cannot answer
/// `.length` for non-ASCII text.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_utf16_len(ptr: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    anagama_lir::utf16_len(&s) as i64
}

/// JS string indexing semantics for the print slice: in-range yields a
/// 1-char string; out-of-range (including negative) yields "undefined",
/// matching JS display of `undefined` under console.log. D9: the index is
/// a UTF-16 code unit (a trailing surrogate unit is unrepresentable and
/// reads ""), shared with the T0 helper.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_char_at(ptr: i64, idx: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    if idx < 0 {
        return alloc_str_bytes(b"undefined");
    }
    match anagama_lir::utf16_char_at(&s, idx as usize) {
        Some(c) => alloc_str_bytes(c.as_bytes()),
        None => alloc_str_bytes(b"undefined"),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_json_escape_str(ptr: i64) -> i64 {
    let s = String::from_utf8_lossy(&unsafe { str_bytes(ptr) }).into_owned();
    make_string(&anagama_lir::json_escape(&s))
}

/// Module-global store (Batch FI): process-global keyed by
/// (module_id, index); zero-initialized. Mirrors the RefVm store.
pub static GLOBALS_STORE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(u32, u32), i64>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[unsafe(no_mangle)]
pub extern "C" fn anagama_load_global(packed: i64) -> i64 {
    GLOBALS_STORE
        .lock()
        .unwrap()
        .get(&((packed >> 16) as u32, (packed & 0xFFFF) as u32))
        .copied()
        .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_load_global_f64(packed: i64) -> f64 {
    f64::from_bits(anagama_load_global(packed) as u64)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_store_global_f64(packed: i64, v: f64) {
    anagama_store_global(packed, v.to_bits() as i64);
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_store_global(packed: i64, bits: i64) {
    GLOBALS_STORE
        .lock()
        .unwrap()
        .insert(((packed >> 16) as u32, (packed & 0xFFFF) as u32), bits);
}

pub extern "C" fn anagama_str_upper(ptr: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    alloc_str_bytes(s.to_uppercase().as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_lower(ptr: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    alloc_str_bytes(s.to_lowercase().as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_trim_start(ptr: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    alloc_str_bytes(anagama_lir::str_trim_start(&s).as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_trim_end(ptr: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    alloc_str_bytes(anagama_lir::str_trim_end(&s).as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_trim(ptr: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    alloc_str_bytes(anagama_lir::str_trim(&s).as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_includes(a: i64, b: i64) -> i64 {
    let ba = unsafe { str_bytes(a) };
    let bb = unsafe { str_bytes(b) };
    let sa = String::from_utf8_lossy(&ba);
    let sb = String::from_utf8_lossy(&bb);
    // D9: search in UTF-16 code-unit space (from 0).
    anagama_lir::utf16_includes(&sa, &sb, 0) as i64
}

/// Slice semantics shared with RefVm/D0: negative indices count from
/// the end (clamped); end == i64::MAX means "to the end" (D1 sentinel
/// for the omitted-end form, since JS negative ends are meaningful).
/// D9: positions and the result are UTF-16 code units (a slice never
/// splits a scalar; see `anagama_lir::utf16_slice`).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_slice(ptr: i64, start: i64, end: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    let len = anagama_lir::utf16_len(&s) as i64;
    let norm = |v: i64| -> usize {
        let v = if v < 0 { len + v } else { v };
        v.clamp(0, len) as usize
    };
    let lo = norm(start);
    let hi = if end == i64::MAX {
        len as usize
    } else {
        norm(end)
    };
    alloc_str_bytes(anagama_lir::utf16_slice(&s, lo, hi).as_bytes())
}

/// Batch ON: string search host fns. D9: indexOf works in UTF-16
/// code units (position clamped to [0, len]; i64::MAX = "to the end"
/// sentinel from D1), via the shared T0 helper.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_index_of(a: i64, b: i64, pos: i64) -> i64 {
    let hay = unsafe { str_bytes(a) };
    let ndl = unsafe { str_bytes(b) };
    let hay = String::from_utf8_lossy(&hay);
    let ndl = String::from_utf8_lossy(&ndl);
    anagama_lir::utf16_index_of(&hay, &ndl, pos.max(0) as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_last_index_of(a: i64, b: i64, pos: i64) -> i64 {
    let hay = unsafe { str_bytes(a) };
    let ndl = unsafe { str_bytes(b) };
    let hay = String::from_utf8_lossy(&hay);
    let ndl = String::from_utf8_lossy(&ndl);
    // D9: positions are UTF-16 code units (i64::MAX = to the end).
    let len = anagama_lir::utf16_len(&hay) as i64;
    anagama_lir::utf16_last_index_of(&hay, &ndl, pos.clamp(0, len) as usize)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_starts_with(a: i64, b: i64, pos: i64) -> i64 {
    let hay = unsafe { str_bytes(a) };
    let ndl = unsafe { str_bytes(b) };
    let hay = String::from_utf8_lossy(&hay);
    let ndl = String::from_utf8_lossy(&ndl);
    // D9: position is a UTF-16 code unit (negative clamps to 0).
    let len = anagama_lir::utf16_len(&hay) as i64;
    anagama_lir::utf16_starts_with(&hay, &ndl, pos.clamp(0, len) as usize) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_ends_with(a: i64, b: i64, pos: i64) -> i64 {
    let hay = unsafe { str_bytes(a) };
    let ndl = unsafe { str_bytes(b) };
    let hay = String::from_utf8_lossy(&hay);
    let ndl = String::from_utf8_lossy(&ndl);
    // D9: end position is a UTF-16 code unit (negative clamps to 0).
    let len = anagama_lir::utf16_len(&hay) as i64;
    anagama_lir::utf16_ends_with(&hay, &ndl, pos.clamp(0, len) as usize) as i64
}

/// Batch PF: charAt. D9: UTF-16 code-unit index (a trailing surrogate
/// unit is unrepresentable and reads "").
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_char(ptr: i64, idx: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    let out = if idx < 0 {
        String::new()
    } else {
        anagama_lir::utf16_char_at(&s, idx as usize).unwrap_or_default()
    };
    alloc_str_bytes(out.as_bytes())
}

/// Batch PO2: string split (allocates Arr with header len).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_split(ptr: i64, sep: i64, limit: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes).into_owned();
    let nbytes = unsafe { str_bytes(sep) };
    let n = String::from_utf8_lossy(&nbytes).into_owned();
    let parts = anagama_lir::str_split(&s, &n, limit);
    let mut v: Vec<i64> = Vec::with_capacity(parts.len() + 1);
    v.push(parts.len() as i64);
    for p in &parts {
        v.push(alloc_str_bytes(p.as_bytes()));
    }
    Box::leak(v.into_boxed_slice()).as_mut_ptr() as i64
}

/// Batch PAA: sealed array search/join host fns. Arrays are
/// [len, slots...] i64 bits (Bool slots 0/1, Num f64 bits,
/// Str/Obj/Arr pointers). aux = PRINT_ARR chain code.
unsafe fn arr_slots(ptr: i64) -> &'static [i64] {
    if ptr == 0 {
        return &[];
    }
    unsafe {
        let p = ptr as *const i64;
        let len = *p as usize;
        std::slice::from_raw_parts(p.add(1), len)
    }
}

fn arr_slot_eq(slot: i64, needle: i64, digit: i64, svz: bool) -> bool {
    match digit {
        0 => {
            let (x, y) = (f64::from_bits(slot as u64), f64::from_bits(needle as u64));
            x == y || (svz && x.is_nan() && y.is_nan())
        }
        1 => (slot != 0) == (needle != 0),
        2 => {
            let x = String::from_utf8_lossy(&unsafe { str_bytes(slot) }).into_owned();
            let y = String::from_utf8_lossy(&unsafe { str_bytes(needle) }).into_owned();
            anagama_lir::str_eq_units(&x, &y)
        }
        _ => slot == needle,
    }
}

fn arr_search_start(len: i64, from: i64) -> usize {
    (if from < 0 {
        (len + from).max(0)
    } else {
        from.min(len)
    }) as usize
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_arr_index_of(arr: i64, needle: i64, from: i64, aux: i64) -> i64 {
    let slots = unsafe { arr_slots(arr) };
    let start = arr_search_start(slots.len() as i64, from);
    for (i, &slot) in slots.iter().enumerate().skip(start) {
        if arr_slot_eq(slot, needle, aux & 7, false) {
            return i as i64;
        }
    }
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_arr_includes(arr: i64, needle: i64, from: i64, aux: i64) -> i64 {
    let slots = unsafe { arr_slots(arr) };
    let start = arr_search_start(slots.len() as i64, from);
    for &slot in slots.iter().skip(start) {
        if arr_slot_eq(slot, needle, aux & 7, true) {
            return 1;
        }
    }
    0
}

fn arr_join_fmt(ptr: i64, sep: &[u8], aux: i64, top: bool) -> String {
    let slots = unsafe { arr_slots(ptr) };
    let level = aux & 7;
    let rest = aux >> 3;
    let use_sep: &[u8] = if top { sep } else { b"," };
    slots
        .iter()
        .map(|&v| match level {
            4 => arr_join_fmt(v, use_sep, rest, false),
            1 => {
                if v != 0 {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            2 => {
                // JS join renders a non-participating capture
                // (undefined) as empty text.
                if v == anagama_lir::UNDEF_STR {
                    String::new()
                } else {
                    String::from_utf8_lossy(&unsafe { str_bytes(v) }).into_owned()
                }
            }
            3 => "[object Object]".to_string(),
            7 => {
                let p = unsafe { arr_slots(v) };
                if p.len() < 2 {
                    String::new()
                } else {
                    match p[0] {
                        0 => String::new(),
                        3 => String::from_utf8_lossy(&unsafe { str_bytes(p[1]) }).into_owned(),
                        _ => anagama_lir::fmt_join_num(p[1]),
                    }
                }
            }
            // PAH54: RegExp element -> /pattern/flags from its
            // payload [len, lastIndex, pat, flags].
            5 => {
                if v == 0 {
                    String::new()
                } else {
                    let p = v as *const i64;
                    let (pat, flags) = unsafe { (*p.add(2), *p.add(3)) };
                    format!(
                        "/{}/{}",
                        String::from_utf8_lossy(&unsafe { str_bytes(pat) }),
                        String::from_utf8_lossy(&unsafe { str_bytes(flags) })
                    )
                }
            }
            _ => anagama_lir::fmt_join_num(v),
        })
        .collect::<Vec<_>>()
        .join(&String::from_utf8_lossy(use_sep))
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_arr_join(arr: i64, sep: i64, _unused: i64, aux: i64) -> i64 {
    let sep_bytes = unsafe { str_bytes(sep) };
    let s = arr_join_fmt(arr, &sep_bytes, aux, true);
    alloc_str_bytes(s.as_bytes())
}

/// Batch PO: substring/substr (mode 1 = substr). D9: both index and
/// result are UTF-16 code units.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_substring(ptr: i64, a: i64, b: i64, mode: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    let out = if mode == 1 {
        anagama_lir::utf16_substr(&s, a, b)
    } else {
        anagama_lir::utf16_substring(&s, a, b)
    };
    alloc_str_bytes(out.as_bytes())
}

/// Batch PO: at() (D9: UTF-16 code unit, negative from end; OOB ->
/// the literal "undefined" text).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_at(ptr: i64, idx: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    let len = anagama_lir::utf16_len(&s) as i64;
    let i = if idx < 0 { len + idx } else { idx };
    let out = if i < 0 {
        None
    } else {
        anagama_lir::utf16_char_at(&s, i as usize)
    };
    // Out of range is the real undefined sentinel, not the text.
    match out {
        Some(c) => alloc_str_bytes(c.as_bytes()),
        None => anagama_lir::UNDEF_STR,
    }
}

/// Batch PI: string-pattern replace (mode 1 = global).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_replace(ptr: i64, needle: i64, repl: i64, mode: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    let nbytes = unsafe { str_bytes(needle) };
    let n = String::from_utf8_lossy(&nbytes);
    let rbytes = unsafe { str_bytes(repl) };
    let r = String::from_utf8_lossy(&rbytes);
    alloc_str_bytes(anagama_lir::str_replace(&s, &n, &r, mode == 1).as_bytes())
}

/// Batch PA: padStart/padEnd (mode 0 start, 1 end). D9: target length
/// is in UTF-16 code units.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_pad(ptr: i64, target: i64, pad: i64, mode: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    let pbytes = unsafe { str_bytes(pad) };
    let p = String::from_utf8_lossy(&pbytes);
    alloc_str_bytes(anagama_lir::utf16_pad(&s, target, &p, mode == 0).as_bytes())
}

/// Batch OW/PV4: charCodeAt and repeat on the shared interp
/// helpers. `mode` selects STR_CHAR_CODE semantics (0 legacy
/// compare code point, 1 code unit, 2 code point at unit).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_char_code(ptr: i64, idx: i64, mode: i64) -> f64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    anagama_lir::str_char_code_at_mode(&s, idx, mode as u32)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_repeat(ptr: i64, count: i64) -> i64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    alloc_str_bytes(anagama_lir::str_repeat(&s, count).as_bytes())
}

/// Batch OU: shared string-to-number parse (mode 0/1/2) on
/// the same semantics as the dyn tier.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_parse_num(ptr: i64, radix: i64, mode: i64) -> f64 {
    let bytes = unsafe { str_bytes(ptr) };
    let s = String::from_utf8_lossy(&bytes);
    anagama_lir::parse_str_to_num(&s, mode as u32, radix)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_bool_to_str(n: i64) -> i64 {
    alloc_str_bytes(if n != 0 { b"true" } else { b"false" })
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_num_to_str(n: f64) -> i64 {
    // Batch OB: shared JS Number::toString via interp.
    let s = anagama_lir::fmt_num(n);
    alloc_str_bytes(s.as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_int_to_str(n: i64) -> i64 {
    alloc_str_bytes(n.to_string().as_bytes())
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_str_eq(a: i64, b: i64) -> i64 {
    // The undefined sentinel is only === itself, never the real
    // string "undefined".
    let eq = if a == anagama_lir::UNDEF_STR || b == anagama_lir::UNDEF_STR {
        a == b
    } else {
        let ba = unsafe { str_bytes(a) };
        let bb = unsafe { str_bytes(b) };
        let sa = String::from_utf8_lossy(&ba);
        let sb = String::from_utf8_lossy(&bb);
        anagama_lir::str_eq_units(&sa, &sb)
    };
    if eq { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_phibool(flag: i64, elem: f64) {
    if flag == 0 {
        emit_print("undefined");
    } else if flag == 2 {
        emit_print(if elem != 0.0 && !elem.is_nan() {
            "true"
        } else {
            "false"
        });
    } else {
        emit_print(&anagama_lir::fmt_num(elem));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_num(v: f64) {
    emit_print(&anagama_lir::fmt_num(v));
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_str(ptr: i64) {
    let bytes = unsafe { str_bytes(ptr) };
    // Decode the internal string for output: real characters stay,
    // an unpaired surrogate becomes U+FFFD like Node's UTF-8 output.
    let s = String::from_utf8_lossy(&bytes);
    emit_print(&anagama_lir::js_decode_lossy(&s));
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_bool(v: i64) {
    emit_print(if v != 0 { "true" } else { "false" });
}

fn fmt_dyn_slot(bits: i64) -> String {
    match anagama_lir::dyn_kind(bits) {
        anagama_lir::DynKind::Num => anagama_lir::fmt_num(f64::from_bits(bits as u64)),
        anagama_lir::DynKind::Str => {
            let ptr = anagama_lir::dyn_tag_payload(bits) as i64;
            let bytes = unsafe { str_bytes(ptr) };
            anagama_lir::js_decode_lossy(&String::from_utf8_lossy(&bytes))
        }
        anagama_lir::DynKind::Bool => {
            if anagama_lir::dyn_tag_payload(bits) != 0 {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        anagama_lir::DynKind::Null => "null".to_string(),
        anagama_lir::DynKind::Undef => "undefined".to_string(),
        anagama_lir::DynKind::Arr => {
            let ptr = anagama_lir::dyn_tag_payload(bits) as i64;
            if ptr == 0 {
                String::new()
            } else {
                let p = ptr as *const i64;
                let len = unsafe { *p as usize };
                let slots = unsafe { std::slice::from_raw_parts(p.add(1), len) };
                slots
                    .iter()
                    .map(|v| fmt_dyn_slot(*v))
                    .collect::<Vec<_>>()
                    .join(",")
            }
        }
        anagama_lir::DynKind::Obj => "[object Object]".to_string(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_dyn(v: f64) {
    emit_print(&fmt_dyn_slot(v.to_bits() as i64));
}

/// JS Array#toString for homogeneous scalar-element arrays (kind codes
/// match LIR PRINT_ARR aux: 0 num, 1 bool, 2 str, 3 obj). Array layout:
/// [len i64][slots...]. Nested arrays are excluded by the LIR Print
/// selection (recorded approximation on CG tiers).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_arr(ptr: i64, kind: i64) {
    if ptr == 0 {
        emit_print("");
        return;
    }
    fn fmt_arr(ptr: i64, kind: i64) -> String {
        if ptr == 0 {
            return String::new();
        }
        let slots: &[i64] = unsafe {
            let p = ptr as *const i64;
            let len = *p as usize;
            std::slice::from_raw_parts(p.add(1), len)
        };
        let level = (kind & 7) as u32;
        let rest = kind >> 3;
        slots
            .iter()
            .map(|v| match level {
                4 => fmt_arr(*v, rest),
                1 => {
                    if *v != 0 {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    }
                }
                // PAH59: the undefined sentinel (a non-participating
                // capture) renders as empty text in array toString.
                2 if *v == anagama_lir::UNDEF_STR => String::new(),
                2 => {
                    let s = String::from_utf8_lossy(&unsafe { str_bytes(*v) }).into_owned();
                    anagama_lir::js_decode_lossy(&s)
                }
                3 => "[object Object]".to_string(),
                // PAH54: RegExp element -> /pattern/flags from its
                // payload [len, lastIndex, pat, flags].
                5 => {
                    if *v == 0 {
                        String::new()
                    } else {
                        let p = *v as *const i64;
                        let (pat, flags) = unsafe { (*p.add(2), *p.add(3)) };
                        format!(
                            "/{}/{}",
                            String::from_utf8_lossy(&unsafe { str_bytes(pat) }),
                            String::from_utf8_lossy(&unsafe { str_bytes(flags) })
                        )
                    }
                }
                // Void|Num array element: marker is undefined, else number.
                6 if *v == 0x7ff8_0000_0000_0001i64 => "undefined".to_string(),
                6 => anagama_lir::fmt_slot_num(*v),
                // Num|Str|Void element: a [flag, bits] pair pointer.
                7 => {
                    if *v == 0 {
                        String::new()
                    } else {
                        let p = *v as *const i64;
                        let flag = unsafe { *p.add(1) };
                        let bits = unsafe { *p.add(2) };
                        match flag {
                            0 => "undefined".to_string(),
                            3 => String::from_utf8_lossy(&unsafe { str_bytes(bits) }).into_owned(),
                            _ => anagama_lir::fmt_slot_num(bits),
                        }
                    }
                }
                _ => anagama_lir::fmt_slot_num(*v),
            })
            .collect::<Vec<_>>()
            .join(",")
    }
    emit_print(&fmt_arr(ptr, kind));
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_print_obj(_ptr: i64) {
    emit_print("[object Object]");
}

/// D6: one shared out-of-bounds array abort for every CG tier. Prints
/// T0's exact message and exits 3 (the guard-check convention).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_array_oob(idx: i64, len: i64) {
    eprintln!("array index {idx} out of bounds (len {len})");
    std::process::exit(3);
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_guard_check(ptr: i64, kind: i64) -> i64 {
    // kind: 1=string (len slot), 3=object/array (nonzero ptr). Num/bool guards are identities in CG.
    let ok = match kind {
        1 => ptr != 0,
        3 => ptr != 0,
        _ => true,
    };
    if !ok {
        eprintln!("guard failed (cranelift host)");
        std::process::exit(3);
    }
    ptr
}

/// fields_ptr: i64 array of string-object ptrs; types_ptr: i64 codes 0=f64,1=str,2=bool-i64.
#[unsafe(no_mangle)]
/// Serialize a flat object (Batch FC): slots are read from the raw
/// object pointer; `types` codes are 0=f64, 1=str-ptr, 2=bool-i64,
/// 3=void (omitted). Shares anagama_lir::serialize_obj_fields with RefVm.
pub extern "C" fn anagama_json_stringify_obj(
    obj: i64,
    names_ptr: i64,
    types_ptr: i64,
    n: i64,
) -> i64 {
    let n = n.max(0) as usize;
    let names = unsafe { std::slice::from_raw_parts(names_ptr as *const i64, n) };
    let types = unsafe { std::slice::from_raw_parts(types_ptr as *const i64, n) };
    let fields: Vec<(String, anagama_lir::LTy)> = names
        .iter()
        .zip(types.iter())
        .map(|(np, t)| {
            let name = String::from_utf8_lossy(&unsafe { str_bytes(*np) }).into_owned();
            let ty = match t {
                1 => anagama_lir::LTy::Ptr,
                2 => anagama_lir::LTy::I64,
                3 => anagama_lir::LTy::Void,
                _ => anagama_lir::LTy::F64,
            };
            (name, ty)
        })
        .collect();
    let slots: Vec<i64> = if obj == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(obj as *const i64, n) }.to_vec()
    };
    let text = anagama_lir::serialize_obj_fields(
        &fields,
        |i| slots.get(i).copied(),
        |bits| String::from_utf8_lossy(&unsafe { str_bytes(bits) }).into_owned(),
    );
    make_string(&text)
}

pub extern "C" fn anagama_json_parse(src: i64, names_ptr: i64, types_ptr: i64, n: i64) -> i64 {
    let text_bytes = unsafe { str_bytes(src) };
    let raw = String::from_utf8_lossy(&text_bytes).into_owned();
    let text = anagama_lir::js_json_text(&raw);
    let fail = |msg: &str| -> ! {
        eprintln!("guard failed: {msg} (cranelift anagama_json_parse)");
        std::process::exit(3);
    };
    let root = match anagama_lir::json::parse_json(&text) {
        Ok(anagama_lir::json::Json::Obj(m)) => m,
        Ok(_) => fail("JSON root is not an object"),
        Err(e) => fail(&e),
    };
    let names = unsafe { std::slice::from_raw_parts(names_ptr as *const i64, n as usize) };
    let types = unsafe { std::slice::from_raw_parts(types_ptr as *const i64, n as usize) };
    let mut slots = vec![0i64; n as usize];
    for i in 0..n as usize {
        let name_bytes = unsafe { str_bytes(names[i]) };
        let name = String::from_utf8_lossy(&name_bytes).into_owned();
        match (types[i], root.get(&name)) {
            (0, Some(anagama_lir::json::Json::Num(x))) => slots[i] = x.to_bits() as i64,
            (1, Some(anagama_lir::json::Json::Str(s))) => slots[i] = alloc_str_bytes(s.as_bytes()),
            (2, Some(anagama_lir::json::Json::Bool(b))) => slots[i] = *b as i64,
            (_, None) => {}
            _ => fail(&format!("field {name} type mismatch")),
        }
    }
    Box::leak(slots.into_boxed_slice()).as_mut_ptr() as i64
}

pub fn str_len_pub(ptr: i64) -> i64 {
    unsafe { str_len(ptr) }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_typeof_arridx(flag: i64, code: i64) -> i64 {
    let s = if flag == 0 {
        b"undefined".as_slice()
    } else if flag == 2 {
        b"boolean".as_slice()
    } else {
        match code {
            0 => b"number".as_slice(),
            1 => b"boolean".as_slice(),
            2 => b"string".as_slice(),
            _ => b"object".as_slice(),
        }
    };
    alloc_str_bytes(s)
}

/// PAH62: classify a NaN-boxed dynamic value into its JS typeof name.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_typeof_dyn(v: i64) -> i64 {
    use anagama_lir::DynKind::*;
    let s = match anagama_lir::dyn_kind(v) {
        Num => b"number".as_slice(),
        Str => b"string".as_slice(),
        Arr | Obj | Null => b"object".as_slice(),
        Bool => b"boolean".as_slice(),
        Undef => b"undefined".as_slice(),
    };
    alloc_str_bytes(s)
}

/// PAH62: strict equality / SameValue on two NaN-boxed dynamic values.
fn dyn_compare(a: i64, b: i64, same: bool) -> bool {
    use anagama_lir::DynKind::*;
    match (anagama_lir::dyn_kind(a), anagama_lir::dyn_kind(b)) {
        (Num, Num) => {
            let x = f64::from_bits(a as u64);
            let y = f64::from_bits(b as u64);
            if same {
                (x.is_nan() && y.is_nan()) || x.to_bits() == y.to_bits()
            } else {
                x == y
            }
        }
        (Str, Str) => {
            let sa = str_string(anagama_lir::dyn_tag_payload(a) as i64);
            let sb = str_string(anagama_lir::dyn_tag_payload(b) as i64);
            anagama_lir::str_eq_units(&sa, &sb)
        }
        (Arr, Arr) | (Obj, Obj) | (Bool, Bool) => {
            anagama_lir::dyn_tag_payload(a) == anagama_lir::dyn_tag_payload(b)
        }
        (Null, Null) | (Undef, Undef) => true,
        _ => false,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_eq_dyn(a: i64, b: i64) -> i64 {
    dyn_compare(a, b, false) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_same_value_dyn(a: i64, b: i64) -> i64 {
    dyn_compare(a, b, true) as i64
}

/// PAH62: `any[index]` as an array read (string receivers yield their
/// character; other kinds yield undefined).
#[unsafe(no_mangle)]
pub extern "C" fn anagama_dyn_index(v: i64, idx: i64) -> f64 {
    use anagama_lir::DynKind::*;
    let undef = f64::from_bits(anagama_lir::dyn_undef_bits() as u64);
    match anagama_lir::dyn_kind(v) {
        Arr => {
            let ptr = anagama_lir::dyn_tag_payload(v) as *const i64;
            if idx < 0 {
                return undef;
            }
            let len = unsafe { *ptr };
            if idx < len {
                let bits = unsafe { *ptr.add(idx as usize + 1) } as u64;
                f64::from_bits(bits)
            } else {
                undef
            }
        }
        Str => {
            if idx < 0 {
                return undef;
            }
            let s = str_string(anagama_lir::dyn_tag_payload(v) as i64);
            match anagama_lir::utf16_char_at(&s, idx as usize) {
                Some(ch) => {
                    let p = alloc_str_bytes(ch.as_bytes());
                    f64::from_bits(anagama_lir::dyn_box_str(p) as u64)
                }
                None => undef,
            }
        }
        _ => undef,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_pow_f(a: f64, b: f64) -> f64 {
    // Batch PAH3 (D11): JS pow semantics (NaN exponent -> NaN;
    // IEEE gives 1 for pow(1, NaN) / pow(1, ±inf)).
    anagama_std::js_pow(a, b)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_rem_f(a: f64, b: f64) -> f64 {
    a % b
}

/// Streaming schema-directed decode INTO an existing object (wedge):
/// scans members once, writes present fields into `obj` slots, never
/// materializes a JSON DOM and never allocates the destination.
/// names_ptr/types_ptr as in anagama_json_parse. Returns obj unchanged.
#[unsafe(no_mangle)]
pub extern "C" fn anagama_json_decode_into(
    src: i64,
    obj: i64,
    names_ptr: i64,
    types_ptr: i64,
    n: i64,
) -> i64 {
    let text_bytes = unsafe { str_bytes(src) };
    let raw = String::from_utf8_lossy(&text_bytes).into_owned();
    let text = anagama_lir::js_json_text(&raw);
    let fail = |msg: &str| -> ! {
        eprintln!("guard failed: {msg} (cranelift anagama_json_decode_into)");
        std::process::exit(3);
    };
    let names = unsafe { std::slice::from_raw_parts(names_ptr as *const i64, n as usize) };
    let types = unsafe { std::slice::from_raw_parts(types_ptr as *const i64, n as usize) };
    let slots = obj as *mut i64;
    let mut sc = Scanner {
        b: text.as_bytes(),
        i: 0,
    };
    sc.ws();
    if sc.next() != Some(b'{') {
        fail("JSON root is not an object");
    }
    loop {
        sc.ws();
        match sc.peek() {
            Some(b'}') => {
                break;
            }
            Some(_) => {}
            None => fail("unterminated JSON object"),
        }
        let key = match sc.string() {
            Some(s) => s,
            None => fail("JSON object key must be string"),
        };
        sc.ws();
        if sc.next() != Some(b':') {
            fail("expected : in JSON object");
        }
        sc.ws();
        let field_idx = names.iter().position(|np| {
            let nb = unsafe { str_bytes(*np) };
            nb == key.as_bytes()
        });
        match field_idx {
            Some(fi) => match types[fi] {
                0 => match sc.number() {
                    Some(v) => unsafe { *slots.add(fi) = v.to_bits() as i64 },
                    None => fail("field type mismatch: expected number"),
                },
                1 => match sc.string() {
                    Some(s) => unsafe { *slots.add(fi) = alloc_str_bytes(s.as_bytes()) },
                    None => fail("field type mismatch: expected string"),
                },
                2 => match sc.boolean() {
                    Some(v) => unsafe { *slots.add(fi) = v as i64 },
                    None => fail("field type mismatch: expected boolean"),
                },
                _ => sc.skip_value(),
            },
            None => sc.skip_value(),
        }
        sc.ws();
        match sc.next() {
            Some(b',') => continue,
            Some(b'}') => break,
            _ => fail("expected , or } in JSON object"),
        }
    }
    obj
}

struct Scanner<'a> {
    b: &'a [u8],
    i: usize,
}

impl Scanner<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn next(&mut self) -> Option<u8> {
        let c = self.peek();
        if c.is_some() {
            self.i += 1;
        }
        c
    }
    fn string(&mut self) -> Option<String> {
        if self.next()? != b'"' {
            return None;
        }
        // memchr fast path for escape-free strings
        let rest = &self.b[self.i..];
        if let Some(end) = memchr::memchr2(b'"', b'\\', rest)
            && rest[end] == b'"'
        {
            let s = std::str::from_utf8(&rest[..end]).ok()?;
            let mut units = Vec::with_capacity(s.len());
            let mut buf = [0u16; 2];
            for ch in s.chars() {
                units.extend_from_slice(ch.encode_utf16(&mut buf));
            }
            self.i += end + 1;
            return Some(anagama_lir::js_from_units(&units));
        }
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    match e {
                        b'n' => units.push('\n' as u16),
                        b't' => units.push('\t' as u16),
                        b'r' => units.push('\r' as u16),
                        b'"' => units.push('"' as u16),
                        b'\\' => units.push('\\' as u16),
                        b'/' => units.push('/' as u16),
                        b'u' => {
                            let hex = self.b.get(self.i..self.i + 4)?;
                            let cp =
                                u32::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
                            self.i += 4;
                            units.push(cp as u16);
                        }
                        _ => return None,
                    }
                }
                _ => {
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
                    let txt = std::str::from_utf8(&self.b[start..end]).ok()?;
                    let mut buf = [0u16; 2];
                    for ch in txt.chars() {
                        units.extend_from_slice(ch.encode_utf16(&mut buf));
                    }
                    self.i = end;
                }
            }
        }
        Some(anagama_lir::js_from_units(&units))
    }
    fn number(&mut self) -> Option<f64> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        while self.i < self.b.len()
            && matches!(
                self.b[self.i],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.i += 1;
        }
        std::str::from_utf8(&self.b[start..self.i])
            .ok()?
            .parse()
            .ok()
    }
    fn boolean(&mut self) -> Option<bool> {
        if self.b[self.i..].starts_with(b"true") {
            self.i += 4;
            Some(true)
        } else if self.b[self.i..].starts_with(b"false") {
            self.i += 5;
            Some(false)
        } else {
            None
        }
    }
    fn skip_value(&mut self) {
        self.ws();
        match self.peek() {
            Some(b'"') => {
                let _ = self.string();
            }
            Some(b'{') | Some(b'[') => {
                let mut depth = 0i32;
                while self.i < self.b.len() {
                    match self.b[self.i] {
                        b'"' => {
                            let _ = self.string();
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            self.i += 1;
                            if depth == 0 {
                                break;
                            }
                            continue;
                        }
                        _ => {}
                    }
                    self.i += 1;
                }
            }
            Some(_) => {
                while self.i < self.b.len()
                    && !matches!(
                        self.b[self.i],
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
                    )
                {
                    self.i += 1;
                }
            }
            None => {}
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_abs(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Abs, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_floor(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Floor, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_ceil(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Ceil, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_sqrt(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Sqrt, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_min(a: f64, b: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Min, &[a, b])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_max(a: f64, b: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Max, &[a, b])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_imul(a: f64, b: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Imul, &[a, b])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_pow(a: f64, b: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Pow, &[a, b])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_round(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Round, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_trunc(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Trunc, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_sign(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Sign, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_hypot(a: f64, b: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Hypot, &[a, b])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_log(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Log, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_exp(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Exp, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_sin(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Sin, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_cos(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Cos, &[a])
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_math_tan(a: f64) -> f64 {
    anagama_std::eval(anagama_std::IntrinsicKind::Tan, &[a])
}

fn real_host() -> &'static std::sync::Mutex<anagama_host::RealHost> {
    static H: std::sync::OnceLock<std::sync::Mutex<anagama_host::RealHost>> =
        std::sync::OnceLock::new();
    H.get_or_init(|| std::sync::Mutex::new(anagama_host::RealHost::allow_all()))
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_now_ms() -> i64 {
    use anagama_host::Host as _;
    real_host().lock().unwrap().now_ms()
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_random_f64() -> f64 {
    use anagama_host::Host as _;
    real_host().lock().unwrap().random_f64()
}
#[unsafe(no_mangle)]
pub extern "C" fn anagama_read_file(ptr: i64) -> i64 {
    use anagama_host::Host as _;
    let bytes = unsafe { str_bytes(ptr) };
    let path = String::from_utf8_lossy(&bytes).into_owned();
    match real_host().lock().unwrap().read_file(&path) {
        Ok(text) => alloc_str_bytes(anagama_lir::js_encode_str(&text).as_bytes()),
        Err(e) => {
            eprintln!("host read_file failed: {e}");
            std::process::exit(3);
        }
    }
}

// ---------- RegExp subset hosts (PAH52) ----------
// The engine is canonical in `anagama-interp::regex`, re-exported by
// `anagama-lir`; these wrappers adapt it to the raw slot ABI. Compiled
// backends call them through LIR `REGEX_OP`.

fn str_string(ptr: i64) -> String {
    String::from_utf8_lossy(&unsafe { str_bytes(ptr) }).into_owned()
}

/// Build a header-first string array ([len, elems...]). A `None`
/// element is a non-participating capture: it stores the undefined
/// sentinel, never the text "undefined".
fn alloc_str_array(items: &[Option<String>]) -> i64 {
    let ptr = anagama_alloc_arr(items.len() as i64);
    for (i, item) in items.iter().enumerate() {
        let slot = item
            .as_deref()
            .map(make_string)
            .unwrap_or(anagama_lir::UNDEF_STR);
        unsafe {
            *(ptr as *mut i64).add(i + 1) = slot;
        }
    }
    ptr
}

/// First slot of a RegExp payload array (header-first: [len, lastIndex]).
unsafe fn regex_last_index(obj: i64) -> i64 {
    if obj == 0 {
        0
    } else {
        unsafe { *(obj as *const i64).add(1) }
    }
}

unsafe fn set_regex_last_index(obj: i64, n: i64) {
    if obj != 0 {
        unsafe {
            *(obj as *mut i64).add(1) = n;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_test(pat: i64, flags: i64, subject: i64, obj: i64) -> f64 {
    let (p, fl, s) = (str_string(pat), str_string(flags), str_string(subject));
    let start = unsafe { regex_last_index(obj) };
    match anagama_lir::regex_engine::test_at(&p, &fl, &s, start) {
        Ok((b, next)) => {
            unsafe { set_regex_last_index(obj, next) };
            if b { 1.0 } else { 0.0 }
        }
        _ => 0.0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_exec(pat: i64, flags: i64, subject: i64, obj: i64) -> i64 {
    let (p, fl, s) = (str_string(pat), str_string(flags), str_string(subject));
    let start = unsafe { regex_last_index(obj) };
    let items: Vec<Option<String>> = match anagama_lir::regex_engine::exec_at(&p, &fl, &s, start) {
        Ok((m, next)) => {
            unsafe { set_regex_last_index(obj, next) };
            match m {
                Some(m) => {
                    // [full, captures..., index, input]: None elements are
                    // non-participating captures (undefined sentinel).
                    let mut items: Vec<Option<String>> = m.groups.into_iter().collect();
                    items.push(Some(m.index.to_string()));
                    items.push(Some(s.clone()));
                    items
                }
                None => Vec::new(),
            }
        }
        _ => Vec::new(),
    };
    alloc_str_array(&items)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_match(pat: i64, flags: i64, subject: i64) -> i64 {
    let (p, fl, s) = (str_string(pat), str_string(flags), str_string(subject));
    let all = anagama_lir::regex_engine::host_match(&p, &fl, &s).unwrap_or_default();
    if all.is_empty() {
        return alloc_str_array(&[]);
    }
    let mut items: Vec<Option<String>> = all.into_iter().map(Some).collect();
    items.push(Some("0".to_string()));
    items.push(Some(s));
    alloc_str_array(&items)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_search(pat: i64, flags: i64, subject: i64) -> f64 {
    let (p, fl, s) = (str_string(pat), str_string(flags), str_string(subject));
    anagama_lir::regex_engine::host_search(&p, &fl, &s).unwrap_or(-1) as f64
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_split(pat: i64, flags: i64, subject: i64, limit: i64) -> i64 {
    let (p, fl, s) = (str_string(pat), str_string(flags), str_string(subject));
    let items = anagama_lir::regex_engine::host_split(&p, &fl, &s, limit).unwrap_or_default();
    alloc_str_array(&items)
}

fn regex_replace(pat: i64, flags: i64, subject: i64, repl: i64, global: bool) -> i64 {
    let (p, fl, s) = (str_string(pat), str_string(flags), str_string(subject));
    let r = str_string(repl);
    match anagama_lir::regex_engine::host_replace(&p, &fl, &s, &r, global) {
        Ok(out) => alloc_str_bytes(out.as_bytes()),
        Err(_) => alloc_str_bytes(b""),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_replace(pat: i64, flags: i64, subject: i64, repl: i64) -> i64 {
    regex_replace(pat, flags, subject, repl, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_regex_replace_all(pat: i64, flags: i64, subject: i64, repl: i64) -> i64 {
    regex_replace(pat, flags, subject, repl, true)
}
