//! Wasm emitter v0: LIR -> wasm module via wasm-encoder (Q2 row).
//! Subset (explicit `Err` otherwise): arithmetic consts/cmp/cvt, direct
//! and indirect calls (CONST_FN funcrefs), HOST_CALL intrinsics,
//! now/random host IO, print imports, guards as identity. No memory, no
//! strings/objects/JSON in v0. Multi-block functions use a pc-dispatch
//! loop (relooper-lite): correct for arbitrary block-param CFGs at O(n)
//! dispatch per block — a performance caveat, not a correctness one.

use anagama_lir::{Inst, LTerm, LTy, LirFunction, LirModule, op};
use std::collections::HashMap;
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, DataSection, ElementSection, Elements, ExportKind,
    ExportSection, Function, FunctionSection, ImportSection, Instruction, MemArg, MemArgTarget,
    MemorySection, MemoryType, Module, RefType, TableSection, TableType, TypeSection, ValType,
};

fn vt(t: LTy) -> ValType {
    match t {
        LTy::F64 => ValType::F64,
        _ => ValType::I64,
    }
}
fn funcref() -> ValType {
    ValType::Ref(RefType::FUNCREF)
}

fn resolve_alias(aliases: &HashMap<u32, u32>, mut v: u32) -> u32 {
    let mut guard = 0;
    while let Some(n) = aliases.get(&v) {
        v = *n;
        guard += 1;
        if guard > 1000 {
            break;
        }
    }
    v
}

struct FnCtx {
    locals: HashMap<u32, u32>,
    local_tys: Vec<ValType>,
    next_local: u32,
    pc_local: Option<u32>,
    /// ALLOC_ARR dst value id -> funcref table base offset (witness tables).
    table_bases: HashMap<u32, u32>,
    /// Value-id aliasing through block params: param id -> origin alloc id.
    aliases: HashMap<u32, u32>,
}

impl FnCtx {
    fn local_for(&mut self, id: u32, ty: ValType) -> u32 {
        if let Some(l) = self.locals.get(&id) {
            return *l;
        }
        let l = self.next_local;
        self.next_local += 1;
        self.locals.insert(id, l);
        self.local_tys.push(ty);
        l
    }
}

struct Emitter<'m> {
    module: &'m LirModule,
    str_offsets: HashMap<(String, u32), u32>,
    fn_table_bases: HashMap<(usize, u32), u32>,
    table_slots_total: u32,
    types: Vec<(Vec<ValType>, Vec<ValType>)>,
    type_map: HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    imports: Vec<(String, String, u32)>, // (module, name, type_idx)
    import_map: HashMap<String, u32>,
    defined_funcs: Vec<u32>,
    pool_end: u32,
    json_tables: HashMap<u32, (u32, u32)>, // shape idx -> (names_addr, types_addr)
    extra_data: Vec<(u32, Vec<u8>)>,
}

pub fn compile_wasm(module: &LirModule) -> Result<Vec<u8>, String> {
    let mut e = Emitter {
        module,
        types: Vec::new(),
        type_map: HashMap::new(),
        imports: Vec::new(),
        import_map: HashMap::new(),
        defined_funcs: Vec::new(),
        str_offsets: HashMap::new(),
        fn_table_bases: HashMap::new(),
        table_slots_total: 0,
        pool_end: 1024,
        json_tables: HashMap::new(),
        extra_data: Vec::new(),
    };
    e.run()
}

impl<'m> Emitter<'m> {
    fn ty_idx(&mut self, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
        let key = (params.clone(), results.clone());
        if let Some(i) = self.type_map.get(&key) {
            return *i;
        }
        let idx = self.types.len() as u32;
        self.types.push((params, results));
        self.type_map.insert(key, idx);
        idx
    }
    fn import(&mut self, name: &str, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
        if let Some(i) = self.import_map.get(name) {
            return *i;
        }
        let t = self.ty_idx(params, results);
        let idx = self.imports.len() as u32;
        self.imports.push(("anagama".into(), name.to_string(), t));
        self.import_map.insert(name.to_string(), idx);
        idx
    }
    fn sig_ty(&mut self, f: &LirFunction) -> (Vec<ValType>, Vec<ValType>, u32) {
        let params: Vec<ValType> = f.params.iter().map(|t| vt(*t)).collect();
        let results = if f.ret == LTy::Void {
            vec![]
        } else {
            vec![vt(f.ret)]
        };
        let t = self.ty_idx(params.clone(), results.clone());
        (params, results, t)
    }

