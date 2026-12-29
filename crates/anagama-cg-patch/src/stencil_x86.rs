//! x86_64 copy-and-patch stencils (SysV ABI, non-Windows hosts).
//! Mirrors the aarch64 stencil subset. Encodings verified against
//! `clang -target x86_64` assembler output (see repo notes in STATUS).
//! Slots are `[rbp - (id+1)*8]` (disp32 forms throughout for fixed sizes).

use crate::exec::ExecBuf;
use anagama_cg::{CompiledFn, Scalar};
use anagama_lir::{Inst, LTerm, LTy, LirFunction, LirModule, op};
use std::collections::HashMap;

fn disp(id: u32) -> i32 {
    -(((id + 1) * 8) as i32)
}
fn d32(v: i32) -> [u8; 4] {
    v.to_le_bytes()
}
// ModRM for [rbp+disp32]: mod=10, rm=101
fn modrm(reg: u8) -> u8 {
    0x80 | ((reg & 7) << 3) | 5
}
fn load_xmm(dst: u8, id: u32) -> [u8; 8] {
    let mut b = [0xF2, 0x0F, 0x10, modrm(dst), 0, 0, 0, 0];
    b[4..].copy_from_slice(&d32(disp(id)));
    b
}
fn store_xmm(src: u8, id: u32) -> [u8; 8] {
    let mut b = [0xF2, 0x0F, 0x11, modrm(src), 0, 0, 0, 0];
    b[4..].copy_from_slice(&d32(disp(id)));
    b
}
fn load_reg(dst: u8, id: u32) -> [u8; 7] {
    // 48 8B ModRM disp32 ; dst rax=0 rcx=1 rdx=2 rdi=7
    let mut b = [0x48, 0x8B, modrm(dst), 0, 0, 0, 0];
    b[3..].copy_from_slice(&d32(disp(id)));
    b
}
fn store_reg(src: u8, id: u32) -> [u8; 7] {
    let mut b = [0x48, 0x89, modrm(src), 0, 0, 0, 0];
    b[3..].copy_from_slice(&d32(disp(id)));
    b
}
fn movabs_rax(addr: u64) -> [u8; 10] {
    let mut b = [0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0];
    b[2..].copy_from_slice(&addr.to_le_bytes());
    b
}
const CALL_RAX: [u8; 2] = [0xFF, 0xD0];

fn cc_of(aux: u32) -> u8 {
    // x86 condition codes for comisd/cmp semantics:
    // 0 EQ -> E(4), 1 NE -> NE(5), 2 LT -> B(2), 3 LE -> BE(6), 4 GT -> A(7), 5 GE -> AE(3)
    match aux {
        0 => 4,
        1 => 5,
        2 => 2,
        3 => 6,
        4 => 7,
        _ => 3,
    }
}

// (Emit/Patch vestiges removed Batch OK: never constructed.)

struct FnLayout {
    start: usize,
    block_starts: Vec<usize>,
    frame: u32,
}

fn arg_loads(_f: &LirFunction, callee_params: &[LTy], arg_ids: &[u32], out: &mut Vec<u8>) {
    let int_regs = [7u8, 6, 2, 1, 8, 9]; // rdi rsi rdx rcx r8 r9 (field numbers; r8/r9 need REX.B handled below via reg numbers >7)
    let mut ii = 0usize;
    let mut di = 0usize;
    for (i, a) in arg_ids.iter().enumerate() {
        match callee_params[i] {
            LTy::F64 => {
                out.extend_from_slice(&load_xmm(di as u8, *a));
                di += 1;
            }
            _ => {
                let r = int_regs[ii];
                ii += 1;
                if r > 7 {
                    // mov r8/r9,[mem]: 4C 8B ModRM with REX.B... encode via load_reg8 helper inline
                    out.extend_from_slice(&load_reg_b(r, *a));
                } else {
                    out.extend_from_slice(&load_reg(r, *a));
                }
            }
        }
    }
}
fn load_reg_b(reg: u8, id: u32) -> [u8; 7] {
    // REX.B (0x41) + 8B ModRM(reg low3) disp32 -- for r8/r9 destinations
    let mut b = [0x4C, 0x8B, modrm(reg & 7), 0, 0, 0, 0];
    // REX.W(0x48)|REX.B(0x01) = 0x49
    b[3..].copy_from_slice(&d32(disp(id)));
    b
}

