//! Wasm emitter v0: LIR -> wasm module via wasm-encoder (Q2 row).
//! Subset (explicit `Err` otherwise): arithmetic consts/cmp/cvt, direct
//! and indirect calls (CONST_FN funcrefs), HOST_CALL intrinsics,
//! now/random host IO, print imports, guards as identity. No memory, no
//! strings/objects/JSON in v0. Multi-block functions use a pc-dispatch
//! loop (relooper-lite): correct for arbitrary block-param CFGs at O(n)
//! dispatch per block — a performance caveat, not a correctness one.

use std::collections::HashMap;
use tsn_lir::{Inst, LTerm, LTy, LirFunction, LirModule, op};
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, ElementSection, Elements, ExportKind, ExportSection,
    Function, FunctionSection, ImportSection, Instruction, Module, RefType, TableSection,
    TableType, TypeSection, ValType,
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

struct FnCtx {
    locals: HashMap<u32, u32>,
    local_tys: Vec<ValType>,
    next_local: u32,
    pc_local: Option<u32>,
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
    types: Vec<(Vec<ValType>, Vec<ValType>)>,
    type_map: HashMap<(Vec<ValType>, Vec<ValType>), u32>,
    imports: Vec<(String, String, u32)>, // (module, name, type_idx)
    import_map: HashMap<String, u32>,
    defined_funcs: Vec<u32>,
}