    fn run(&mut self) -> Result<Vec<u8>, String> {
        // String pool: distinct contents laid out [len i64][bytes] from 1024.
        {
            let mut seen: HashMap<String, u32> = HashMap::new();
            let mut next_addr: u32 = 1024;
            for f in &self.module.functions {
                for (i, s) in f.strings.iter().enumerate() {
                    let addr = *seen.entry(s.clone()).or_insert_with(|| {
                        let a = next_addr;
                        next_addr += 8 + (s.len() as u32).div_ceil(8) * 8;
                        a
                    });
                    self.str_offsets.insert((f.name.clone(), i as u32), addr);
                }
            }
            if next_addr > 65536 {
                return Err("wasm v0: string pool exceeds first memory page".into());
            }
            self.pool_end = next_addr;
        }
        // JSON shape tables (docs/json-wasm-abi.md): per used shape, a
        // names array (i64 string pointers) and a types array (kind
        // codes 0=num, 1=str, 2=bool) as static data segments after the
        // string pool. Field-name strings reuse pool entries when present.
        {
            let mut used_shapes: Vec<u32> = Vec::new();
            for f in &self.module.functions {
                for b in &f.blocks {
                    for inst in &b.insts {
                        if matches!(inst.op, op::JSON_PARSE | op::JSON_DECODE_INTO)
                            && !used_shapes.contains(&inst.aux)
                        {
                            used_shapes.push(inst.aux);
                        }
                    }
                }
            }
            used_shapes.sort_unstable();
            if !used_shapes.is_empty() {
                let mut by_content: HashMap<String, u32> = HashMap::new();
                for f in &self.module.functions {
                    for (i, s) in f.strings.iter().enumerate() {
                        by_content
                            .entry(s.clone())
                            .or_insert(self.str_offsets[&(f.name.clone(), i as u32)]);
                    }
                }
                let mut next_addr = self.pool_end;
                for shape_idx in used_shapes {
                    let shape = self
                        .module
                        .shapes
                        .get(shape_idx as usize)
                        .ok_or_else(|| format!("wasm: JSON shape {shape_idx} out of range"))?;
                    let mut name_ptrs: Vec<i64> = Vec::new();
                    let mut type_codes: Vec<i64> = Vec::new();
                    for (fname, fty) in &shape.fields {
                        let code = match fty {
                            LTy::F64 => 0i64,
                            LTy::Ptr => 1,
                            LTy::I64 => 2,
                            _ => {
                                return Err(format!(
                                    "wasm v0: JSON shape field {fname:?} kind {fty:?} unsupported"
                                ));
                            }
                        };
                        type_codes.push(code);
                        let addr = match by_content.get(fname) {
                            Some(a) => *a,
                            None => {
                                let a = next_addr;
                                next_addr += 8 + (fname.len() as u32).div_ceil(8) * 8;
                                let mut bytes: Vec<u8> =
                                    (fname.len() as i64).to_le_bytes().to_vec();
                                bytes.extend_from_slice(fname.as_bytes());
                                while !bytes.len().is_multiple_of(8) {
                                    bytes.push(0);
                                }
                                self.extra_data.push((a, bytes));
                                by_content.insert(fname.clone(), a);
                                a
                            }
                        };
                        name_ptrs.push(addr as i64);
                    }
                    let names_addr = next_addr;
                    next_addr += (name_ptrs.len() as u32) * 8;
                    let mut nbytes: Vec<u8> = Vec::new();
                    for p in &name_ptrs {
                        nbytes.extend_from_slice(&p.to_le_bytes());
                    }
                    self.extra_data.push((names_addr, nbytes));
                    let types_addr = next_addr;
                    next_addr += (type_codes.len() as u32) * 8;
                    let mut tbytes: Vec<u8> = Vec::new();
                    for c in &type_codes {
                        tbytes.extend_from_slice(&c.to_le_bytes());
                    }
                    self.extra_data.push((types_addr, tbytes));
                    self.json_tables.insert(shape_idx, (names_addr, types_addr));
                }
                if next_addr > 65536 {
                    return Err(
                        "wasm v0: string pool + JSON tables exceed first memory page".into(),
                    );
                }
                self.pool_end = next_addr;
            }
        }
        // Pre-scan imports needed.
        let mut needed: Vec<String> = Vec::new();
        let mut call_indirect_sigs: Vec<u32> = Vec::new();
        for f in &self.module.functions {
            for b in &f.blocks {
                for inst in &b.insts {
                    match inst.op {
                        op::PRINT_NUM => needed.push("anagama_print_num".into()),
                        op::PRINT_PHIBOOL => needed.push("anagama_print_phibool".into()),
                        op::GUARD => {
                            if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                                needed.push("anagama_guard_check".into());
                            }
                        }
                        op::PRINT_BOOL => needed.push("anagama_print_bool".into()),
                        op::PRINT_OBJ => needed.push("anagama_print_obj".into()),
                        op::PRINT_ARR => needed.push("anagama_print_arr".into()),
                        op::JSON_PARSE => needed.push("anagama_json_parse".into()),
                        op::JSON_STRINGIFY_OBJ => {
                            needed.push("anagama_json_stringify_shape".into())
                        }
                        op::LOAD_GLOBAL => needed.push(if inst.ty() == LTy::F64 {
                            "anagama_load_global_f64".into()
                        } else {
                            "anagama_load_global".into()
                        }),
                        op::STORE_GLOBAL => needed.push(if inst.ty() == LTy::F64 {
                            "anagama_store_global_f64".into()
                        } else {
                            "anagama_store_global".into()
                        }),
                        op::JSON_DECODE_INTO => needed.push("anagama_json_decode_into".into()),
                        op::HOST_CALL => {
                            let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                                .ok_or("bad intrinsic kind")?;
                            needed.push(kind.host_name().to_string());
                        }
                        op::REM_F => needed.push("anagama_rem_f".into()),
                        op::POW_F => needed.push("anagama_pow_f".into()),
                        op::TYPEOF_ARRIDX => needed.push("anagama_typeof_arridx".into()),
                        op::STR_CONCAT => needed.push("anagama_str_concat".into()),
                        op::STR_EQ => needed.push("anagama_str_eq".into()),
                        op::STR_CHAR_AT => needed.push("anagama_str_char_at".into()),
                        op::STR_LEN => needed.push("anagama_utf16_len".into()),
                        op::JSON_ESCAPE_STR => needed.push("anagama_json_escape_str".into()),
                        op::STR_UPPER => needed.push("anagama_str_upper".into()),
                        op::STR_LOWER => needed.push("anagama_str_lower".into()),
                        op::STR_TRIM => needed.push("anagama_str_trim".into()),
                        op::STR_TRIM_START => needed.push("anagama_str_trim_start".into()),
                        op::STR_TRIM_END => needed.push("anagama_str_trim_end".into()),
                        op::STR_INCLUDES => needed.push("anagama_str_includes".into()),
                        op::STR_SLICE => needed.push("anagama_str_slice".into()),
                        op::STR_INDEX_OF => needed.push("anagama_str_index_of".into()),
                        op::STR_LAST_INDEX_OF => needed.push("anagama_str_last_index_of".into()),
                        op::STR_STARTS_WITH => needed.push("anagama_str_starts_with".into()),
                        op::STR_ENDS_WITH => needed.push("anagama_str_ends_with".into()),
                        op::PARSE_NUM => needed.push("anagama_parse_num".into()),
                        op::STR_CHAR_CODE => needed.push("anagama_str_char_code".into()),
                        op::STR_REPEAT => needed.push("anagama_str_repeat".into()),
                        op::STR_PAD => needed.push("anagama_str_pad".into()),
                        op::STR_CHAR => needed.push("anagama_str_char".into()),
                        op::STR_REPLACE => needed.push("anagama_str_replace".into()),
                        op::STR_SUBSTRING => needed.push("anagama_str_substring".into()),
                        op::STR_AT => needed.push("anagama_str_at".into()),
                        op::STR_SPLIT => needed.push("anagama_str_split".into()),
                        op::ARR_INDEX_OF => needed.push("anagama_arr_index_of".into()),
                        op::ARR_INCLUDES => needed.push("anagama_arr_includes".into()),
                        op::ARR_JOIN => needed.push("anagama_arr_join".into()),
                        op::INT_TO_STR => needed.push("anagama_int_to_str".into()),
                        op::NUM_TO_STR => needed.push("anagama_num_to_str".into()),
                        op::BOOL_TO_STR => needed.push("anagama_bool_to_str".into()),
                        op::HOST_IO => {
                            let n = anagama_host::host_name(inst.aux as u8)
                                .ok_or("bad host io kind")?;
                            needed.push(n.to_string());
                        }
                        op::REGEX_OP => {
                            needed.push(crate::regex_host_name(inst.aux)?.to_string());
                        }
                        op::CALL_INDIRECT => {
                            let callee = &self.module.functions[inst.aux as usize];
                            let (_, _, t) = self.sig_ty(callee);
                            if !call_indirect_sigs.contains(&t) {
                                call_indirect_sigs.push(t);
                            }
                        }
                        op::PRINT_STR => needed.push("anagama_print_str".into()),
                        op::ALLOC_OBJ => needed.push("anagama_alloc_obj".into()),
                        op::ALLOC_ARR => needed.push("anagama_alloc_arr".into()),
                        _ => {}
                    }
                }
            }
        }
        needed.sort();
        needed.dedup();
        for name in &needed {
            let (params, results): (Vec<ValType>, Vec<ValType>) = match name.as_str() {
                "anagama_print_num" => (vec![ValType::F64], vec![]),
                "anagama_print_phibool" => (vec![ValType::I64, ValType::F64], vec![]),
                "anagama_guard_check" => (vec![ValType::I64, ValType::I64], vec![ValType::I64]),
                "anagama_print_bool" => (vec![ValType::I32], vec![]),
                "anagama_print_obj" => (vec![ValType::I32], vec![]),
                "anagama_print_arr" => (vec![ValType::I32, ValType::I64], vec![]),
                "anagama_load_global" => (vec![ValType::I64], vec![ValType::I64]),
                "anagama_store_global" => (vec![ValType::I64, ValType::I64], vec![]),
                "anagama_load_global_f64" => (vec![ValType::I64], vec![ValType::F64]),
                "anagama_store_global_f64" => (vec![ValType::I64, ValType::F64], vec![]),
                "anagama_json_stringify_shape" => (
                    vec![ValType::I64, ValType::I64, ValType::I64],
                    vec![ValType::I64],
                ),
                "anagama_json_parse" => (
                    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                    vec![ValType::I32],
                ),
                "anagama_json_decode_into" => (
                    vec![
                        ValType::I32,
                        ValType::I32,
                        ValType::I32,
                        ValType::I32,
                        ValType::I32,
                    ],
                    vec![ValType::I32],
                ),
                "anagama_now_ms" => (vec![], vec![ValType::I64]),
                "anagama_random_f64" => (vec![], vec![ValType::F64]),
                "anagama_print_str" => (vec![ValType::I32], vec![]),
                "anagama_alloc_obj" | "anagama_alloc_arr" => {
                    (vec![ValType::I32], vec![ValType::I32])
                }
                "anagama_read_file" => (vec![ValType::I32], vec![ValType::I32]),
                "anagama_rem_f" => (vec![ValType::F64, ValType::F64], vec![ValType::F64]),
                "anagama_pow_f" => (vec![ValType::F64, ValType::F64], vec![ValType::F64]),
                "anagama_typeof_arridx" => (vec![ValType::I64, ValType::I64], vec![ValType::I32]),
                "anagama_str_concat" | "anagama_str_eq" => {
                    (vec![ValType::I32, ValType::I32], vec![ValType::I32])
                }
                "anagama_str_char_at" => (vec![ValType::I32, ValType::I64], vec![ValType::I32]),
                "anagama_utf16_len" => (vec![ValType::I32], vec![ValType::I64]),
                "anagama_str_upper"
                | "anagama_str_lower"
                | "anagama_str_trim"
                | "anagama_str_trim_start"
                | "anagama_str_trim_end"
                | "anagama_json_escape_str" => (vec![ValType::I32], vec![ValType::I32]),
                "anagama_str_includes" => (vec![ValType::I32, ValType::I32], vec![ValType::I32]),
                "anagama_str_slice" => (
                    vec![ValType::I32, ValType::I64, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_str_index_of"
                | "anagama_str_last_index_of"
                | "anagama_str_starts_with"
                | "anagama_str_ends_with" => (
                    vec![ValType::I32, ValType::I32, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_parse_num" => (
                    vec![ValType::I32, ValType::I64, ValType::I64],
                    vec![ValType::F64],
                ),
                "anagama_str_char_code" => (
                    vec![ValType::I32, ValType::I64, ValType::I64],
                    vec![ValType::F64],
                ),
                "anagama_str_repeat" => (vec![ValType::I32, ValType::I64], vec![ValType::I32]),
                "anagama_str_pad" => (
                    vec![ValType::I32, ValType::I64, ValType::I32, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_str_char" => (vec![ValType::I32, ValType::I64], vec![ValType::I32]),
                "anagama_str_replace" => (
                    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_str_substring" => (
                    vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_str_at" => (vec![ValType::I32, ValType::I64], vec![ValType::I32]),
                "anagama_str_split" => (
                    vec![ValType::I32, ValType::I32, ValType::I64],
                    vec![ValType::I32],
                ),
                // Batch PAA: needle always I64 (raw slot bits — a
                // deliberate departure from str_index_of's I32).
                "anagama_arr_index_of" => (
                    vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_arr_includes" => (
                    vec![ValType::I32, ValType::I64, ValType::I64, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_arr_join" => (
                    vec![ValType::I32, ValType::I32, ValType::I64, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_int_to_str" => (vec![ValType::I64], vec![ValType::I32]),
                "anagama_num_to_str" => (vec![ValType::F64], vec![ValType::I32]),
                "anagama_bool_to_str" => (vec![ValType::I64], vec![ValType::I32]),
                n if n.starts_with("anagama_math_") => {
                    let kind = anagama_std::IntrinsicKind::from_code(
                        [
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
                        ]
                        .iter()
                        .position(|x| *x == n)
                        .unwrap() as u8,
                    )
                    .unwrap();
                    match kind.arity() {
                        1 => (vec![ValType::F64], vec![ValType::F64]),
                        _ => (vec![ValType::F64, ValType::F64], vec![ValType::F64]),
                    }
                }
                // PAH52 RegExp hosts: string/object handles are i32 wasm
                // pointers; results are i32 handles except test/search (f64).
                "anagama_regex_test" => (
                    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                    vec![ValType::F64],
                ),
                "anagama_regex_exec" => (
                    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                    vec![ValType::I32],
                ),
                "anagama_regex_match" | "anagama_regex_search" => (
                    vec![ValType::I32, ValType::I32, ValType::I32],
                    vec![if name == "anagama_regex_search" {
                        ValType::F64
                    } else {
                        ValType::I32
                    }],
                ),
                "anagama_regex_split" => (
                    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I64],
                    vec![ValType::I32],
                ),
                "anagama_regex_replace" | "anagama_regex_replace_all" => (
                    vec![ValType::I32, ValType::I32, ValType::I32, ValType::I32],
                    vec![ValType::I32],
                ),
                _ => {
                    return Err(format!("wasm v0: no import signature for host fn {name}"));
                }
            };
            self.import(name, params, results);
        }
        let n_imports = self.imports.len() as u32;
        // Defined function types first pass (for indices).
        let mut func_types = Vec::new();
        for f in &self.module.functions {
            let (_, _, t) = self.sig_ty(f);
            func_types.push(t);
            self.defined_funcs
                .push(n_imports + self.defined_funcs.len() as u32);
        }
        // Function values are plain i64 table slot indices; the active
        // element segment maps every defined function to its slot.
        self.table_slots_total = 0;
        let mut module = Module::new();
        // types
        let mut types = TypeSection::new();
        for (params, results) in &self.types {
            types.ty().function(params.clone(), results.clone());
        }
        module.section(&types);
        // imports
        let mut imports = ImportSection::new();
        for (m, n, t) in &self.imports {
            imports.import(m, n, wasm_encoder::EntityType::Function(*t));
        }
        module.section(&imports);
        // functions
        let mut funcs = FunctionSection::new();
        for t in &func_types {
            funcs.function(*t);
        }
        module.section(&funcs);
        // table (for call_indirect) if needed
        if !call_indirect_sigs.is_empty() {
            let mut tables = TableSection::new();
            tables.table(TableType {
                element_type: RefType::FUNCREF,
                minimum: self.table_slots_total.max(self.defined_funcs.len() as u32) as u64,
                maximum: None,
                table64: false,
                shared: false,
            });
            module.section(&tables);
        }
        // memory (always present in v0 breadth: strings + allocs live here)
        let mut memories = MemorySection::new();
        memories.memory(MemoryType {
            minimum: 1,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        module.section(&memories);
        // exports
        let mut exports = ExportSection::new();
        exports.export("memory", ExportKind::Memory, 0);
        for (i, f) in self.module.functions.iter().enumerate() {
            exports.export(&f.name, ExportKind::Func, self.defined_funcs[i]);
        }
        module.section(&exports);
        if !call_indirect_sigs.is_empty() {
            // active segment initializes table with defined funcs; declarative
            // segment legalizes ref.func references to them.
            // (Section order: export(7) < element(9) < code(10).)
            let mut elems = ElementSection::new();
            let items: Vec<u32> = self.defined_funcs.clone();
            elems.active(
                Some(0),
                &ConstExpr::i32_const(0),
                Elements::Functions(std::borrow::Cow::Borrowed(&items)),
            );
            elems.declared(Elements::Functions(std::borrow::Cow::Borrowed(&items)));
            module.section(&elems);
        }
        // code
        let mut codes = CodeSection::new();
        for (fi, f) in self.module.functions.iter().enumerate() {
            let func = self.emit_function(f, fi)?;
            codes.function(&func);
        }
        module.section(&codes);
        // data segments for the string pool
        {
            let mut data = DataSection::new();
            let mut seen: HashMap<u32, String> = HashMap::new();
            for f in &self.module.functions {
                for (i, s) in f.strings.iter().enumerate() {
                    let addr = self.str_offsets[&(f.name.clone(), i as u32)];
                    seen.entry(addr).or_insert_with(|| s.clone());
                }
            }
            let mut segments: Vec<(u32, Vec<u8>)> = Vec::new();
            for (addr, s) in seen {
                let mut bytes: Vec<u8> = (s.len() as i64).to_le_bytes().to_vec();
                bytes.extend_from_slice(s.as_bytes());
                while !bytes.len().is_multiple_of(8) {
                    bytes.push(0);
                }
                segments.push((addr, bytes));
            }
            segments.extend(self.extra_data.iter().cloned());
            segments.sort();
            for (addr, bytes) in segments {
                data.active(0, &ConstExpr::i32_const(addr as i32), bytes);
            }
            module.section(&data);
        }
        Ok(module.finish())
    }

    fn emit_function(&mut self, f: &LirFunction, _fi: usize) -> Result<Function, String> {
        let table_bases: HashMap<u32, u32> = self
            .fn_table_bases
            .iter()
            .filter(|((fi, _), _)| *fi == _fi)
            .map(|((_, dst), base)| (*dst, *base))
            .collect();
        // Alias resolution: block params that receive an alloc dst (possibly
        // through chains) resolve back to the alloc dst for table lookup.
        let mut aliases: HashMap<u32, u32> = HashMap::new();
        for b in &f.blocks {
            match &b.term {
                LTerm::Branch { block, args } => {
                    let tb = &f.blocks[*block];
                    for (pid, a) in tb.param_ids.iter().zip(args.iter()) {
                        if pid != a {
                            aliases.entry(*pid).or_insert(*a);
                        }
                    }
                }
                LTerm::CondBranch {
                    then_block,
                    then_args,
                    else_block,
                    else_args,
                    ..
                } => {
                    for (blk, args) in [(then_block, then_args), (else_block, else_args)] {
                        let tb = &f.blocks[*blk];
                        for (pid, a) in tb.param_ids.iter().zip(args.iter()) {
                            if pid != a {
                                aliases.entry(*pid).or_insert(*a);
                            }
                        }
                    }
                }
                LTerm::Return(_) => {}
            };
        }
        let mut ctx = FnCtx {
            locals: HashMap::new(),
            local_tys: Vec::new(),
            next_local: f.params.len() as u32,
            pc_local: None,
            table_bases,
            aliases,
        };
        for (i, t) in f.params.iter().enumerate() {
            ctx.locals.insert(i as u32, i as u32);
            ctx.local_tys.push(vt(*t));
        }
        // Pre-allocate locals: block params, then inst dsts in scan order.
        for b in &f.blocks {
            for (pid, pty) in b.param_ids.iter().zip(b.param_tys.iter()) {
                let ty = vt(*pty);
                ctx.local_for(*pid, ty);
            }
        }
        for b in &f.blocks {
            for inst in &b.insts {
                if inst.dst != u32::MAX {
                    ctx.local_for(inst.dst, vt(inst.ty()));
                }
            }
        }
        // locals declaration for wasm: params are implicit; declare the rest grouped by type runs.
        let mut decl_tys: Vec<ValType> = Vec::new();
        for (i, t) in ctx.local_tys.iter().enumerate().skip(f.params.len()) {
            let _ = i;
            decl_tys.push(*t);
        }
        // pc local appended last when needed
        let multi = f.blocks.len() > 1;
        let pc_idx = if multi {
            let idx = ctx.next_local;
            decl_tys.push(ValType::I32);
            Some(idx)
        } else {
            None
        };
        ctx.pc_local = pc_idx;
        let mut insts: Vec<Instruction> = Vec::new();
        if !multi {
            let b = &f.blocks[0];
            for inst in &b.insts {
                self.emit_inst(&mut ctx, f, inst, &mut insts)?;
            }
            match &b.term {
                LTerm::Return(Some(v)) => {
                    insts.extend([Instruction::LocalGet(ctx.locals[v]), Instruction::Return]);
                }
                LTerm::Return(None) => match f.ret {
                    LTy::F64 => insts.extend([
                        Instruction::F64Const(wasm_encoder::Ieee64::from(0.0)),
                        Instruction::Return,
                    ]),
                    LTy::Void => insts.extend([Instruction::Return]),
                    _ => insts.extend([Instruction::I64Const(0), Instruction::Return]),
                },
                _ => return Err("wasm v0: single-block function with non-return terminator".into()),
            }
        } else {
            let pc = pc_idx.unwrap();
            let n = f.blocks.len();
            insts.extend([
                Instruction::Block(BlockType::Empty),
                Instruction::Loop(BlockType::Empty),
            ]);
            for _ in 0..n {
                insts.extend([Instruction::Block(BlockType::Empty)]);
            }
            // br_table dispatch: pc=k -> $b_k (depth n-1-k), default -> $exit (depth n)
            let targets: Vec<u32> = (0..n).map(|k| (n - 1 - k) as u32).collect();
            insts.extend([
                Instruction::LocalGet(pc),
                Instruction::BrTable(std::borrow::Cow::Owned(targets), n as u32),
            ]);
            // bodies in reverse landing order: body_{n-1} first (after closing b_{n-1})
            for k in (0..n).rev() {
                insts.extend([Instruction::End]);
                let b = &f.blocks[k];
                for inst in &b.insts {
                    self.emit_inst(&mut ctx, f, inst, &mut insts)?;
                }
                self.emit_term(&mut ctx, f, b, k, &mut insts);
                insts.extend([Instruction::Br(k as u32)]);
            }
            insts.extend([Instruction::End, Instruction::End]);
            // Fallthrough past the dispatch loop is unreachable by construction
            // (every body ends in Return or Br($top)); terminate the stack
            // polygon so the validator accepts the function end.
            insts.extend([Instruction::Unreachable]);
            match f.ret {
                LTy::F64 => insts.extend([Instruction::F64Const(wasm_encoder::Ieee64::from(0.0))]),
                LTy::Void => {}
                _ => insts.extend([Instruction::I64Const(0)]),
            }
        }
        insts.push(Instruction::End); // function-frame terminator (encoder does not add it)
        let mut func = Function::new(decl_tys.into_iter().map(|t| (1, t)).collect::<Vec<_>>());
        for insn in &insts {
            func.instruction(insn);
        }
        Ok(func)
    }

    fn emit_term(
        &mut self,
        ctx: &mut FnCtx,
        f: &LirFunction,
        b: &anagama_lir::LBlock,
        _bi: usize,
        insts: &mut Vec<Instruction>,
    ) {
        let pc = ctx.pc_local.unwrap();
        match &b.term {
            LTerm::Return(v) => {
                if let Some(id) = v {
                    insts.extend([Instruction::LocalGet(ctx.locals[id]), Instruction::Return]);
                } else {
                    match f.ret {
                        LTy::F64 => insts.extend([
                            Instruction::F64Const(wasm_encoder::Ieee64::from(0.0)),
                            Instruction::Return,
                        ]),
                        LTy::Void => insts.extend([Instruction::Return]),
                        _ => insts.extend([Instruction::I64Const(0), Instruction::Return]),
                    }
                }
            }
            LTerm::Branch { block, args } => {
                self.emit_branch_args(ctx, f, *block, args, insts);
                insts.extend([
                    Instruction::I32Const(*block as i32),
                    Instruction::LocalSet(pc),
                ]);
            }
            LTerm::CondBranch {
                cond,
                then_block,
                then_args,
                else_block,
                else_args,
            } => {
                let cl = ctx.locals[cond];
                let is_f64 = ctx.local_tys.get(cl as usize).copied() == Some(ValType::F64);
                if is_f64 {
                    insts.extend([
                        Instruction::LocalGet(cl),
                        Instruction::F64Const(wasm_encoder::Ieee64::from(0.0)),
                        Instruction::F64Ne,
                    ]);
                } else {
                    insts.extend([Instruction::LocalGet(cl), Instruction::I32WrapI64]);
                }
                insts.extend([Instruction::If(BlockType::Empty)]);
                self.emit_branch_args(ctx, f, *then_block, then_args, insts);
                insts.extend([
                    Instruction::I32Const(*then_block as i32),
                    Instruction::LocalSet(pc),
                    Instruction::Else,
                ]);
                self.emit_branch_args(ctx, f, *else_block, else_args, insts);
                insts.extend([
                    Instruction::I32Const(*else_block as i32),
                    Instruction::LocalSet(pc),
                    Instruction::End,
                ]);
                // NOTE: pc NOT set above for then/else targets' indices — fixed below by caller mapping:
                let _ = (then_block, else_block);
            }
        }
    }

    fn emit_branch_args(
        &mut self,
        ctx: &mut FnCtx,
        f: &LirFunction,
        target: usize,
        args: &[u32],
        insts: &mut Vec<Instruction>,
    ) {
        let tb = &f.blocks[target];
        // stores only; caller sets pc after (Branch) or inside if/else (CondBranch sets via following LocalSet? no—see emit_term note)
        for (i, a) in args.iter().enumerate() {
            let pl = ctx.locals[&tb.param_ids[i]];
            insts.extend([
                Instruction::LocalGet(ctx.locals[a]),
                Instruction::LocalSet(pl),
            ]);
        }
        let _ = ctx;
    }

    fn emit_inst(
        &mut self,
        ctx: &mut FnCtx,
        f: &LirFunction,
        inst: &Inst,
        insts: &mut Vec<Instruction>,
    ) -> Result<(), String> {
        macro_rules! get {
            ($id:expr) => {
                Instruction::LocalGet(ctx.locals[&$id])
            };
        }
        macro_rules! set_dst {
            () => {
                if inst.dst != u32::MAX {
                    insts.extend([Instruction::LocalSet(ctx.locals[&inst.dst])]);
                }
            };
        }
        match inst.op {
            op::CONST_NUM => {
                insts.extend([Instruction::F64Const(wasm_encoder::Ieee64::from(
                    f.consts[inst.imm as usize],
                ))]);
                set_dst!();
            }
            op::CONST_INT => {
                insts.extend([Instruction::I64Const(inst.imm)]);
                set_dst!();
            }
            op::ADD_F | op::SUB_F | op::MUL_F | op::DIV_F => {
                insts.extend([get!(inst.a), get!(inst.b)]);
                insts.extend([match inst.op {
                    op::ADD_F => Instruction::F64Add,
                    op::SUB_F => Instruction::F64Sub,
                    op::MUL_F => Instruction::F64Mul,
                    _ => Instruction::F64Div,
                }]);
                set_dst!();
            }
            op::NEG_F => {
                insts.extend([get!(inst.a), Instruction::F64Neg]);
                set_dst!();
            }
            op::CMP_F => {
                insts.extend([get!(inst.a), get!(inst.b)]);
                insts.extend([match inst.aux {
                    0 => Instruction::F64Eq,
                    1 => Instruction::F64Ne,
                    2 => Instruction::F64Lt,
                    3 => Instruction::F64Le,
                    4 => Instruction::F64Gt,
                    _ => Instruction::F64Ge,
                }]);
                insts.extend([Instruction::I64ExtendI32U]);
                set_dst!();
            }
            op::CMP_I => {
                insts.extend([get!(inst.a), get!(inst.b)]);
                insts.extend([match inst.aux {
                    0 => Instruction::I64Eq,
                    1 => Instruction::I64Ne,
                    2 => Instruction::I64LtS,
                    3 => Instruction::I64LeS,
                    4 => Instruction::I64GtS,
                    _ => Instruction::I64GeS,
                }]);
                insts.extend([Instruction::I64ExtendI32U]);
                set_dst!();
            }
            op::ADD_I | op::SUB_I | op::MUL_I | op::AND_I | op::OR_I | op::XOR_I => {
                insts.extend([get!(inst.a), get!(inst.b)]);
                insts.extend([match inst.op {
                    op::ADD_I => Instruction::I64Add,
                    op::SUB_I => Instruction::I64Sub,
                    op::AND_I => Instruction::I64And,
                    op::OR_I => Instruction::I64Or,
                    op::XOR_I => Instruction::I64Xor,
                    _ => Instruction::I64Mul,
                }]);
                set_dst!();
            }
            op::SHL_I | op::SHR_I | op::USHR_I => {
                insts.extend([get!(inst.a), get!(inst.b)]);
                insts.extend([match inst.op {
                    op::SHL_I => Instruction::I64Shl,
                    op::SHR_I => Instruction::I64ShrS,
                    _ => Instruction::I64ShrU,
                }]);
                set_dst!();
            }
            op::TO_INT_F => {
                insts.extend([get!(inst.a), Instruction::I64TruncF64S]);
                set_dst!();
            }
            op::TO_NUM_I => {
                insts.extend([get!(inst.a), Instruction::F64ConvertI64S]);
                set_dst!();
            }
            op::NOT_I => {
                insts.extend([get!(inst.a), Instruction::I64Eqz]);
                set_dst!();
            }
            op::COPY => {
                insts.extend([get!(inst.a)]);
                set_dst!();
            }
            // PAH56: reinterpret 8-byte bits between F64 and I64.
            op::BITCAST => {
                insts.push(get!(inst.a));
                insts.push(match inst.ty() {
                    LTy::F64 => Instruction::F64ReinterpretI64,
                    _ => Instruction::I64ReinterpretF64,
                });
                set_dst!();
            }
            op::CONST_STR => {
                let addr = self.str_offsets[&(f.name.clone(), inst.aux)];
                insts.extend([
                    Instruction::I32Const(addr as i32),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::CONST_FN => {
                // LIR fnptr representation on wasm is the function's table
                // slot index (the active element segment places every defined
                // function at its position in module.functions). Storable in
                // memory arrays/object slots and directly callable through
                // CALL_INDIRECT.
                insts.extend([Instruction::I64Const(inst.aux as i64)]);
                set_dst!();
            }
            op::CALL => {
                let start = inst.imm as usize;
                for a in &f.arg_pool[start..start + inst.c as usize] {
                    insts.extend([get!(*a)]);
                }
                insts.extend([Instruction::Call(self.defined_funcs[inst.aux as usize])]);
                if inst.dst != u32::MAX {
                    set_dst!();
                }
            }
            op::CALL_INDIRECT => {
                // LIR fnptr is an i64 table index. wasm call_indirect wants
                // args then an i32 index on top of the stack.
                let start = inst.imm as usize;
                for a in &f.arg_pool[start..start + inst.c as usize] {
                    insts.extend([get!(*a)]);
                }
                let callee = &self.module.functions[inst.aux as usize];
                let (_, _, t) = self.sig_ty(callee);
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::CallIndirect {
                        type_index: t,
                        table_index: 0,
                    },
                ]);
                if inst.dst != u32::MAX {
                    set_dst!();
                }
            }
            op::NOP => {}
            op::PRINT_ARR => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map["anagama_print_arr"]),
                ]);
            }
            op::PRINT_OBJ => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["anagama_print_obj"]),
                ]);
            }
            op::PRINT_PHIBOOL => {
                insts.extend([
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_print_phibool"]),
                ]);
            }
            op::PRINT_NUM => {
                insts.extend([
                    get!(inst.a),
                    Instruction::Call(self.import_map["anagama_print_num"]),
                ]);
            }
            op::PRINT_BOOL => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["anagama_print_bool"]),
                ]);
            }
            op::STR_UPPER
            | op::STR_LOWER
            | op::STR_TRIM
            | op::STR_TRIM_START
            | op::STR_TRIM_END
            | op::JSON_ESCAPE_STR => {
                let name = match inst.op {
                    op::STR_UPPER => "anagama_str_upper",
                    op::STR_LOWER => "anagama_str_lower",
                    op::STR_TRIM_START => "anagama_str_trim_start",
                    op::STR_TRIM_END => "anagama_str_trim_end",
                    op::JSON_ESCAPE_STR => "anagama_json_escape_str",
                    _ => "anagama_str_trim",
                };
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map[name]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_INCLUDES => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["anagama_str_includes"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::BOOL_TO_STR => {
                insts.extend([
                    get!(inst.a),
                    Instruction::Call(self.import_map["anagama_bool_to_str"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::NUM_TO_STR => {
                insts.extend([
                    get!(inst.a),
                    Instruction::Call(self.import_map["anagama_num_to_str"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::INT_TO_STR => {
                insts.extend([
                    get!(inst.a),
                    Instruction::Call(self.import_map["anagama_int_to_str"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_SLICE => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    get!(inst.c),
                    Instruction::Call(self.import_map["anagama_str_slice"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::PARSE_NUM => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    get!(inst.c),
                    Instruction::Call(self.import_map["anagama_parse_num"]),
                ]);
                set_dst!();
            }
            op::STR_CHAR_CODE => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map["anagama_str_char_code"]),
                ]);
                set_dst!();
            }
            op::STR_REPEAT => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_str_repeat"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_PAD => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    get!(inst.c),
                    Instruction::I32WrapI64,
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map["anagama_str_pad"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_CHAR => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_str_char"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_REPLACE => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    get!(inst.c),
                    Instruction::I32WrapI64,
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map["anagama_str_replace"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_SUBSTRING => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    get!(inst.c),
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map["anagama_str_substring"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_AT => {
                // at() returns the Ptr undefined sentinel (-1) out of range,
                // not text. Sign-extend the i32 host result so -1 stays -1;
                // real string handles are first-page addresses, so the sign
                // bit is never set for them.
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_str_at"]),
                    Instruction::I64ExtendI32S,
                ]);
                set_dst!();
            }
            op::STR_SPLIT => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    get!(inst.c),
                    Instruction::Call(self.import_map["anagama_str_split"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            // Batch PAA: Num needle (aux digit 0) reinterprets the
            // F64 local to I64 bits; indexOf result sign-extends
            // (preserve -1; STR_INDEX_OF's I64ExtendI32U is a
            // pre-existing wasm bug class, not copied here).
            op::ARR_INDEX_OF | op::ARR_INCLUDES => {
                let host = if inst.op == op::ARR_INDEX_OF {
                    "anagama_arr_index_of"
                } else {
                    "anagama_arr_includes"
                };
                insts.extend([get!(inst.a), Instruction::I32WrapI64]);
                if inst.aux & 7 == 0 {
                    insts.extend([get!(inst.b), Instruction::I64ReinterpretF64]);
                } else {
                    insts.extend([get!(inst.b)]);
                }
                insts.extend([
                    get!(inst.c),
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map[host]),
                ]);
                if inst.op == op::ARR_INDEX_OF {
                    insts.push(Instruction::I64ExtendI32S);
                } else {
                    insts.push(Instruction::I64ExtendI32U);
                }
                set_dst!();
            }
            op::ARR_JOIN => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    get!(inst.c),
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map["anagama_arr_join"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => {
                let host = match inst.op {
                    op::STR_INDEX_OF => "anagama_str_index_of",
                    op::STR_LAST_INDEX_OF => "anagama_str_last_index_of",
                    op::STR_STARTS_WITH => "anagama_str_starts_with",
                    _ => "anagama_str_ends_with",
                };
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    get!(inst.c),
                    Instruction::Call(self.import_map[host]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_CHAR_AT => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_str_char_at"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::STR_CONCAT | op::STR_EQ => {
                let name = if inst.op == op::STR_CONCAT {
                    "anagama_str_concat"
                } else {
                    "anagama_str_eq"
                };
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map[name]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::TYPEOF_ARRIDX => {
                insts.extend([
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_typeof_arridx"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::POW_F => {
                insts.extend([
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_pow_f"]),
                ]);
                set_dst!();
            }
            op::REM_F => {
                insts.extend([
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::Call(self.import_map["anagama_rem_f"]),
                ]);
                set_dst!();
            }
            op::HOST_CALL => {
                let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                    .ok_or("bad intrinsic kind")?;
                let start = inst.imm as usize;
                for a in &f.arg_pool[start..start + inst.c as usize] {
                    insts.extend([get!(*a)]);
                }
                insts.extend([Instruction::Call(self.import_map[kind.host_name()])]);
                set_dst!();
            }
            op::PRINT_STR => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["anagama_print_str"]),
                ]);
            }
            op::ALLOC_ARR if ctx.table_bases.contains_key(&inst.dst) => {
                // Funcref witness table: value is the static table base index.
                let base = ctx.table_bases[&inst.dst];
                insts.extend([
                    Instruction::I32Const(base as i32),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::ALLOC_OBJ | op::ALLOC_ARR => {
                let name = if inst.op == op::ALLOC_OBJ {
                    "anagama_alloc_obj"
                } else {
                    "anagama_alloc_arr"
                };
                insts.extend([
                    Instruction::I32Const(inst.aux as i32),
                    Instruction::Call(self.import_map[name]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::ARR_LEN => {
                let memarg = MemArg {
                    offset: 0,
                    align: 3,
                    target: MemArgTarget::Memory(0),
                    ordering: None,
                };
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::I64Load(memarg),
                ]);
                set_dst!();
            }
            op::STR_LEN => {
                // D9: UTF-16 code-unit length; the string header is bytes.
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["anagama_utf16_len"]),
                ]);
                set_dst!();
            }
            op::LOAD_SLOT => {
                let memarg = MemArg {
                    offset: (inst.aux as u64) * 8,
                    align: 3,
                    target: MemArgTarget::Memory(0),
                    ordering: None,
                };
                insts.extend([get!(inst.a), Instruction::I32WrapI64]);
                match inst.ty() {
                    LTy::F64 => insts.extend([Instruction::F64Load(memarg)]),
                    _ => insts.extend([Instruction::I64Load(memarg)]),
                }
                set_dst!();
            }
            op::STORE_SLOT => {
                if ctx.local_tys.get(ctx.locals[&inst.b] as usize).copied() == Some(funcref()) {
                    return Err("wasm v0: funcref stored in object slot unsupported".into());
                }
                insts.extend([get!(inst.a), Instruction::I32WrapI64, get!(inst.b)]);
                let memarg = MemArg {
                    offset: (inst.aux as u64) * 8,
                    align: 3,
                    target: MemArgTarget::Memory(0),
                    ordering: None,
                };
                let vt = ctx.local_tys.get(ctx.locals[&inst.b] as usize).copied();
                match vt {
                    Some(ValType::F64) => insts.extend([Instruction::F64Store(memarg)]),
                    _ => insts.extend([Instruction::I64Store(memarg)]),
                }
            }
            op::LOAD_ARR
                if ctx
                    .table_bases
                    .contains_key(&resolve_alias(&ctx.aliases, inst.a)) =>
            {
                // Result is the i64 table index (base + idx), matching the
                // LIR fnptr representation used by RefVm/Cranelift and by
                // CALL_INDIRECT above. The table itself is populated by the
                // STORE_ARR table arm (table.set of ref.func values).
                let base = ctx.table_bases[&resolve_alias(&ctx.aliases, inst.a)];
                insts.extend([
                    Instruction::I32Const(base as i32),
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    Instruction::I32Add,
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::LOAD_ARR => {
                // Batch OF (agent7 design): unsigned bounds
                // guard — idx_u < len_u via the header slot;
                // OOB yields the NaN sentinel (F64) or 0.
                let memarg = MemArg {
                    offset: 0,
                    align: 3,
                    target: MemArgTarget::Memory(0),
                    ordering: None,
                };
                let result_ty = match inst.ty() {
                    LTy::F64 => ValType::F64,
                    _ => ValType::I64,
                };
                insts.extend([
                    get!(inst.b),
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::I64Load(memarg),
                    Instruction::I64LtU,
                    Instruction::If(BlockType::Result(result_ty)),
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::I64Const(8),
                    Instruction::I64Mul,
                    Instruction::I64Const(8),
                    Instruction::I64Add,
                    Instruction::I64Add,
                    Instruction::I32WrapI64,
                ]);
                match inst.ty() {
                    LTy::F64 => insts.extend([Instruction::F64Load(memarg)]),
                    _ => insts.extend([Instruction::I64Load(memarg)]),
                }
                insts.extend([
                    Instruction::Else,
                    match inst.ty() {
                        LTy::F64 => Instruction::F64Const(wasm_encoder::Ieee64::from(f64::NAN)),
                        _ => Instruction::I64Const(0),
                    },
                    Instruction::End,
                ]);
                set_dst!();
            }
            op::STORE_ARR
                if ctx
                    .table_bases
                    .contains_key(&resolve_alias(&ctx.aliases, inst.a)) =>
            {
                let base = ctx.table_bases[&resolve_alias(&ctx.aliases, inst.a)];
                insts.extend([
                    Instruction::I32Const(base as i32),
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    Instruction::I32Add,
                    get!(inst.c),
                    Instruction::TableSet(0),
                ]);
            }
            op::STORE_ARR => {
                // Batch OF (agent7 design): If(Empty) skip when
                // idx_u >= len_u.
                let memarg = MemArg {
                    offset: 0,
                    align: 3,
                    target: MemArgTarget::Memory(0),
                    ordering: None,
                };
                insts.extend([
                    get!(inst.b),
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::I64Load(memarg),
                    Instruction::I64LtU,
                    Instruction::If(BlockType::Empty),
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::I64Const(8),
                    Instruction::I64Mul,
                    Instruction::I64Const(8),
                    Instruction::I64Add,
                    Instruction::I64Add,
                    Instruction::I32WrapI64,
                    get!(inst.c),
                ]);
                let vt = ctx.local_tys.get(ctx.locals[&inst.c] as usize).copied();
                match vt {
                    Some(ValType::F64) => insts.extend([Instruction::F64Store(memarg)]),
                    _ => insts.extend([Instruction::I64Store(memarg)]),
                }
                // D6: out-of-bounds store traps (no new import) instead
                // of silently skipping.
                insts.extend([Instruction::Else, Instruction::Unreachable]);
                insts.extend([Instruction::End]);
            }
            op::LOAD_GLOBAL => {
                let name = if inst.ty() == LTy::F64 {
                    "anagama_load_global_f64"
                } else {
                    "anagama_load_global"
                };
                insts.extend([
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::Call(self.import_map[name]),
                ]);
                set_dst!();
            }
            op::STORE_GLOBAL => {
                let name = if inst.ty() == LTy::F64 {
                    "anagama_store_global_f64"
                } else {
                    "anagama_store_global"
                };
                insts.extend([
                    Instruction::I64Const(inst.aux as i64),
                    get!(inst.a),
                    Instruction::Call(self.import_map[name]),
                ]);
            }
            op::JSON_STRINGIFY_OBJ => {
                let n = self.module.shapes[inst.aux as usize].fields.len() as i64;
                insts.extend([
                    get!(inst.a),
                    Instruction::I64Const(inst.aux as i64),
                    Instruction::I64Const(n),
                    Instruction::Call(self.import_map["anagama_json_stringify_shape"]),
                ]);
                set_dst!();
            }
            op::JSON_PARSE => {
                let (names_addr, types_addr) = self.json_tables[&inst.aux];
                let n = self.module.shapes[inst.aux as usize].fields.len() as i32;
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::I32Const(names_addr as i32),
                    Instruction::I32Const(types_addr as i32),
                    Instruction::I32Const(n),
                    Instruction::Call(self.import_map["anagama_json_parse"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::JSON_DECODE_INTO => {
                let (names_addr, types_addr) = self.json_tables[&inst.aux];
                let n = self.module.shapes[inst.aux as usize].fields.len() as i32;
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::I32Const(names_addr as i32),
                    Instruction::I32Const(types_addr as i32),
                    Instruction::I32Const(n),
                    get!(inst.b),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["anagama_json_decode_into"]),
                    Instruction::I64ExtendI32U,
                ]);
                set_dst!();
            }
            op::HOST_IO => {
                match inst.aux as u8 {
                    anagama_host::HOST_NOW_MS => {
                        insts.extend([Instruction::Call(self.import_map["anagama_now_ms"])]);
                    }
                    anagama_host::HOST_RANDOM => {
                        insts.extend([Instruction::Call(self.import_map["anagama_random_f64"])]);
                    }
                    anagama_host::HOST_READ_FILE => {
                        insts.extend([
                            get!(f.arg_pool[inst.imm as usize]),
                            Instruction::I32WrapI64,
                            Instruction::Call(self.import_map["anagama_read_file"]),
                            Instruction::I64ExtendI32U,
                        ]);
                    }
                    _ => return Err("wasm v0: bad host io kind".into()),
                }
                set_dst!();
            }
            op::REGEX_OP => {
                // PAH52: pool args are [pattern, flags, subject(, extra)]
                // with extra = lastIndex cell (test/exec), limit (split) or
                // replacement (replace). String/object handles become i32
                // pointers; the split limit stays i64.
                let host = crate::regex_host_name(inst.aux)?;
                let start = inst.imm as usize;
                let n = inst.c as usize;
                let args = f.arg_pool.get(start..start + n).ok_or_else(|| {
                    format!("wasm v0: REGEX_OP arg pool out of range in {}", f.name)
                })?;
                let expect = match inst.aux {
                    0 | 1 | 4 | 5 | 6 => 4,
                    2 | 3 => 3,
                    other => return Err(format!("wasm v0: bad REGEX_OP aux {other}")),
                };
                if n != expect {
                    return Err(format!(
                        "wasm v0: REGEX_OP aux {} expects {expect} args, got {n} in {}",
                        inst.aux, f.name
                    ));
                }
                for a in &args[..3] {
                    insts.extend([get!(*a), Instruction::I32WrapI64]);
                }
                match inst.aux {
                    0 | 1 | 5 | 6 => insts.extend([get!(args[3]), Instruction::I32WrapI64]),
                    4 => insts.extend([get!(args[3])]),
                    _ => {}
                }
                insts.push(Instruction::Call(self.import_map[host]));
                if inst.ty() != LTy::F64 {
                    insts.push(Instruction::I64ExtendI32U);
                }
                set_dst!();
            }
            op::FREE_ARR => {}
            op::GUARD => {
                if (inst.aux == 1 || inst.aux == 3) && inst.ty() == LTy::Ptr {
                    // Parity with native backends: aux-1/3 Ptr casts
                    // call anagama_guard_check; failure semantics (fatal
                    // exit) belong to the host, as on native tiers.
                    insts.extend([
                        get!(inst.a),
                        Instruction::I64Const(inst.aux as i64),
                        Instruction::Call(self.import_map["anagama_guard_check"]),
                    ]);
                } else {
                    insts.extend([get!(inst.a)]);
                }
                set_dst!();
            }
            other => return Err(format!("wasm v0 unsupported op {other} in fn {}", f.name)),
        }
        Ok(())
    }
}

#[cfg(test)]
mod wasm_tests {
    #[cfg(feature = "wasm-e2e")]
    #[test]
    fn fib_executes_under_wasmtime() {
        use std::sync::{Arc, Mutex};
        let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let printed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let mut linker = wasmtime::Linker::new(&engine);
        for import in module.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "anagama_guard_check" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |ptr: i64, _kind: i64| -> i64 {
                            ptr
                        })
                        .unwrap();
                }
                "anagama_print_phibool" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |_flag: i64, _x: f64| {})
                        .unwrap();
                }
                "anagama_print_num" => {
                    let p = printed.clone();
                    linker
                        .func_wrap("anagama", name.as_str(), move |x: f64| {
                            p.lock().unwrap().push(if x == x.trunc() && x.abs() < 1e15 {
                                format!("{}", x as i64)
                            } else {
                                format!("{x}")
                            });
                        })
                        .unwrap();
                }
                "anagama_print_bool" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |_x: i32| {})
                        .unwrap();
                }
                "anagama_now_ms" => {
                    linker
                        .func_wrap("anagama", name.as_str(), || 12345i64)
                        .unwrap();
                }
                "anagama_random_f64" => {
                    linker
                        .func_wrap("anagama", name.as_str(), || 0.5f64)
                        .unwrap();
                }
                "anagama_rem_f" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |a: f64, b: f64| a % b)
                        .unwrap();
                }
                "anagama_pow_f" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |a: f64, b: f64| a.powf(b))
                        .unwrap();
                }
                "anagama_typeof_arridx" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |flag: i64, code: i64| -> i32 {
                            let s = if flag == 2 {
                                "boolean"
                            } else if flag == 0 {
                                "undefined"
                            } else {
                                match code {
                                    0 => "number",
                                    1 => "boolean",
                                    2 => "string",
                                    _ => "object",
                                }
                            };
                            // stub harness: return a dangling-free constant
                            // (tests using typeof-arridx go through the
                            // driver harness writer instead)
                            let _ = s;
                            0
                        })
                        .unwrap();
                }
                n if n.starts_with("anagama_math_") => {
                    let kind = anagama_std::IntrinsicKind::from_code(
                        [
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
                        ]
                        .iter()
                        .position(|x| *x == n)
                        .unwrap() as u8,
                    )
                    .unwrap();
                    if kind.arity() == 1 {
                        linker
                            .func_wrap("anagama", n, move |a: f64| anagama_std::eval(kind, &[a]))
                            .unwrap();
                    } else {
                        linker
                            .func_wrap("anagama", n, move |a: f64, b: f64| {
                                anagama_std::eval(kind, &[a, b])
                            })
                            .unwrap();
                    }
                }
                other => panic!("unexpected import {other}"),
            }
        }
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let fib = instance
            .get_typed_func::<f64, f64>(&mut store, "fib")
            .unwrap();
        assert_eq!(fib.call(&mut store, 20.0).unwrap(), 6765.0);
        assert!(printed.lock().unwrap().is_empty());
    }
}

#[cfg(all(test, feature = "wasm-e2e"))]
mod wasm_e2e_tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    pub struct Harness {
        pub bump: u32,
        pub out: Arc<Mutex<String>>,
        pub files: HashMap<String, String>,
    }

    fn read_wasm_string(caller: &mut wasmtime::Caller<'_, Harness>, ptr: i32) -> String {
        let mem = caller
            .get_export("memory")
            .expect("memory export")
            .into_memory()
            .expect("memory");
        let data = mem.data(&*caller);
        let base = ptr as usize;
        let len = i64::from_le_bytes(data[base..base + 8].try_into().unwrap()) as usize;
        String::from_utf8_lossy(&data[base + 8..base + 8 + len]).into_owned()
    }

    fn harness_linker(
        engine: &wasmtime::Engine,
        imports: &wasmtime::Module,
    ) -> wasmtime::Linker<Harness> {
        // Capturing linker for tests that assert printed output.
        // anagama_guard_check is identity here (success path only;
        // failure semantics belong to the embedding host, and
        // the driver harness registers the real host fn).
        let mut linker = wasmtime::Linker::new(engine);
        for import in imports.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "anagama_guard_check" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |ptr: i64, _kind: i64| -> i64 {
                            ptr
                        })
                        .unwrap();
                }
                "anagama_print_num" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, x: f64| {
                                let s = if x == x.trunc() && x.abs() < 1e15 {
                                    format!("{}", x as i64)
                                } else {
                                    format!("{x}")
                                };
                                caller.data_mut().out.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                "anagama_print_bool" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, x: i32| {
                                caller.data_mut().out.lock().unwrap().push_str(if x != 0 {
                                    "true"
                                } else {
                                    "false"
                                });
                            },
                        )
                        .unwrap();
                }
                "anagama_print_str" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| {
                                let s = read_wasm_string(&mut caller, ptr);
                                caller.data_mut().out.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                "anagama_alloc_obj" | "anagama_alloc_arr" => {
                    let is_arr = name == "anagama_alloc_arr";
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            move |mut caller: wasmtime::Caller<'_, Harness>, n: i32| -> i32 {
                                let ptr = caller.data().bump;
                                let adv = if is_arr {
                                    8 + (n as u32) * 8
                                } else {
                                    (n as u32) * 8
                                };
                                caller.data_mut().bump += adv;
                                if is_arr {
                                    let mem =
                                        caller.get_export("memory").unwrap().into_memory().unwrap();
                                    let v = (n as i64).to_le_bytes();
                                    mem.write(&mut caller, ptr as usize, &v).unwrap();
                                }
                                ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_str_eq" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, a: i32, b: i32| -> i32 {
                                let sa = read_wasm_string(&mut caller, a);
                                let sb = read_wasm_string(&mut caller, b);
                                (sa == sb) as i32
                            },
                        )
                        .unwrap();
                }
                other => panic!("unexpected import {other}"),
            }
        }
        linker
    }

    #[test]
    fn store_arr_oob_traps_under_wasmtime() {
        // D6: the OOB store's If(Empty) now has an `Else Unreachable`
        // arm, so executing it traps instead of silently skipping.
        let src = "function f(): number { const a = [1, 2, 3]; a[9] = 5; return 0; }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let linker = harness_linker(&engine, &module);
        let mut store = wasmtime::Store::new(
            &engine,
            Harness {
                bump: 8192,
                out: Arc::new(Mutex::new(String::new())),
                files: HashMap::new(),
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        let err = f.call(&mut store, ()).unwrap_err();
        assert_eq!(
            *err.downcast_ref::<wasmtime::Trap>().expect("wasm trap"),
            wasmtime::Trap::UnreachableCodeReached,
            "expected wasm unreachable trap, got: {err}"
        );
    }

    #[test]
    fn guard_casts_under_wasmtime() {
        // Sealed `as` casts (aux-3 object + aux-1 string) emit
        // anagama_guard_check calls in wasm (Batch DO parity with
        // native stencils/clif); success path prints 7/true.
        let src = "export type P = {x: number};\nconst o: P = {x: 7};\nconst p = o as P;\nconsole.log(p.x);\nconst s: string = \"hello\";\nconst t = s as string;\nconsole.log(t === \"hello\");\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        assert!(
            module
                .imports()
                .any(|i| i.module() == "anagama" && i.name() == "anagama_guard_check"),
            "expected anagama_guard_check import"
        );
        let linker = harness_linker(&engine, &module);
        let mut store = wasmtime::Store::new(
            &engine,
            Harness {
                bump: 8192,
                out: Arc::new(Mutex::new(String::new())),
                files: HashMap::new(),
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let main = instance
            .get_typed_func::<(), ()>(&mut store, "main")
            .unwrap();
        main.call(&mut store, ()).unwrap();
        let out = store.data().out.lock().unwrap().clone();
        assert_eq!(out, "7\ntrue\n");
    }

    #[test]
    fn json_stringify_obj_under_wasmtime() {
        // JSON_STRINGIFY_OBJ wiring: registration reads slot 0 of
        // the object as f64 and formats {"x":<n>} into bump memory,
        // verifying arg order (obj, shape, n) end to end.
        let src = "function f() { const o = {x: 41}; console.log(JSON.stringify(o)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = anagama_lower_dyn::lower_dyn(&out.module).unwrap();
        let lir = anagama_lower_dyn::d1::lower_dyn_to_lir(&dynm).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        assert!(
            module
                .imports()
                .any(|i| i.name() == "anagama_json_stringify_shape")
        );
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "anagama",
                "anagama_json_stringify_shape",
                |mut caller: wasmtime::Caller<'_, Harness>, obj: i64, shape: i64, n: i64| -> i64 {
                    assert_eq!((shape, n), (0, 1));
                    let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
                    let data = mem.data(&caller);
                    let bits = i64::from_le_bytes(
                        data[obj as usize..obj as usize + 8].try_into().unwrap(),
                    );
                    let text = format!(
                        "{{\"x\":{}}}",
                        anagama_lir::fmt_num(f64::from_bits(bits as u64))
                    );
                    let out_ptr = caller.data().bump;
                    caller.data_mut().bump += 8 + text.len() as u32;
                    let mut buf = (text.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(text.as_bytes());
                    mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                    out_ptr as i64
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_print_str",
                |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| {
                    let s = read_wasm_string(&mut caller, ptr);
                    caller.data_mut().out.lock().unwrap().push_str(&s);
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_arr",
                |mut caller: wasmtime::Caller<'_, Harness>, n: i32| -> i32 {
                    let ptr = caller.data().bump;
                    caller.data_mut().bump += (n as u32) * 8 + 8;
                    let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
                    mem.write(&mut caller, ptr as usize, &(n as i64).to_le_bytes())
                        .unwrap();
                    ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_obj",
                |mut caller: wasmtime::Caller<'_, Harness>, n: i32| -> i32 {
                    let ptr = caller.data().bump;
                    caller.data_mut().bump += (n as u32) * 8;
                    ptr as i32
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(
            &engine,
            Harness {
                bump: 8192,
                out: Arc::new(Mutex::new(String::new())),
                files: HashMap::new(),
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        f.call(&mut store, ()).unwrap();
        assert_eq!(store.data().out.lock().unwrap().as_str(), "{\"x\":41}\n");
    }

    #[test]
    fn hello_and_objects_under_wasmtime() {
        let src = "export type P = {x: number, y: number};\nconst p: P = {x: 20, y: 22};\nconsole.log(p.x + p.y);\nconsole.log(readTextFile(\"/data/msg.txt\"));\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        for import in module.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "anagama_guard_check" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |ptr: i64, _kind: i64| -> i64 {
                            ptr
                        })
                        .unwrap();
                }
                "anagama_print_phibool" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |_flag: i64, _x: f64| {})
                        .unwrap();
                }
                "anagama_print_num" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, x: f64| {
                                let s = if x == x.trunc() && x.abs() < 1e15 {
                                    format!("{}", x as i64)
                                } else {
                                    format!("{x}")
                                };
                                caller.data_mut().out.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                "anagama_print_str" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| {
                                let s = read_wasm_string(&mut caller, ptr);
                                caller.data_mut().out.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                "anagama_alloc_obj" | "anagama_alloc_arr" => {
                    let is_arr = name == "anagama_alloc_arr";
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            move |mut caller: wasmtime::Caller<'_, Harness>, n: i32| -> i32 {
                                let ptr = caller.data().bump;
                                let adv = if is_arr {
                                    8 + (n as u32) * 8
                                } else {
                                    (n as u32) * 8
                                };
                                caller.data_mut().bump += adv;
                                if is_arr {
                                    let mem =
                                        caller.get_export("memory").unwrap().into_memory().unwrap();
                                    let v = (n as i64).to_le_bytes();
                                    mem.write(&mut caller, ptr as usize, &v).unwrap();
                                }
                                ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_str_concat" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, a: i32, b: i32| -> i32 {
                                let sa = read_wasm_string(&mut caller, a);
                                let sb = read_wasm_string(&mut caller, b);
                                let text = format!("{sa}{sb}");
                                let out_ptr = caller.data().bump;
                                caller.data_mut().bump += 8 + text.len() as u32;
                                let mem =
                                    caller.get_export("memory").unwrap().into_memory().unwrap();
                                let mut buf = (text.len() as i64).to_le_bytes().to_vec();
                                buf.extend_from_slice(text.as_bytes());
                                mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                                out_ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_utf16_len" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| -> i64 {
                                let s = read_wasm_string(&mut caller, ptr);
                                s.chars().map(char::len_utf16).sum::<usize>() as i64
                            },
                        )
                        .unwrap();
                }
                "anagama_str_eq" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, a: i32, b: i32| -> i32 {
                                let sa = read_wasm_string(&mut caller, a);
                                let sb = read_wasm_string(&mut caller, b);
                                (sa == sb) as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_read_file" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| -> i32 {
                                let path = read_wasm_string(&mut caller, ptr);
                                let text =
                                    caller.data().files.get(&path).cloned().unwrap_or_default();
                                let out_ptr = caller.data().bump;
                                caller.data_mut().bump += 8 + text.len() as u32;
                                let mem =
                                    caller.get_export("memory").unwrap().into_memory().unwrap();
                                let mut buf = (text.len() as i64).to_le_bytes().to_vec();
                                buf.extend_from_slice(text.as_bytes());
                                mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                                out_ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_now_ms" => {
                    linker
                        .func_wrap("anagama", name.as_str(), || 42i64)
                        .unwrap();
                }
                "anagama_random_f64" => {
                    linker
                        .func_wrap("anagama", name.as_str(), || 0.5f64)
                        .unwrap();
                }
                "anagama_rem_f" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |a: f64, b: f64| a % b)
                        .unwrap();
                }
                "anagama_pow_f" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |a: f64, b: f64| a.powf(b))
                        .unwrap();
                }
                "anagama_typeof_arridx" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |flag: i64, code: i64| -> i32 {
                            let s = if flag == 0 {
                                "undefined"
                            } else {
                                match code {
                                    0 => "number",
                                    1 => "boolean",
                                    2 => "string",
                                    _ => "object",
                                }
                            };
                            // stub harness: return a dangling-free constant
                            // (tests using typeof-arridx go through the
                            // driver harness writer instead)
                            let _ = s;
                            0
                        })
                        .unwrap();
                }
                n if n.starts_with("anagama_math_") => {
                    let kind = anagama_std::IntrinsicKind::from_code(
                        [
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
                        ]
                        .iter()
                        .position(|x| *x == n)
                        .unwrap() as u8,
                    )
                    .unwrap();
                    if kind.arity() == 1 {
                        linker
                            .func_wrap("anagama", n, move |a: f64| anagama_std::eval(kind, &[a]))
                            .unwrap();
                    } else {
                        linker
                            .func_wrap("anagama", n, move |a: f64, b: f64| {
                                anagama_std::eval(kind, &[a, b])
                            })
                            .unwrap();
                    }
                }
                "anagama_print_bool" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |_c: wasmtime::Caller<'_, Harness>, _x: i32| {},
                        )
                        .unwrap();
                }
                other => panic!("unexpected import {other}"),
            }
        }
        let mut store = wasmtime::Store::new(
            &engine,
            Harness {
                bump: 8192,
                out: Arc::new(Mutex::new(String::new())),
                files: HashMap::from([("/data/msg.txt".to_string(), "file-contents".to_string())]),
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let main = instance
            .get_typed_func::<(), ()>(&mut store, "main")
            .unwrap();
        main.call(&mut store, ()).unwrap();
        let out = store.data().out.lock().unwrap().clone();
        assert!(out.contains("42"), "object sum missing: {out:?}");
        assert!(
            out.contains("file-contents"),
            "read_file output missing: {out:?}"
        );
        let _ = harness_linker;
    }

    #[test]
    fn string_ops_under_wasmtime() {
        let src = "export function f(): number { const s: string = \"ab\" + \"cd\"; if (s === \"abcd\") { return 42; } return 0; }\nconsole.log(\"ab\" + \"cd\");\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        for import in module.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "anagama_print_str" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| {
                                let s = read_wasm_string(&mut caller, ptr);
                                caller.data_mut().out.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                "anagama_str_concat" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, a: i32, b: i32| -> i32 {
                                let sa = read_wasm_string(&mut caller, a);
                                let sb = read_wasm_string(&mut caller, b);
                                let text = format!("{sa}{sb}");
                                let out_ptr = caller.data().bump;
                                caller.data_mut().bump += 8 + text.len() as u32;
                                let mem =
                                    caller.get_export("memory").unwrap().into_memory().unwrap();
                                let mut buf = (text.len() as i64).to_le_bytes().to_vec();
                                buf.extend_from_slice(text.as_bytes());
                                mem.write(&mut caller, out_ptr as usize, &buf).unwrap();
                                out_ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_utf16_len" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, ptr: i32| -> i64 {
                                let s = read_wasm_string(&mut caller, ptr);
                                s.chars().map(char::len_utf16).sum::<usize>() as i64
                            },
                        )
                        .unwrap();
                }
                "anagama_str_eq" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, a: i32, b: i32| -> i32 {
                                let sa = read_wasm_string(&mut caller, a);
                                let sb = read_wasm_string(&mut caller, b);
                                (sa == sb) as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_guard_check" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |ptr: i64, _kind: i64| -> i64 {
                            ptr
                        })
                        .unwrap();
                }
                "anagama_print_phibool" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |_flag: i64, _x: f64| {})
                        .unwrap();
                }
                "anagama_print_num" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, x: f64| {
                                let s = anagama_lir::fmt_num(x);
                                caller.data_mut().out.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                other => panic!("unexpected import {other}"),
            }
        }
        let mut store = wasmtime::Store::new(
            &engine,
            Harness {
                bump: 8192,
                out: Arc::new(Mutex::new(String::new())),
                files: HashMap::new(),
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        assert_eq!(f.call(&mut store, ()).unwrap(), 42.0);
        let main = instance
            .get_typed_func::<(), ()>(&mut store, "main")
            .unwrap();
        main.call(&mut store, ()).unwrap();
        let out = store.data().out.lock().unwrap().clone();
        assert!(out.contains("abcd"), "concat print missing: {out:?}");
    }
}