fn inst_bytes(inst: &Inst, f: &LirFunction, module: &LirModule) -> Result<usize, String> {
    Ok(match inst.op {
        op::CONST_NUM => 22,
        op::CONST_INT => 17,
        op::CONST_STR => 17,
        op::CONST_FN => 17,
        op::ADD_F | op::SUB_F | op::MUL_F | op::DIV_F => 8 + 8 + 4 + 8,
        op::NEG_F => 8 + 4 + 4 + 8,
        op::REM_F => 8 + 8 + 10 + 3 + 2 + 8,
        op::POW_F => 8 + 8 + 10 + 3 + 2 + 8,
        op::TYPEOF_ARRIDX => 7 + 7 + 10 + 3 + 2 + 7,
        op::CMP_F => 8 + 8 + 4 + 3 + 3 + 3 + 2 + 5 + 7,
        op::CMP_I => 7 + 7 + 3 + 3 + 7,
        op::ADD_I | op::SUB_I | op::AND_I | op::OR_I | op::XOR_I => 7 + 7 + 7,
        op::NOT_I => 7 + 10 + 7,
        op::NOP => 0,
        op::GUARD => {
            if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                7 + 5 + 10 + 3 + 2 + 7
            } else {
                7 + 7
            }
        }
        op::SHL_I | op::SHR_I | op::USHR_I => 7 + 7 + 3 + 7,
        op::MUL_I => 7 + 8 + 7,
        op::TO_INT_F => 8 + 5 + 7,
        op::TO_NUM_I => 7 + 5 + 8,
        op::COPY => match inst.ty() {
            LTy::F64 => 16,
            _ => 14,
        },
        op::BITCAST => 14,
        op::CALL | op::CALL_INDIRECT => {
            let callee = &module.functions[inst.aux as usize];
            let start = inst.imm as usize;
            let mut n = 0usize;
            for i in 0..inst.c as usize {
                let _ = &f.arg_pool[start + i];
                n += match callee.params[i] {
                    LTy::F64 => 8,
                    _ => 7,
                };
            }
            if inst.op == op::CALL {
                n += 10 + 2;
            } else {
                n += 7 + 2;
            }
            if inst.dst != u32::MAX {
                n += match inst.ty() {
                    LTy::F64 => 8,
                    _ => 7,
                };
            }
            n
        }
        op::PRINT_NUM => 8 + 10 + 3 + 2,
        op::PRINT_PHIBOOL => 7 + 8 + 10 + 3 + 2,
        op::JSON_PARSE => 7 + 5 + 5 + 10 + 3 + 2 + 7,
        op::JSON_STRINGIFY_OBJ => 7 + 5 + 5 + 10 + 3 + 2 + 7,
        op::LOAD_GLOBAL => match inst.ty() {
            LTy::F64 => 5 + 10 + 3 + 2 + 8,
            _ => 5 + 10 + 3 + 2 + 7,
        },
        op::STORE_GLOBAL => match inst.ty() {
            LTy::F64 => 5 + 8 + 10 + 3 + 2,
            _ => 5 + 7 + 10 + 3 + 2,
        },
        op::JSON_DECODE_INTO => 7 + 7 + 5 + 5 + 10 + 3 + 2 + 7,
        op::HOST_IO => match inst.aux as u8 {
            anagama_host::HOST_READ_FILE => 7 + 10 + 3 + 2 + 7,
            anagama_host::HOST_RANDOM => 10 + 3 + 2 + 8,
            _ => 10 + 3 + 2 + 7,
        },
        op::HOST_CALL => {
            let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                .ok_or("bad intrinsic kind")?;
            match kind.arity() {
                1 => 8 + 10 + 3 + 2 + 8,
                _ => 8 + 8 + 10 + 3 + 2 + 8,
            }
        }
        op::PRINT_BOOL | op::PRINT_STR | op::PRINT_OBJ => 7 + 10 + 3 + 2,
        op::PRINT_ARR => 7 + 5 + 10 + 3 + 2,
        op::STR_CONCAT | op::STR_EQ | op::STR_CHAR_AT => 7 + 7 + 10 + 3 + 2 + 7,
        op::STR_UPPER | op::STR_LOWER | op::STR_TRIM | op::STR_TRIM_START | op::STR_TRIM_END => {
            7 + 10 + 3 + 2 + 7
        }
        op::JSON_ESCAPE_STR => 7 + 10 + 3 + 2 + 7,
        op::STR_INCLUDES => 7 + 7 + 10 + 3 + 2 + 7,
        op::INT_TO_STR => 7 + 10 + 3 + 2 + 7,
        op::NUM_TO_STR => 8 + 10 + 3 + 2 + 7,
        op::BOOL_TO_STR => 7 + 10 + 3 + 2 + 7,
        op::STR_SLICE => 7 + 7 + 7 + 10 + 3 + 2 + 7,
        op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => {
            7 + 7 + 7 + 10 + 3 + 2 + 7
        }
        op::PARSE_NUM => 7 + 7 + 7 + 10 + 3 + 2 + 8,
        op::STR_CHAR_CODE => 7 + 7 + 5 + 10 + 3 + 2 + 8,
        op::STR_REPEAT => 7 + 7 + 10 + 3 + 2 + 7,
        op::STR_PAD => 7 + 7 + 7 + 4 + 10 + 3 + 2 + 7,
        op::STR_CHAR => 7 + 7 + 10 + 3 + 2 + 7,
        op::STR_REPLACE => 7 + 7 + 7 + 4 + 10 + 3 + 2 + 7,
        op::STR_SUBSTRING => 7 + 7 + 7 + 4 + 10 + 3 + 2 + 7,
        op::STR_AT => 7 + 7 + 10 + 3 + 2 + 7,
        op::STR_SPLIT => 7 + 7 + 7 + 10 + 3 + 2 + 7,
        op::ARR_INDEX_OF | op::ARR_INCLUDES | op::ARR_JOIN => 7 + 7 + 7 + 4 + 10 + 3 + 2 + 7,
        op::REGEX_OP => inst.c as usize * 7 + 10 + 3 + 2 + 7,
        op::ALLOC_ARR | op::ALLOC_OBJ => 5 + 10 + 3 + 2 + 7,
        // (ARR_LEN sized at its arm below; a stray emit fragment
        // here broke the x86_64 build — removed Batch OK.)
        // Batch OK: LOAD_ARR/STORE_ARR bounds guards
        // (cmp rcx,[rax]; jae) add 3+2 prefix bytes; loads add
        // jmp+sentinel before the shared slot store.
        op::LOAD_ARR => match inst.ty() {
            LTy::F64 => 7 + 7 + 3 + 2 + 4 + 3 + 4 + 4 + 2 + 10 + 5 + 8,
            _ => 7 + 7 + 3 + 2 + 4 + 3 + 4 + 3 + 2 + 2 + 7,
        },
        op::STORE_ARR => 7 + 7 + 7 + 3 + 2 + 4 + 3 + 4 + 3 + 2 + 3 + 3 + 10 + 3 + 2 + 5,
        op::LOAD_SLOT => match inst.ty() {
            LTy::F64 => 7 + 8 + 8,
            _ => 7 + 7 + 7,
        },
        op::ARR_LEN => 7 + 3 + 7,
        op::STR_LEN => 7 + 10 + 3 + 2 + 7,
        op::STORE_SLOT => 7 + 7 + 8,
        op::FREE_ARR => 0,
        other => {
            return Err(format!(
                "x86 stencil unsupported op {other} in fn {}",
                f.name
            ));
        }
    })
}

fn frame_size(value_count: u32) -> u32 {
    let need = value_count * 8 + 16;
    need.div_ceil(16) * 16
}

pub fn compile(module: &LirModule) -> Result<Box<dyn CompiledFn>, String> {
    Ok(Box::new(compile_inner(module)?))
}

