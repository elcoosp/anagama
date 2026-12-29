//! AArch64 stencil templates + two-pass patching emission.
//! Encodings are hand-derived from the ARM ARM instruction formats and
//! verified by execution tests (fib/loop programs) in this crate.

use crate::exec::ExecBuf;
use std::collections::HashMap;

fn host_addr(name: &str) -> Result<usize, String> {
    crate::host_addr(name)
}
use anagama_cg::{CompiledFn, Scalar};
use anagama_lir::{Inst, LTerm, LTy, LirFunction, LirModule, op};

const X19: u32 = 19;
const SP: u32 = 31;

fn ldr_d(rt: u32, rn: u32, off: u32) -> u32 {
    0xFD40_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
fn str_d(rt: u32, rn: u32, off: u32) -> u32 {
    0xFD00_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
fn ldr_x(rt: u32, rn: u32, off: u32) -> u32 {
    0xF940_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
fn str_x(rt: u32, rn: u32, off: u32) -> u32 {
    0xF900_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
fn fbin(base: u32, rd: u32, rn: u32, rm: u32) -> u32 {
    base | (rm << 16) | (rn << 5) | rd
}
const FADD: u32 = 0x1E60_2800;
const FSUB: u32 = 0x1E60_3800;
const FMUL: u32 = 0x1E60_0800;
const FDIV: u32 = 0x1E60_1800;
const FNEG: u32 = 0x1E61_4000;
fn fcmp(rn: u32, rm: u32) -> u32 {
    0x1E60_2000 | (rm << 16) | (rn << 5)
}
fn fcvtzs_x_d(rd: u32, rn: u32) -> u32 {
    0x9E78_0000 | (rn << 5) | rd
}
fn fcvt_d_x(rd: u32, rn: u32) -> u32 {
    0x9E62_0000 | (rn << 5) | rd
}
fn add_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8B00_0000 | (rm << 16) | (rn << 5) | rd
}
fn sub_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0xCB00_0000 | (rm << 16) | (rn << 5) | rd
}
fn and_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0x8A00_0000 | (rm << 16) | (rn << 5) | rd
}
fn orr_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0xAA00_0000 | (rm << 16) | (rn << 5) | rd
}
fn eor_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0xCA00_0000 | (rm << 16) | (rn << 5) | rd
}
fn lslv_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9AC0_2000 | (rm << 16) | (rn << 5) | rd
}
fn asrv_x(rd: u32, rn: u32, rm: u32) -> u32 {
    0x9AC0_2800 | (rm << 16) | (rn << 5) | rd
}
fn lsrv_x(rd: u32, rn: u32, rm: u32) -> u32 {
    // Batch PAH3 (sealed sweep D3): LSRV option bits 01 at 11:10
    // (LSLV 00 / LSRV 01 / ASRV 10 / RORV 11 over base 0x9AC0_2000);
    // the old 0x3000 constant executed as RORV-class garbage.
    0x9AC0_2400 | (rm << 16) | (rn << 5) | rd
}
fn mul_x(rd: u32, rn: u32, rm: u32) -> u32 {
    // MADD rd, rn, rm, xzr
    0x9B00_0000 | (rm << 16) | (31 << 10) | (rn << 5) | rd
}
fn lsl_x_imm(rd: u32, rn: u32, sh: u32) -> u32 {
    // UBFM rd, rn, #64-sh, #63
    0xD340_0000 | ((64 - sh) << 16) | ((63 - sh) << 10) | (rn << 5) | rd
}
fn subs_xzr(rn: u32, rm: u32) -> u32 {
    0xEB00_0000 | (rm << 16) | (rn << 5) | 31
}
fn cmp_x_imm0(rn: u32) -> u32 {
    0xF100_0000 | (rn << 5) | 31
}
fn cset_x(rd: u32, cond: u32) -> u32 {
    // csinc rd, xzr, xzr, invert(cond)
    0x9A80_0400 | (31 << 16) | ((cond ^ 1) << 12) | (31 << 5) | rd
}
fn movz_x(rd: u32, imm16: u32, hw: u32) -> u32 {
    0xD280_0000 | (hw << 21) | (imm16 << 5) | rd
}
fn movk_x(rd: u32, imm16: u32, hw: u32) -> u32 {
    0xF280_0000 | (hw << 21) | (imm16 << 5) | rd
}
fn b_word(off_bytes: i64) -> u32 {
    0x1400_0000 | (((off_bytes / 4) as u32) & 0x03FF_FFFF)
}
fn fmov_d_x(rd: u32, rn: u32) -> u32 {
    // fmov d<rd>, x<rn> (Batch OF bounds sentinel).
    0x9E67_0000 | (rn << 5) | rd
}
fn bcond_word(cond: u32, off_bytes: i64) -> u32 {
    0x5400_0000 | ((((off_bytes / 4) as u32) & 0x7FFFF) << 5) | cond
}
fn blr_xn(rn: u32) -> u32 {
    0xD63F_0000 | (rn << 5)
}
const RET: u32 = 0xD65F_03C0;
fn sub_sp_imm(imm: u32) -> u32 {
    0xD100_0000 | (imm << 10) | (SP << 5) | SP
}
fn add_sp_imm(imm: u32) -> u32 {
    0x9100_0000 | (imm << 10) | (SP << 5) | SP
}
fn mov_x19_sp() -> u32 {
    0x9100_0000 | (SP << 5) | X19
}
fn adrp(rd: u32, pc: usize, target: usize) -> u32 {
    let page = ((target >> 12) as i64).wrapping_sub((pc >> 12) as i64) as u32;
    0x9000_0000 | ((page & 3) << 29) | (((page >> 2) & 0x7FFFF) << 5) | rd
}
fn add_imm(rd: u32, rn: u32, imm12: u32) -> u32 {
    0x9100_0000 | ((imm12 & 0xFFF) << 10) | (rn << 5) | rd
}

fn slot(id: u32) -> u32 {
    id * 8
}
fn load_val(out: &mut [u32], cur: &mut usize, ty: LTy, reg: u32, id: u32) {
    out[*cur] = match ty {
        LTy::F64 => ldr_d(reg, X19, slot(id)),
        _ => ldr_x(reg, X19, slot(id)),
    };
    *cur += 1;
}

fn cond_code(cmp_aux: u32) -> u32 {
    match cmp_aux {
        0 => 0,   // EQ
        1 => 1,   // NE
        2 => 0xB, // LT
        3 => 0xD, // LE
        4 => 0xC, // GT
        _ => 0xA, // GE
    }
}
fn is_order_cond(cmp_aux: u32) -> bool {
    cmp_aux >= 2
}

struct FnLayout {
    start_word: usize,
    block_words: Vec<usize>,
    frame: u32,
}