#[cfg(all(test, feature = "wasm-e2e"))]
mod wasm_witness_tests {
    use super::wasm_e2e_tests::Harness;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[test]
    fn witness_table_under_wasmtime() {
        let m = anagama_lir::witness_demo::witness_module();
        let bytes = super::compile_wasm(&m).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        for import in module.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "anagama_guard_check" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |ptr: i64, _kind: i64| -> i64 {
                            ptr
                        })
                        .unwrap();
                }
                "anagama_print_phibool" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |_flag: i64, _x: f64| {})
                        .unwrap();
                }
                "anagama_print_num" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |_c: wasmtime::Caller<'_, Harness>, _x: f64| {},
                        )
                        .unwrap();
                }
                "anagama_print_bool" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |_c: wasmtime::Caller<'_, Harness>, _x: i32| {},
                        )
                        .unwrap();
                }
                "anagama_print_str" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |_c: wasmtime::Caller<'_, Harness>, _p: i32| {},
                        )
                        .unwrap();
                }
                "anagama_alloc_obj" | "anagama_alloc_arr" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, Harness>, n: i32| -> i32 {
                                let need = (n as u32) * 8 + 8;
                                let ptr = caller.data().bump;
                                // Grow exported memory on demand (a real
                                // allocator would); bench_existential
                                // allocates one object per iteration.
                                let mem = caller
                                    .get_export("memory")
                                    .and_then(|e| e.into_memory())
                                    .expect("exported memory");
                                while ptr + need > mem.data_size(&caller) as u32 {
                                    mem.grow(&mut caller, 1).expect("grow memory");
                                }
                                caller.data_mut().bump += need;
                                ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_rem_f" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |a: f64, b: f64| a % b)
                        .unwrap();
                }
                "anagama_pow_f" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |a: f64, b: f64| a.powf(b))
                        .unwrap();
                }
                "anagama_typeof_arridx" => {
                    linker
                        .func_wrap("anagama", name.as_str(), |flag: i64, code: i64| -> i32 {
                            let s = if flag == 0 {
                                "undefined"
                            } else {
                                match code {
                                    0 => "number",
                                    1 => "boolean",
                                    2 => "string",
                                    _ => "object",
                                }
                            };
                            // stub harness: return a dangling-free constant
                            // (tests using typeof-arridx go through the
                            // driver harness writer instead)
                            let _ = s;
                            0
                        })
                        .unwrap();
                }
                "anagama_now_ms" => {
                    linker
                        .func_wrap("anagama", name.as_str(), || 42i64)
                        .unwrap();
                }
                "anagama_random_f64" => {
                    linker
                        .func_wrap("anagama", name.as_str(), || 0.5f64)
                        .unwrap();
                }
                "anagama_read_file" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |_c: wasmtime::Caller<'_, Harness>, _p: i32| -> i32 { 0 },
                        )
                        .unwrap();
                }
                n if n.starts_with("anagama_math_") => {
                    let kind = anagama_std::IntrinsicKind::from_code(
                        [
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
                        ]
                        .iter()
                        .position(|x| *x == n)
                        .unwrap() as u8,
                    )
                    .unwrap();
                    if kind.arity() == 1 {
                        linker
                            .func_wrap("anagama", n, move |a: f64| anagama_std::eval(kind, &[a]))
                            .unwrap();
                    } else {
                        linker
                            .func_wrap("anagama", n, move |a: f64, b: f64| {
                                anagama_std::eval(kind, &[a, b])
                            })
                            .unwrap();
                    }
                }
                other => panic!("unexpected import {other}"),
            }
        }
        let mut store = wasmtime::Store::new(
            &engine,
            Harness {
                bump: 8192,
                out: Arc::new(Mutex::new(String::new())),
                files: HashMap::new(),
            },
        );
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let witness = instance
            .get_typed_func::<(), f64>(&mut store, "bench_witness")
            .unwrap();
        assert_eq!(witness.call(&mut store, ()).unwrap(), 180000.0);
        let direct = instance
            .get_typed_func::<(), f64>(&mut store, "bench_direct")
            .unwrap();
        assert_eq!(direct.call(&mut store, ()).unwrap(), 420000.0);
        // Existential: fnptr (i64 table index) round-trips through an object
        // slot in linear memory, then dispatches via call_indirect.
        let existential = instance
            .get_typed_func::<(), f64>(&mut store, "bench_existential")
            .unwrap();
        assert_eq!(existential.call(&mut store, ()).unwrap(), 180000.0);
    }
}