/// Concrete compile (Batch OK): the structural prologue test
/// needs the byte buffer, which the trait object hides.
fn compile_inner(module: &LirModule) -> Result<X86Compiled, String> {
    anagama_cg::validate_safety(module).map_err(|e| format!("{e:?}"))?;
    // JSON shape hosts read field names/types from the registry.
    anagama_cg_clif::register_json_registry(module);
    // Pass 1: sizes + pools.
    let mut layouts: Vec<FnLayout> = Vec::new();
    let mut total = 0usize;
    let mut pool: Vec<f64> = Vec::new();
    let mut pool_index: HashMap<u64, usize> = HashMap::new();
    for f in &module.functions {
        let frame = frame_size(f.value_count);
        // exact prologue size:
        let mut size = 1 + 3 + 7;
        for p in &f.params {
            size += match p {
                LTy::F64 => 8,
                _ => 7,
            };
        }
        let mut block_starts = Vec::new();
        for b in &f.blocks {
            block_starts.push(total + size);
            for inst in &b.insts {
                size += inst_bytes(inst, f, module)?;
            }
            size += term_bytes(&b.term, f);
        }
        layouts.push(FnLayout {
            start: total,
            block_starts,
            frame,
        });
        total += size;
        for c in &f.consts {
            if let std::collections::hash_map::Entry::Vacant(e) = pool_index.entry(c.to_bits()) {
                e.insert(pool.len());
                pool.push(*c);
            }
        }
    }
    // string pool
    let mut str_pool: Vec<u8> = Vec::new();
    let mut str_offsets: HashMap<(String, u32), usize> = HashMap::new();
    for f in &module.functions {
        for (i, s) in f.strings.iter().enumerate() {
            let key = (f.name.clone(), i as u32);
            if let std::collections::hash_map::Entry::Vacant(e) = str_offsets.entry(key) {
                e.insert(str_pool.len());
                str_pool.extend_from_slice(&(s.len() as i64).to_le_bytes());
                str_pool.extend_from_slice(s.as_bytes());
                while !str_pool.len().is_multiple_of(8) {
                    str_pool.push(0);
                }
            }
        }
    }
    let host_names = [
        "anagama_print_num",
        "anagama_print_phibool",
        "anagama_guard_check",
        "anagama_array_oob",
        "anagama_json_parse_shape",
        "anagama_json_stringify_shape",
        "anagama_load_global",
        "anagama_store_global",
        "anagama_load_global_f64",
        "anagama_store_global_f64",
        "anagama_json_decode_into_shape",
        "anagama_print_bool",
        "anagama_print_obj",
        "anagama_print_arr",
        "anagama_print_str",
        "anagama_alloc_arr",
        "anagama_alloc_obj",
        "anagama_rem_f",
        "anagama_pow_f",
        "anagama_typeof_arridx",
        "anagama_str_concat",
        "anagama_str_eq",
        "anagama_str_char_at",
        "anagama_utf16_len",
        "anagama_json_escape_str",
        "anagama_str_upper",
        "anagama_str_lower",
        "anagama_str_trim",
        "anagama_str_trim_start",
        "anagama_str_trim_end",
        "anagama_str_includes",
        "anagama_str_slice",
        "anagama_str_index_of",
        "anagama_str_last_index_of",
        "anagama_str_starts_with",
        "anagama_str_ends_with",
        "anagama_parse_num",
        "anagama_str_char_code",
        "anagama_str_repeat",
        "anagama_str_pad",
        "anagama_str_char",
        "anagama_str_replace",
        "anagama_str_substring",
        "anagama_str_at",
        "anagama_str_split",
        "anagama_arr_index_of",
        "anagama_arr_includes",
        "anagama_arr_join",
        "anagama_regex_test",
        "anagama_regex_exec",
        "anagama_regex_match",
        "anagama_regex_search",
        "anagama_regex_split",
        "anagama_regex_replace",
        "anagama_regex_replace_all",
        "anagama_int_to_str",
        "anagama_num_to_str",
        "anagama_bool_to_str",
        "anagama_math_abs",
        "anagama_math_floor",
        "anagama_math_ceil",
        "anagama_math_sqrt",
        "anagama_math_min",
        "anagama_math_max",
        "anagama_math_imul",
        "anagama_math_pow",
        "anagama_math_round",
        "anagama_math_trunc",
        "anagama_math_sign",
        "anagama_math_hypot",
        "anagama_math_log",
        "anagama_math_exp",
        "anagama_math_sin",
        "anagama_math_cos",
        "anagama_math_tan",
        "anagama_now_ms",
        "anagama_random_f64",
        "anagama_read_file",
    ];
    let host_pool_off = total + pool.len() * 8 + str_pool.len();
    let mut host_pool: Vec<u8> = Vec::new();
    let mut host_offsets: HashMap<String, usize> = HashMap::new();
    // Hosts this module actually calls must be registered; embedding a
    // null call target for a needed host would segfault at run time.
    let mut needed: std::collections::HashSet<&'static str> = Default::default();
    for inst in module
        .functions
        .iter()
        .flat_map(|f| f.blocks.iter())
        .flat_map(|b| b.insts.iter())
    {
        match inst.op {
            op::PRINT_NUM => {
                needed.insert("anagama_print_num");
            }
            op::PRINT_PHIBOOL => {
                needed.insert("anagama_print_phibool");
            }
            op::GUARD => {
                if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                    needed.insert("anagama_guard_check");
                }
            }
            op::STORE_ARR => {
                needed.insert("anagama_array_oob");
            }
            op::JSON_PARSE => {
                needed.insert("anagama_json_parse_shape");
            }
            op::JSON_STRINGIFY_OBJ => {
                needed.insert("anagama_json_stringify_shape");
            }
            op::LOAD_GLOBAL => {
                needed.insert(if inst.ty() == LTy::F64 {
                    "anagama_load_global_f64"
                } else {
                    "anagama_load_global"
                });
            }
            op::STORE_GLOBAL => {
                needed.insert(if inst.ty() == LTy::F64 {
                    "anagama_store_global_f64"
                } else {
                    "anagama_store_global"
                });
            }
            op::JSON_DECODE_INTO => {
                needed.insert("anagama_json_decode_into_shape");
            }
            op::PRINT_BOOL => {
                needed.insert("anagama_print_bool");
            }
            op::PRINT_STR => {
                needed.insert("anagama_print_str");
            }
            op::PRINT_OBJ => {
                needed.insert("anagama_print_obj");
            }
            op::PRINT_ARR => {
                needed.insert("anagama_print_arr");
            }
            op::ALLOC_ARR => {
                needed.insert("anagama_alloc_arr");
            }
            op::ALLOC_OBJ => {
                needed.insert("anagama_alloc_obj");
            }
            op::REM_F => {
                needed.insert("anagama_rem_f");
            }
            op::POW_F => {
                needed.insert("anagama_pow_f");
            }
            op::TYPEOF_ARRIDX => {
                needed.insert("anagama_typeof_arridx");
            }
            op::STR_CONCAT => {
                needed.insert("anagama_str_concat");
            }
            op::STR_EQ => {
                needed.insert("anagama_str_eq");
            }
            op::STR_CHAR_AT => {
                needed.insert("anagama_str_char_at");
            }
            op::STR_LEN => {
                needed.insert("anagama_utf16_len");
            }
            op::JSON_ESCAPE_STR => {
                needed.insert("anagama_json_escape_str");
            }
            op::STR_UPPER => {
                needed.insert("anagama_str_upper");
            }
            op::STR_LOWER => {
                needed.insert("anagama_str_lower");
            }
            op::STR_TRIM => {
                needed.insert("anagama_str_trim");
            }
            op::STR_TRIM_START => {
                needed.insert("anagama_str_trim_start");
            }
            op::STR_TRIM_END => {
                needed.insert("anagama_str_trim_end");
            }
            op::STR_INCLUDES => {
                needed.insert("anagama_str_includes");
            }
            // (Stray emit fragments for BOOL_TO_STR/NUM_TO_STR/
            // INT_TO_STR/TYPEOF_ARRIDX lived here and broke the
            // x86_64 build; the needed.insert arms for these ops
            // are below / above — removed Batch OK.)
            op::STR_SLICE => {
                needed.insert("anagama_str_slice");
            }
            op::STR_INDEX_OF => {
                needed.insert("anagama_str_index_of");
            }
            op::STR_LAST_INDEX_OF => {
                needed.insert("anagama_str_last_index_of");
            }
            op::STR_STARTS_WITH => {
                needed.insert("anagama_str_starts_with");
            }
            op::STR_ENDS_WITH => {
                needed.insert("anagama_str_ends_with");
            }
            op::PARSE_NUM => {
                needed.insert("anagama_parse_num");
            }
            op::STR_CHAR_CODE => {
                needed.insert("anagama_str_char_code");
            }
            op::STR_REPEAT => {
                needed.insert("anagama_str_repeat");
            }
            op::STR_PAD => {
                needed.insert("anagama_str_pad");
            }
            op::STR_CHAR => {
                needed.insert("anagama_str_char");
            }
            op::STR_REPLACE => {
                needed.insert("anagama_str_replace");
            }
            op::STR_SUBSTRING => {
                needed.insert("anagama_str_substring");
            }
            op::STR_AT => {
                needed.insert("anagama_str_at");
            }
            op::STR_SPLIT => {
                needed.insert("anagama_str_split");
            }
            op::REGEX_OP => {
                needed.insert(crate::regex_host_name(inst.aux)?);
            }
            op::ARR_INDEX_OF => {
                needed.insert("anagama_arr_index_of");
            }
            op::ARR_INCLUDES => {
                needed.insert("anagama_arr_includes");
            }
            op::ARR_JOIN => {
                needed.insert("anagama_arr_join");
            }
            op::INT_TO_STR => {
                needed.insert("anagama_int_to_str");
            }
            op::NUM_TO_STR => {
                needed.insert("anagama_num_to_str");
            }
            op::BOOL_TO_STR => {
                needed.insert("anagama_bool_to_str");
            }
            op::HOST_CALL => {
                if let Some(k) = anagama_std::IntrinsicKind::from_code(inst.aux as u8) {
                    needed.insert(k.host_name());
                }
            }
            op::HOST_IO => {
                if let Some(n) = anagama_host::host_name(inst.aux as u8) {
                    needed.insert(n);
                }
            }
            _ => {}
        }
    }
    for name in host_names {
        let addr = if needed.contains(name) {
            crate::host_addr(name)?
        } else {
            crate::host_addr(name).unwrap_or(0)
        };
        host_offsets.insert(name.to_string(), host_pool.len());
        host_pool.extend_from_slice(&(addr as i64).to_le_bytes());
    }
    let buf_len = host_pool_off + host_pool.len() + 16;
    let buf = ExecBuf::alloc(buf_len)?;
    let base = buf.addr();
    let pool_addr = base + total;
    let str_pool_addr = pool_addr + pool.len() * 8;
    let host_pool_addr = base + host_pool_off;
    let fn_offsets: HashMap<String, usize> = module
        .functions
        .iter()
        .zip(layouts.iter())
        .map(|(f, l)| (f.name.clone(), l.start))
        .collect();
    let mut out: Vec<u8> = vec![0; total];
    for (fi, f) in module.functions.iter().enumerate() {
        emit_function(
            f,
            &layouts[fi],
            module,
            base,
            pool_addr,
            &pool_index,
            &fn_offsets,
            &str_offsets,
            str_pool_addr,
            &host_offsets,
            host_pool_addr,
            &mut out,
        )?;
    }
    let mut bytes = out;
    for c in &pool {
        bytes.extend_from_slice(&c.to_bits().to_le_bytes());
    }
    bytes.extend_from_slice(&str_pool);
    bytes.extend_from_slice(&host_pool);
    bytes.resize(buf_len, 0);
    buf.write(&bytes);
    let sigs: HashMap<String, (Vec<LTy>, LTy)> = module
        .functions
        .iter()
        .map(|f| (f.name.clone(), (f.params.clone(), f.ret)))
        .collect();
    let fn_addrs: HashMap<String, usize> = fn_offsets
        .iter()
        .map(|(n, o)| (n.clone(), base + o))
        .collect();
    Ok(X86Compiled {
        _buf: buf,
        sigs,
        fn_addrs,
    })
}