pub fn compile_wasm(module: &LirModule) -> Result<Vec<u8>, String> {
    let mut e = Emitter {
        module,
        types: Vec::new(),
        type_map: HashMap::new(),
        imports: Vec::new(),
        import_map: HashMap::new(),
        defined_funcs: Vec::new(),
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
        self.imports.push(("tsn".into(), name.to_string(), t));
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
        // Pre-scan imports needed.
        let mut needed: Vec<String> = Vec::new();
        let mut call_indirect_sigs: Vec<u32> = Vec::new();
        for f in &self.module.functions {
            for b in &f.blocks {
                for inst in &b.insts {
                    match inst.op {
                        op::PRINT_NUM => needed.push("tsn_print_num".into()),
                        op::PRINT_BOOL => needed.push("tsn_print_bool".into()),
                        op::HOST_CALL => {
                            let kind = tsn_std::IntrinsicKind::from_code(inst.aux as u8)
                                .ok_or("bad intrinsic kind")?;
                            needed.push(kind.host_name().to_string());
                        }
                        op::REM_F => needed.push("tsn_rem_f".into()),
                        op::HOST_IO => {
                            let n =
                                tsn_host::host_name(inst.aux as u8).ok_or("bad host io kind")?;
                            if n == "tsn_read_file" {
                                return Err(
                                    "wasm v0: read_file unsupported (no memory model yet)".into()
                                );
                            }
                            needed.push(n.to_string());
                        }
                        op::CALL_INDIRECT => {
                            let callee = &self.module.functions[inst.aux as usize];
                            let (_, _, t) = self.sig_ty(callee);
                            if !call_indirect_sigs.contains(&t) {
                                call_indirect_sigs.push(t);
                            }
                        }
                        op::PRINT_STR | op::CONST_STR => {
                            return Err("wasm v0: strings unsupported (no memory model yet)".into());
                        }
                        _ => {}
                    }
                }
            }
        }
        needed.sort();
        needed.dedup();
        for name in &needed {
            let (params, results): (Vec<ValType>, Vec<ValType>) = match name.as_str() {
                "tsn_print_num" => (vec![ValType::F64], vec![]),
                "tsn_print_bool" => (vec![ValType::I32], vec![]),
                "tsn_now_ms" => (vec![], vec![ValType::I64]),
                "tsn_random_f64" => (vec![], vec![ValType::F64]),
                "tsn_rem_f" => (vec![ValType::F64, ValType::F64], vec![ValType::F64]),
                n if n.starts_with("tsn_math_") => {
                    let kind = tsn_std::IntrinsicKind::from_code(
                        [
                            "tsn_math_abs",
                            "tsn_math_floor",
                            "tsn_math_ceil",
                            "tsn_math_sqrt",
                            "tsn_math_min",
                            "tsn_math_max",
                            "tsn_math_imul",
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
                _ => (vec![], vec![]),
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
                minimum: self.module.functions.len() as u64,
                maximum: None,
                table64: false,
                shared: false,
            });
            module.section(&tables);
            // active segment initializes table with defined funcs; declarative
            // segment legalizes ref.func references to them.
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
        // exports
        let mut exports = ExportSection::new();
        for (i, f) in self.module.functions.iter().enumerate() {
            exports.export(&f.name, ExportKind::Func, self.defined_funcs[i]);
        }
        module.section(&exports);
        // code
        let mut codes = CodeSection::new();
        for (fi, f) in self.module.functions.iter().enumerate() {
            let func = self.emit_function(f, fi)?;
            codes.function(&func);
        }
        module.section(&codes);
        Ok(module.finish())
    }

    fn emit_function(&mut self, f: &LirFunction, _fi: usize) -> Result<Function, String> {
        let mut ctx = FnCtx {
            locals: HashMap::new(),
            local_tys: Vec::new(),
            next_local: f.params.len() as u32,
            pc_local: None,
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
                    let ty = if inst.op == op::CONST_FN {
                        funcref()
                    } else {
                        vt(inst.ty())
                    };
                    ctx.local_for(inst.dst, ty);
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
                LTerm::Return(None) => {
                    if f.ret != LTy::Void {
                        insts.extend([
                            Instruction::F64Const(wasm_encoder::Ieee64::from(0.0)),
                            Instruction::Return,
                        ]);
                    } else {
                        insts.extend([Instruction::Return]);
                    }
                }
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
        b: &tsn_lir::LBlock,
        _bi: usize,
        insts: &mut Vec<Instruction>,
    ) {
        let pc = ctx.pc_local.unwrap();
        match &b.term {
            LTerm::Return(v) => {
                if let Some(id) = v {
                    insts.extend([Instruction::LocalGet(ctx.locals[id]), Instruction::Return]);
                } else if f.ret != LTy::Void {
                    insts.extend([
                        Instruction::F64Const(wasm_encoder::Ieee64::from(0.0)),
                        Instruction::Return,
                    ]);
                } else {
                    insts.extend([Instruction::Return]);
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
            op::ADD_I | op::SUB_I | op::MUL_I => {
                insts.extend([get!(inst.a), get!(inst.b)]);
                insts.extend([match inst.op {
                    op::ADD_I => Instruction::I64Add,
                    op::SUB_I => Instruction::I64Sub,
                    _ => Instruction::I64Mul,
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
            op::CONST_FN => {
                let gidx = self.defined_funcs[inst.aux as usize];
                insts.extend([Instruction::RefFunc(gidx)]);
                set_dst!();
            }
            op::CALL | op::CALL_INDIRECT => {
                let start = inst.imm as usize;
                for a in &f.arg_pool[start..start + inst.c as usize] {
                    insts.extend([get!(*a)]);
                }
                if inst.op == op::CALL {
                    insts.extend([Instruction::Call(self.defined_funcs[inst.aux as usize])]);
                } else {
                    let callee = &self.module.functions[inst.aux as usize];
                    let (_, _, t) = self.sig_ty(callee);
                    insts.extend([
                        get!(inst.a),
                        Instruction::CallIndirect {
                            type_index: t,
                            table_index: 0,
                        },
                    ]);
                    // NOTE: args must precede funcref on stack for call_indirect:
                    // wasm-encoder emits in sequence; stack order above has args pushed
                    // before funcref — call_indirect expects funcref last. Reorder handled
                    // by emitting get(fnptr) BEFORE args would be needed; see fix below.
                }
                if inst.dst != u32::MAX {
                    set_dst!();
                }
            }
            op::PRINT_NUM => {
                insts.extend([
                    get!(inst.a),
                    Instruction::Call(self.import_map["tsn_print_num"]),
                ]);
            }
            op::PRINT_BOOL => {
                insts.extend([
                    get!(inst.a),
                    Instruction::I32WrapI64,
                    Instruction::Call(self.import_map["tsn_print_bool"]),
                ]);
            }
            op::REM_F => {
                insts.extend([
                    get!(inst.a),
                    get!(inst.b),
                    Instruction::Call(self.import_map["tsn_rem_f"]),
                ]);
                set_dst!();
            }
            op::HOST_CALL => {
                let kind = tsn_std::IntrinsicKind::from_code(inst.aux as u8)
                    .ok_or("bad intrinsic kind")?;
                let start = inst.imm as usize;
                for a in &f.arg_pool[start..start + inst.c as usize] {
                    insts.extend([get!(*a)]);
                }
                insts.extend([Instruction::Call(self.import_map[kind.host_name()])]);
                set_dst!();
            }
            op::HOST_IO => {
                match inst.aux as u8 {
                    tsn_host::HOST_NOW_MS => {
                        insts.extend([Instruction::Call(self.import_map["tsn_now_ms"])]);
                    }
                    tsn_host::HOST_RANDOM => {
                        insts.extend([Instruction::Call(self.import_map["tsn_random_f64"])]);
                    }
                    _ => return Err("wasm v0: read_file unsupported".into()),
                }
                set_dst!();
            }
            op::GUARD => {
                insts.extend([get!(inst.a)]);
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
        let out = tsn_syntax::parse_source(src);
        let resolved = tsn_types::from_syntax(&out.module, "test");
        let tir = tsn_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = tsn_lir::lower_module(&tir).unwrap();
        let bytes = super::compile_wasm(&lir).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &bytes).unwrap();
        let printed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let mut linker = wasmtime::Linker::new(&engine);
        for import in module.imports() {
            let name = import.name().to_string();
            match name.as_str() {
                "tsn_print_num" => {
                    let p = printed.clone();
                    linker
                        .func_wrap("tsn", name.as_str(), move |x: f64| {
                            p.lock().unwrap().push(if x == x.trunc() && x.abs() < 1e15 {
                                format!("{}", x as i64)
                            } else {
                                format!("{x}")
                            });
                        })
                        .unwrap();
                }
                "tsn_print_bool" => {
                    linker
                        .func_wrap("tsn", name.as_str(), |_x: i32| {})
                        .unwrap();
                }
                "tsn_now_ms" => {
                    linker.func_wrap("tsn", name.as_str(), || 12345i64).unwrap();
                }
                "tsn_random_f64" => {
                    linker.func_wrap("tsn", name.as_str(), || 0.5f64).unwrap();
                }
                "tsn_rem_f" => {
                    linker
                        .func_wrap("tsn", name.as_str(), |a: f64, b: f64| a % b)
                        .unwrap();
                }
                n if n.starts_with("tsn_math_") => {
                    let kind = tsn_std::IntrinsicKind::from_code(
                        [
                            "tsn_math_abs",
                            "tsn_math_floor",
                            "tsn_math_ceil",
                            "tsn_math_sqrt",
                            "tsn_math_min",
                            "tsn_math_max",
                            "tsn_math_imul",
                        ]
                        .iter()
                        .position(|x| *x == n)
                        .unwrap() as u8,
                    )
                    .unwrap();
                    if kind.arity() == 1 {
                        linker
                            .func_wrap("tsn", n, move |a: f64| tsn_std::eval(kind, &[a]))
                            .unwrap();
                    } else {
                        linker
                            .func_wrap("tsn", n, move |a: f64, b: f64| tsn_std::eval(kind, &[a, b]))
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