#[cfg(all(test, feature = "wasm-e2e"))]
mod wasm_array_tests {
    // Regression: generic LOAD_ARR/STORE_ARR must scale the index by 8
    // (base + idx*8 + 8). Element readback at idx 0/1/2 catches the
    // historical base+idx+8 bug.
    #[test]
    fn array_elements_under_wasmtime() {
        let src = "export function f(): number { const a: number[] = [10, 20, 30]; return a[0] + a[1] + a[2]; }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_arr",
                |mut caller: wasmtime::Caller<'_, u32>, n: i32| -> i32 {
                    let ptr = *caller.data();
                    *caller.data_mut() += (n as u32) * 8 + 8;
                    let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
                    mem.write(&mut caller, ptr as usize, &(n as i64).to_le_bytes())
                        .unwrap();
                    ptr as i32
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, 8192u32);
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        assert_eq!(f.call(&mut store, ()).unwrap(), 60.0);
    }

    // Slot-offset audit regression: LOAD_SLOT/STORE_SLOT scale aux by 8
    // via the memarg offset; field 2 readback catches scale mistakes.
    #[test]
    fn object_field2_under_wasmtime() {
        let src = "export type P = {x: number, y: number, z: number};\nexport function f(): number { const o: P = {x: 10, y: 20, z: 30}; o.y = o.y + 2; return o.x + o.y + o.z; }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_obj",
                |mut caller: wasmtime::Caller<'_, u32>, n: i32| -> i32 {
                    let ptr = *caller.data();
                    *caller.data_mut() += (n as u32) * 8;
                    ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_arr",
                |mut caller: wasmtime::Caller<'_, u32>, n: i32| -> i32 {
                    let ptr = *caller.data();
                    *caller.data_mut() += (n as u32) * 8 + 8;
                    ptr as i32
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, 8192u32);
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        assert_eq!(f.call(&mut store, ()).unwrap(), 62.0);
    }

    #[test]
    fn print_arr_under_wasmtime() {
        let src = "const a: number[] = [10, 20, 30];\nconsole.log(a);\nconst s: string[] = [\"hi\", \"yo\"];\nconsole.log(s);\nconst n: number[][] = [[1, 2], [3, 4]];\nconsole.log(n);\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let printed = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let mut linker = wasmtime::Linker::new(&engine);
        for import in module.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "anagama_alloc_arr" => {
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            |mut caller: wasmtime::Caller<'_, u32>, n: i32| -> i32 {
                                let ptr = *caller.data();
                                *caller.data_mut() += (n as u32) * 8 + 8;
                                let mem =
                                    caller.get_export("memory").unwrap().into_memory().unwrap();
                                mem.write(&mut caller, ptr as usize, &(n as i64).to_le_bytes())
                                    .unwrap();
                                ptr as i32
                            },
                        )
                        .unwrap();
                }
                "anagama_print_arr" => {
                    let p2 = printed.clone();
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            move |mut caller: wasmtime::Caller<'_, u32>, ptr: i32, kind: i64| {
                                let mem =
                                    caller.get_export("memory").unwrap().into_memory().unwrap();
                                let data = mem.data(&caller);
                                let rd = |off: usize| -> i64 {
                                    i64::from_le_bytes(data[off..off + 8].try_into().unwrap())
                                };
                                let len = rd(ptr as usize) as usize;
                                let read_str = |off: usize| -> String {
                                    let l = rd(off) as usize;
                                    String::from_utf8_lossy(&data[off + 8..off + 8 + l])
                                        .into_owned()
                                };
                                fn fmt_arr(data: &[u8], ptr: usize, kind: i64) -> String {
                                    let rd = |off: usize| -> i64 {
                                        i64::from_le_bytes(data[off..off + 8].try_into().unwrap())
                                    };
                                    let len = rd(ptr) as usize;
                                    let level = kind & 7;
                                    let rest = kind >> 3;
                                    (0..len)
                                        .map(|i| {
                                            let v = rd(ptr + 8 + i * 8);
                                            match level {
                                                4 => fmt_arr(data, v as usize, rest),
                                                1 => {
                                                    if v != 0 {
                                                        "true".to_string()
                                                    } else {
                                                        "false".to_string()
                                                    }
                                                }
                                                2 => {
                                                    let l = rd(v as usize) as usize;
                                                    String::from_utf8_lossy(
                                                        &data[v as usize + 8..v as usize + 8 + l],
                                                    )
                                                    .into_owned()
                                                }
                                                3 => "[object Object]".to_string(),
                                                6 if v == 0x7ff8_0000_0000_0001i64 => {
                                                    "undefined".to_string()
                                                }
                                                7 => {
                                                    if v == 0 {
                                                        String::new()
                                                    } else {
                                                        let flag = rd(v as usize + 8);
                                                        let bits = rd(v as usize + 16);
                                                        match flag {
                                                            0 => "undefined".to_string(),
                                                            3 => {
                                                                let l = rd(bits as usize) as usize;
                                                                String::from_utf8_lossy(
                                                                    &data[bits as usize + 8
                                                                        ..bits as usize + 8 + l],
                                                                )
                                                                .into_owned()
                                                            }
                                                            _ => anagama_lir::fmt_num(
                                                                f64::from_bits(bits as u64),
                                                            ),
                                                        }
                                                    }
                                                }
                                                _ => anagama_lir::fmt_num(f64::from_bits(v as u64)),
                                            }
                                        })
                                        .collect::<Vec<_>>()
                                        .join(",")
                                }
                                let parts = fmt_arr(data, ptr as usize, kind);
                                p2.lock().unwrap().push_str(&parts);
                            },
                        )
                        .unwrap();
                }
                "anagama_print_str" => {
                    let p3 = printed.clone();
                    linker
                        .func_wrap(
                            "anagama",
                            name.as_str(),
                            move |mut caller: wasmtime::Caller<'_, u32>, ptr: i32| {
                                let mem =
                                    caller.get_export("memory").unwrap().into_memory().unwrap();
                                let data = mem.data(&caller);
                                let len = i64::from_le_bytes(
                                    data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                                ) as usize;
                                let s = String::from_utf8_lossy(
                                    &data[ptr as usize + 8..ptr as usize + 8 + len],
                                )
                                .into_owned();
                                p3.lock().unwrap().push_str(&s);
                            },
                        )
                        .unwrap();
                }
                other => panic!("unexpected import {other}"),
            }
        }
        let mut store = wasmtime::Store::new(&engine, 8192u32);
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let main = instance
            .get_typed_func::<(), ()>(&mut store, "main")
            .unwrap();
        main.call(&mut store, ()).unwrap();
        assert_eq!(
            printed.lock().unwrap().as_str(),
            "10,20,30\nhi,yo\n1,2,3,4\n"
        );
    }
}