fn term_bytes(term: &LTerm, f: &LirFunction) -> usize {
    let store_args = |block: usize, args: &[u32]| -> usize {
        let tb = &f.blocks[block];
        args.iter()
            .enumerate()
            .map(|(i, _)| match tb.param_tys[i] {
                LTy::F64 => 16,
                _ => 14,
            })
            .sum()
    };
    match term {
        LTerm::Return(v) => {
            (match v {
                Some(_) => match f.ret {
                    LTy::F64 => 8,
                    LTy::Void => 0,
                    _ => 7,
                },
                None => 0,
            }) + 2
        }
        LTerm::Branch { block, args } => store_args(*block, args) + 5,
        LTerm::CondBranch {
            then_block,
            then_args,
            else_block,
            else_args,
            ..
        } => {
            8 + 6 + store_args(*then_block, then_args) + 5 + store_args(*else_block, else_args) + 5
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_function(
    f: &LirFunction,
    layout: &FnLayout,
    module: &LirModule,
    base: usize,
    pool_addr: usize,
    pool_index: &HashMap<u64, usize>,
    fn_offsets: &HashMap<String, usize>,
    str_offsets: &HashMap<(String, u32), usize>,
    str_pool_addr: usize,
    host_offsets: &HashMap<String, usize>,
    host_pool_addr: usize,
    out: &mut [u8],
) -> Result<(), String> {
    let mut cur = layout.start;
    macro_rules! put {
        ($bytes:expr) => {{
            let b: &[u8] = $bytes;
            out[cur..cur + b.len()].copy_from_slice(b);
            cur += b.len();
        }};
    }
    put!(&[0x55]); // push rbp
    put!(&[0x48, 0x89, 0xE5]); // mov rbp, rsp
    out[cur] = 0x48;
    out[cur + 1] = 0x81;
    out[cur + 2] = 0xEC;
    out[cur + 3..cur + 7].copy_from_slice(&layout.frame.to_le_bytes());
    cur += 7;
    let int_regs = [7u8, 6, 2, 1, 8, 9];
    let mut ii = 0usize;
    let mut di = 0u8;
    for (i, ty) in f.params.iter().enumerate() {
        match ty {
            LTy::F64 => {
                put!(&store_xmm(di, i as u32));
                di += 1;
            }
            _ => {
                let r = int_regs[ii];
                ii += 1;
                if r > 7 {
                    // mov [rbp+disp], r8/r9: 4C 89 ModRM disp32 (REX.W+B)
                    let mut b = [0x4C, 0x89, modrm(r & 7), 0, 0, 0, 0];
                    b[3..].copy_from_slice(&d32(disp(i as u32)));
                    put!(&b);
                } else {
                    put!(&store_reg(r, i as u32));
                }
            }
        }
    }
    for (bi, block) in f.blocks.iter().enumerate() {
        debug_assert_eq!(
            cur, layout.block_starts[bi],
            "x86 stencil layout drift in {}",
            f.name
        );
        for inst in &block.insts {
            emit_inst(
                f,
                inst,
                module,
                base,
                pool_addr,
                pool_index,
                fn_offsets,
                str_offsets,
                str_pool_addr,
                host_offsets,
                host_pool_addr,
                out,
                &mut cur,
            )?;
        }
        emit_term(f, &block.term, layout, out, &mut cur);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_inst(
    f: &LirFunction,
    inst: &Inst,
    module: &LirModule,
    base: usize,
    pool_addr: usize,
    pool_index: &HashMap<u64, usize>,
    fn_offsets: &HashMap<String, usize>,
    str_offsets: &HashMap<(String, u32), usize>,
    str_pool_addr: usize,
    host_offsets: &HashMap<String, usize>,
    host_pool_addr: usize,
    out: &mut [u8],
    cur: &mut usize,
) -> Result<(), String> {
    macro_rules! put {
        ($bytes:expr) => {{
            let b: &[u8] = $bytes;
            out[*cur..*cur + b.len()].copy_from_slice(b);
            *cur += b.len();
        }};
    }
    macro_rules! host_call {
        ($name:expr) => {{
            let addr = host_pool_addr + host_offsets[$name];
            put!(&movabs_rax(addr as u64));
            // mov rax,[rax] load fnptr from pool slot: use absolute via movabs already gives slot addr; load it:
            put!(&[0x48, 0x8B, 0x00]); // mov rax,[rax]
            put!(&CALL_RAX);
        }};
    }
    let dst = inst.dst;
    match inst.op {
        op::CONST_NUM => {
            let v = f.consts[inst.imm as usize];
            let addr = pool_addr + pool_index[&v.to_bits()] * 8;
            put!(&movabs_rax(addr as u64));
            put!(&[0xF2, 0x0F, 0x10, 0x00]); // movsd xmm0,[rax]
            put!(&store_xmm(0, dst));
        }
        op::CONST_INT => {
            put!(&movabs_rax(inst.imm as u64));
            put!(&store_reg(0, dst));
        }
        op::CONST_STR => {
            let addr = str_pool_addr + str_offsets[&(f.name.clone(), inst.aux)];
            put!(&movabs_rax(addr as u64));
            put!(&store_reg(0, dst));
        }
        op::CONST_FN => {
            let callee = &module.functions[inst.aux as usize];
            put!(&movabs_rax((base + fn_offsets[&callee.name]) as u64));
            put!(&store_reg(0, dst));
        }
        op::ADD_F | op::SUB_F | op::MUL_F | op::DIV_F => {
            put!(&load_xmm(0, inst.a));
            put!(&load_xmm(1, inst.b));
            let opcode = match inst.op {
                op::ADD_F => 0x58,
                op::SUB_F => 0x5C,
                op::MUL_F => 0x59,
                _ => 0x5E,
            };
            put!(&[0xF2, 0x0F, opcode, 0xC1]);
            put!(&store_xmm(0, dst));
        }
        op::NEG_F => {
            put!(&load_xmm(0, inst.a));
            put!(&[0x66, 0x0F, 0x57, 0xC9]); // xorpd xmm1,xmm1
            put!(&[0x66, 0x0F, 0x57, 0xC1]); // xorpd xmm0,xmm1
            put!(&store_xmm(0, dst));
        }
        op::JSON_ESCAPE_STR => {
            put!(&load_reg(7, inst.a)); // rdi = arg0 (SysV)
            host_call!("anagama_json_escape_str");
            put!(&store_reg(0, dst));
        }
        op::STR_UPPER | op::STR_LOWER | op::STR_TRIM | op::STR_TRIM_START | op::STR_TRIM_END => {
            put!(&load_reg(7, inst.a)); // rdi = arg0 (SysV)
            host_call!(match inst.op {
                op::STR_UPPER => "anagama_str_upper",
                op::STR_LOWER => "anagama_str_lower",
                op::STR_TRIM_START => "anagama_str_trim_start",
                op::STR_TRIM_END => "anagama_str_trim_end",
                _ => "anagama_str_trim",
            });
            put!(&store_reg(0, dst));
        }
        op::STR_INCLUDES => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            host_call!("anagama_str_includes");
            put!(&store_reg(0, dst));
        }
        op::STR_SLICE => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = arg2 (SysV)
            host_call!("anagama_str_slice");
            put!(&store_reg(0, dst));
        }
        op::PARSE_NUM => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = arg2 (SysV)
            host_call!("anagama_parse_num");
            put!(&store_xmm(0, dst));
        }
        op::STR_CHAR_CODE => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            // Batch PV4: aux selects code-unit/code-point mode (rdx).
            put!(&[0xBA]); // mov edx, imm32
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            host_call!("anagama_str_char_code");
            put!(&store_xmm(0, dst));
        }
        op::STR_REPEAT => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            host_call!("anagama_str_repeat");
            put!(&store_reg(0, dst));
        }
        op::STR_CHAR => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            host_call!("anagama_str_char");
            put!(&store_reg(0, dst));
        }
        op::STR_SUBSTRING => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = arg2 (SysV)
            put!(&[0xB9]); // mov ecx, imm32 (mode)
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            host_call!("anagama_str_substring");
            put!(&store_reg(0, dst));
        }
        op::STR_AT => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            host_call!("anagama_str_at");
            put!(&store_reg(0, dst));
        }
        op::STR_SPLIT => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = limit (SysV)
            host_call!("anagama_str_split");
            put!(&store_reg(0, dst));
        }
        op::REGEX_OP => {
            let start = inst.imm as usize;
            // SysV integer arg registers: rdi, rsi, rdx, rcx.
            const REGS: [u8; 4] = [7, 6, 2, 1];
            for (i, a) in f.arg_pool[start..start + inst.c as usize]
                .iter()
                .enumerate()
            {
                put!(&load_reg(REGS[i], *a));
            }
            let name = crate::regex_host_name(inst.aux)?;
            host_call!(name);
            match inst.ty() {
                LTy::F64 => put!(&store_xmm(0, dst)),
                _ => put!(&store_reg(0, dst)),
            }
        }
        // Batch PAA: rcx = aux chain code (SysV 4th arg).
        op::ARR_INDEX_OF | op::ARR_INCLUDES | op::ARR_JOIN => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c));
            put!(&[0xB9]);
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            let host_name = match inst.op {
                op::ARR_INDEX_OF => "anagama_arr_index_of",
                op::ARR_INCLUDES => "anagama_arr_includes",
                _ => "anagama_arr_join",
            };
            host_call!(host_name);
            put!(&store_reg(0, dst));
        }
        op::STR_REPLACE => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = repl (SysV)
            put!(&[0xB9]); // mov ecx, imm32 (mode)
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            host_call!("anagama_str_replace");
            put!(&store_reg(0, dst));
        }
        op::STR_PAD => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = pad (SysV)
            put!(&[0xB9]); // mov ecx, imm32 (mode)
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            host_call!("anagama_str_pad");
            put!(&store_reg(0, dst));
        }
        op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => {
            put!(&load_reg(7, inst.a));
            put!(&load_reg(6, inst.b));
            put!(&load_reg(2, inst.c)); // rdx = arg2 (SysV)
            host_call!(match inst.op {
                op::STR_INDEX_OF => "anagama_str_index_of",
                op::STR_LAST_INDEX_OF => "anagama_str_last_index_of",
                op::STR_STARTS_WITH => "anagama_str_starts_with",
                _ => "anagama_str_ends_with",
            });
            put!(&store_reg(0, dst));
        }
        op::STR_CONCAT | op::STR_EQ | op::STR_CHAR_AT => {
            put!(&load_reg(7, inst.a)); // rdi = arg0 (SysV)
            put!(&load_reg(6, inst.b)); // rsi = arg1 (SysV)
            host_call!(match inst.op {
                op::STR_CONCAT => "anagama_str_concat",
                op::STR_CHAR_AT => "anagama_str_char_at",
                _ => "anagama_str_eq",
            });
            put!(&store_reg(0, dst));
        }
        op::POW_F => {
            put!(&load_xmm(0, inst.a));
            put!(&load_xmm(1, inst.b));
            host_call!("anagama_pow_f");
            put!(&store_xmm(0, dst));
        }
        op::REM_F => {
            put!(&load_xmm(0, inst.a));
            put!(&load_xmm(1, inst.b));
            host_call!("anagama_rem_f");
            put!(&store_xmm(0, dst));
        }
        op::CMP_F => {
            put!(&load_xmm(0, inst.a));
            put!(&load_xmm(1, inst.b));
            put!(&[0x66, 0x0F, 0x2F, 0xC1]); // comisd xmm0,xmm1
            // jp rel8 (to mov eax,pf_val) ; setcc al; movzx eax,al; jmp rel8 (to store); mov eax,pf; store
            let pf_val: u32 = if inst.aux == 1 { 1 } else { 0 }; // NE unordered -> true else false
            put!(&[0x0F, 0x8A, 0x08]); // jp +8 (over setcc3+movzx3+jmp2 = 8)
            put!(&[0x0F, 0x90 + cc_of(inst.aux), 0xC0]); // setcc al
            put!(&[0x0F, 0xB6, 0xC0]); // movzx eax,al
            put!(&[0xEB, 0x05]); // jmp +5 over mov eax,imm32
            put!(&[0xB8]);
            out[*cur..*cur + 4].copy_from_slice(&pf_val.to_le_bytes());
            *cur += 4;
            put!(&store_reg(0, dst));
        }
        op::CMP_I => {
            put!(&load_reg(0, inst.a));
            let mut b = [0x48, 0x3B, modrm(0), 0, 0, 0, 0];
            b[3..].copy_from_slice(&d32(disp(inst.b)));
            put!(&b); // cmp rax,[slot b]
            put!(&[0x0F, 0x90 + cc_of(inst.aux), 0xC0]);
            put!(&[0x0F, 0xB6, 0xC0]);
            put!(&store_reg(0, dst));
        }
        op::SHL_I | op::SHR_I | op::USHR_I => {
            put!(&load_reg(0, inst.a));
            put!(&load_reg(1, inst.b)); // rcx = shift count (cl)
            let opcode: [u8; 3] = match inst.op {
                op::SHL_I => [0x48, 0xD3, 0xE0],
                op::SHR_I => [0x48, 0xD3, 0xF8],
                _ => [0x48, 0xD3, 0xE8],
            };
            put!(&opcode);
            put!(&store_reg(0, dst));
        }
        op::ADD_I | op::SUB_I | op::MUL_I | op::AND_I | op::OR_I | op::XOR_I => {
            put!(&load_reg(0, inst.a));
            if inst.op == op::MUL_I {
                let mut b = [0x48, 0x0F, 0xAF, modrm(0), 0, 0, 0, 0];
                b[4..].copy_from_slice(&d32(disp(inst.b)));
                put!(&b);
            } else {
                let opcode = match inst.op {
                    op::OR_I => 0x0B,
                    op::AND_I => 0x23,
                    op::SUB_I => 0x2B,
                    op::XOR_I => 0x33,
                    _ => 0x03,
                };
                let mut b = [0x48, opcode, modrm(0), 0, 0, 0, 0];
                b[3..].copy_from_slice(&d32(disp(inst.b)));
                put!(&b);
            }
            put!(&store_reg(0, dst));
        }
        // Batch PAB4: logical NOT (test+sete+movzx) — was
        // bitwise `not rax`, same bug class as aarch64.
        op::NOT_I => {
            put!(&load_reg(0, inst.a));
            put!(&[0x48, 0x85, 0xC0]); // test rax,rax
            put!(&[0x0F, 0x94, 0xC0]); // sete al
            put!(&[0x48, 0x0F, 0xB6, 0xC0]); // movzx rax, al
            put!(&store_reg(0, dst));
        }
        op::TO_INT_F => {
            put!(&load_xmm(0, inst.a));
            put!(&[0xF2, 0x48, 0x0F, 0x2C, 0xC0]);
            put!(&store_reg(0, dst));
        }
        op::TO_NUM_I => {
            put!(&load_reg(0, inst.a));
            put!(&[0xF2, 0x48, 0x0F, 0x2A, 0xC0]);
            put!(&store_xmm(0, dst));
        }
        op::COPY => match inst.ty() {
            LTy::F64 => {
                put!(&load_xmm(0, inst.a));
                put!(&store_xmm(0, dst));
            }
            _ => {
                put!(&load_reg(0, inst.a));
                put!(&store_reg(0, dst));
            }
        },
        // PAH56: slots hold raw 8-byte bits, so a reinterpret is a move.
        op::BITCAST => {
            put!(&load_reg(0, inst.a));
            put!(&store_reg(0, dst));
        }
        op::CALL | op::CALL_INDIRECT => {
            let callee = &module.functions[inst.aux as usize];
            let start = inst.imm as usize;
            let arg_ids = &f.arg_pool[start..start + inst.c as usize];
            let mut tmp: Vec<u8> = Vec::new();
            arg_loads(f, &callee.params, arg_ids, &mut tmp);
            put!(&tmp);
            if inst.op == op::CALL_INDIRECT {
                put!(&load_reg(0, inst.a)); // rax = fnptr (call rax overwrites rax after arg setup in rdi/xmm - safe: fnptr in rax, call rax)
            } else {
                put!(&movabs_rax((base + fn_offsets[&callee.name]) as u64));
            }
            put!(&CALL_RAX);
            if dst != u32::MAX {
                match inst.ty() {
                    LTy::F64 => put!(&store_xmm(0, dst)),
                    _ => put!(&store_reg(0, dst)),
                }
            }
        }
        op::HOST_IO => {
            let name = anagama_host::host_name(inst.aux as u8).ok_or("bad host io kind")?;
            if inst.aux as u8 == anagama_host::HOST_READ_FILE {
                put!(&load_reg(7, f.arg_pool[inst.imm as usize]));
            }
            let addr = host_pool_addr + host_offsets[name];
            put!(&movabs_rax(addr as u64));
            put!(&[0x48, 0x8B, 0x00]);
            put!(&CALL_RAX);
            match inst.ty() {
                LTy::F64 => put!(&store_xmm(0, dst)),
                _ => put!(&store_reg(0, dst)),
            }
        }
        op::HOST_CALL => {
            let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                .ok_or("bad intrinsic kind")?;
            let start = inst.imm as usize;
            for (i, a) in f.arg_pool[start..start + inst.c as usize]
                .iter()
                .enumerate()
            {
                put!(&load_xmm(i as u8, *a));
            }
            let addr = host_pool_addr + host_offsets[kind.host_name()];
            put!(&movabs_rax(addr as u64));
            put!(&[0x48, 0x8B, 0x00]); // mov rax,[rax]
            put!(&CALL_RAX);
            put!(&store_xmm(0, dst));
        }
        op::PRINT_PHIBOOL => {
            put!(&load_reg(7, inst.a)); // rdi = flag
            put!(&load_xmm(0, inst.b)); // xmm0 = elem
            host_call!("anagama_print_phibool");
        }
        op::GUARD => {
            if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                put!(&load_reg(7, inst.a));
                put!(&[0xBE]); // mov esi, imm32 (kind code)
                out[*cur..*cur + 4].copy_from_slice(&inst.aux.to_le_bytes());
                *cur += 4;
                host_call!("anagama_guard_check");
                put!(&store_reg(0, dst));
            } else {
                put!(&load_reg(0, inst.a));
                put!(&store_reg(0, dst));
            }
        }
        op::JSON_STRINGIFY_OBJ => {
            put!(&load_reg(7, inst.a)); // rdi = obj
            put!(&[0xBE]); // mov esi, shape idx
            out[*cur..*cur + 4].copy_from_slice(&inst.aux.to_le_bytes());
            *cur += 4;
            put!(&[0xBA]); // mov edx, field count
            let n = module.shapes[inst.aux as usize].fields.len() as u32;
            out[*cur..*cur + 4].copy_from_slice(&n.to_le_bytes());
            *cur += 4;
            host_call!("anagama_json_stringify_shape");
            put!(&store_reg(0, dst));
        }
        op::LOAD_GLOBAL => {
            put!(&[0xBF]); // mov edi, packed (module_id<<16 | idx)
            out[*cur..*cur + 4].copy_from_slice(&inst.aux.to_le_bytes());
            *cur += 4;
            if inst.ty() == LTy::F64 {
                host_call!("anagama_load_global_f64");
                put!(&store_xmm(0, dst));
            } else {
                host_call!("anagama_load_global");
                put!(&store_reg(0, dst));
            }
        }
        op::STORE_GLOBAL => {
            put!(&[0xBF]); // mov edi, packed
            out[*cur..*cur + 4].copy_from_slice(&inst.aux.to_le_bytes());
            *cur += 4;
            if inst.ty() == LTy::F64 {
                put!(&load_xmm(0, inst.a));
                host_call!("anagama_store_global_f64");
            } else {
                put!(&load_reg(6, inst.a)); // rsi = value
                host_call!("anagama_store_global");
            }
        }
        op::JSON_PARSE => {
            put!(&load_reg(7, inst.a)); // rdi = src
            put!(&[0xBE]); // mov esi, shape idx
            out[*cur..*cur + 4].copy_from_slice(&inst.aux.to_le_bytes());
            *cur += 4;
            put!(&[0xBA]); // mov edx, field count
            let n = module.shapes[inst.aux as usize].fields.len() as u32;
            out[*cur..*cur + 4].copy_from_slice(&n.to_le_bytes());
            *cur += 4;
            host_call!("anagama_json_parse_shape");
            put!(&store_reg(0, dst));
        }
        op::JSON_DECODE_INTO => {
            put!(&load_reg(7, inst.a)); // rdi = src
            put!(&load_reg(6, inst.b)); // rsi = dst
            put!(&[0xBA]); // mov edx, shape idx
            out[*cur..*cur + 4].copy_from_slice(&inst.aux.to_le_bytes());
            *cur += 4;
            put!(&[0xB9]); // mov ecx, field count
            let n = module.shapes[inst.aux as usize].fields.len() as u32;
            out[*cur..*cur + 4].copy_from_slice(&n.to_le_bytes());
            *cur += 4;
            host_call!("anagama_json_decode_into_shape");
            put!(&store_reg(0, dst));
        }
        op::PRINT_NUM => {
            put!(&load_xmm(0, inst.a));
            host_call!("anagama_print_num");
        }
        op::PRINT_ARR => {
            put!(&load_reg(7, inst.a)); // rdi = arg0 (SysV)
            put!(&[0xBE]); // mov esi, imm32 (kind code)
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            host_call!("anagama_print_arr");
        }
        op::PRINT_BOOL | op::PRINT_STR | op::PRINT_OBJ => {
            put!(&load_reg(7, inst.a)); // rdi = arg
            let host = match inst.op {
                op::PRINT_STR => "anagama_print_str",
                op::PRINT_OBJ => "anagama_print_obj",
                _ => "anagama_print_bool",
            };
            host_call!(host);
        }
        op::ALLOC_ARR | op::ALLOC_OBJ => {
            put!(&[0xBF]);
            out[*cur..*cur + 4].copy_from_slice(&(inst.aux as i32).to_le_bytes());
            *cur += 4;
            let host = if inst.op == op::ALLOC_ARR {
                "anagama_alloc_arr"
            } else {
                "anagama_alloc_obj"
            };
            host_call!(host);
            put!(&store_reg(0, dst));
        }
        op::ARR_LEN => {
            // Batch OK: was missing (Err fallthrough); sized
            // 17B in inst_bytes all along.
            put!(&load_reg(0, inst.a));
            put!(&[0x48, 0x8B, 0x00]); // mov rax,[rax] (header len)
            put!(&store_reg(0, dst));
        }
        op::STR_LEN => {
            // D9: UTF-16 code-unit length via the shared host helper.
            put!(&load_reg(7, inst.a)); // rdi = arg0 (SysV)
            host_call!("anagama_utf16_len");
            put!(&store_reg(0, dst));
        }
        op::LOAD_ARR => {
            // Batch OK (agent8 recipe): unsigned bounds guard —
            // cmp rcx,[rax] vs header len; jae to the sentinel
            // (NaN bits for F64 via movabs+movq, else xor eax,eax).
            put!(&load_reg(0, inst.a));
            put!(&load_reg(1, inst.b));
            put!(&[0x48, 0x3B, 0x08]); // cmp rcx,[rax]
            match inst.ty() {
                LTy::F64 => {
                    put!(&[0x73, 0x11]); // jae +17 -> sentinel
                    put!(&[0x48, 0xC1, 0xE1, 0x03]); // shl rcx,3
                    put!(&[0x48, 0x01, 0xC8]); // add rax,rcx
                    put!(&[0x48, 0x83, 0xC0, 0x08]); // add rax,8
                    put!(&[0xF2, 0x0F, 0x10, 0x00]); // movsd xmm0,[rax]
                    put!(&[0xEB, 0x0F]); // jmp +15 -> store
                    put!(&movabs_rax(0x7FF8_0000_0000_0000));
                    put!(&[0x66, 0x48, 0x0F, 0x6E, 0xC0]); // movq xmm0,rax
                    put!(&store_xmm(0, dst));
                }
                _ => {
                    put!(&[0x73, 0x10]); // jae +16 -> sentinel
                    put!(&[0x48, 0xC1, 0xE1, 0x03]); // shl rcx,3
                    put!(&[0x48, 0x01, 0xC8]); // add rax,rcx
                    put!(&[0x48, 0x83, 0xC0, 0x08]); // add rax,8
                    put!(&[0x48, 0x8B, 0x00]); // mov rax,[rax]
                    put!(&[0xEB, 0x02]); // jmp +2 -> store
                    put!(&[0x31, 0xC0]); // xor eax,eax
                    put!(&store_reg(0, dst));
                }
            }
        }
        op::STORE_ARR => {
            // D6: the bounds branch now diverts to a cold abort tail
            // calling anagama_array_oob(idx, len); the in-bounds path
            // keeps the original store.
            put!(&load_reg(0, inst.a));
            put!(&load_reg(1, inst.b));
            put!(&load_reg(2, inst.c));
            put!(&[0x48, 0x3B, 0x08]); // cmp rcx,[rax]
            put!(&[0x73, 0x10]); // jae +16 -> abort tail
            put!(&[0x48, 0xC1, 0xE1, 0x03]);
            put!(&[0x48, 0x01, 0xC8]);
            put!(&[0x48, 0x83, 0xC0, 0x08]);
            put!(&[0x48, 0x89, 0x10]); // mov [rax],rdx
            put!(&[0xEB, 0x1A]); // jmp +26 -> end
            // Cold abort tail: SysV args rdi = idx, rsi = len.
            put!(&[0x48, 0x89, 0xCF]); // mov rdi,rcx
            put!(&[0x48, 0x8B, 0x30]); // mov rsi,[rax]
            host_call!("anagama_array_oob");
            put!(&[0xE9, 0, 0, 0, 0]); // defensive jmp rel32 0 -> end
        }
        op::LOAD_SLOT => {
            put!(&load_reg(0, inst.a));
            match inst.ty() {
                LTy::F64 => {
                    let mut b = [0xF2, 0x0F, 0x10, 0x80, 0, 0, 0, 0];
                    b[4..].copy_from_slice(&((inst.aux * 8) as i32).to_le_bytes());
                    put!(&b);
                    put!(&store_xmm(0, dst));
                }
                _ => {
                    let mut b = [0x48, 0x8B, 0x80, 0, 0, 0, 0];
                    b[3..].copy_from_slice(&((inst.aux * 8) as i32).to_le_bytes());
                    put!(&b);
                    put!(&store_reg(0, dst));
                }
            }
        }
        op::STORE_SLOT => {
            put!(&load_reg(0, inst.a));
            put!(&load_reg(2, inst.b));
            let mut b = [0x48, 0x89, 0x90, 0, 0, 0, 0];
            b[3..].copy_from_slice(&((inst.aux * 8) as i32).to_le_bytes());
            put!(&b);
        }
        op::NOP | op::FREE_ARR => {}
        other => return Err(format!("x86 stencil unsupported op {other}")),
    }
    Ok(())
}