/// Words occupied by one inst stencil.
fn inst_words(inst: &Inst, f: &LirFunction) -> Result<usize, String> {
    Ok(match inst.op {
        op::CONST_NUM => 4,
        op::CONST_INT => 5,
        op::ADD_F | op::SUB_F | op::MUL_F | op::DIV_F => 4,
        op::REM_F => 7,
        op::POW_F => 7,
        op::TYPEOF_ARRIDX => 7,
        op::NEG_F => 3,
        op::CMP_F => {
            if is_order_cond(inst.aux) {
                8
            } else {
                5
            }
        }
        op::CMP_I => 5,
        op::ADD_I
        | op::SUB_I
        | op::MUL_I
        | op::AND_I
        | op::OR_I
        | op::XOR_I
        | op::SHL_I
        | op::SHR_I
        | op::USHR_I => 4,
        op::NOT_I => 4,
        op::TO_INT_F | op::TO_NUM_I => 3,
        op::COPY => 2,
        op::BITCAST => 2,
        op::ALLOC_ARR | op::ALLOC_OBJ => 6,
        op::STORE_ARR => 18,
        // Batch OF: LOAD_ARR guard is 13 words for F64
        // (NaN sentinel movz+fmov) and 12 otherwise.
        op::LOAD_ARR => {
            if inst.ty() == LTy::F64 {
                13
            } else {
                12
            }
        }
        op::LOAD_SLOT | op::STORE_SLOT | op::ARR_LEN => 3,
        op::STR_LEN => 6,
        op::PRINT_NUM | op::PRINT_BOOL | op::PRINT_STR | op::PRINT_OBJ => 5,
        op::PRINT_PHIBOOL => 6,
        op::NOP => 0,
        op::FREE_ARR => 0,
        op::JSON_PARSE => 8,
        op::JSON_STRINGIFY_OBJ => 8,
        op::LOAD_GLOBAL => 7,
        op::STORE_GLOBAL => 7,
        op::JSON_DECODE_INTO => 9,
        op::PRINT_ARR => 6,
        op::STR_CONCAT | op::STR_EQ | op::STR_CHAR_AT => 7,
        op::STR_UPPER | op::STR_LOWER | op::STR_TRIM | op::STR_TRIM_START | op::STR_TRIM_END => 6,
        op::JSON_ESCAPE_STR => 6,
        op::STR_INCLUDES => 7,
        op::INT_TO_STR => 6,
        op::NUM_TO_STR => 6,
        op::BOOL_TO_STR => 6,
        op::STR_SLICE => 8,
        op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => 8,
        op::PARSE_NUM => 8,
        op::STR_CHAR_CODE => 8,
        op::STR_REPEAT => 7,
        op::STR_PAD => 9,
        op::STR_REPLACE => 9,
        op::STR_SUBSTRING => 9,
        op::STR_AT => 7,
        op::STR_SPLIT => 8,
        op::ARR_INDEX_OF | op::ARR_INCLUDES | op::ARR_JOIN => 9,
        op::REGEX_OP => inst.c as usize + 4 + if inst.dst == u32::MAX { 0 } else { 1 },
        op::STR_CHAR => 7,
        op::HOST_CALL => {
            let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                .ok_or("bad intrinsic kind")?;
            kind.arity() + 5
        }
        op::HOST_IO => {
            if inst.aux as u8 == anagama_host::HOST_READ_FILE {
                6
            } else {
                5
            }
        }
        op::CONST_FN => 3,
        op::CALL_INDIRECT => inst.c as usize + 2 + if inst.dst == u32::MAX { 0 } else { 1 },
        op::CONST_STR => 3,
        op::CALL => {
            let callee_nargs = f.arg_pool.len(); // upper bound refined by caller via module; use c+3 fixed below
            let _ = callee_nargs;
            inst.c as usize + 3 + if inst.dst == u32::MAX { 0 } else { 1 }
        }
        op::GUARD => {
            if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                7
            } else {
                2
            }
        }
        other => return Err(format!("stencil unsupported op {other} in fn {}", f.name)),
    })
}

fn term_words(term: &LTerm, module: &LirModule) -> usize {
    let _branch_words = |_block: usize, args: &[u32], f: &LirFunction| -> usize {
        let _ = (module, f);
        args.len() * 2 + 1
    };
    match term {
        // A value-less return emits only the 5-word epilogue.
        LTerm::Return(None) => 5,
        LTerm::Return(Some(_)) => 6,
        LTerm::Branch { args, .. } => args.len() * 2 + 1,
        LTerm::CondBranch {
            then_args,
            else_args,
            ..
        } => 5 + then_args.len() * 2 + else_args.len() * 2,
    }
}

fn frame_size(value_count: u32) -> Result<u32, String> {
    let need = value_count * 8 + 24;
    let frames = need.div_ceil(16) * 16;
    if frames > 4095 {
        return Err(format!(
            "stencil frame too large: {frames} bytes (prototype limit 4095)"
        ));
    }
    Ok(frames)
}