#[cfg(all(test, feature = "wasm-e2e"))]
mod wasm_bitwise_tests {
    #[test]
    fn bitwise_under_wasmtime() {
        let src = "export function f(x: number): number { return (x & 12) | (x ^ 3); }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = wasmtime::Linker::new(&engine)
            .instantiate(&mut store, &module)
            .unwrap();
        let f = instance
            .get_typed_func::<f64, f64>(&mut store, "f")
            .unwrap();
        assert_eq!(
            f.call(&mut store, 10.0).unwrap(),
            ((10i64 & 12) | (10i64 ^ 3)) as f64
        );
        assert_eq!(
            f.call(&mut store, -7.0).unwrap(),
            (((-7i64 & 12) | (-7i64 ^ 3)) as f64)
        );
    }

    #[test]
    fn shifts_and_math_under_wasmtime() {
        // Shifts (SHL_I/SHR_I/USHR_I) + HOST_CALL math import.
        let src = "export function g(x: number): number { return (x << 2) | (x >> 1); }\nexport function h(x: number): number { return x >>> 28; }\nexport function m(x: number): number { return Math.abs(x); }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap("anagama", "anagama_math_abs", |x: f64| {
                anagama_std::eval(anagama_std::IntrinsicKind::Abs, &[x])
            })
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let g = instance
            .get_typed_func::<f64, f64>(&mut store, "g")
            .unwrap();
        // LIR shift semantics are i64 shifts of the truncated operand.
        assert_eq!(
            g.call(&mut store, 10.0).unwrap(),
            ((10i64.wrapping_shl(2)) | (10i64.wrapping_shr(1))) as f64
        );
        assert_eq!(
            g.call(&mut store, -7.0).unwrap(),
            (((-7i64).wrapping_shl(2)) | ((-7i64).wrapping_shr(1))) as f64
        );
        let h = instance
            .get_typed_func::<f64, f64>(&mut store, "h")
            .unwrap();
        // JS >>> is ToUint32: (-7 >>> 28) = (4294967289 >>> 28) = 15.
        // (Was pinned to i64 logical shift before Batch EL fixed
        // the i32 semantics.)
        assert_eq!(h.call(&mut store, -7.0).unwrap(), 15.0);
        let m = instance
            .get_typed_func::<f64, f64>(&mut store, "m")
            .unwrap();
        assert_eq!(m.call(&mut store, -42.0).unwrap(), 42.0);
    }

    #[test]
    fn print_obj_under_wasmtime() {
        let src = "export type P = {x: number};\nconst o: P = {x: 1};\nconsole.log(o);\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap("anagama", "anagama_alloc_obj", |_n: i32| -> i32 { 8192 })
            .unwrap();
        let printed = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let p2 = printed.clone();
        linker
            .func_wrap("anagama", "anagama_print_obj", move |_ptr: i32| {
                p2.lock().unwrap().push_str("[object Object]");
            })
            .unwrap();
        let p3 = printed.clone();
        linker
            .func_wrap(
                "anagama",
                "anagama_print_str",
                move |mut caller: wasmtime::Caller<'_, ()>, ptr: i32| {
                    let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
                    let data = mem.data(&caller);
                    let len = i64::from_le_bytes(
                        data[ptr as usize..ptr as usize + 8].try_into().unwrap(),
                    ) as usize;
                    let s =
                        String::from_utf8_lossy(&data[ptr as usize + 8..ptr as usize + 8 + len])
                            .into_owned();
                    p3.lock().unwrap().push_str(&s);
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, ());
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let main = instance
            .get_typed_func::<(), ()>(&mut store, "main")
            .unwrap();
        main.call(&mut store, ()).unwrap();
        assert!(printed.lock().unwrap().contains("[object Object]"));
    }
}