fn emit_term(f: &LirFunction, term: &LTerm, layout: &FnLayout, out: &mut [u8], cur: &mut usize) {
    macro_rules! put {
        ($bytes:expr) => {{
            let b: &[u8] = $bytes;
            out[*cur..*cur + b.len()].copy_from_slice(b);
            *cur += b.len();
        }};
    }
    let store_args = |out: &mut [u8], cur: &mut usize, target_block: usize, args: &[u32]| {
        let tb = &f.blocks[target_block];
        for (i, a) in args.iter().enumerate() {
            match tb.param_tys[i] {
                LTy::F64 => {
                    let b = load_xmm(0, *a);
                    out[*cur..*cur + 8].copy_from_slice(&b);
                    *cur += 8;
                    let b = store_xmm(0, tb.param_ids[i]);
                    out[*cur..*cur + 8].copy_from_slice(&b);
                    *cur += 8;
                }
                _ => {
                    let b = load_reg(0, *a);
                    out[*cur..*cur + 7].copy_from_slice(&b);
                    *cur += 7;
                    let b = store_reg(0, tb.param_ids[i]);
                    out[*cur..*cur + 7].copy_from_slice(&b);
                    *cur += 7;
                }
            }
        }
    };
    match term {
        LTerm::Return(v) => {
            if let Some(id) = v {
                match f.ret {
                    LTy::F64 => put!(&load_xmm(0, *id)),
                    LTy::Void => {}
                    _ => put!(&load_reg(0, *id)),
                }
            }
            put!(&[0xC9, 0xC3]); // leave; ret
        }
        LTerm::Branch { block, args } => {
            store_args(out, cur, *block, args);
            let at = *cur;
            put!(&[0xE9]);
            out[*cur..*cur + 4].copy_from_slice(
                &(((layout.block_starts[*block] as i64) - (at as i64 + 5)) as i32).to_le_bytes(),
            );
            *cur += 4;
        }
        LTerm::CondBranch {
            cond,
            then_block,
            then_args,
            else_block,
            else_args,
        } => {
            let mut b = [0x48, 0x83, modrm(0), 0, 0, 0, 0, 0x00];
            b[3..7].copy_from_slice(&d32(disp(*cond)));
            // cmp qword [rbp+disp], 0  (48 83 /7 ib : reg field = 7 for CMP)
            b[2] = 0x80 | (7 << 3) | 5;
            put!(&b);
            let je_at = *cur;
            put!(&[0x0F, 0x84]);
            out[*cur..*cur + 4].copy_from_slice(&[0xEE, 0xEE, 0xEE, 0xEE]);
            *cur += 4;
            store_args(out, cur, *then_block, then_args);
            let jmp_then_at = *cur;
            put!(&[0xE9]);
            out[*cur..*cur + 4].copy_from_slice(&[0xEE, 0xEE, 0xEE, 0xEE]);
            *cur += 4;
            let else_stores_at = *cur;
            store_args(out, cur, *else_block, else_args);
            let jmp_else_at = *cur;
            put!(&[0xE9]);
            out[*cur..*cur + 4].copy_from_slice(&[0xEE, 0xEE, 0xEE, 0xEE]);
            *cur += 4;
            let rel = |from_field: usize, to: usize| -> i32 {
                (to as i64 - (from_field as i64 + 4)) as i32
            };
            out[je_at + 2..je_at + 6]
                .copy_from_slice(&rel(je_at + 2, else_stores_at).to_le_bytes());
            out[jmp_then_at + 1..jmp_then_at + 5].copy_from_slice(
                &rel(jmp_then_at + 1, layout.block_starts[*then_block]).to_le_bytes(),
            );
            out[jmp_else_at + 1..jmp_else_at + 5].copy_from_slice(
                &rel(jmp_else_at + 1, layout.block_starts[*else_block]).to_le_bytes(),
            );
        }
    }
}