pub fn compile(module: &LirModule) -> Result<Box<dyn CompiledFn>, String> {
    anagama_cg::validate_safety(module).map_err(|e| format!("{e:?}"))?;
    // JSON shape hosts read field names/types from the registry.
    anagama_cg_clif::register_json_registry(module);
    // Pass 1: layouts.
    let mut layouts: Vec<FnLayout> = Vec::new();
    let mut total_words = 0usize;
    let mut pool: Vec<f64> = Vec::new();
    let mut pool_index: HashMap<u64, usize> = HashMap::new();
    for f in &module.functions {
        let frame = frame_size(f.value_count)?;
        let mut words = 5 + f.params.len(); // prologue
        let mut block_words = Vec::new();
        for b in &f.blocks {
            let mut w = 0usize;
            for inst in &b.insts {
                w += inst_words(inst, f)?;
            }
            w += term_words(&b.term, module);
            block_words.push(w);
            words += w;
        }
        layouts.push(FnLayout {
            start_word: total_words,
            block_words,
            frame,
        });
        total_words += words;
        for f2 in &module.functions {
            let _ = f2;
        }
        for c in &f.consts {
            let key = c.to_bits();
            if let std::collections::hash_map::Entry::Vacant(e) = pool_index.entry(key) {
                e.insert(pool.len());
                pool.push(*c);
            }
        }
    }
    // String pool after f64 pool: each entry [len i64][bytes][zero pad to 8].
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
    let code_bytes = total_words * 4;
    let pool_off = code_bytes;
    let str_pool_off = pool_off + pool.len() * 8;
    // Host-address pool (absolute addresses; ADRP range is only +/-4GB).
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
        "anagama_str_upper",
        "anagama_json_escape_str",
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
            op::ARR_INDEX_OF => {
                needed.insert("anagama_arr_index_of");
            }
            op::ARR_INCLUDES => {
                needed.insert("anagama_arr_includes");
            }
            op::ARR_JOIN => {
                needed.insert("anagama_arr_join");
            }
            op::REGEX_OP => {
                needed.insert(crate::regex_host_name(inst.aux)?);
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
            host_addr(name)?
        } else {
            host_addr(name).unwrap_or(0)
        };
        host_offsets.insert(name.to_string(), host_pool.len());
        host_pool.extend_from_slice(&(addr as i64).to_le_bytes());
    }
    let host_pool_off = str_pool_off + str_pool.len();
    let buf_len = host_pool_off + host_pool.len() + 16;
    let buf = ExecBuf::alloc(buf_len)?;
    let base = buf.addr();
    let pool_addr = base + pool_off;
    // Pass 2: emit + patch.
    let mut words: Vec<u32> = vec![0; total_words];
    let fn_offsets: HashMap<String, usize> = module
        .functions
        .iter()
        .zip(layouts.iter())
        .map(|(f, l)| (f.name.clone(), l.start_word * 4))
        .collect();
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
            str_pool_off,
            &host_offsets,
            host_pool_off,
            &mut words,
        )?;
    }
    let mut bytes: Vec<u8> = Vec::with_capacity(buf_len);
    for w in &words {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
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
    Ok(Box::new(StencilCompiled {
        _buf: buf,
        sigs,
        fn_addrs,
    }))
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
    str_pool_off: usize,
    host_offsets: &HashMap<String, usize>,
    host_pool_off: usize,
    words: &mut Vec<u32>,
) -> Result<(), String> {
    let mut cur = layout.start_word;
    let put = |w: &mut Vec<u32>, cur: &mut usize, word: u32| {
        w[*cur] = word;
        *cur += 1;
    };
    let frame = layout.frame;
    let saved_base = f.value_count * 8;
    // prologue
    put(words, &mut cur, sub_sp_imm(frame));
    put(words, &mut cur, str_x(X19, SP, saved_base));
    put(words, &mut cur, str_x(29, SP, saved_base + 8));
    put(words, &mut cur, str_x(30, SP, saved_base + 16));
    put(words, &mut cur, mov_x19_sp());
    let mut xi = 0u32;
    let mut di = 0u32;
    for (i, ty) in f.params.iter().enumerate() {
        match ty {
            LTy::F64 => {
                put(words, &mut cur, str_d(di, X19, slot(i as u32)));
                di += 1;
            }
            _ => {
                put(words, &mut cur, str_x(xi, X19, slot(i as u32)));
                xi += 1;
            }
        }
    }
    let block_start: Vec<usize> = {
        let mut starts = Vec::new();
        let mut s = layout.start_word + 5 + f.params.len();
        for bw in &layout.block_words {
            starts.push(s);
            s += bw;
        }
        starts
    };
    for (bi, block) in f.blocks.iter().enumerate() {
        debug_assert_eq!(cur, block_start[bi]);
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
                str_pool_off,
                host_offsets,
                host_pool_off,
                layout,
                &block_start,
                words,
                &mut cur,
            )?;
        }
        emit_term(
            f,
            &block.term,
            module,
            base,
            layout,
            &block_start,
            words,
            &mut cur,
        )?;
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
    str_pool_off: usize,
    host_offsets: &HashMap<String, usize>,
    host_pool_off: usize,
    layout: &FnLayout,
    block_start: &[usize],
    words: &mut Vec<u32>,
    cur: &mut usize,
) -> Result<(), String> {
    let at = |cur: &usize| base + *cur * 4;
    let push = |words: &mut Vec<u32>, cur: &mut usize, w: u32| {
        words[*cur] = w;
        *cur += 1;
    };
    let dst = inst.dst;
    match inst.op {
        op::CONST_NUM => {
            let v = f.consts[inst.imm as usize];
            let addr = pool_addr + pool_index[&v.to_bits()] * 8;
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_d(0, 16, 0));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::CONST_INT => {
            let v = inst.imm as u64;
            push(words, cur, movz_x(0, (v & 0xFFFF) as u32, 0));
            push(words, cur, movk_x(0, ((v >> 16) & 0xFFFF) as u32, 1));
            push(words, cur, movk_x(0, ((v >> 32) & 0xFFFF) as u32, 2));
            push(words, cur, movk_x(0, ((v >> 48) & 0xFFFF) as u32, 3));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::ADD_F | op::SUB_F | op::MUL_F | op::DIV_F => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            load_val(words, cur, LTy::F64, 1, inst.b);
            let base_op = match inst.op {
                op::ADD_F => FADD,
                op::SUB_F => FSUB,
                op::MUL_F => FMUL,
                _ => FDIV,
            };
            push(words, cur, fbin(base_op, 0, 0, 1));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::NEG_F => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            push(words, cur, FNEG); // fneg d0,d0 (Rm field is opcode, must stay 0)
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::CMP_F => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            load_val(words, cur, LTy::F64, 1, inst.b);
            push(words, cur, fcmp(0, 1));
            if is_order_cond(inst.aux) {
                push(words, cur, bcond_word(6, 12)); // b.vs +3 words -> movz
                push(words, cur, cset_x(0, cond_code(inst.aux)));
                push(words, cur, b_word(8)); // skip movz
                push(words, cur, movz_x(0, 0, 0));
            } else {
                push(words, cur, cset_x(0, cond_code(inst.aux)));
            }
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::CMP_I => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            push(words, cur, subs_xzr(0, 1));
            push(words, cur, cset_x(0, cond_code(inst.aux)));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::ADD_I
        | op::SUB_I
        | op::MUL_I
        | op::AND_I
        | op::OR_I
        | op::XOR_I
        | op::SHL_I
        | op::SHR_I
        | op::USHR_I => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let w = match inst.op {
                op::ADD_I => add_x(0, 0, 1),
                op::SUB_I => sub_x(0, 0, 1),
                op::AND_I => and_x(0, 0, 1),
                op::OR_I => orr_x(0, 0, 1),
                op::XOR_I => eor_x(0, 0, 1),
                op::SHL_I => lslv_x(0, 0, 1),
                op::SHR_I => asrv_x(0, 0, 1),
                op::USHR_I => lsrv_x(0, 0, 1),
                _ => mul_x(0, 0, 1),
            };
            push(words, cur, w);
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        // Batch PAB4: logical NOT (x==0) — was bitwise NOT
        // (eor with -1), which leaves 0/1 inputs nonzero-inverted
        // (-2 for true) and breaks every !cond branch on patch.
        op::NOT_I => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, cmp_x_imm0(0));
            push(words, cur, cset_x(0, 0));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::TO_INT_F => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            push(words, cur, fcvtzs_x_d(0, 0));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::TO_NUM_I => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, fcvt_d_x(0, 0));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::COPY => {
            load_val(words, cur, inst.ty(), 0, inst.a);
            match inst.ty() {
                LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                _ => push(words, cur, str_x(0, X19, slot(dst))),
            }
        }
        // PAH56: slots hold raw 8-byte bits, so a reinterpret is a move.
        op::BITCAST => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::CONST_STR => {
            let addr = base + str_pool_off + str_offsets[&(f.name.clone(), inst.aux)];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, str_x(16, X19, slot(dst)));
        }
        op::HOST_IO => {
            let name = anagama_host::host_name(inst.aux as u8).ok_or("bad host io kind")?;
            if inst.aux as u8 == anagama_host::HOST_READ_FILE {
                load_val(words, cur, LTy::I64, 0, f.arg_pool[inst.imm as usize]);
            }
            let addr = base + host_pool_off + host_offsets[name];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            match inst.ty() {
                LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                _ => push(words, cur, str_x(0, X19, slot(dst))),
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
                let _ = i;
                load_val(words, cur, LTy::F64, i as u32, *a);
            }
            let addr = base + host_pool_off + host_offsets[kind.host_name()];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::PRINT_ARR => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, movz_x(1, inst.aux, 0));
            let addr = base + host_pool_off + host_offsets["anagama_print_arr"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
        }
        op::GUARD => {
            if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                load_val(words, cur, LTy::I64, 0, inst.a);
                push(words, cur, movz_x(1, inst.aux, 0));
                let addr = base + host_pool_off + host_offsets["anagama_guard_check"];
                let pc = at(cur);
                push(words, cur, adrp(16, pc, addr));
                push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
                push(words, cur, ldr_x(16, 16, 0));
                push(words, cur, blr_xn(16));
                push(words, cur, str_x(0, X19, slot(dst)));
            } else {
                // Copy-through must store with the load's register
                // class (F64 lives in V regs; str_x would store X0).
                load_val(words, cur, inst.ty(), 0, inst.a);
                match inst.ty() {
                    LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                    _ => push(words, cur, str_x(0, X19, slot(dst))),
                }
            }
        }
        op::JSON_STRINGIFY_OBJ => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, movz_x(1, inst.aux, 0));
            push(
                words,
                cur,
                movz_x(2, module.shapes[inst.aux as usize].fields.len() as u32, 0),
            );
            let addr = base + host_pool_off + host_offsets["anagama_json_stringify_shape"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::LOAD_GLOBAL => {
            push(words, cur, movz_x(0, inst.aux & 0xFFFF, 0));
            push(words, cur, movk_x(0, (inst.aux >> 16) & 0xFFFF, 1));
            let host = if inst.ty() == LTy::F64 {
                "anagama_load_global_f64"
            } else {
                "anagama_load_global"
            };
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            if inst.ty() == LTy::F64 {
                push(words, cur, str_d(0, X19, slot(dst)));
            } else {
                push(words, cur, str_x(0, X19, slot(dst)));
            }
        }
        op::STORE_GLOBAL => {
            push(words, cur, movz_x(0, inst.aux & 0xFFFF, 0));
            push(words, cur, movk_x(0, (inst.aux >> 16) & 0xFFFF, 1));
            if inst.ty() == LTy::F64 {
                load_val(words, cur, LTy::F64, 0, inst.a);
            } else {
                load_val(words, cur, LTy::I64, 1, inst.a);
            }
            let host = if inst.ty() == LTy::F64 {
                "anagama_store_global_f64"
            } else {
                "anagama_store_global"
            };
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
        }
        op::JSON_PARSE => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, movz_x(1, inst.aux, 0));
            push(
                words,
                cur,
                movz_x(2, module.shapes[inst.aux as usize].fields.len() as u32, 0),
            );
            let addr = base + host_pool_off + host_offsets["anagama_json_parse_shape"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::JSON_DECODE_INTO => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            push(words, cur, movz_x(2, inst.aux, 0));
            push(
                words,
                cur,
                movz_x(3, module.shapes[inst.aux as usize].fields.len() as u32, 0),
            );
            let addr = base + host_pool_off + host_offsets["anagama_json_decode_into_shape"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::PRINT_PHIBOOL => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::F64, 0, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_print_phibool"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
        }
        op::PRINT_NUM | op::PRINT_BOOL | op::PRINT_STR | op::PRINT_OBJ => {
            let host = match inst.op {
                op::PRINT_NUM => "anagama_print_num",
                op::PRINT_STR => "anagama_print_str",
                op::PRINT_OBJ => "anagama_print_obj",
                _ => "anagama_print_bool",
            };
            if inst.op == op::PRINT_NUM {
                load_val(words, cur, LTy::F64, 0, inst.a);
            } else {
                load_val(words, cur, LTy::I64, 0, inst.a);
            }
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
        }
        op::JSON_ESCAPE_STR => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            let addr = base + host_pool_off + host_offsets["anagama_json_escape_str"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_UPPER | op::STR_LOWER | op::STR_TRIM | op::STR_TRIM_START | op::STR_TRIM_END => {
            let host = match inst.op {
                op::STR_UPPER => "anagama_str_upper",
                op::STR_LOWER => "anagama_str_lower",
                op::STR_TRIM_START => "anagama_str_trim_start",
                op::STR_TRIM_END => "anagama_str_trim_end",
                _ => "anagama_str_trim",
            };
            load_val(words, cur, LTy::I64, 0, inst.a);
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_INCLUDES => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_str_includes"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::NUM_TO_STR => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            let addr = base + host_pool_off + host_offsets["anagama_num_to_str"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::BOOL_TO_STR => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            let addr = base + host_pool_off + host_offsets["anagama_bool_to_str"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::TYPEOF_ARRIDX => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_typeof_arridx"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::INT_TO_STR => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            let addr = base + host_pool_off + host_offsets["anagama_int_to_str"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_SLICE => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            let addr = base + host_pool_off + host_offsets["anagama_str_slice"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::PARSE_NUM => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            let addr = base + host_pool_off + host_offsets["anagama_parse_num"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::STR_CHAR_CODE | op::STR_REPEAT => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let host = if inst.op == op::STR_CHAR_CODE {
                // Batch PV4: aux selects code-unit/code-point mode.
                push(words, cur, movz_x(2, inst.aux, 0));
                "anagama_str_char_code"
            } else {
                "anagama_str_repeat"
            };
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            // charCodeAt returns F64 (d0), repeat returns a Str ptr.
            if inst.op == op::STR_CHAR_CODE {
                push(words, cur, str_d(0, X19, slot(dst)));
            } else {
                push(words, cur, str_x(0, X19, slot(dst)));
            }
        }
        op::STR_PAD => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            push(words, cur, movz_x(3, inst.aux, 0));
            let addr = base + host_pool_off + host_offsets["anagama_str_pad"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_REPLACE => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            push(words, cur, movz_x(3, inst.aux, 0));
            let addr = base + host_pool_off + host_offsets["anagama_str_replace"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_SUBSTRING => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            push(words, cur, movz_x(3, inst.aux, 0));
            let addr = base + host_pool_off + host_offsets["anagama_str_substring"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_AT => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_str_at"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_SPLIT => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            let addr = base + host_pool_off + host_offsets["anagama_str_split"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::REGEX_OP => {
            let start = inst.imm as usize;
            for (i, a) in f.arg_pool[start..start + inst.c as usize]
                .iter()
                .enumerate()
            {
                load_val(words, cur, LTy::I64, i as u32, *a);
            }
            let name = crate::regex_host_name(inst.aux)?;
            let addr = base + host_pool_off + host_offsets[name];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            match inst.ty() {
                LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                _ => push(words, cur, str_x(0, X19, slot(dst))),
            }
        }
        // Batch PAA: aux chain code in x3 (movz); raw slot bits
        // pass through x1 unchanged (no bitcast needed on slots).
        op::ARR_INDEX_OF | op::ARR_INCLUDES | op::ARR_JOIN => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            push(words, cur, movz_x(3, inst.aux, 0));
            let host_name = match inst.op {
                op::ARR_INDEX_OF => "anagama_arr_index_of",
                op::ARR_INCLUDES => "anagama_arr_includes",
                _ => "anagama_arr_join",
            };
            let addr = base + host_pool_off + host_offsets[host_name];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_CHAR => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_str_char"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            let host = match inst.op {
                op::STR_INDEX_OF => "anagama_str_index_of",
                op::STR_LAST_INDEX_OF => "anagama_str_last_index_of",
                op::STR_STARTS_WITH => "anagama_str_starts_with",
                _ => "anagama_str_ends_with",
            };
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_CONCAT | op::STR_EQ | op::STR_CHAR_AT => {
            let host = match inst.op {
                op::STR_CONCAT => "anagama_str_concat",
                op::STR_CHAR_AT => "anagama_str_char_at",
                _ => "anagama_str_eq",
            };
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::POW_F => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            load_val(words, cur, LTy::F64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_pow_f"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::REM_F => {
            load_val(words, cur, LTy::F64, 0, inst.a);
            load_val(words, cur, LTy::F64, 1, inst.b);
            let addr = base + host_pool_off + host_offsets["anagama_rem_f"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_d(0, X19, slot(dst)));
        }
        op::ALLOC_ARR | op::ALLOC_OBJ => {
            let host = if inst.op == op::ALLOC_ARR {
                "anagama_alloc_arr"
            } else {
                "anagama_alloc_obj"
            };
            push(words, cur, movz_x(0, inst.aux, 0));
            let addr = base + host_pool_off + host_offsets[host];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STORE_ARR => {
            // D6: the Batch OF unsigned bounds branch now diverts to
            // a cold abort tail instead of skipping the store. The
            // in-bounds path keeps the original 4-word store tail.
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            load_val(words, cur, LTy::I64, 2, inst.c);
            push(words, cur, ldr_x(3, 0, 0));
            push(words, cur, subs_xzr(1, 3));
            // b.hs +24 -> trap tail (word 11)
            push(words, cur, bcond_word(2, 24));
            push(words, cur, lsl_x_imm(1, 1, 3));
            push(words, cur, add_x(0, 0, 1));
            push(words, cur, add_imm(0, 0, 8));
            push(words, cur, str_x(2, 0, 0));
            // b +32 -> continuation (word 18), over the abort tail
            push(words, cur, b_word(32));
            // Cold abort tail: anagama_array_oob(idx, len).
            push(words, cur, add_imm(0, 1, 0)); // x0 = idx
            push(words, cur, add_imm(1, 3, 0)); // x1 = len
            let addr = base + host_pool_off + host_offsets["anagama_array_oob"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            // Defensive: the host exits; never fall into the next stencil.
            push(words, cur, b_word(4));
        }
        op::ARR_LEN => {
            // Array header slot 0 holds the length (host alloc layout).
            load_val(words, cur, LTy::I64, 0, inst.a);
            push(words, cur, ldr_x(0, 0, 0));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::STR_LEN => {
            // D9: byte-backed strings cannot answer UTF-16 length from the
            // header, so call the shared host helper.
            load_val(words, cur, LTy::I64, 0, inst.a);
            let addr = base + host_pool_off + host_offsets["anagama_utf16_len"];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, ldr_x(16, 16, 0));
            push(words, cur, blr_xn(16));
            push(words, cur, str_x(0, X19, slot(dst)));
        }
        op::LOAD_ARR => {
            // Batch OF (agent7 design): unsigned bounds guard —
            // cmp idx,len; b.hs to the sentinel block (NaN bits
            // for F64, 0 otherwise), matching RefVm/Clif.
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 1, inst.b);
            push(words, cur, ldr_x(2, 0, 0));
            push(words, cur, subs_xzr(1, 2));
            push(words, cur, bcond_word(2, 24));
            push(words, cur, lsl_x_imm(1, 1, 3));
            push(words, cur, add_x(0, 0, 1));
            push(words, cur, add_imm(0, 0, 8));
            match inst.ty() {
                LTy::F64 => push(words, cur, ldr_d(0, 0, 0)),
                _ => push(words, cur, ldr_x(0, 0, 0)),
            }
            push(
                words,
                cur,
                b_word(if inst.ty() == LTy::F64 { 12 } else { 8 }),
            );
            match inst.ty() {
                LTy::F64 => {
                    push(words, cur, movz_x(0, 0x7ff8, 3));
                    push(words, cur, fmov_d_x(0, 0));
                }
                _ => push(words, cur, movz_x(0, 0, 0)),
            }
            match inst.ty() {
                LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                _ => push(words, cur, str_x(0, X19, slot(dst))),
            }
        }
        op::LOAD_SLOT => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            match inst.ty() {
                LTy::F64 => push(words, cur, ldr_d(0, 0, inst.aux * 8)),
                _ => push(words, cur, ldr_x(0, 0, inst.aux * 8)),
            }
            match inst.ty() {
                LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                _ => push(words, cur, str_x(0, X19, slot(dst))),
            }
        }
        op::STORE_SLOT => {
            load_val(words, cur, LTy::I64, 0, inst.a);
            load_val(words, cur, LTy::I64, 2, inst.b);
            push(words, cur, str_x(2, 0, inst.aux * 8));
        }
        op::CONST_FN => {
            let callee = &module.functions[inst.aux as usize];
            let addr = base + fn_offsets[&callee.name];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, addr));
            push(words, cur, add_imm(16, 16, (addr & 0xFFF) as u32));
            push(words, cur, str_x(16, X19, slot(dst)));
        }
        op::CALL_INDIRECT => {
            let callee = &module.functions[inst.aux as usize];
            let start = inst.imm as usize;
            let mut xi = 0u32;
            let mut di = 0u32;
            for (i, arg_id) in f.arg_pool[start..start + inst.c as usize]
                .iter()
                .enumerate()
            {
                let ty = callee.params[i];
                match ty {
                    LTy::F64 => {
                        load_val(words, cur, ty, di, *arg_id);
                        di += 1;
                    }
                    _ => {
                        load_val(words, cur, ty, xi, *arg_id);
                        xi += 1;
                    }
                }
            }
            push(words, cur, ldr_x(16, X19, slot(inst.a)));
            push(words, cur, blr_xn(16));
            if dst != u32::MAX {
                match inst.ty() {
                    LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                    _ => push(words, cur, str_x(0, X19, slot(dst))),
                }
            }
        }
        op::CALL => {
            let callee = &module.functions[inst.aux as usize];
            let start = inst.imm as usize;
            let mut xi = 0u32;
            let mut di = 0u32;
            for (i, arg_id) in f.arg_pool[start..start + inst.c as usize]
                .iter()
                .enumerate()
            {
                let ty = callee.params[i];
                match ty {
                    LTy::F64 => {
                        load_val(words, cur, ty, di, *arg_id);
                        di += 1;
                    }
                    _ => {
                        load_val(words, cur, ty, xi, *arg_id);
                        xi += 1;
                    }
                }
            }
            let target = base + fn_offsets[&callee.name];
            let pc = at(cur);
            push(words, cur, adrp(16, pc, target));
            push(words, cur, add_imm(16, 16, (target & 0xFFF) as u32));
            push(words, cur, blr_xn(16));
            if dst != u32::MAX {
                match inst.ty() {
                    LTy::F64 => push(words, cur, str_d(0, X19, slot(dst))),
                    _ => push(words, cur, str_x(0, X19, slot(dst))),
                }
            }
        }
        op::NOP | op::FREE_ARR => {}
        other => return Err(format!("stencil unsupported op {other}")),
    }
    let _ = (layout, block_start);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_term(
    f: &LirFunction,
    term: &LTerm,
    _module: &LirModule,
    base: usize,
    layout: &FnLayout,
    block_start: &[usize],
    words: &mut Vec<u32>,
    cur: &mut usize,
) -> Result<(), String> {
    let saved_base = f.value_count * 8;
    let frame = layout.frame;
    let push = |words: &mut Vec<u32>, cur: &mut usize, w: u32| {
        words[*cur] = w;
        *cur += 1;
    };
    let epilogue = |words: &mut Vec<u32>, cur: &mut usize| {
        push(words, cur, ldr_x(X19, SP, saved_base));
        push(words, cur, ldr_x(29, SP, saved_base + 8));
        push(words, cur, ldr_x(30, SP, saved_base + 16));
        push(words, cur, add_sp_imm(frame));
        push(words, cur, RET);
    };
    let store_args = |words: &mut Vec<u32>,
                      cur: &mut usize,
                      target: &LirFunction,
                      tblock: usize,
                      args: &[u32]| {
        let tb = &target.blocks[tblock];
        for (i, a) in args.iter().enumerate() {
            let (pid, ty) = (tb.param_ids[i], tb.param_tys[i]);
            load_val(words, cur, ty, 0, *a);
            match ty {
                LTy::F64 => {
                    words[*cur] = str_d(0, X19, slot(pid));
                }
                _ => {
                    words[*cur] = str_x(0, X19, slot(pid));
                }
            }
            *cur += 1;
        }
    };
    match term {
        LTerm::Return(v) => {
            if let Some(id) = v {
                match f.ret {
                    LTy::F64 => {
                        load_val(words, cur, LTy::F64, 0, *id);
                    }
                    LTy::Void => {}
                    _ => {
                        load_val(words, cur, LTy::I64, 0, *id);
                    }
                }
            }
            epilogue(words, cur);
        }
        LTerm::Branch { block, args } => {
            store_args(words, cur, f, *block, args);
            let from = *cur;
            let to = block_start[*block];
            let off = ((to as i64) - (from as i64)) * 4;
            push(words, cur, b_word(off));
        }
        LTerm::CondBranch {
            cond,
            then_block,
            then_args,
            else_block,
            else_args,
        } => {
            load_val(words, cur, LTy::I64, 0, *cond);
            push(words, cur, cmp_x_imm0(0));
            let beq_idx = *cur;
            push(words, cur, 0); // patched: b.eq -> else block start
            store_args(words, cur, f, *then_block, then_args);
            let b_then_idx = *cur;
            push(words, cur, 0); // patched: b -> then block start
            let else_stores_idx = *cur;
            store_args(words, cur, f, *else_block, else_args);
            let b_else_idx = *cur;
            push(words, cur, 0); // patched: b -> else block start
            let base_word = layout.start_word;
            let target = |blk: usize| (base_word + block_start[blk]) as i64;
            words[beq_idx] = bcond_word(
                0,
                ((base_word + else_stores_idx) as i64 - (base_word + beq_idx) as i64) * 4,
            );
            words[b_then_idx] = b_word((target(*then_block) - (base_word + b_then_idx) as i64) * 4);
            words[b_else_idx] = b_word((target(*else_block) - (base_word + b_else_idx) as i64) * 4);
        }
    }
    let _ = base;
    Ok(())
}

pub struct StencilCompiled {
    _buf: ExecBuf,
    sigs: HashMap<String, (Vec<LTy>, LTy)>,
    fn_addrs: HashMap<String, usize>,
}

impl CompiledFn for StencilCompiled {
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
            _ => return Err("unsupported signature shape for stencil direct call".into()),
        };
        Ok(Scalar::from_bits(ret, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PatchBackend, compile_time_us};
    use anagama_cg::Backend as _;
    // Shape-bearing stencil tests share the process-global JSON shape
    // registry (keyed by module-local shape index): serialize
    // compile+call so a parallel compile cannot swap shapes mid-call.
    static SHAPE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // Print capture is process-global: capture-using tests must
    // serialize (exact-string asserts otherwise race each other).
    static PRINT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn lir(src: &str) -> LirModule {
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_lir::lower_module(&tir).unwrap()
    }
    #[test]
    fn tiny_stencil() {
        let m = lir("export function f(x: number): number { return x + 1; }\n");
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("f", &[Scalar::F64(41.0)]).unwrap(),
            Scalar::F64(42.0)
        );
    }
    #[test]
    fn not_stencil() {
        // Batch PAB4: NOT_I is logical not (x==0) on stencil —
        // was bitwise NOT, inverting every !cond branch result.
        let m = lir(
            "export function f(): number { const a = !true ? 1 : 0; const b = !false ? 1 : 0; const c = !0 ? 1 : 0; const d = !3 ? 1 : 0; return a * 1000 + b * 100 + c * 10 + d; }\n",
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(110.0));
    }
    #[test]
    fn fib_stencil() {
        let m = lir(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("fib", &[Scalar::F64(20.0)]).unwrap(),
            Scalar::F64(6765.0)
        );
    }
    #[test]
    fn loop_stencil() {
        let m = lir(
            "export function s(n: number): number { let t: number = 0; for (let i: number = 0; i < n; i++) { t = t + i * 2; } return t; }\n",
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("s", &[Scalar::F64(10.0)]).unwrap(),
            Scalar::F64(90.0)
        );
    }
    #[test]
    fn bitwise_stencil() {
        let m = lir(
            "export function f(x: number): number { return (x & 12) | (x ^ 3); }\nexport function g(x: number): number { return (x & 12) ^ (x | 3); }\n",
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("f", &[Scalar::F64(10.0)]).unwrap(),
            Scalar::F64(((10i64 & 12) | (10i64 ^ 3)) as f64)
        );
        assert_eq!(
            c.call("g", &[Scalar::F64(-7.0)]).unwrap(),
            Scalar::F64(((-7i64 & 12) ^ (-7i64 | 3)) as f64)
        );
    }
    #[test]
    fn string_ops_stencil() {
        crate::register_host(
            "anagama_str_concat",
            anagama_cg_clif::host::anagama_str_concat as *const () as usize,
        );
        crate::register_host(
            "anagama_str_eq",
            anagama_cg_clif::host::anagama_str_eq as *const () as usize,
        );
        let m = lir(
            "export function f(): number { const s: string = \"ab\" + \"cd\"; if (s === \"abcd\") { return 42; } return 0; }\n",
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(42.0));
    }
    #[test]
    fn utf16_len_stencil() {
        // D9: STR_LEN calls the shared anagama_utf16_len host.
        crate::register_host(
            "anagama_utf16_len",
            anagama_cg_clif::host::anagama_utf16_len as *const () as usize,
        );
        let m =
            lir("export function f(): number { const s: string = \"a🙂b\"; return s.length; }\n");
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(4.0));
    }
    #[test]
    fn code_point_at_oob_is_undefined_stencil() {
        // PAH54: codePointAt OOB is NaN in the F64 op; the sealed
        // lowering tags it for typeof/===/!==. In-range stays numeric.
        // Bit-coded result (Node: 111011).
        for (name, addr) in [
            (
                "anagama_str_char_code",
                anagama_cg_clif::host::anagama_str_char_code as *const () as usize,
            ),
            (
                "anagama_num_to_str",
                anagama_cg_clif::host::anagama_num_to_str as *const () as usize,
            ),
            (
                "anagama_str_eq",
                anagama_cg_clif::host::anagama_str_eq as *const () as usize,
            ),
        ] {
            crate::register_host(name, addr);
        }
        let m = lir(r#"export function calc(): number {
  let r: number = 0;
  if ("a".codePointAt(9) === undefined) { r = r + 1; }
  if (typeof "a".codePointAt(9) === "undefined") { r = r + 10; }
  if ("a".codePointAt(9) !== undefined) { r = r + 100; }
  if ("a".codePointAt(0) === 97) { r = r + 1000; }
  if (typeof "a".codePointAt(0) === "number") { r = r + 10000; }
  if ("a".codePointAt(0) !== undefined) { r = r + 100000; }
  return r;
}
"#);
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("calc", &[]).unwrap(), Scalar::F64(111011.0));
    }
    #[test]
    fn code_point_at_oob_through_locals_returns_stencil() {
        // PAH55: the codePointAt OOB tag survives locals, returns and
        // String() on the Patch tier; in-range values keep the numeric
        // path and relational compare. Bit-coded result (Node: 11111111).
        for (name, addr) in [
            (
                "anagama_str_char_code",
                anagama_cg_clif::host::anagama_str_char_code as *const () as usize,
            ),
            (
                "anagama_num_to_str",
                anagama_cg_clif::host::anagama_num_to_str as *const () as usize,
            ),
            (
                "anagama_str_eq",
                anagama_cg_clif::host::anagama_str_eq as *const () as usize,
            ),
        ] {
            crate::register_host(name, addr);
        }
        let m = lir(r#"function f(): number { return "a".codePointAt(9); }
export function calc(): number {
  let r: number = 0;
  const x = "a".codePointAt(9);
  if (x === undefined) { r = r + 1; }
  if (typeof x === "undefined") { r = r + 10; }
  const y = "a".codePointAt(0);
  if (y === 97) { r = r + 100; }
  if (typeof y === "number") { r = r + 1000; }
  if (y < 98) { r = r + 10000; }
  if (f() === undefined) { r = r + 100000; }
  if (typeof f() === "undefined") { r = r + 1000000; }
  if (String(x) === "undefined") { r = r + 10000000; }
  return r;
}
"#);
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("calc", &[]).unwrap(), Scalar::F64(11111111.0));
    }

    #[test]
    fn code_point_at_oob_through_fields_elements_stencil() {
        // PAH56: the codePointAt OOB tag survives object fields and array
        // elements via the reserved quiet-NaN marker; a real NaN in the
        // same slot is not undefined. Bit-coded result (Node: 111111).
        for (name, addr) in [
            (
                "anagama_str_char_code",
                anagama_cg_clif::host::anagama_str_char_code as *const () as usize,
            ),
            (
                "anagama_num_to_str",
                anagama_cg_clif::host::anagama_num_to_str as *const () as usize,
            ),
            (
                "anagama_str_eq",
                anagama_cg_clif::host::anagama_str_eq as *const () as usize,
            ),
            (
                "anagama_array_oob",
                anagama_cg_clif::host::anagama_array_oob as *const () as usize,
            ),
            (
                "anagama_alloc_arr",
                anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
            ),
            (
                "anagama_alloc_obj",
                anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
            ),
        ] {
            crate::register_host(name, addr);
        }
        let m = lir(r#"export function calc(): number {
  let r: number = 0;
  const o = { x: "a".codePointAt(9) };
  if (o.x === undefined) { r = r + 1; }
  if (typeof o.x === "undefined") { r = r + 10; }
  const a = ["a".codePointAt(9)];
  if (a[0] === undefined) { r = r + 100; }
  if (typeof a[0] === "undefined") { r = r + 1000; }
  o.x = "a".codePointAt(0);
  if (o.x === 97) { r = r + 10000; }
  a[0] = NaN;
  if (a[0] !== undefined) { r = r + 100000; }
  return r;
}
"#);
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("calc", &[]).unwrap(), Scalar::F64(111111.0));
    }

    #[test]
    fn json_stencil() {
        let _guard = SHAPE_LOCK.lock().unwrap();
        // JSON_PARSE / JSON_DECODE_INTO on stencils via shape hosts.
        for name in [
            "anagama_json_parse_shape",
            "anagama_json_decode_into_shape",
            "anagama_guard_check",
            "anagama_alloc_obj",
            "anagama_alloc_arr",
        ] {
            let addr = match name {
                "anagama_json_parse_shape" => {
                    anagama_cg_clif::anagama_json_parse_shape as *const () as usize
                }
                "anagama_json_decode_into_shape" => {
                    anagama_cg_clif::anagama_json_decode_into_shape as *const () as usize
                }
                "anagama_alloc_obj" => {
                    anagama_cg_clif::host::anagama_alloc_obj as *const () as usize
                }
                "anagama_alloc_arr" => {
                    anagama_cg_clif::host::anagama_alloc_arr as *const () as usize
                }
                _ => anagama_cg_clif::host::anagama_guard_check as *const () as usize,
            };
            crate::register_host(name, addr);
        }
        let m = lir(
            "export type Rec = {a: number, b: number, name: string};\nexport function f(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\"}\") as Rec; return o.a + o.b; }\nexport function g(): number { const o: Rec = {a: 0, b: 0, name: \"\"}; decodeInto(\"{\\\"a\\\":10,\\\"b\\\":20,\\\"name\\\":\\\"yo\\\"}\", o); return o.a + o.b; }\nexport function h(): number { const o: Rec = {a: 0, b: 7, name: \"\"}; decodeInto(\"{\\\"a\\\":5}\", o); return o.a + o.b; }\n",
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(3.0));
        assert_eq!(c.call("g", &[]).unwrap(), Scalar::F64(30.0));
        assert_eq!(c.call("h", &[]).unwrap(), Scalar::F64(12.0));
    }
    #[test]
    fn guard_stencil() {
        let _guard = SHAPE_LOCK.lock().unwrap();
        crate::register_host(
            "anagama_guard_check",
            anagama_cg_clif::host::anagama_guard_check as *const () as usize,
        );
        crate::register_host(
            "anagama_alloc_obj",
            anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
        );
        let m = lir(
            "export type P = {x: number};\nexport function f(): number { const o: P = {x: 7}; const p = o as P; return p.x; }\n",
        );
        // The cast must emit an aux-3 (object) GUARD in LIR.
        assert!(
            m.functions
                .iter()
                .flat_map(|f| f.blocks.iter())
                .flat_map(|b| b.insts.iter())
                .any(|i| i.op == anagama_lir::op::GUARD && i.aux == 3),
            "expected aux-3 GUARD in LIR: {}",
            m.to_text()
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(7.0));
    }
    #[test]
    fn guard_string_stencil() {
        let _guard = SHAPE_LOCK.lock().unwrap();
        crate::register_host(
            "anagama_guard_check",
            anagama_cg_clif::host::anagama_guard_check as *const () as usize,
        );
        crate::register_host(
            "anagama_str_eq",
            anagama_cg_clif::host::anagama_str_eq as *const () as usize,
        );
        let m = lir(
            "export function f(): number { const s: string = \"hello\"; const t = s as string; if (t === \"hello\") { return 1; } return 0; }\n",
        );
        assert!(
            m.functions
                .iter()
                .flat_map(|f| f.blocks.iter())
                .flat_map(|b| b.insts.iter())
                .any(|i| i.op == anagama_lir::op::GUARD && i.aux == 1),
            "expected aux-1 GUARD in LIR: {}",
            m.to_text()
        );
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[]).unwrap(), Scalar::F64(1.0));
    }
    #[test]
    fn nop_skipped_on_stencil() {
        // Raw NOP insts (pre-opt LIR) compile+execute as skips on
        // the stencil backend, matching RefVm/Clif/wasm parity.
        let mut m = lir(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        for f in m.functions.iter_mut() {
            for b in f.blocks.iter_mut() {
                b.insts.insert(
                    0,
                    anagama_lir::Inst::new(
                        anagama_lir::op::NOP,
                        anagama_lir::LTy::Void,
                        u32::MAX,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ),
                );
            }
        }
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("fib", &[Scalar::F64(20.0)]).unwrap(),
            Scalar::F64(6765.0)
        );
    }
    #[test]
    fn guard_copy_through_stencil() {
        let _plock = PRINT_LOCK.lock().unwrap();
        // Number/boolean casts emit GUARD aux 0/2: identity ops on
        // every backend (no host call; prescan only demands
        // anagama_guard_check for aux 1/3 Ptr). Execution parity pin.
        let m = lir(
            "export function f(x: number): number { const y = x as number; return y + 1; }\nexport function g(x: number): number { const b = (x > 0) as boolean; if (b) { return 1; } return 0; }\n",
        );
        let auxes: Vec<u32> = m
            .functions
            .iter()
            .flat_map(|f| f.blocks.iter())
            .flat_map(|b| b.insts.iter())
            .filter(|i| i.op == anagama_lir::op::GUARD)
            .map(|i| i.aux)
            .collect();
        assert!(auxes.contains(&0), "expected aux-0 GUARD: {auxes:?}");
        assert!(auxes.contains(&2), "expected aux-2 GUARD: {auxes:?}");
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("f", &[Scalar::F64(41.0)]).unwrap(),
            Scalar::F64(42.0)
        );
        assert_eq!(c.call("g", &[Scalar::F64(5.0)]).unwrap(), Scalar::F64(1.0));
        assert_eq!(c.call("g", &[Scalar::F64(-5.0)]).unwrap(), Scalar::F64(0.0));
        // Through main CALLs too (boundary calls can mask
        // register-class bugs in copy-through emits).
        crate::register_host(
            "anagama_print_num",
            anagama_cg_clif::host::anagama_print_num as *const () as usize,
        );
        crate::register_host(
            "anagama_print_str",
            anagama_cg_clif::host::anagama_print_str as *const () as usize,
        );
        let m2 = lir(
            "export function f(x: number): number { const y = x as number; return y + 1; }\nexport function g(x: number): number { const b = (x > 0) as boolean; if (b) { return 1; } return 0; }\nconsole.log(f(41));\nconsole.log(g(5));\nconsole.log(g(-5));\n",
        );
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c2 = PatchBackend.compile(&m2).unwrap();
        c2.call("main", &[]).unwrap();
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n1\n0\n");
    }
    #[test]
    fn guard_any_stencil() {
        let _plock = PRINT_LOCK.lock().unwrap();
        // `as any` (aux 4) copy-through through a main->f CALL:
        // prints 42. (Regression: the aarch64 GUARD copy-through
        // stored X0 after an F64 load into V0 — boundary calls
        // masked it via register coincidence; CALL path did not.)
        crate::register_host(
            "anagama_print_num",
            anagama_cg_clif::host::anagama_print_num as *const () as usize,
        );
        crate::register_host(
            "anagama_print_str",
            anagama_cg_clif::host::anagama_print_str as *const () as usize,
        );
        let m = lir(
            "export function f(x: number): number { const y = x as any; return y + 1; }\nconsole.log(f(41));\n",
        );
        assert!(
            m.functions
                .iter()
                .flat_map(|f| f.blocks.iter())
                .flat_map(|b| b.insts.iter())
                .any(|i| i.op == anagama_lir::op::GUARD && i.aux == 4),
            "expected aux-4 GUARD in LIR: {}",
            m.to_text()
        );
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = PatchBackend.compile(&m).unwrap();
        c.call("main", &[]).unwrap();
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n");
    }

    #[test]
    fn hello_stencil() {
        let _plock = PRINT_LOCK.lock().unwrap();
        crate::register_host(
            "anagama_print_num",
            anagama_cg_clif::host::anagama_print_num as *const () as usize,
        );
        crate::register_host(
            "anagama_print_str",
            anagama_cg_clif::host::anagama_print_str as *const () as usize,
        );
        crate::register_host(
            "anagama_print_bool",
            anagama_cg_clif::host::anagama_print_bool as *const () as usize,
        );
        let m = lir("console.log(\"hi\");\nconsole.log(42);\n");
        let mut c = PatchBackend.compile(&m).unwrap();
        c.call("main", &[]).unwrap();
    }
    #[test]
    fn print_arr_stencil() {
        let _plock = PRINT_LOCK.lock().unwrap();
        crate::register_host(
            "anagama_print_arr",
            anagama_cg_clif::host::anagama_print_arr as *const () as usize,
        );
        crate::register_host(
            "anagama_print_str",
            anagama_cg_clif::host::anagama_print_str as *const () as usize,
        );
        crate::register_host(
            "anagama_alloc_arr",
            anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
        );
        crate::register_host(
            "anagama_array_oob",
            anagama_cg_clif::host::anagama_array_oob as *const () as usize,
        );
        let m = lir(
            "const a: number[] = [10, 20, 30];\nconsole.log(a);\nconst s: string[] = [\"hi\", \"yo\"];\nconsole.log(s);\nconst n: number[][] = [[1, 2], [3, 4]];\nconsole.log(n);\n",
        );
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = PatchBackend.compile(&m).unwrap();
        c.call("main", &[]).unwrap();
        anagama_cg_clif::host::stop_capture();
        let out = captured.lock().unwrap().clone();
        assert!(out.contains("10,20,30"), "num array print missing: {out:?}");
        assert!(out.contains("hi,yo"), "str array print missing: {out:?}");
        assert!(
            out.contains("1,2,3,4"),
            "nested array print missing: {out:?}"
        );
    }
    #[test]
    fn print_obj_stencil() {
        let _guard = SHAPE_LOCK.lock().unwrap();
        let _plock = PRINT_LOCK.lock().unwrap();
        // console.log(object) must lower to PRINT_OBJ (tir_ty tracking in
        // anagama-lir) and dispatch to anagama_print_obj on the stencil backend.
        crate::register_host(
            "anagama_print_obj",
            anagama_cg_clif::host::anagama_print_obj as *const () as usize,
        );
        crate::register_host(
            "anagama_print_str",
            anagama_cg_clif::host::anagama_print_str as *const () as usize,
        );
        crate::register_host(
            "anagama_alloc_obj",
            anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
        );
        let m = lir("export type P = {x: number};\nconst o: P = {x: 1};\nconsole.log(o);\n");
        let mut c = PatchBackend.compile(&m).unwrap();
        c.call("main", &[]).unwrap();
    }
    #[test]
    fn witness_demo_on_stencil() {
        let _guard = SHAPE_LOCK.lock().unwrap();
        let _plock = PRINT_LOCK.lock().unwrap();
        crate::register_host(
            "anagama_print_num",
            anagama_cg_clif::host::anagama_print_num as *const () as usize,
        );
        crate::register_host(
            "anagama_print_str",
            anagama_cg_clif::host::anagama_print_str as *const () as usize,
        );
        crate::register_host(
            "anagama_print_bool",
            anagama_cg_clif::host::anagama_print_bool as *const () as usize,
        );
        crate::register_host(
            "anagama_alloc_arr",
            anagama_cg_clif::host::anagama_alloc_arr as *const () as usize,
        );
        crate::register_host(
            "anagama_array_oob",
            anagama_cg_clif::host::anagama_array_oob as *const () as usize,
        );
        crate::register_host(
            "anagama_alloc_obj",
            anagama_cg_clif::host::anagama_alloc_obj as *const () as usize,
        );
        crate::register_host(
            "anagama_rem_f",
            anagama_cg_clif::host::anagama_rem_f as *const () as usize,
        );
        let m = anagama_lir::witness_demo::witness_module();
        let mut c = PatchBackend.compile(&m).unwrap();
        eprintln!("calling bench_direct");
        assert_eq!(c.call("bench_direct", &[]).unwrap(), Scalar::F64(420000.0));
        eprintln!("calling bench_witness");
        assert_eq!(c.call("bench_witness", &[]).unwrap(), Scalar::F64(180000.0));
        eprintln!("calling bench_existential");
        assert_eq!(
            c.call("bench_existential", &[]).unwrap(),
            Scalar::F64(180000.0)
        );
    }
    #[test]
    fn neg_stencil_regression() {
        // FNEG encoding regression: Rm field is opcode bits, must be 0.
        let m = lir("export function f(x: number): number { return -x + 40; }\n");
        let mut c = PatchBackend.compile(&m).unwrap();
        assert_eq!(c.call("f", &[Scalar::F64(2.0)]).unwrap(), Scalar::F64(38.0));
    }
    #[test]
    fn compile_is_fast() {
        let m = lir(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n",
        );
        let (us, _) = compile_time_us(&m).unwrap();
        println!("stencil compile: {us}us");
        let t0 = std::time::Instant::now();
        let _ = anagama_cg_clif::ClifBackend.compile(&m).unwrap();
        println!("cranelift compile: {}us", t0.elapsed().as_micros());
    }
}