#[cfg(all(test, feature = "wasm-e2e"))]
mod wasm_json_tests {
    // JSON_PARSE / JSON_DECODE_INTO over wasm: harness hosts mirror the
    // Clif host ABI (names/types pointer tables in linear memory).
    fn read_str(data: &[u8], ptr: usize) -> String {
        let len = i64::from_le_bytes(data[ptr..ptr + 8].try_into().unwrap()) as usize;
        String::from_utf8_lossy(&data[ptr + 8..ptr + 8 + len]).into_owned()
    }
    fn read_i64(data: &[u8], off: usize) -> i64 {
        i64::from_le_bytes(data[off..off + 8].try_into().unwrap())
    }

    fn decode_into(
        caller: &mut wasmtime::Caller<'_, u32>,
        src_ptr: i32,
        names: i32,
        types: i32,
        n: i32,
        obj: i32,
    ) -> i32 {
        let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
        let data = mem.data(&*caller).to_vec();
        let text = read_str(&data, src_ptr as usize);
        let obj_json = match anagama_lir::json::parse_json(&text).unwrap() {
            anagama_lir::json::Json::Obj(m) => m,
            _ => panic!("JSON root not object"),
        };
        let mut writes: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut bump = *caller.data();
        for i in 0..n as usize {
            let name = read_str(&data, read_i64(&data, names as usize + i * 8) as usize);
            let ty = read_i64(&data, types as usize + i * 8);
            let slot = (obj as usize) + i * 8;
            match (ty, obj_json.get(&name)) {
                (0, Some(anagama_lir::json::Json::Num(x))) => {
                    writes.push((slot, x.to_bits().to_le_bytes().to_vec()))
                }
                (1, Some(anagama_lir::json::Json::Str(s))) => {
                    let mut buf = (s.len() as i64).to_le_bytes().to_vec();
                    buf.extend_from_slice(s.as_bytes());
                    let p = bump;
                    bump += (buf.len() as u32).div_ceil(8) * 8;
                    writes.push((p as usize, buf));
                    writes.push((slot, (p as i64).to_le_bytes().to_vec()));
                }
                (2, Some(anagama_lir::json::Json::Bool(b))) => {
                    writes.push((slot, (*b as i64).to_le_bytes().to_vec()))
                }
                (_, None) => writes.push((slot, 0i64.to_le_bytes().to_vec())),
                _ => panic!("JSON field {name} type mismatch"),
            }
        }
        *caller.data_mut() = bump;
        for (addr, bytes) in writes {
            mem.write(&mut *caller, addr, &bytes).unwrap();
        }
        obj
    }