pub struct X86Compiled {
    _buf: ExecBuf,
    sigs: HashMap<String, (Vec<LTy>, LTy)>,
    fn_addrs: HashMap<String, usize>,
}

impl CompiledFn for X86Compiled {
    fn names(&self) -> Vec<String> {
        self.sigs.keys().cloned().collect()
    }
    fn call(&mut self, name: &str, args: &[Scalar]) -> Result<Scalar, String> {
        let (ptys, ret) = self
            .sigs
            .get(name)
            .ok_or_else(|| format!("unknown function {name}"))?
            .clone();
        if ptys.len() != args.len() {
            return Err(format!("{name}: arity mismatch"));
        }
        let ptr = self.fn_addrs[name];
        let fv: Vec<f64> = args
            .iter()
            .map(|a| if let Scalar::F64(x) = a { *x } else { 0.0 })
            .collect();
        let iv: Vec<i64> = args.iter().map(|a| a.to_bits()).collect();
        let out: i64 = match (ptys.as_slice(), ret) {
            ([], LTy::F64) => {
                let f: extern "C" fn() -> f64 = unsafe { std::mem::transmute(ptr) };
                f().to_bits() as i64
            }
            ([], LTy::I64) | ([], LTy::Ptr) => {
                let f: extern "C" fn() -> i64 = unsafe { std::mem::transmute(ptr) };
                f()
            }
            ([], LTy::Void) => {
                let f: extern "C" fn() = unsafe { std::mem::transmute(ptr) };
                f();
                0
            }
            ([LTy::F64], LTy::F64) => {
                let f: extern "C" fn(f64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0]).to_bits() as i64
            }
            ([LTy::F64], LTy::I64) => {
                let f: extern "C" fn(f64) -> i64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0])
            }
            ([LTy::F64], LTy::Void) => {
                let f: extern "C" fn(f64) = unsafe { std::mem::transmute(ptr) };
                f(fv[0]);
                0
            }
            ([LTy::I64], LTy::F64) | ([LTy::Ptr], LTy::F64) => {
                let f: extern "C" fn(i64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(iv[0]).to_bits() as i64
            }
            ([LTy::I64], LTy::I64) | ([LTy::Ptr], LTy::I64) => {
                let f: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(ptr) };
                f(iv[0])
            }
            ([LTy::F64, LTy::F64], LTy::F64) => {
                let f: extern "C" fn(f64, f64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0], fv[1]).to_bits() as i64
            }
            ([LTy::F64, LTy::F64, LTy::F64], LTy::F64) => {
                let f: extern "C" fn(f64, f64, f64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0], fv[1], fv[2]).to_bits() as i64
            }
            _ => return Err("unsupported signature shape for x86 stencil direct call".into()),
        };
        Ok(Scalar::from_bits(ret, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lir(src: &str) -> LirModule {
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_lir::lower_module(&tir).unwrap()
    }

    #[test]
    fn prologue_bytes_are_stable() {
        // Structural checks that run on any host (execution is x86_64-only):
        // push rbp; mov rbp,rsp; sub rsp,imm32; movabs pool loads; comisd present.
        let m = lir(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        let c = compile_inner(&m).unwrap();
        let bytes = c._buf.as_slice();
        assert_eq!(
            &bytes[0..5],
            &[0x55, 0x48, 0x89, 0xE5, 0x48],
            "prologue: {:x?}",
            &bytes[..8]
        );
        assert_eq!(
            &bytes[5..7],
            &[0x81, 0xEC],
            "sub rsp,imm32: {:x?}",
            &bytes[..10]
        );
        assert!(
            bytes.windows(4).any(|w| w == [0x66, 0x0F, 0x2F, 0xC1]),
            "comisd xmm0,xmm1 present"
        );
        assert!(
            bytes.windows(2).any(|w| w == [0x48, 0xB8]),
            "movabs present"
        );
        assert!(
            bytes.windows(3).any(|w| w == [0xFF, 0xD0, 0xF2])
                || bytes.windows(2).any(|w| w == [0xFF, 0xD0]),
            "call rax present"
        );
    }

    #[test]
    fn bounds_guard_bytes_present() {
        // Batch OK: array indexing emits the unsigned bounds
        // guard (cmp rcx,[rax] = 48 3B 08; jae 73 ..) before the
        // element load. Structural: runs on any host.
        let m = lir("export function f(a: number[]): number { return a[9]; }\n");
        let c = compile_inner(&m).unwrap();
        let bytes = c._buf.as_slice();
        assert!(
            bytes.windows(3).any(|w| w == [0x48, 0x3B, 0x08]),
            "cmp rcx,[rax] guard present: {:x?}",
            &bytes[..bytes.len().min(64)]
        );
        assert!(
            bytes
                .windows(2)
                .any(|w| w == [0x73, 0x11] || w == [0x73, 0x10]),
            "jae sentinel branch present"
        );
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn json_exec_x86() {
        for (name, addr) in [
            (
                "anagama_json_parse_shape",
                anagama_cg_clif::anagama_json_parse_shape as *const () as usize,
            ),
            (
                "anagama_json_decode_into_shape",
                anagama_cg_clif::anagama_json_decode_into_shape as *const () as usize,
            ),
            (
                "anagama_guard_check",
                anagama_cg_clif::host::anagama_guard_check as *const () as usize,
            ),
            (
                "anagama_alloc_obj",
                anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
            ),
            (
                "anagama_alloc_arr",
                anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
            ),
        ] {
            crate::register_host(name, addr);
        }
        let m = lir(
            "export type Rec = {a: number, b: number, name: string};\nexport function f(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\"}\") as Rec; return o.a + o.b; }\nexport function g(): number { const o: Rec = {a: 0, b: 0, name: \"\"}; decodeInto(\"{\\\"a\\\":10,\\\"b\\\":20,\\\"name\\\":\\\"yo\\\"}\", o); return o.a + o.b; }\n",
        );
        let mut c = compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(3.0));
        assert_eq!(c.call("g", &[]).unwrap(), Scalar::F64(30.0));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn guard_exec_x86() {
        for (name, addr) in [
            (
                "anagama_guard_check",
                anagama_cg_clif::host::anagama_guard_check as *const () as usize,
            ),
            (
                "anagama_alloc_obj",
                anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
            ),
            (
                "anagama_str_eq",
                anagama_cg_clif::host::anagama_str_eq as *const () as usize,
            ),
        ] {
            crate::register_host(name, addr);
        }
        let m = lir(
            "export type P = {x: number};\nexport function f(): number { const o: P = {x: 7}; const p = o as P; return p.x; }\nexport function g(): number { const s: string = \"hello\"; const t = s as string; if (t === \"hello\") { return 1; } return 0; }\n",
        );
        let mut c = compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(7.0));
        assert_eq!(c.call("g", &[]).unwrap(), Scalar::F64(1.0));
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn guard_any_exec_x86() {
        // Capture is process-global; serialize capturing tests.
        static PRINT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _plock = PRINT_LOCK.lock().unwrap();
        for (name, addr) in [
            (
                "anagama_print_num",
                anagama_cg_clif::host::anagama_print_num as *const () as usize,
            ),
            (
                "anagama_print_str",
                anagama_cg_clif::host::anagama_print_str as *const () as usize,
            ),
        ] {
            crate::register_host(name, addr);
        }
        let m = lir(
            "export function f(x: number): number { const y = x as any; return y + 1; }\nconsole.log(f(41));\n",
        );
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = compile(&m).unwrap();
        c.call("main", &[]).unwrap();
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n");
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn fib_exec_x86() {
        let m = lir(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        let mut c = compile(&m).unwrap();
        assert_eq!(
            c.call("fib", &[Scalar::F64(20.0)]).unwrap(),
            Scalar::F64(6765.0)
        );
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn loop_exec_x86() {
        crate::register_host(
            "anagama_alloc_arr",
            anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
        );
        crate::register_host(
            "anagama_array_oob",
            anagama_cg_clif::host::anagama_array_oob as *const () as usize,
        );
        crate::register_host(
            "anagama_rem_f",
            anagama_cg_clif::host::anagama_rem_f as *const () as usize,
        );
        let m = anagama_lir::witness_demo::witness_module();
        let mut c = compile(&m).unwrap();
        assert_eq!(c.call("bench_witness", &[]).unwrap(), Scalar::F64(180000.0));
    }
}
