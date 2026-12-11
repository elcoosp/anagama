//! Host runtime called from JIT/AOT code. No GC this session (ADR-8 Q4):
//! allocations are leaked for the process lifetime — honest bump-only model.

use std::io::Write as _;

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
    if ptr == 0 {
        return 0;
    }
    unsafe {
        let p = ptr as *const u8;
        i64::from_le_bytes(std::slice::from_raw_parts(p, 8).try_into().unwrap())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_alloc_obj(n: i64) -> i64 {
    let v = vec![0i64; n.max(0) as usize].into_boxed_slice();
    Box::leak(v).as_mut_ptr() as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_alloc_arr(n: i64) -> i64 {
    let mut v = vec![0i64; n.max(0) as usize + 1];
    v[0] = n;
    Box::leak(v.into_boxed_slice()).as_mut_ptr() as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_str_concat(a: i64, b: i64) -> i64 {
    let (mut x, y) = unsafe { (str_bytes(a), str_bytes(b)) };
    x.extend_from_slice(&y);
    alloc_str_bytes(&x)
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_str_eq(a: i64, b: i64) -> i64 {
    if unsafe { str_bytes(a) == str_bytes(b) } {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_print_num(v: f64) {
    print!("{}", tsn_lir::fmt_num(v));
    let _ = std::io::stdout().flush();
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_print_str(ptr: i64) {
    let bytes = unsafe { str_bytes(ptr) };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(&bytes);
    let _ = out.flush();
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_print_bool(v: i64) {
    print!("{}", if v != 0 { "true" } else { "false" });
    let _ = std::io::stdout().flush();
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_print_obj(_ptr: i64) {
    print!("[object Object]");
    let _ = std::io::stdout().flush();
}

#[unsafe(no_mangle)]
pub extern "C" fn tsn_guard_check(ptr: i64, kind: i64) -> i64 {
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
pub extern "C" fn tsn_json_parse(src: i64, names_ptr: i64, types_ptr: i64, n: i64) -> i64 {
    let text_bytes = unsafe { str_bytes(src) };
    let text = String::from_utf8_lossy(&text_bytes).into_owned();
    let fail = |msg: &str| -> ! {
        eprintln!("guard failed: {msg} (cranelift tsn_json_parse)");
        std::process::exit(3);
    };
    let root = match tsn_lir::json::parse_json(&text) {
        Ok(tsn_lir::json::Json::Obj(m)) => m,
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
            (0, Some(tsn_lir::json::Json::Num(x))) => slots[i] = x.to_bits() as i64,
            (1, Some(tsn_lir::json::Json::Str(s))) => slots[i] = alloc_str_bytes(s.as_bytes()),
            (2, Some(tsn_lir::json::Json::Bool(b))) => slots[i] = *b as i64,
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
pub extern "C" fn tsn_rem_f(a: f64, b: f64) -> f64 {
    a % b
}