    #[test]
    fn json_parse_under_wasmtime() {
        let src = "export type Rec = {a: number, b: number, name: string};\nexport function f(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\"}\") as Rec; return o.a + o.b; }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();

        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_obj",
                |mut caller: wasmtime::Caller<'_, u32>, n: i32| -> i32 {
                    let ptr = *caller.data();
                    *caller.data_mut() += (n as u32) * 8;
                    ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_json_parse",
                |mut caller: wasmtime::Caller<'_, u32>,
                 src: i32,
                 names: i32,
                 types: i32,
                 n: i32|
                 -> i32 {
                    let obj = *caller.data();
                    *caller.data_mut() += (n as u32) * 8;
                    decode_into(&mut caller, src, names, types, n, obj as i32)
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_json_decode_into",
                |mut caller: wasmtime::Caller<'_, u32>,
                 src: i32,
                 names: i32,
                 types: i32,
                 n: i32,
                 obj: i32|
                 -> i32 { decode_into(&mut caller, src, names, types, n, obj) },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, 8192u32);
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        assert_eq!(f.call(&mut store, ()).unwrap(), 3.0);
    }

    #[test]
    fn json_differential_vs_clif() {
        use anagama_cg::Backend as _;
        // Same LIR through ClifBackend (JIT) and wasm+wasmtime: field-by-
        // field agreement incl. bool fields and a missing field (both
        // hosts leave the slot 0, matching the Clif host contract).
        let src = "export type Rec = {a: number, b: number, name: string, ok: boolean};\nexport function f(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\",\\\"ok\\\":true}\") as Rec; return o.a + o.b + (o.ok ? 10 : 0); }\nexport function f2(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"name\\\":\\\"x\\\",\\\"ok\\\":false}\") as Rec; return o.a + o.b; }\nexport function f3(): number { const o: Rec = JSON.parse(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\",\\\"ok\\\":true}\") as Rec; return o.name === \"hi\" ? 1 : 0; }\nexport function summ(s: string, o: Rec): number { decodeInto(s, o); return o.a + o.b + (o.ok ? 10 : 0); }\nexport function g(): number { const o: Rec = {a: 99, b: 99, name: \"\", ok: false}; return summ(\"{\\\"a\\\":1,\\\"b\\\":2,\\\"name\\\":\\\"hi\\\",\\\"ok\\\":true}\", o); }\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = anagama_lir::lower_module(&tir).unwrap();

        // Clif reference results.
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let clif_f = cc.call("f", &[]).unwrap();
        let clif_f2 = cc.call("f2", &[]).unwrap();
        assert_eq!(clif_f, anagama_cg::Scalar::F64(13.0));
        assert_eq!(clif_f2, anagama_cg::Scalar::F64(1.0));
        let clif_f3 = cc.call("f3", &[]).unwrap();
        assert_eq!(clif_f3, anagama_cg::Scalar::F64(1.0));
        // decodeInto on Clif via zero-arg wrapper (direct-call trampoline
        // has no (Ptr, Ptr) shape): pre-filled 99s overwritten by decode.
        let clif_summ = cc.call("g", &[]).unwrap();
        assert_eq!(clif_summ, anagama_cg::Scalar::F64(13.0));

        // Wasm execution with harness hosts mirroring the Clif ABI.
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let mut linker = wasmtime::Linker::new(&engine);
        linker
            .func_wrap(
                "anagama",
                "anagama_json_parse",
                |mut caller: wasmtime::Caller<'_, u32>,
                 src: i32,
                 names: i32,
                 types: i32,
                 n: i32|
                 -> i32 {
                    let obj = *caller.data();
                    *caller.data_mut() += (n as u32) * 8;
                    decode_into(&mut caller, src, names, types, n, obj as i32)
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_alloc_obj",
                |mut caller: wasmtime::Caller<'_, u32>, n: i32| -> i32 {
                    let ptr = *caller.data();
                    *caller.data_mut() += (n as u32) * 8;
                    ptr as i32
                },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_json_decode_into",
                |mut caller: wasmtime::Caller<'_, u32>,
                 src: i32,
                 names: i32,
                 types: i32,
                 n: i32,
                 obj: i32|
                 -> i32 { decode_into(&mut caller, src, names, types, n, obj) },
            )
            .unwrap();
        linker
            .func_wrap(
                "anagama",
                "anagama_str_eq",
                |mut caller: wasmtime::Caller<'_, u32>, a: i32, b: i32| -> i32 {
                    let mem = caller.get_export("memory").unwrap().into_memory().unwrap();
                    let data = mem.data(&caller);
                    (read_str(data, a as usize) == read_str(data, b as usize)) as i32
                },
            )
            .unwrap();
        let mut store = wasmtime::Store::new(&engine, 8192u32);
        let instance = linker.instantiate(&mut store, &module).unwrap();
        let f = instance.get_typed_func::<(), f64>(&mut store, "f").unwrap();
        assert_eq!(f.call(&mut store, ()).unwrap(), 13.0);
        let f2 = instance
            .get_typed_func::<(), f64>(&mut store, "f2")
            .unwrap();
        assert_eq!(f2.call(&mut store, ()).unwrap(), 1.0);
        let f3 = instance
            .get_typed_func::<(), f64>(&mut store, "f3")
            .unwrap();
        assert_eq!(f3.call(&mut store, ()).unwrap(), 1.0);
        let g = instance.get_typed_func::<(), f64>(&mut store, "g").unwrap();
        assert_eq!(g.call(&mut store, ()).unwrap(), 13.0);
    }
}

