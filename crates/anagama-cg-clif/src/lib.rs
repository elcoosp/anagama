//! `anagama-cg-clif`: Cranelift backend THROUGH LIR (ADR-11). Never TIR->Cranelift.

pub mod host;
pub mod json_registry;

use anagama_cg::{Backend, CompiledFn, Scalar};
use anagama_lir::{Inst as LInst, LTy, LirModule, op};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, InstBuilder as _, Signature, Type, UserFuncName};
use cranelift_codegen::settings;
use cranelift_codegen::settings::Configurable as _;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module as ClifModule};
use std::collections::HashMap;

fn cty(t: LTy) -> Type {
    match t {
        LTy::F64 => cranelift_codegen::ir::types::F64,
        LTy::I64 | LTy::Ptr => cranelift_codegen::ir::types::I64,
        LTy::Void => cranelift_codegen::ir::types::I64, // placeholder; void values are never defined
    }
}
fn sig(params: &[LTy], ret: LTy) -> Signature {
    let mut s = Signature::new(cranelift_codegen::isa::CallConv::Fast);
    for p in params {
        s.params.push(AbiParam::new(cty(*p)));
    }
    if ret != LTy::Void {
        s.returns.push(AbiParam::new(cty(ret)));
    }
    s
}

const HOSTS: &[(&str, &[LTy], LTy)] = &[
    ("anagama_alloc_obj", &[LTy::I64], LTy::Ptr),
    ("anagama_alloc_arr", &[LTy::I64], LTy::Ptr),
    ("anagama_free_arr", &[LTy::I64], LTy::Void),
    ("anagama_str_concat", &[LTy::Ptr, LTy::Ptr], LTy::Ptr),
    ("anagama_str_eq", &[LTy::Ptr, LTy::Ptr], LTy::I64),
    ("anagama_str_char_at", &[LTy::Ptr, LTy::I64], LTy::Ptr),
    ("anagama_utf16_len", &[LTy::Ptr], LTy::I64),
    ("anagama_json_escape_str", &[LTy::Ptr], LTy::Ptr),
    ("anagama_load_global", &[LTy::I64], LTy::I64),
    ("anagama_store_global", &[LTy::I64, LTy::I64], LTy::Void),
    ("anagama_load_global_f64", &[LTy::I64], LTy::F64),
    ("anagama_store_global_f64", &[LTy::I64, LTy::F64], LTy::Void),
    ("anagama_str_upper", &[LTy::Ptr], LTy::Ptr),
    ("anagama_str_lower", &[LTy::Ptr], LTy::Ptr),
    ("anagama_str_trim", &[LTy::Ptr], LTy::Ptr),
    ("anagama_str_trim_start", &[LTy::Ptr], LTy::Ptr),
    ("anagama_str_trim_end", &[LTy::Ptr], LTy::Ptr),
    ("anagama_str_includes", &[LTy::Ptr, LTy::Ptr], LTy::I64),
    (
        "anagama_str_slice",
        &[LTy::Ptr, LTy::I64, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_str_index_of",
        &[LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::I64,
    ),
    (
        "anagama_str_last_index_of",
        &[LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::I64,
    ),
    (
        "anagama_str_starts_with",
        &[LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::I64,
    ),
    (
        "anagama_str_ends_with",
        &[LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::I64,
    ),
    (
        "anagama_parse_num",
        &[LTy::Ptr, LTy::I64, LTy::I64],
        LTy::F64,
    ),
    (
        "anagama_str_char_code",
        &[LTy::Ptr, LTy::I64, LTy::I64],
        LTy::F64,
    ),
    (
        "anagama_str_pad",
        &[LTy::Ptr, LTy::I64, LTy::Ptr, LTy::I64],
        LTy::Ptr,
    ),
    ("anagama_str_char", &[LTy::Ptr, LTy::I64], LTy::Ptr),
    (
        "anagama_str_replace",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_str_substring",
        &[LTy::Ptr, LTy::I64, LTy::I64, LTy::I64],
        LTy::Ptr,
    ),
    ("anagama_str_at", &[LTy::Ptr, LTy::I64], LTy::Ptr),
    (
        "anagama_str_split",
        &[LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_arr_index_of",
        &[LTy::Ptr, LTy::I64, LTy::I64, LTy::I64],
        LTy::I64,
    ),
    (
        "anagama_arr_includes",
        &[LTy::Ptr, LTy::I64, LTy::I64, LTy::I64],
        LTy::I64,
    ),
    (
        "anagama_arr_join",
        &[LTy::Ptr, LTy::Ptr, LTy::I64, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_regex_test",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::Ptr],
        LTy::F64,
    ),
    (
        "anagama_regex_exec",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::Ptr],
        LTy::Ptr,
    ),
    (
        "anagama_regex_match",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr],
        LTy::Ptr,
    ),
    (
        "anagama_regex_search",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr],
        LTy::F64,
    ),
    (
        "anagama_regex_split",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_regex_replace",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::Ptr],
        LTy::Ptr,
    ),
    (
        "anagama_regex_replace_all",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::Ptr],
        LTy::Ptr,
    ),
    ("anagama_str_repeat", &[LTy::Ptr, LTy::I64], LTy::Ptr),
    ("anagama_int_to_str", &[LTy::I64], LTy::Ptr),
    ("anagama_num_to_str", &[LTy::F64], LTy::Ptr),
    ("anagama_bool_to_str", &[LTy::I64], LTy::Ptr),
    ("anagama_print_num", &[LTy::F64], LTy::Void),
    ("anagama_print_dyn", &[LTy::F64], LTy::Void),
    ("anagama_print_phibool", &[LTy::I64, LTy::F64], LTy::Void),
    ("anagama_print_str", &[LTy::Ptr], LTy::Void),
    ("anagama_print_bool", &[LTy::I64], LTy::Void),
    ("anagama_print_obj", &[LTy::Ptr], LTy::Void),
    ("anagama_print_arr", &[LTy::Ptr, LTy::I64], LTy::Void),
    ("anagama_guard_check", &[LTy::Ptr, LTy::I64], LTy::Ptr),
    ("anagama_array_oob", &[LTy::I64, LTy::I64], LTy::Void),
    (
        "anagama_json_parse",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_json_parse_shape",
        &[LTy::Ptr, LTy::I64, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_json_stringify_shape",
        &[LTy::Ptr, LTy::I64, LTy::I64],
        LTy::Ptr,
    ),
    ("anagama_rem_f", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_pow_f", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_typeof_arridx", &[LTy::I64, LTy::I64], LTy::Ptr),
    ("anagama_typeof_dyn", &[LTy::I64], LTy::Ptr),
    ("anagama_eq_dyn", &[LTy::I64, LTy::I64], LTy::I64),
    ("anagama_same_value_dyn", &[LTy::I64, LTy::I64], LTy::I64),
    ("anagama_dyn_index", &[LTy::I64, LTy::I64], LTy::F64),
    ("anagama_math_abs", &[LTy::F64], LTy::F64),
    ("anagama_now_ms", &[], LTy::I64),
    ("anagama_random_f64", &[], LTy::F64),
    ("anagama_read_file", &[LTy::Ptr], LTy::Ptr),
    ("anagama_math_floor", &[LTy::F64], LTy::F64),
    ("anagama_math_ceil", &[LTy::F64], LTy::F64),
    ("anagama_math_sqrt", &[LTy::F64], LTy::F64),
    ("anagama_math_min", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_math_max", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_math_imul", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_math_pow", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_math_round", &[LTy::F64], LTy::F64),
    ("anagama_math_trunc", &[LTy::F64], LTy::F64),
    ("anagama_math_sign", &[LTy::F64], LTy::F64),
    ("anagama_math_hypot", &[LTy::F64, LTy::F64], LTy::F64),
    ("anagama_math_log", &[LTy::F64], LTy::F64),
    ("anagama_math_exp", &[LTy::F64], LTy::F64),
    ("anagama_math_sin", &[LTy::F64], LTy::F64),
    ("anagama_math_cos", &[LTy::F64], LTy::F64),
    ("anagama_math_tan", &[LTy::F64], LTy::F64),
    (
        "anagama_json_decode_into",
        &[LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::Ptr, LTy::I64],
        LTy::Ptr,
    ),
    (
        "anagama_json_decode_into_shape",
        &[LTy::Ptr, LTy::Ptr, LTy::I64, LTy::I64],
        LTy::Ptr,
    ),
];

fn host_ptr(name: &str) -> usize {
    match name {
        "anagama_alloc_obj" => host::anagama_alloc_obj as *const () as usize,
        "anagama_alloc_arr" => host::anagama_alloc_arr as *const () as usize,
        "anagama_free_arr" => host::anagama_free_arr as *const () as usize,
        "anagama_str_concat" => host::anagama_str_concat as *const () as usize,
        "anagama_str_eq" => host::anagama_str_eq as *const () as usize,
        "anagama_str_char_at" => host::anagama_str_char_at as *const () as usize,
        "anagama_utf16_len" => host::anagama_utf16_len as *const () as usize,
        "anagama_str_upper" => host::anagama_str_upper as *const () as usize,
        "anagama_json_escape_str" => host::anagama_json_escape_str as *const () as usize,
        "anagama_load_global" => host::anagama_load_global as *const () as usize,
        "anagama_store_global" => host::anagama_store_global as *const () as usize,
        "anagama_load_global_f64" => host::anagama_load_global_f64 as *const () as usize,
        "anagama_store_global_f64" => host::anagama_store_global_f64 as *const () as usize,
        "anagama_str_lower" => host::anagama_str_lower as *const () as usize,
        "anagama_str_trim" => host::anagama_str_trim as *const () as usize,
        "anagama_str_trim_start" => host::anagama_str_trim_start as *const () as usize,
        "anagama_str_trim_end" => host::anagama_str_trim_end as *const () as usize,
        "anagama_str_includes" => host::anagama_str_includes as *const () as usize,
        "anagama_str_slice" => host::anagama_str_slice as *const () as usize,
        "anagama_str_index_of" => host::anagama_str_index_of as *const () as usize,
        "anagama_str_last_index_of" => host::anagama_str_last_index_of as *const () as usize,
        "anagama_str_starts_with" => host::anagama_str_starts_with as *const () as usize,
        "anagama_str_ends_with" => host::anagama_str_ends_with as *const () as usize,
        "anagama_parse_num" => host::anagama_parse_num as *const () as usize,
        "anagama_str_char_code" => host::anagama_str_char_code as *const () as usize,
        "anagama_str_pad" => host::anagama_str_pad as *const () as usize,
        "anagama_str_char" => host::anagama_str_char as *const () as usize,
        "anagama_str_replace" => host::anagama_str_replace as *const () as usize,
        "anagama_str_substring" => host::anagama_str_substring as *const () as usize,
        "anagama_str_at" => host::anagama_str_at as *const () as usize,
        "anagama_str_split" => host::anagama_str_split as *const () as usize,
        "anagama_arr_index_of" => host::anagama_arr_index_of as *const () as usize,
        "anagama_arr_includes" => host::anagama_arr_includes as *const () as usize,
        "anagama_arr_join" => host::anagama_arr_join as *const () as usize,
        "anagama_regex_test" => host::anagama_regex_test as *const () as usize,
        "anagama_regex_exec" => host::anagama_regex_exec as *const () as usize,
        "anagama_regex_match" => host::anagama_regex_match as *const () as usize,
        "anagama_regex_search" => host::anagama_regex_search as *const () as usize,
        "anagama_regex_split" => host::anagama_regex_split as *const () as usize,
        "anagama_regex_replace" => host::anagama_regex_replace as *const () as usize,
        "anagama_regex_replace_all" => host::anagama_regex_replace_all as *const () as usize,
        "anagama_str_repeat" => host::anagama_str_repeat as *const () as usize,
        "anagama_int_to_str" => host::anagama_int_to_str as *const () as usize,
        "anagama_num_to_str" => host::anagama_num_to_str as *const () as usize,
        "anagama_bool_to_str" => host::anagama_bool_to_str as *const () as usize,
        "anagama_print_num" => host::anagama_print_num as *const () as usize,
        "anagama_print_dyn" => host::anagama_print_dyn as *const () as usize,
        "anagama_print_phibool" => host::anagama_print_phibool as *const () as usize,
        "anagama_print_str" => host::anagama_print_str as *const () as usize,
        "anagama_print_bool" => host::anagama_print_bool as *const () as usize,
        "anagama_print_obj" => host::anagama_print_obj as *const () as usize,
        "anagama_print_arr" => host::anagama_print_arr as *const () as usize,
        "anagama_guard_check" => host::anagama_guard_check as *const () as usize,
        "anagama_array_oob" => host::anagama_array_oob as *const () as usize,
        "anagama_json_parse" => host::anagama_json_parse as *const () as usize,
        "anagama_json_parse_shape" => anagama_json_parse_shape as *const () as usize,
        "anagama_json_stringify_shape" => anagama_json_stringify_shape as *const () as usize,
        "anagama_rem_f" => host::anagama_rem_f as *const () as usize,
        "anagama_pow_f" => host::anagama_pow_f as *const () as usize,
        "anagama_typeof_arridx" => host::anagama_typeof_arridx as *const () as usize,
        "anagama_typeof_dyn" => host::anagama_typeof_dyn as *const () as usize,
        "anagama_eq_dyn" => host::anagama_eq_dyn as *const () as usize,
        "anagama_same_value_dyn" => host::anagama_same_value_dyn as *const () as usize,
        "anagama_dyn_index" => host::anagama_dyn_index as *const () as usize,
        "anagama_json_decode_into" => host::anagama_json_decode_into as *const () as usize,
        "anagama_math_abs" => host::anagama_math_abs as *const () as usize,
        "anagama_now_ms" => host::anagama_now_ms as *const () as usize,
        "anagama_random_f64" => host::anagama_random_f64 as *const () as usize,
        "anagama_read_file" => host::anagama_read_file as *const () as usize,
        "anagama_math_floor" => host::anagama_math_floor as *const () as usize,
        "anagama_math_ceil" => host::anagama_math_ceil as *const () as usize,
        "anagama_math_sqrt" => host::anagama_math_sqrt as *const () as usize,
        "anagama_math_min" => host::anagama_math_min as *const () as usize,
        "anagama_math_max" => host::anagama_math_max as *const () as usize,
        "anagama_math_imul" => host::anagama_math_imul as *const () as usize,
        "anagama_math_pow" => host::anagama_math_pow as *const () as usize,
        "anagama_math_round" => host::anagama_math_round as *const () as usize,
        "anagama_math_trunc" => host::anagama_math_trunc as *const () as usize,
        "anagama_math_sign" => host::anagama_math_sign as *const () as usize,
        "anagama_math_hypot" => host::anagama_math_hypot as *const () as usize,
        "anagama_math_log" => host::anagama_math_log as *const () as usize,
        "anagama_math_exp" => host::anagama_math_exp as *const () as usize,
        "anagama_math_sin" => host::anagama_math_sin as *const () as usize,
        "anagama_math_cos" => host::anagama_math_cos as *const () as usize,
        "anagama_math_tan" => host::anagama_math_tan as *const () as usize,
        "anagama_json_decode_into_shape" => anagama_json_decode_into_shape as *const () as usize,
        _ => 0,
    }
}

fn shape_names_types(shape_idx: i64, n: i64) -> (Vec<i64>, Vec<i64>) {
    let (mut names, mut types) = json_registry::get(shape_idx as u32).unwrap_or_default();
    // Defensive: a stale/foreign registry entry (shared process-global
    // registry across backends) must never yield short slices — the
    // decoders read exactly n entries. Pad with empty-name/number.
    let n = n.max(0) as usize;
    names.resize(n, host::make_string(""));
    types.resize(n, 0);
    (names, types)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_json_decode_into_shape(
    src: i64,
    obj: i64,
    shape_idx: i64,
    n: i64,
) -> i64 {
    let (names, types) = shape_names_types(shape_idx, n);
    let names_ptr = Box::leak(names.into_boxed_slice()).as_mut_ptr() as i64;
    let types_ptr = Box::leak(types.into_boxed_slice()).as_mut_ptr() as i64;
    host::anagama_json_decode_into(src, obj, names_ptr, types_ptr, n)
}

#[unsafe(no_mangle)]
pub extern "C" fn anagama_json_stringify_shape(obj: i64, shape_idx: i64, n: i64) -> i64 {
    let (names, types) = shape_names_types(shape_idx, n);
    let names_ptr = Box::leak(names.into_boxed_slice()).as_mut_ptr() as i64;
    let types_ptr = Box::leak(types.into_boxed_slice()).as_mut_ptr() as i64;
    host::anagama_json_stringify_obj(obj, names_ptr, types_ptr, n)
}

pub extern "C" fn anagama_json_parse_shape(src: i64, shape_idx: i64, n: i64) -> i64 {
    let (names, types) = shape_names_types(shape_idx, n);
    let names_ptr = Box::leak(names.into_boxed_slice()).as_mut_ptr() as i64;
    let types_ptr = Box::leak(types.into_boxed_slice()).as_mut_ptr() as i64;
    host::anagama_json_parse(src, names_ptr, types_ptr, n)
}

struct Ctx {
    func_ids: HashMap<String, FuncId>,
    host_ids: HashMap<String, FuncId>,
    string_data: HashMap<(String, u32), DataId>,
    /// Original LIR name -> emitted symbol name (object-link entry rename).
    rename: HashMap<String, String>,
}

fn define_string_data<M: ClifModule>(
    module: &mut M,
    lir: &LirModule,
) -> Result<HashMap<(String, u32), DataId>, String> {
    let mut map = HashMap::new();
    for f in &lir.functions {
        for (i, s) in f.strings.iter().enumerate() {
            let name = format!("anagama_str_{}_{}", f.name.replace('-', "_"), i);
            let mut bytes: Vec<u8> = (s.len() as i64).to_le_bytes().to_vec();
            bytes.extend_from_slice(s.as_bytes());
            bytes.push(0);
            let id = module
                .declare_data(&name, Linkage::Local, false, false)
                .map_err(|e| e.to_string())?;
            let mut desc = DataDescription::new();
            desc.define(bytes.into_boxed_slice());
            module.define_data(id, &desc).map_err(|e| e.to_string())?;
            map.insert((f.name.clone(), i as u32), id);
        }
    }
    Ok(map)
}

fn compile_into<M: ClifModule>(
    module: &mut M,
    lir: &LirModule,
    ctx: &mut Ctx,
) -> Result<(), String> {
    for (name, params, ret) in HOSTS {
        let id = module
            .declare_function(name, Linkage::Import, &sig(params, *ret))
            .map_err(|e| e.to_string())?;
        ctx.host_ids.insert(name.to_string(), id);
    }
    for f in &lir.functions {
        let emit_name = ctx
            .rename
            .get(&f.name)
            .map(|s| s.as_str())
            .unwrap_or(&f.name);
        let id = module
            .declare_function(emit_name, Linkage::Export, &sig(&f.params, f.ret))
            .map_err(|e| e.to_string())?;
        ctx.func_ids.insert(f.name.clone(), id);
    }
    ctx.string_data = define_string_data(module, lir)?;
    let mut codegen_ctx = cranelift_codegen::Context::new();
    for f in &lir.functions {
        let func_id = ctx.func_ids[&f.name];
        module.clear_context(&mut codegen_ctx);
        codegen_ctx.func.signature = sig(&f.params, f.ret);
        codegen_ctx.func.name = UserFuncName::user(0, func_id.as_u32());
        {
            let mut fb_ctx = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut codegen_ctx.func, &mut fb_ctx);
            compile_function(module, &mut builder, lir, f, ctx)?;
        }
        module
            .define_function(func_id, &mut codegen_ctx)
            .map_err(|e| format!("{e:?}\n{}", codegen_ctx.func))?;
    }
    Ok(())
}

fn compile_function<M: ClifModule>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    lir: &LirModule,
    f: &anagama_lir::LirFunction,
    ctx: &Ctx,
) -> Result<(), String> {
    let mut blocks = Vec::new();
    for _ in &f.blocks {
        blocks.push(builder.create_block());
    }
    let mut varmap: HashMap<u32, Variable> = HashMap::new();
    builder.switch_to_block(blocks[0]);
    for (i, pty) in f.params.iter().enumerate() {
        let v = builder.append_block_param(blocks[0], cty(*pty));
        let var = builder.declare_var(cty(*pty));
        builder.def_var(var, v);
        varmap.insert(i as u32, var);
    }
    for (bi, block) in f.blocks.iter().enumerate() {
        if bi > 0 {
            builder.switch_to_block(blocks[bi]);
            for (pid, pty) in block.param_ids.iter().zip(block.param_tys.iter()) {
                let v = builder.append_block_param(blocks[bi], cty(*pty));
                let var = builder.declare_var(cty(*pty));
                builder.def_var(var, v);
                varmap.insert(*pid, var);
            }
        }
        for inst in &block.insts {
            emit_inst(module, builder, lir, f, inst, &mut varmap, ctx)?;
        }
        match &block.term {
            anagama_lir::LTerm::Return(v) => {
                let args: Vec<_> = v
                    .map(|id| vec![builder.use_var(varmap[&id])])
                    .unwrap_or_default();
                builder.ins().return_(&args);
            }
            anagama_lir::LTerm::Branch { block: tb, args } => {
                let av: Vec<_> = args.iter().map(|id| builder.use_var(varmap[id])).collect();
                builder.ins().jump(
                    blocks[*tb],
                    &av.iter()
                        .map(|v| cranelift_codegen::ir::BlockArg::Value(*v))
                        .collect::<Vec<_>>(),
                );
            }
            anagama_lir::LTerm::CondBranch {
                cond,
                then_block,
                then_args,
                else_block,
                else_args,
            } => {
                let c = builder.use_var(varmap[cond]);
                let ta: Vec<_> = then_args
                    .iter()
                    .map(|id| builder.use_var(varmap[id]))
                    .collect();
                let ea: Vec<_> = else_args
                    .iter()
                    .map(|id| builder.use_var(varmap[id]))
                    .collect();
                builder.ins().brif(
                    c,
                    blocks[*then_block],
                    &ta.iter()
                        .map(|v| cranelift_codegen::ir::BlockArg::Value(*v))
                        .collect::<Vec<_>>(),
                    blocks[*else_block],
                    &ea.iter()
                        .map(|v| cranelift_codegen::ir::BlockArg::Value(*v))
                        .collect::<Vec<_>>(),
                );
            }
        }
    }
    for b in &blocks {
        builder.seal_block(*b);
    }
    Ok(())
}

type V = cranelift_codegen::ir::Value;

fn emit_inst<M: ClifModule>(
    module: &mut M,
    builder: &mut FunctionBuilder<'_>,
    lir: &LirModule,
    f: &anagama_lir::LirFunction,
    inst: &LInst,
    varmap: &mut HashMap<u32, Variable>,
    ctx: &Ctx,
) -> Result<(), String> {
    let va = varmap.get(&inst.a).map(|v| builder.use_var(*v));
    let vb = varmap.get(&inst.b).map(|v| builder.use_var(*v));
    let vc = varmap.get(&inst.c).map(|v| builder.use_var(*v));

    macro_rules! def {
        ($v:expr, $ty:expr) => {{
            if inst.dst != u32::MAX {
                let actual_ty = builder.func.dfg.value_type($v);
                let var = *varmap
                    .entry(inst.dst)
                    .or_insert_with(|| builder.declare_var(actual_ty));
                builder.def_var(var, $v);
            }
        }};
    }
    macro_rules! host_call {
        ($name:expr, $args:expr) => {{
            let fr = module.declare_func_in_func(ctx.host_ids[$name], &mut builder.func);
            builder.ins().call(fr, $args)
        }};
    }
    let i64t = cranelift_codegen::ir::types::I64;
    match inst.op {
        op::CONST_NUM => {
            let v = builder.ins().f64const(f.consts[inst.imm as usize]);
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::CONST_INT => {
            let v = builder.ins().iconst(i64t, inst.imm);
            def!(v, i64t);
        }
        op::CONST_STR => {
            let data_id = ctx.string_data[&(f.name.clone(), inst.aux)];
            let g = module.declare_data_in_func(data_id, builder.func);
            let v = builder.ins().symbol_value(i64t, g);
            def!(v, i64t);
        }
        op::ADD_F => {
            let v = builder.ins().fadd(va.unwrap(), vb.unwrap());
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::SUB_F => {
            let v = builder.ins().fsub(va.unwrap(), vb.unwrap());
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::MUL_F => {
            let v = builder.ins().fmul(va.unwrap(), vb.unwrap());
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::DIV_F => {
            let v = builder.ins().fdiv(va.unwrap(), vb.unwrap());
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::REM_F => {
            let r = host_call!("anagama_rem_f", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::TYPEOF_ARRIDX => {
            let r = host_call!("anagama_typeof_arridx", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::TYPEOF_DYN => {
            let r = host_call!("anagama_typeof_dyn", &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::EQ_DYN | op::SAME_VALUE_DYN => {
            let name = if inst.op == op::EQ_DYN {
                "anagama_eq_dyn"
            } else {
                "anagama_same_value_dyn"
            };
            let r = host_call!(name, &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::DYN_INDEX => {
            let r = host_call!("anagama_dyn_index", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::POW_F => {
            let r = host_call!("anagama_pow_f", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::ADD_I => {
            let v = builder.ins().iadd(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::SUB_I => {
            let v = builder.ins().isub(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::MUL_I => {
            let v = builder.ins().imul(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::AND_I => {
            let v = builder.ins().band(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::OR_I => {
            let v = builder.ins().bor(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::XOR_I => {
            let v = builder.ins().bxor(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::SHL_I => {
            let v = builder.ins().ishl(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::SHR_I => {
            let v = builder.ins().sshr(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::USHR_I => {
            let v = builder.ins().ushr(va.unwrap(), vb.unwrap());
            def!(v, i64t);
        }
        op::NEG_F => {
            let v = builder.ins().fneg(va.unwrap());
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::NOT_I => {
            let one = builder.ins().iconst(i64t, 1);
            let v = builder.ins().bxor(va.unwrap(), one);
            def!(v, i64t);
        }
        op::TO_INT_F => {
            // Batch OB (agent6 C1): saturating convert maps
            // NaN -> 0 (JS ToInt32); plain fcvt_to_sint traps
            // (SIGILL) on NaN on some targets.
            let v = builder.ins().fcvt_to_sint_sat(i64t, va.unwrap());
            def!(v, i64t);
        }
        op::TO_NUM_I => {
            let v = builder
                .ins()
                .fcvt_from_sint(cranelift_codegen::ir::types::F64, va.unwrap());
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::CMP_F => {
            let cc = match inst.aux {
                0 => FloatCC::Equal,
                1 => FloatCC::NotEqual,
                2 => FloatCC::LessThan,
                3 => FloatCC::LessThanOrEqual,
                4 => FloatCC::GreaterThan,
                _ => FloatCC::GreaterThanOrEqual,
            };
            let v = builder.ins().fcmp(cc, va.unwrap(), vb.unwrap());
            let v = builder.ins().uextend(i64t, v);
            def!(v, i64t);
        }
        op::CMP_I => {
            let cc = match inst.aux {
                0 => IntCC::Equal,
                1 => IntCC::NotEqual,
                2 => IntCC::SignedLessThan,
                3 => IntCC::SignedLessThanOrEqual,
                4 => IntCC::SignedGreaterThan,
                _ => IntCC::SignedGreaterThanOrEqual,
            };
            let v = builder.ins().icmp(cc, va.unwrap(), vb.unwrap());
            let v = builder.ins().uextend(i64t, v);
            def!(v, i64t);
        }
        op::COPY => {
            let v = va.unwrap();
            let want = cty(inst.ty());
            // PAH56: a cross-typed copy between F64 and I64 is a bit
            // reinterpretation (used to decode the reserved undefined
            // marker); same-typed copies stay plain moves.
            let have = builder.func.dfg.value_type(v);
            let v = if have == want {
                v
            } else if have == cranelift_codegen::ir::types::F64 && want == i64t {
                builder
                    .ins()
                    .bitcast(i64t, cranelift_codegen::ir::MemFlagsData::new(), v)
            } else if have == i64t && want == cranelift_codegen::ir::types::F64 {
                builder.ins().bitcast(
                    cranelift_codegen::ir::types::F64,
                    cranelift_codegen::ir::MemFlagsData::new(),
                    v,
                )
            } else {
                v
            };
            def!(v, want);
        }
        // PAH56: reinterpret 8-byte bits between F64 and I64.
        op::BITCAST => {
            let dst_ty = cty(inst.ty());
            let v = builder.ins().bitcast(
                dst_ty,
                cranelift_codegen::ir::MemFlagsData::new()
                    .with_endianness(cranelift_codegen::ir::Endianness::Little),
                va.unwrap(),
            );
            def!(v, dst_ty);
        }
        op::GUARD => {
            if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                let kind = builder.ins().iconst(i64t, inst.aux as i64);
                let r = host_call!("anagama_guard_check", &[va.unwrap(), kind]);
                let v = builder.inst_results(r)[0];
                def!(v, i64t);
            } else if inst.dst != u32::MAX {
                let v = va.unwrap();
                def!(v, cty(inst.ty()));
            }
        }
        op::LOAD_SLOT => {
            let v = builder.ins().load(
                cty(inst.ty()),
                cranelift_codegen::ir::MemFlagsData::trusted(),
                va.unwrap(),
                cranelift_codegen::ir::immediates::Offset32::new((inst.aux as i32) * 8),
            );
            def!(v, cty(inst.ty()));
        }
        op::STORE_SLOT => {
            builder.ins().store(
                cranelift_codegen::ir::MemFlagsData::trusted(),
                vb.unwrap(),
                va.unwrap(),
                cranelift_codegen::ir::immediates::Offset32::new((inst.aux as i32) * 8),
            );
        }
        op::ALLOC_OBJ => {
            let n = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!("anagama_alloc_obj", &[n]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::ALLOC_ARR => {
            let n = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!("anagama_alloc_arr", &[n]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::FREE_ARR => {
            host_call!("anagama_free_arr", &[va.unwrap()]);
        }
        op::LOAD_ARR => {
            // Batch OD (agent6 S1): bounds-checked load —
            // clamp the index for a safe memory access, then
            // select the undefined bits when out of range
            // (unsigned compare catches negative indices).
            let len = builder.ins().load(
                i64t,
                cranelift_codegen::ir::MemFlagsData::trusted(),
                va.unwrap(),
                0,
            );
            let idx = vb.unwrap();
            let inb = builder.ins().icmp(
                cranelift_codegen::ir::condcodes::IntCC::UnsignedLessThan,
                idx,
                len,
            );
            let one = builder.ins().iconst(i64t, 1);
            let last = builder.ins().isub(len, one);
            let clamped = builder.ins().select(inb, idx, last);
            let off = builder.ins().imul_imm_s(clamped, 8);
            let off = builder.ins().iadd_imm_s(off, 8);
            let ptr = builder.ins().iadd(va.unwrap(), off);
            let loaded = builder.ins().load(
                cty(inst.ty()),
                cranelift_codegen::ir::MemFlagsData::trusted(),
                ptr,
                0,
            );
            let undef = match inst.ty() {
                anagama_lir::LTy::Ptr => builder.ins().iconst(cty(inst.ty()), 0),
                anagama_lir::LTy::I64 => builder
                    .ins()
                    .iconst(cty(inst.ty()), f64::NAN.to_bits() as i64),
                _ => builder.ins().f64const(f64::NAN),
            };
            let v = builder.ins().select(inb, loaded, undef);
            def!(v, cty(inst.ty()));
        }
        op::STORE_ARR => {
            // D6: consistent loud out-of-bounds store. The bounds
            // test branches to a cold trap block that calls the
            // shared abort host; only the in-bounds path stores.
            // The outer `blocks` vec is untouched: the two fresh
            // blocks are single-predecessor and sealed here, and
            // the builder is left in the continuation block so the
            // LIR terminator is emitted there.
            let len = builder.ins().load(
                i64t,
                cranelift_codegen::ir::MemFlagsData::trusted(),
                va.unwrap(),
                0,
            );
            let idx = vb.unwrap();
            let inb = builder.ins().icmp(
                cranelift_codegen::ir::condcodes::IntCC::UnsignedLessThan,
                idx,
                len,
            );
            let cont = builder.create_block();
            let trap = builder.create_block();
            builder.ins().brif(inb, cont, &[], trap, &[]);
            builder.switch_to_block(trap);
            builder.seal_block(trap);
            host_call!("anagama_array_oob", &[idx, len]);
            builder
                .ins()
                .trap(cranelift_codegen::ir::TrapCode::user(1).unwrap());
            builder.switch_to_block(cont);
            builder.seal_block(cont);
            let off = builder.ins().imul_imm_s(idx, 8);
            let off = builder.ins().iadd_imm_s(off, 8);
            let real_ptr = builder.ins().iadd(va.unwrap(), off);
            builder.ins().store(
                cranelift_codegen::ir::MemFlagsData::trusted(),
                vc.unwrap(),
                real_ptr,
                0,
            );
        }
        op::ARR_LEN => {
            let v = builder.ins().load(
                i64t,
                cranelift_codegen::ir::MemFlagsData::trusted(),
                va.unwrap(),
                0,
            );
            def!(v, i64t);
        }
        op::STR_LEN => {
            let r = host_call!("anagama_utf16_len", &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_CONCAT => {
            let r = host_call!("anagama_str_concat", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_EQ => {
            let r = host_call!("anagama_str_eq", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_CHAR_AT => {
            let r = host_call!("anagama_str_char_at", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::LOAD_GLOBAL => {
            let packed = builder.ins().iconst(i64t, inst.aux as i64);
            if inst.ty() == LTy::F64 {
                let r = host_call!("anagama_load_global_f64", &[packed]);
                let v = builder.inst_results(r)[0];
                def!(v, cty(inst.ty()));
            } else {
                let r = host_call!("anagama_load_global", &[packed]);
                let v = builder.inst_results(r)[0];
                def!(v, cty(inst.ty()));
            }
        }
        op::STORE_GLOBAL => {
            let packed = builder.ins().iconst(i64t, inst.aux as i64);
            if inst.ty() == LTy::F64 {
                let _ = host_call!("anagama_store_global_f64", &[packed, va.unwrap()]);
            } else {
                let _ = host_call!("anagama_store_global", &[packed, va.unwrap()]);
            }
        }
        op::JSON_ESCAPE_STR => {
            let r = host_call!("anagama_json_escape_str", &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_UPPER | op::STR_LOWER | op::STR_TRIM | op::STR_TRIM_START | op::STR_TRIM_END => {
            let name = match inst.op {
                op::STR_UPPER => "anagama_str_upper",
                op::STR_LOWER => "anagama_str_lower",
                op::STR_TRIM_START => "anagama_str_trim_start",
                op::STR_TRIM_END => "anagama_str_trim_end",
                _ => "anagama_str_trim",
            };
            let r = host_call!(name, &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_INCLUDES => {
            let r = host_call!("anagama_str_includes", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_SLICE => {
            let r = host_call!(
                "anagama_str_slice",
                &[va.unwrap(), vb.unwrap(), vc.unwrap()]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::PARSE_NUM => {
            let r = host_call!(
                "anagama_parse_num",
                &[va.unwrap(), vb.unwrap(), vc.unwrap()]
            );
            let v = builder.inst_results(r)[0];
            def!(v, f64t);
        }
        op::STR_CHAR_CODE => {
            let mode = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!("anagama_str_char_code", &[va.unwrap(), vb.unwrap(), mode]);
            let v = builder.inst_results(r)[0];
            def!(v, f64t);
        }
        op::STR_CHAR => {
            let r = host_call!("anagama_str_char", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_SUBSTRING => {
            let mode = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!(
                "anagama_str_substring",
                &[va.unwrap(), vb.unwrap(), vc.unwrap(), mode]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_SPLIT => {
            let r = host_call!(
                "anagama_str_split",
                &[va.unwrap(), vb.unwrap(), vc.unwrap()]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::REGEX_OP => {
            let start = inst.imm as usize;
            let args: Vec<V> = f.arg_pool[start..start + inst.c as usize]
                .iter()
                .map(|id| builder.use_var(varmap[id]))
                .collect();
            let name = match inst.aux {
                0 => "anagama_regex_test",
                1 => "anagama_regex_exec",
                2 => "anagama_regex_match",
                3 => "anagama_regex_search",
                4 => "anagama_regex_split",
                5 => "anagama_regex_replace",
                6 => "anagama_regex_replace_all",
                other => return Err(format!("bad REGEX_OP aux {other}")),
            };
            let r = host_call!(name, &args);
            let v = builder.inst_results(r)[0];
            def!(v, ());
        }
        // Batch PAA: sealed array search — Num needles arrive as
        // F64 Cranelift vars and must bitcast to i64 slot bits.
        op::ARR_INDEX_OF | op::ARR_INCLUDES => {
            let aux_c = builder.ins().iconst(i64t, inst.aux as i64);
            let needle = if inst.aux & 7 == 0 {
                builder.ins().bitcast(
                    i64t,
                    cranelift_codegen::ir::MemFlagsData::new()
                        .with_endianness(cranelift_codegen::ir::Endianness::Little),
                    vb.unwrap(),
                )
            } else {
                vb.unwrap()
            };
            let name = if inst.op == op::ARR_INDEX_OF {
                "anagama_arr_index_of"
            } else {
                "anagama_arr_includes"
            };
            let r = host_call!(name, &[va.unwrap(), needle, vc.unwrap(), aux_c]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::ARR_JOIN => {
            let aux_c = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!(
                "anagama_arr_join",
                &[va.unwrap(), vb.unwrap(), vc.unwrap(), aux_c]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_AT => {
            let r = host_call!("anagama_str_at", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_REPLACE => {
            let mode = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!(
                "anagama_str_replace",
                &[va.unwrap(), vb.unwrap(), vc.unwrap(), mode]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_PAD => {
            let mode = builder.ins().iconst(i64t, inst.aux as i64);
            let r = host_call!(
                "anagama_str_pad",
                &[va.unwrap(), vb.unwrap(), vc.unwrap(), mode]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_REPEAT => {
            let r = host_call!("anagama_str_repeat", &[va.unwrap(), vb.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => {
            let name = match inst.op {
                op::STR_INDEX_OF => "anagama_str_index_of",
                op::STR_LAST_INDEX_OF => "anagama_str_last_index_of",
                op::STR_STARTS_WITH => "anagama_str_starts_with",
                _ => "anagama_str_ends_with",
            };
            let r = host_call!(name, &[va.unwrap(), vb.unwrap(), vc.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::BOOL_TO_STR => {
            let r = host_call!("anagama_bool_to_str", &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::NUM_TO_STR => {
            let r = host_call!("anagama_num_to_str", &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::INT_TO_STR => {
            let r = host_call!("anagama_int_to_str", &[va.unwrap()]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::CONST_FN => {
            let callee = &lir.functions[inst.aux as usize];
            let fr = module.declare_func_in_func(ctx.func_ids[&callee.name], builder.func);
            let v = builder.ins().func_addr(i64t, fr);
            def!(v, i64t);
        }
        op::CALL_INDIRECT => {
            let callee = &lir.functions[inst.aux as usize];
            let sig_ref = builder
                .func
                .import_signature(sig(&callee.params, callee.ret));
            let start = inst.imm as usize;
            let args: Vec<V> = f.arg_pool[start..start + inst.c as usize]
                .iter()
                .map(|id| builder.use_var(varmap[id]))
                .collect();
            let r = builder.ins().call_indirect(sig_ref, va.unwrap(), &args);
            if inst.dst != u32::MAX {
                let v = builder.inst_results(r)[0];
                def!(v, cty(inst.ty()));
            }
        }
        op::HOST_IO => {
            let name = anagama_host::host_name(inst.aux as u8).ok_or("bad host io kind")?;
            let start = inst.imm as usize;
            let args: Vec<V> = f.arg_pool[start..start + inst.c as usize]
                .iter()
                .map(|id| builder.use_var(varmap[id]))
                .collect();
            let r = host_call!(name, &args);
            let v = builder.inst_results(r)[0];
            def!(v, cty(inst.ty()));
        }
        op::HOST_CALL => {
            let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                .ok_or("bad intrinsic kind")?;
            let start = inst.imm as usize;
            let args: Vec<V> = f.arg_pool[start..start + inst.c as usize]
                .iter()
                .map(|id| builder.use_var(varmap[id]))
                .collect();
            let r = host_call!(kind.host_name(), &args);
            let v = builder.inst_results(r)[0];
            def!(v, cranelift_codegen::ir::types::F64);
        }
        op::CALL => {
            let callee = lir.functions[inst.aux as usize].clone();
            let fr = module.declare_func_in_func(ctx.func_ids[&callee.name], builder.func);
            let start = inst.imm as usize;
            let args: Vec<V> = f.arg_pool[start..start + inst.c as usize]
                .iter()
                .map(|id| builder.use_var(varmap[id]))
                .collect();
            let r = builder.ins().call(fr, &args);
            if inst.dst != u32::MAX {
                // Batch PAH3: a Void callee has no results, but the
                // TIR still gives the call a destination (panicked on
                // inst_results[0] before). Define a zero of the
                // destination type; unused destinations stay
                // verifier-clean.
                match builder.inst_results(r).first().copied() {
                    Some(v) => def!(v, cty(inst.ty())),
                    None => {
                        // Void: F64 zero to match RefVm's numeric
                        // placeholder (prints "0").
                        let z = builder.ins().f64const(0.0);
                        def!(z, cty(inst.ty()));
                    }
                }
            }
        }
        op::PRINT_PHIBOOL => {
            host_call!("anagama_print_phibool", &[va.unwrap(), vb.unwrap()]);
        }
        op::PRINT_NUM => {
            host_call!("anagama_print_num", &[va.unwrap()]);
        }
        op::PRINT_DYN => {
            host_call!("anagama_print_dyn", &[va.unwrap()]);
        }
        op::PRINT_STR => {
            host_call!("anagama_print_str", &[va.unwrap()]);
        }
        op::PRINT_BOOL => {
            host_call!("anagama_print_bool", &[va.unwrap()]);
        }
        op::PRINT_OBJ => {
            host_call!("anagama_print_obj", &[va.unwrap()]);
        }
        op::PRINT_ARR => {
            let kind = builder.ins().iconst(i64t, inst.aux as i64);
            host_call!("anagama_print_arr", &[va.unwrap(), kind]);
        }
        op::JSON_DECODE_INTO => {
            let shape_idx = builder.ins().iconst(i64t, inst.aux as i64);
            let n = builder
                .ins()
                .iconst(i64t, lir.shapes[inst.aux as usize].fields.len() as i64);
            let r = host_call!(
                "anagama_json_decode_into_shape",
                &[va.unwrap(), vb.unwrap(), shape_idx, n]
            );
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::JSON_PARSE => {
            let shape_idx = builder.ins().iconst(i64t, inst.aux as i64);
            let n = builder
                .ins()
                .iconst(i64t, lir.shapes[inst.aux as usize].fields.len() as i64);
            let r = host_call!("anagama_json_parse_shape", &[va.unwrap(), shape_idx, n]);
            let v = builder.inst_results(r)[0];
            def!(v, i64t);
        }
        op::JSON_STRINGIFY_OBJ => {
            let shape_idx = builder.ins().iconst(i64t, inst.aux as i64);
            let n = builder
                .ins()
                .iconst(i64t, lir.shapes[inst.aux as usize].fields.len() as i64);
            let r = host_call!("anagama_json_stringify_shape", &[va.unwrap(), shape_idx, n]);
            let v = builder.inst_results(r)[0];
            def!(v, ptrt);
        }
        op::NOP => {}
        other => return Err(format!("unsupported LIR op {other} in cranelift backend")),
    }
    Ok(())
}

pub struct ClifCompiled {
    module: JITModule,
    sigs: HashMap<String, (Vec<LTy>, LTy)>,
    func_ids: HashMap<String, FuncId>,
}

impl ClifCompiled {
    fn ptr_of(&self, name: &str) -> Result<usize, String> {
        let id = self
            .func_ids
            .get(name)
            .ok_or_else(|| format!("no function {name}"))?;
        Ok(self.module.get_finalized_function(*id) as usize)
    }
}

impl CompiledFn for ClifCompiled {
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
            return Err(format!("{name}: arity {} != {}", args.len(), ptys.len()));
        }
        for (a, t) in args.iter().zip(ptys.iter()) {
            if a.ty() != *t {
                // Ptr passed where F64 expected etc is a caller bug; be strict except Any-ish F64 for I64 indices handled by driver.
                return Err(format!("{name}: arg type mismatch {:?} vs {:?}", a.ty(), t));
            }
        }
        let ptr = self.ptr_of(name)?;
        let fv: Vec<f64> = args
            .iter()
            .map(|a| if let Scalar::F64(x) = a { *x } else { 0.0 })
            .collect();
        let iv: Vec<i64> = args.iter().map(|a| a.to_bits()).collect();
        let out: i64 = match (ptys.as_slice(), ret) {
            ([], LTy::F64) => {
                let f: extern "C" fn() -> f64 = unsafe { std::mem::transmute(ptr) };
                // Exactly one invocation: functions may have side effects
                // (prints, host IO) that must not run twice.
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
            ([LTy::F64], LTy::I64) | ([LTy::F64], LTy::Ptr) => {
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
            ([LTy::I64], LTy::I64)
            | ([LTy::Ptr], LTy::I64)
            | ([LTy::I64], LTy::Ptr)
            | ([LTy::Ptr], LTy::Ptr) => {
                let f: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(ptr) };
                f(iv[0])
            }
            ([LTy::I64], LTy::Void) | ([LTy::Ptr], LTy::Void) => {
                let f: extern "C" fn(i64) = unsafe { std::mem::transmute(ptr) };
                f(iv[0]);
                0
            }
            ([LTy::F64, LTy::F64], LTy::F64) => {
                let f: extern "C" fn(f64, f64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0], fv[1]).to_bits() as i64
            }
            ([LTy::F64, LTy::F64], LTy::I64) => {
                let f: extern "C" fn(f64, f64) -> i64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0], fv[1])
            }
            ([LTy::F64, LTy::F64], LTy::Void) => {
                let f: extern "C" fn(f64, f64) = unsafe { std::mem::transmute(ptr) };
                f(fv[0], fv[1]);
                0
            }
            ([LTy::F64, LTy::F64, LTy::F64], LTy::F64) => {
                let f: extern "C" fn(f64, f64, f64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0], fv[1], fv[2]).to_bits() as i64
            }
            ([LTy::I64, LTy::I64], LTy::I64) => {
                let f: extern "C" fn(i64, i64) -> i64 = unsafe { std::mem::transmute(ptr) };
                f(iv[0], iv[1])
            }
            ([LTy::F64, LTy::I64], LTy::F64) | ([LTy::F64, LTy::Ptr], LTy::F64) => {
                let f: extern "C" fn(f64, i64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(fv[0], iv[1]).to_bits() as i64
            }
            ([LTy::I64, LTy::F64], LTy::F64) => {
                let f: extern "C" fn(i64, f64) -> f64 = unsafe { std::mem::transmute(ptr) };
                f(iv[0], fv[1]).to_bits() as i64
            }
            _ => {
                return Err(
                    "unsupported signature shape for direct call (extend ClifCompiled::call)"
                        .into(),
                );
            }
        };
        Ok(Scalar::from_bits(ret, out))
    }
}

/// Populate the JSON shape registry from a module's shapes. Shared by
/// every backend that calls the anagama_json_*_shape hosts (clif + stencils);
/// wasm instead embeds tables as data segments.
pub fn register_json_registry(lir: &LirModule) {
    let mut reg = HashMap::new();
    for (si, shape) in lir.shapes.iter().enumerate() {
        let names: Vec<i64> = shape
            .fields
            .iter()
            .map(|(n, _)| host::make_string(n))
            .collect();
        let types: Vec<i64> = shape
            .fields
            .iter()
            .map(|(_, t)| match t {
                LTy::F64 => 0,
                LTy::Ptr => 1,
                LTy::I64 => 2,
                LTy::Void => 3,
            })
            .collect();
        reg.insert(si as u32, (names, types));
    }
    json_registry::extend(reg);
}

pub struct ClifBackend;

impl Backend for ClifBackend {
    fn name(&self) -> &str {
        "cranelift-jit"
    }
    fn compile(&self, lir: &LirModule) -> Result<Box<dyn CompiledFn>, String> {
        anagama_cg::validate_safety(lir).map_err(|e| format!("{e:?}"))?;
        register_json_registry(lir);
        let mut builder = JITBuilder::new(cranelift_module::default_libcall_names())
            .map_err(|e| e.to_string())?;
        for (name, _, _) in HOSTS {
            builder.symbol(*name, host_ptr(name) as *const u8);
        }
        let mut module = JITModule::new(builder);
        let mut ctx = Ctx {
            func_ids: HashMap::new(),
            host_ids: HashMap::new(),
            string_data: HashMap::new(),
            rename: HashMap::new(),
        };
        compile_into(&mut module, lir, &mut ctx)?;
        module.finalize_definitions().map_err(|e| e.to_string())?;
        let sigs = lir
            .functions
            .iter()
            .map(|f| (f.name.clone(), (f.params.clone(), f.ret)))
            .collect();
        Ok(Box::new(ClifCompiled {
            sigs,
            func_ids: ctx.func_ids.clone(),
            module,
        }))
    }
}

/// Emit an object file through LIR (build path). Host symbols stay undefined imports.
pub fn emit_object(lir: &LirModule, path: &std::path::Path) -> Result<(), String> {
    emit_object_ex(lir, path, false)
}

/// Emit an object file, optionally with one section per function
/// (section-diff granularity for incremental relink, ADR-12/anagama-link).
pub fn emit_object_named(
    lir: &LirModule,
    path: &std::path::Path,
    per_function: bool,
    rename_entry: Option<(&str, &str)>,
) -> Result<(), String> {
    emit_object_inner(lir, path, per_function, rename_entry)
}

pub fn emit_object_ex(
    lir: &LirModule,
    path: &std::path::Path,
    per_function: bool,
) -> Result<(), String> {
    emit_object_inner(lir, path, per_function, None)
}

fn emit_object_inner(
    lir: &LirModule,
    path: &std::path::Path,
    per_function: bool,
    rename_entry: Option<(&str, &str)>,
) -> Result<(), String> {
    anagama_cg::validate_safety(lir).map_err(|e| format!("{e:?}"))?;
    let mut fb = settings::builder();
    fb.set("enable_nan_canonicalization", "true")
        .map_err(|e| e.to_string())?;
    fb.set("is_pic", "true").map_err(|e| e.to_string())?;
    let flags = settings::Flags::new(fb);
    let isa = cranelift_codegen::isa::lookup(target_lexicon::Triple::host())
        .map_err(|e| e.to_string())?
        .finish(flags)
        .map_err(|e| e.to_string())?;
    let mut ob = cranelift_object::ObjectBuilder::new(
        isa,
        "anagama_module",
        Box::new(cranelift_module::default_libcall_names()),
    )
    .map_err(|e| e.to_string())?;
    ob.per_function_section(per_function);
    let mut module = cranelift_object::ObjectModule::new(ob);
    let mut ctx = Ctx {
        func_ids: HashMap::new(),
        host_ids: HashMap::new(),
        string_data: HashMap::new(),
        rename: rename_entry
            .map(|(a, b)| HashMap::from([(a.to_string(), b.to_string())]))
            .unwrap_or_default(),
    };
    compile_into(&mut module, lir, &mut ctx)?;
    let product = module.finish();
    let bytes = product.emit().map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pipeline(src: &str) -> LirModule {
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir =
            anagama_lower::lower_module(&out.module, &resolved).unwrap_or_else(|e| panic!("{e:?}"));
        anagama_lir::lower_module(&tir).unwrap_or_else(|e| panic!("{e:?}"))
    }
    fn print_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    #[test]
    fn fib_jit() {
        let lir = pipeline(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(15));\n",
        );
        anagama_lir::validate(&lir).unwrap();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        let r = compiled.call("fib", &[Scalar::F64(15.0)]).unwrap();
        assert_eq!(r, Scalar::F64(610.0));
    }
    #[test]
    fn guard_any_cast_jit() {
        // `as any` (GUARD aux 4) is a copy-through on clif too:
        // f(41) == 42 (mirrors stencil guard_any_stencil).
        let lir = pipeline(
            "export function f(x: number): number { const y = x as any; return y + 1; }\n",
        );
        assert!(
            lir.functions
                .iter()
                .flat_map(|f| f.blocks.iter())
                .flat_map(|b| b.insts.iter())
                .any(|i| i.op == anagama_lir::op::GUARD && i.aux == 4),
            "expected aux-4 GUARD: {}",
            lir.to_text()
        );
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        let r = compiled.call("f", &[Scalar::F64(41.0)]).unwrap();
        assert_eq!(r, Scalar::F64(42.0));
    }
    #[test]
    fn store_arr_oob_compiles_and_verifies() {
        // D6: the OOB store brif/trap CFG must pass Cranelift's
        // verifier (define_function runs it). Compile only: executing
        // the abort host would exit the test process.
        let lir = pipeline(
            "export function f(): number { const a: number[] = [1, 2, 3]; const i = 9; a[i] = 5; return a[0]; }\n",
        );
        assert!(
            lir.functions
                .iter()
                .flat_map(|f| f.blocks.iter())
                .flat_map(|b| b.insts.iter())
                .any(|i| i.op == anagama_lir::op::STORE_ARR),
            "expected STORE_ARR: {}",
            lir.to_text()
        );
        ClifBackend.compile(&lir).expect("compile + verify");
    }

    #[test]
    fn utf16_string_length_jit() {
        // D9: STR_LEN goes through the anagama_utf16_len host, and for-of
        // over an astral string visits each code point once.
        let lir = pipeline(
            "export function calc(): number { const a = \"é\".length; const b = \"🙂\".length; const c = \"a🙂b\".length; let n: number = 0; for (const ch of \"a🙂b\") { n = n + 1; } return a * 1000 + b * 100 + c * 10 + n; }\n",
        );
        assert!(
            lir.functions
                .iter()
                .flat_map(|f| f.blocks.iter())
                .flat_map(|b| b.insts.iter())
                .any(|i| i.op == anagama_lir::op::STR_LEN),
            "expected STR_LEN: {}",
            lir.to_text()
        );
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        let r = compiled.call("calc", &[]).unwrap();
        assert_eq!(r, Scalar::F64(1243.0));
    }

    #[test]
    fn str_at_oob_is_undefined_jit() {
        // PAH52: at() OOB is the undefined Ptr sentinel on Clif too, so
        // === undefined, typeof and === "undefined" all agree with Node.
        // In-range and negative indices are unchanged. Bit-coded result
        // (Node: 111011).
        let lir = pipeline(
            r#"export function calc(): number {
  let r: number = 0;
  if ("abc".at(9) === undefined) { r = r + 1; }
  if (typeof "abc".at(9) === "undefined") { r = r + 10; }
  if ("abc".at(9) === "undefined") { r = r + 100; }
  if ("abc".at(0) === "a") { r = r + 1000; }
  if ("abc".at(-1) === "c") { r = r + 10000; }
  if ("abc".at(-9) === undefined) { r = r + 100000; }
  return r;
}
"#,
        );
        anagama_lir::validate(&lir).unwrap();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        assert_eq!(compiled.call("calc", &[]).unwrap(), Scalar::F64(111011.0));
    }

    #[test]
    fn code_point_at_oob_is_undefined_jit() {
        // PAH54: codePointAt OOB is NaN in the F64 op, so the sealed
        // lowering tags it for typeof/===/!==; in-range code points stay
        // numeric. Bit-coded result (Node: 111011).
        let lir = pipeline(
            r#"export function calc(): number {
  let r: number = 0;
  if ("a".codePointAt(9) === undefined) { r = r + 1; }
  if (typeof "a".codePointAt(9) === "undefined") { r = r + 10; }
  if ("a".codePointAt(9) !== undefined) { r = r + 100; }
  if ("a".codePointAt(0) === 97) { r = r + 1000; }
  if (typeof "a".codePointAt(0) === "number") { r = r + 10000; }
  if ("a".codePointAt(0) !== undefined) { r = r + 100000; }
  return r;
}
"#,
        );
        anagama_lir::validate(&lir).unwrap();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        assert_eq!(compiled.call("calc", &[]).unwrap(), Scalar::F64(111011.0));
    }

    #[test]
    fn code_point_at_oob_through_locals_returns_jit() {
        // PAH55: the codePointAt OOB tag survives locals, returns and
        // String() on the Clif tier; in-range values keep the numeric
        // path and relational compare. Bit-coded result (Node: 11111111).
        let lir = pipeline(
            r#"function f(): number { return "a".codePointAt(9); }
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
"#,
        );
        anagama_lir::validate(&lir).unwrap();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        assert_eq!(compiled.call("calc", &[]).unwrap(), Scalar::F64(11111111.0));
    }

    #[test]
    fn code_point_at_oob_through_fields_elements_jit() {
        // PAH56: the codePointAt OOB tag survives object fields and array
        // elements via the reserved quiet-NaN marker; a real NaN in the
        // same slot is not undefined. Bit-coded result (Node: 111111).
        let lir = pipeline(
            r#"export function calc(): number {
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
"#,
        );
        anagama_lir::validate(&lir).unwrap();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        assert_eq!(compiled.call("calc", &[]).unwrap(), Scalar::F64(111111.0));
    }

    #[test]
    fn lone_surrogate_unit_reads_jit() {
        // Lone surrogate halves survive indexing and slicing, and
        // charCodeAt/codePointAt return the exact UTF-16 units. Must
        // agree with T0/D0/Node.
        let lir = pipeline(
            r#"export function calc(): number {
  const s: string = "\u{1F600}";
  let r: number = 0;
  if (s[0] === "\ud83d") { r = r + 1; }
  if (s[1] === "\ude00") { r = r + 10; }
  if (s.charCodeAt(0) === 55357) { r = r + 100; }
  if (s.charCodeAt(1) === 56832) { r = r + 1000; }
  if (s.codePointAt(0) === 128512) { r = r + 10000; }
  if (s.codePointAt(1) === 56832) { r = r + 100000; }
  if (s.slice(0, 1) === "\ud83d") { r = r + 1000000; }
  if (s.substring(1) === "\ude00") { r = r + 10000000; }
  return r;
}
"#,
        );
        anagama_lir::validate(&lir).unwrap();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        assert_eq!(compiled.call("calc", &[]).unwrap(), Scalar::F64(11111111.0));
    }

    #[test]
    fn console_log_joins_args_and_newlines() {
        let _guard = print_test_lock();
        let lir = pipeline(
            "console.log(\"startup\", 6 * 7);\nconsole.log(\"str\", 1.5, true, false);\nconsole.log(\"null\", null, undefined);\nconsole.log();\nconsole.log(\"\", \"x\");\nconsole.log(\"\", \"\");\n",
        );
        anagama_lir::validate(&lir).unwrap();
        let captured = crate::host::capture_prints();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        let r = compiled.call("main", &[]);
        crate::host::stop_capture();
        r.unwrap();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "startup 42\nstr 1.5 true false\nnull null undefined\n\n x\n \n"
        );
    }

    #[test]
    fn console_log_any_null_prints_null() {
        let _guard = print_test_lock();
        let lir = pipeline(
            "let x: any = null;\nlet s: any = \"hi\";\nlet b: any = false;\nlet a: any = [\"a\", \"b\"];\nlet u: any = [1, undefined];\nconsole.log(x);\nconsole.log(\"a\", x, \"b\");\nconsole.log(s, b);\nconsole.log(a);\nconsole.log(u);\n",
        );
        anagama_lir::validate(&lir).unwrap();
        let captured = crate::host::capture_prints();
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        let r = compiled.call("main", &[]);
        crate::host::stop_capture();
        r.unwrap();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "null\na null b\nhi false\na,b\n1,undefined\n"
        );
    }

    #[test]
    fn hello_and_objects_jit() {
        let _guard = print_test_lock();
        let lir = pipeline(
            "export type P = {x: number, y: number};\nexport function sum(p: P): number { return p.x + p.y; }\nconsole.log(sum({x: 20, y: 22}));\n",
        );
        let mut compiled = ClifBackend.compile(&lir).unwrap();
        let r = compiled.call("main", &[]).unwrap();
        assert_eq!(r, Scalar::Void);
    }
}

#[cfg(test)]
mod witness_tests2 {
    use crate::ClifBackend;
    use anagama_cg::Backend as _;
    #[test]
    fn witness_demo_on_cranelift() {
        let m = anagama_lir::witness_demo::witness_module();
        anagama_lir::validate(&m).unwrap();
        let mut c = ClifBackend.compile(&m).unwrap();
        assert_eq!(
            c.call("bench_direct", &[]).unwrap(),
            anagama_cg::Scalar::F64(420000.0)
        );
        assert_eq!(
            c.call("bench_witness", &[]).unwrap(),
            anagama_cg::Scalar::F64(180000.0)
        );
        assert_eq!(
            c.call("bench_existential", &[]).unwrap(),
            anagama_cg::Scalar::F64(180000.0)
        );
    }
}