/// Byte-structure tests: the artifact must emit and be structurally
/// well-formed even where wasm execution (wasmtime) is unavailable on the
/// host. This module deliberately needs no `wasm-e2e` feature: it decodes
/// the container (magic, section order/sizes, types, imports, function and
/// code bodies) itself. Full instruction validation is left to wasmtime
/// under `wasm-e2e`.
#[cfg(test)]
mod wasm_structure_tests {
    use super::compile_wasm;
    use anagama_lir::{Inst, LBlock, LTerm, LTy, LirFunction, LirModule, op};

    const I32: u8 = 0x7f;
    const I64: u8 = 0x7e;
    const F64: u8 = 0x7c;

    fn read_leb(b: &[u8], p: &mut usize) -> u32 {
        let mut out = 0u32;
        let mut shift = 0;
        loop {
            let byte = b[*p];
            *p += 1;
            out |= ((byte & 0x7f) as u32) << shift;
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
        }
        out
    }

    #[derive(Default)]
    struct Parsed {
        types: Vec<(Vec<u8>, Vec<u8>)>,
        imports: Vec<(String, String, u32)>,
        funcs: Vec<u32>,
        bodies: Vec<Vec<u8>>,
    }

    impl Parsed {
        fn import_sig(&self, name: &str) -> &(Vec<u8>, Vec<u8>) {
            let (_, _, t) = self
                .imports
                .iter()
                .find(|(_, n, _)| n == name)
                .unwrap_or_else(|| panic!("import {name} not emitted"));
            &self.types[*t as usize]
        }
    }

    fn parse_wasm(bytes: &[u8]) -> Parsed {
        assert_eq!(&bytes[..4], b"\0asm", "wasm magic");
        assert_eq!(&bytes[4..8], &[1, 0, 0, 0], "wasm version");
        let mut p = 8usize;
        let mut out = Parsed::default();
        let mut last_section = 0u8;
        let mut code_count = None;
        while p < bytes.len() {
            let id = bytes[p];
            p += 1;
            let size = read_leb(bytes, &mut p) as usize;
            let end = p + size;
            assert!(end <= bytes.len(), "section {id} overruns the file");
            if id != 0 {
                assert!(id >= last_section, "section order {last_section} -> {id}");
                last_section = id;
            }
            let payload = &bytes[p..end];
            let mut q = 0usize;
            match id {
                1 => {
                    let n = read_leb(payload, &mut q);
                    for _ in 0..n {
                        assert_eq!(payload[q], 0x60, "func type prefix");
                        q += 1;
                        let np = read_leb(payload, &mut q) as usize;
                        let params = payload[q..q + np].to_vec();
                        q += np;
                        let nr = read_leb(payload, &mut q) as usize;
                        let results = payload[q..q + nr].to_vec();
                        q += nr;
                        out.types.push((params, results));
                    }
                    assert_eq!(q, size, "type section not fully consumed");
                }
                2 => {
                    let n = read_leb(payload, &mut q);
                    for _ in 0..n {
                        let ml = read_leb(payload, &mut q) as usize;
                        let m = String::from_utf8(payload[q..q + ml].to_vec()).unwrap();
                        q += ml;
                        let fl = read_leb(payload, &mut q) as usize;
                        let f = String::from_utf8(payload[q..q + fl].to_vec()).unwrap();
                        q += fl;
                        let kind = payload[q];
                        q += 1;
                        assert_eq!(kind, 0, "only function imports expected");
                        let t = read_leb(payload, &mut q);
                        out.imports.push((m, f, t));
                    }
                    assert_eq!(q, size, "import section not fully consumed");
                }
                3 => {
                    let n = read_leb(payload, &mut q);
                    for _ in 0..n {
                        out.funcs.push(read_leb(payload, &mut q));
                    }
                    assert_eq!(q, size, "function section not fully consumed");
                }
                10 => {
                    let n = read_leb(payload, &mut q);
                    for _ in 0..n {
                        let sz = read_leb(payload, &mut q) as usize;
                        let body = &payload[q..q + sz];
                        q += sz;
                        let mut bp = 0usize;
                        let decls = read_leb(body, &mut bp);
                        for _ in 0..decls {
                            let _count = read_leb(body, &mut bp);
                            let _t = body[bp];
                            bp += 1;
                        }
                        out.bodies.push(body[bp..].to_vec());
                    }
                    assert_eq!(q, size, "code section not fully consumed");
                    code_count = Some(n);
                }
                _ => {}
            }
            p = end;
        }
        assert_eq!(
            code_count,
            Some(out.funcs.len() as u32),
            "code body count must match function section"
        );
        out
    }

    fn one_fn(
        params: Vec<LTy>,
        ret: LTy,
        consts: Vec<f64>,
        arg_pool: Vec<u32>,
        insts: Vec<Inst>,
        ret_val: Option<u32>,
    ) -> LirModule {
        LirModule {
            shapes: vec![],
            functions: vec![LirFunction {
                name: "f".into(),
                params,
                ret,
                blocks: vec![LBlock {
                    param_tys: vec![],
                    param_ids: vec![],
                    insts,
                    term: LTerm::Return(ret_val),
                }],
                consts,
                strings: vec![],
                arg_pool,
                value_count: 16,
            }],
        }
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// PAH52/ConstUndef audit: `undefined` is the Ptr sentinel -1 carried
    /// through CONST_INT, so the wasm encoding is i64.const -1 (0x42 0x7f).
    #[test]
    fn const_undef_sentinel_encodes_i64_minus_one() {
        let m = one_fn(
            vec![],
            LTy::Ptr,
            vec![],
            vec![],
            vec![Inst::new(op::CONST_INT, LTy::I64, 0, 0, 0, 0, -1, 0)],
            Some(0),
        );
        let bytes = compile_wasm(&m).unwrap();
        let parsed = parse_wasm(&bytes);
        assert!(contains(&parsed.bodies[0], &[0x42, 0x7f]), "i64.const -1");
    }

    /// STR_AT must return the real undefined sentinel: the i32 host result
    /// is sign-extended (0xAC), never zero-extended (0xAD), so -1 stays -1.
    #[test]
    fn str_at_sign_extends_undef_sentinel() {
        let m = one_fn(
            vec![LTy::Ptr, LTy::I64],
            LTy::Ptr,
            vec![],
            vec![],
            vec![Inst::new(op::STR_AT, LTy::Ptr, 2, 0, 1, 0, 0, 0)],
            Some(2),
        );
        let bytes = compile_wasm(&m).unwrap();
        let parsed = parse_wasm(&bytes);
        let sig = parsed.import_sig("anagama_str_at");
        assert_eq!(sig.0, vec![I32, I64]);
        assert_eq!(sig.1, vec![I32]);
        let body = &parsed.bodies[0];
        assert!(
            contains(body, &[0x10, 0x00, 0xAC]),
            "call then i64.extend_i32_s"
        );
        assert!(!body.contains(&0xAD), "must not zero-extend the sentinel");
    }

    /// STR_CHAR_CODE aux selects charCodeAt/codePointAt semantics; the mode
    /// is passed as the third host argument (i64.const aux).
    #[test]
    fn str_char_code_passes_aux_modes() {
        let m = one_fn(
            vec![LTy::Ptr, LTy::I64],
            LTy::F64,
            vec![],
            vec![],
            vec![
                Inst::new(op::STR_CHAR_CODE, LTy::F64, 2, 0, 1, 0, 0, 0),
                Inst::new(op::STR_CHAR_CODE, LTy::F64, 3, 0, 1, 0, 0, 1),
                Inst::new(op::STR_CHAR_CODE, LTy::F64, 4, 0, 1, 0, 0, 2),
            ],
            Some(4),
        );
        let bytes = compile_wasm(&m).unwrap();
        let parsed = parse_wasm(&bytes);
        let sig = parsed.import_sig("anagama_str_char_code");
        assert_eq!(sig.0, vec![I32, I64, I64]);
        assert_eq!(sig.1, vec![F64]);
        let body = &parsed.bodies[0];
        for mode in [0u8, 1, 2] {
            assert!(contains(body, &[0x42, mode]), "i64.const mode {mode}");
        }
        assert_eq!(
            body.iter().filter(|b| **b == 0x10).count(),
            3,
            "three calls"
        );
    }

    fn regex_module(aux: u32) -> LirModule {
        let (params, ret, pool) = match aux {
            0 => (vec![LTy::Ptr; 4], LTy::F64, vec![0, 1, 2, 3]),
            1 => (vec![LTy::Ptr; 4], LTy::Ptr, vec![0, 1, 2, 3]),
            2 | 3 => (
                vec![LTy::Ptr; 3],
                if aux == 3 { LTy::F64 } else { LTy::Ptr },
                vec![0, 1, 2],
            ),
            4 => {
                let mut p = vec![LTy::Ptr; 3];
                p.push(LTy::I64);
                (p, LTy::Ptr, vec![0, 1, 2, 3])
            }
            _ => (vec![LTy::Ptr; 4], LTy::Ptr, vec![0, 1, 2, 3]),
        };
        let dst = params.len() as u32;
        let argc = pool.len() as u32;
        one_fn(
            params,
            ret,
            vec![],
            pool,
            vec![Inst::new(op::REGEX_OP, ret, dst, 0, 0, argc, 0, aux)],
            Some(dst),
        )
    }

    /// PAH52: every REGEX_OP aux maps to its host import with the right
    /// wasm signature and emits a well-formed body.
    #[test]
    fn regex_op_emits_host_import_per_aux() {
        let expected: [(&str, Vec<u8>, Vec<u8>); 7] = [
            ("anagama_regex_test", vec![I32, I32, I32, I32], vec![F64]),
            ("anagama_regex_exec", vec![I32, I32, I32, I32], vec![I32]),
            ("anagama_regex_match", vec![I32, I32, I32], vec![I32]),
            ("anagama_regex_search", vec![I32, I32, I32], vec![F64]),
            ("anagama_regex_split", vec![I32, I32, I32, I64], vec![I32]),
            ("anagama_regex_replace", vec![I32, I32, I32, I32], vec![I32]),
            (
                "anagama_regex_replace_all",
                vec![I32, I32, I32, I32],
                vec![I32],
            ),
        ];
        for (aux, (name, params, results)) in expected.into_iter().enumerate() {
            let bytes = compile_wasm(&regex_module(aux as u32))
                .unwrap_or_else(|e| panic!("aux {aux}: {e}"));
            let parsed = parse_wasm(&bytes);
            let sig = parsed.import_sig(name);
            assert_eq!(sig.0, params, "aux {aux} params");
            assert_eq!(sig.1, results, "aux {aux} results");
        }
    }

    #[test]
    fn regex_op_bad_aux_is_explicit_error() {
        let err = compile_wasm(&regex_module(9)).unwrap_err();
        assert!(err.contains("bad REGEX_OP aux 9"), "{err}");
    }

    /// D1 Void|Num pair: flag (i64) and payload (f64) share an array slot
    /// pair, so the store/load widths must follow the value types.
    #[test]
    fn voidnum_pair_ops_use_f64_slot_width() {
        let m = one_fn(
            vec![LTy::Ptr],
            LTy::F64,
            vec![0.0],
            vec![],
            vec![
                Inst::new(op::ALLOC_ARR, LTy::Ptr, 1, 0, 0, 0, 0, 4),
                Inst::new(op::CONST_INT, LTy::I64, 2, 0, 0, 0, 0, 0),
                Inst::new(op::CONST_NUM, LTy::F64, 3, 0, 0, 0, 0, 0),
                Inst::new(op::STORE_ARR, LTy::Void, u32::MAX, 1, 2, 3, 0, 0),
                Inst::new(op::LOAD_ARR, LTy::F64, 4, 1, 2, 0, 0, 0),
                Inst::new(op::PRINT_PHIBOOL, LTy::Void, u32::MAX, 2, 4, 0, 0, 0),
            ],
            Some(4),
        );
        let bytes = compile_wasm(&m).unwrap();
        let parsed = parse_wasm(&bytes);
        let body = &parsed.bodies[0];
        assert!(body.contains(&0x39), "f64.store for the pair payload");
        assert!(body.contains(&0x2b), "f64.load for the pair payload");
        let sig = parsed.import_sig("anagama_print_phibool");
        assert_eq!(sig.0, vec![I64, F64]);
    }

    /// Anything outside the implemented set must be an explicit Err, never a
    /// silently emitted wrong instruction.
    #[test]
    fn unknown_op_is_explicit_error() {
        let m = one_fn(
            vec![],
            LTy::I64,
            vec![],
            vec![],
            vec![Inst::new(200, LTy::I64, 0, 0, 0, 0, 0, 0)],
            Some(0),
        );
        let err = compile_wasm(&m).unwrap_err();
        assert!(err.contains("unsupported op 200"), "{err}");
    }

    /// Return(None) on a non-f64 result must yield a value of the declared
    /// type (i64 0), not an f64 constant.
    #[test]
    fn empty_return_matches_result_type() {
        let m = one_fn(vec![], LTy::Ptr, vec![], vec![], vec![], None);
        let bytes = compile_wasm(&m).unwrap();
        let parsed = parse_wasm(&bytes);
        assert!(contains(&parsed.bodies[0], &[0x42, 0x00]), "i64.const 0");
    }
}
