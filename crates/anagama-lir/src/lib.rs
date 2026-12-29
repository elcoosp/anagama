//! `anagama-lir`: LIR model (32-byte instructions, block params), rooting-safe
//! emitter (ADR-20), TIR->LIR lowering, verifier, reference interpreter (ADR-11).

pub mod json;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::marker::PhantomData;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LTy {
    F64,
    I64,
    Ptr,
    Void,
}

impl LTy {
    pub fn code(&self) -> u8 {
        match self {
            LTy::F64 => 0,
            LTy::I64 => 1,
            LTy::Ptr => 2,
            LTy::Void => 3,
        }
    }
    pub fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            0 => LTy::F64,
            1 => LTy::I64,
            2 => LTy::Ptr,
            3 => LTy::Void,
            _ => return None,
        })
    }
}

/// Runtime sentinel for JS `undefined` in a `Ptr`-typed string slot.
/// Real string handles/pointers are positive and `null` is 0, so -1 is
/// unambiguous: STR_AT returns it out of range, and PRINT_STR, STR_EQ
/// and the typeof lowering recognize it.
pub const UNDEF_STR: i64 = -1;

pub mod op {
    pub const CONST_NUM: u8 = 1;
    pub const CONST_INT: u8 = 2;
    pub const CONST_STR: u8 = 3;
    pub const ADD_F: u8 = 10;
    pub const SUB_F: u8 = 11;
    pub const MUL_F: u8 = 12;
    pub const DIV_F: u8 = 13;
    pub const REM_F: u8 = 14;
    pub const CMP_F: u8 = 20;
    pub const CMP_I: u8 = 21;
    pub const ADD_I: u8 = 30;
    pub const SUB_I: u8 = 31;
    pub const MUL_I: u8 = 32;
    pub const AND_I: u8 = 33;
    pub const OR_I: u8 = 34;
    pub const XOR_I: u8 = 35;
    pub const SHL_I: u8 = 36;
    pub const SHR_I: u8 = 37;
    pub const USHR_I: u8 = 38;
    pub const NEG_F: u8 = 40;
    pub const NOT_I: u8 = 41;
    pub const TO_INT_F: u8 = 42;
    pub const TO_NUM_I: u8 = 43;
    pub const GUARD: u8 = 44;
    pub const COPY: u8 = 45;
    pub const LOAD_SLOT: u8 = 50;
    pub const STORE_SLOT: u8 = 51;
    pub const ALLOC_OBJ: u8 = 52;
    pub const ALLOC_ARR: u8 = 60;
    pub const LOAD_ARR: u8 = 61;
    pub const STORE_ARR: u8 = 62;
    pub const ARR_LEN: u8 = 63;
    /// UTF-16 code-unit length of a string (D9). Same operand/result
    /// shape as ARR_LEN but never reads the array length header: the
    /// byte-backed string representation cannot answer JS `.length`.
    /// Emitted only when the operand's TIR type is known to be Str.
    pub const STR_LEN: u8 = 64;
    pub const STR_CONCAT: u8 = 70;
    pub const STR_EQ: u8 = 71;
    pub const STR_CHAR_AT: u8 = 72;
    pub const STR_UPPER: u8 = 73;
    pub const STR_LOWER: u8 = 74;
    pub const STR_TRIM: u8 = 75;
    pub const STR_INCLUDES: u8 = 76;
    pub const STR_SLICE: u8 = 77;
    /// Integer -> decimal string (ANAGAMA int-to-string; INT_TO_STR result is a Str ptr).
    pub const INT_TO_STR: u8 = 78;
    /// Number -> decimal string (JS Number::toString as spec'd by
    /// Value::to_display: integral |n|<1e15 plain, else Display).
    pub const NUM_TO_STR: u8 = 79;
    /// Bool (i64 0/1) -> "true"/"false" string ptr (String(bool)).
    pub const BOOL_TO_STR: u8 = 83;
    /// f64 pow (host/libm on CG tiers).
    pub const POW_F: u8 = 84;
    /// typeof of a checked-get result: a=flag, b=elem-kind code -> Str ptr.
    pub const TYPEOF_ARRIDX: u8 = 85;
    /// Print a PhiBool merge result: a=flag provenance, b=elem f64.
    pub const PRINT_PHIBOOL: u8 = 86;
    pub const CALL: u8 = 80;
    /// Indirect call through a runtime function pointer value (`a`);
    /// `aux` names the callee whose signature/param types the backend
    /// uses for the call ABI (callers keep the runtime target
    /// statically tracked to that signature).
    pub const CALL_INDIRECT: u8 = 81;
    pub const CONST_FN: u8 = 82;
    pub const PRINT_NUM: u8 = 90;
    pub const PRINT_STR: u8 = 91;
    pub const PRINT_BOOL: u8 = 92;
    pub const PRINT_OBJ: u8 = 93;
    /// Print an array (aux = element-kind code: 0 num, 1 bool, 2 str, 3 obj).
    pub const PRINT_ARR: u8 = 94;
    pub const JSON_PARSE: u8 = 100;
    /// Serialize a flat static-shape object (aux = shape idx) to a
    /// JSON string value (Batch FC). Field kinds come from the
    /// module shape table; Void fields are omitted, nested values
    /// are flattened by the caller-side lowering rules.
    pub const JSON_STRINGIFY_OBJ: u8 = 104;
    /// JSON-escape a string value (returns the quoted string).
    pub const JSON_ESCAPE_STR: u8 = 105;
    /// Load a module global by packed (module_id<<16 | index) aux;
    /// ty is the global's kind. Zero-initialized (Batch FI).
    pub const LOAD_GLOBAL: u8 = 106;
    /// Store a module global by packed aux; a = value SSA.
    pub const STORE_GLOBAL: u8 = 107;
    pub const JSON_DECODE_INTO: u8 = 101;
    pub const HOST_CALL: u8 = 102;
    pub const HOST_IO: u8 = 103;
    pub const NOP: u8 = 110;
    /// String search (Batch ON): a=recv, b=needle, c=position i64
    /// (i64::MAX = omitted-end sentinel, clamped host-side).
    /// index_of/last_index_of return a byte index or -1;
    /// starts/ends_with return 0/1.
    pub const STR_INDEX_OF: u8 = 111;
    pub const STR_LAST_INDEX_OF: u8 = 112;
    pub const STR_STARTS_WITH: u8 = 113;
    pub const STR_ENDS_WITH: u8 = 114;
    /// Batch OU: Str -> F64 parse. a=string, b=radix i64,
    /// c=mode i64 (0 ToNumber, 1 parseFloat, 2 parseInt).
    pub const PARSE_NUM: u8 = 115;
    /// Batch OW/PV4: char code at index. aux 0 = legacy char-indexed
    /// code point (relational compare); 1 = charCodeAt UTF-16 code
    /// unit; 2 = codePointAt (code-unit index, pair combined). OOB NaN.
    pub const STR_CHAR_CODE: u8 = 116;
    /// Batch OW: string repeat (negative/NaN -> 0 reps,
    /// non-finite or >1e6 clamps to empty on compiled tiers;
    /// D0 RangeError is the recorded divergence).
    pub const STR_REPEAT: u8 = 117;
    /// Batch PA: pad string to a target char length.
    /// a=str, b=target i64, c=pad str, aux 0 start / 1 end.
    pub const STR_PAD: u8 = 118;
    /// Batch PF: charAt (a=str, b=idx i64 -> char Str or "").
    pub const STR_CHAR: u8 = 119;
    /// Batch PH: trimStart / trimEnd (Ptr -> Ptr).
    pub const STR_TRIM_START: u8 = 120;
    pub const STR_TRIM_END: u8 = 121;
    /// Batch PI: string-pattern replace. a=recv, b=needle,
    /// c=replacement, aux 0 first / 1 global.
    pub const STR_REPLACE: u8 = 122;
    /// Batch PO: substring/substr. a=str, b=start i64,
    /// c=end-or-length i64, aux 0 substring / 1 substr.
    pub const STR_SUBSTRING: u8 = 123;
    /// Batch PO: at() (negative from end; OOB -> "undefined").
    pub const STR_AT: u8 = 124;
    /// Batch PO2: string split. a=str, b=sep, c=limit i64
    /// (i64::MAX = omitted).
    pub const STR_SPLIT: u8 = 125;
    /// Batch PAA: sealed array search. a=arr, b=needle (raw slot
    /// bits), c=fromIndex i64, aux = PRINT_ARR chain code.
    pub const ARR_INDEX_OF: u8 = 126;
    /// Batch PAA: sealed array includes (SameValueZero).
    pub const ARR_INCLUDES: u8 = 127;
    /// Batch PAA: sealed array join. a=arr, b=sep ptr,
    /// c=unused 0, aux = PRINT_ARR chain code.
    pub const ARR_JOIN: u8 = 128;
    /// RegExp subset host call (PAH52): imm = arg_pool start,
    /// c = arg count, aux selects the operation (0 test, 1 exec,
    /// 2 match, 3 search, 4 split, 5 replace, 6 replaceAll).
    /// Pool args are [pattern, flags, subject(, replacement|limit)].
    pub const REGEX_OP: u8 = 129;
    /// PAH56: reinterpret an 8-byte value between F64 and I64 without
    /// numeric conversion. The destination type (`inst.ty()`) selects the
    /// direction; the raw bits are unchanged.
    pub const BITCAST: u8 = 130;
    /// PAH62: dynamic `typeof` on a NaN-boxed value (a = raw bits, dst Ptr).
    pub const TYPEOF_DYN: u8 = 131;
    /// PAH62: strict equality on two NaN-boxed values (dst I64 bool).
    pub const EQ_DYN: u8 = 132;
    /// PAH62: SameValue on two NaN-boxed values (dst I64 bool).
    pub const SAME_VALUE_DYN: u8 = 133;
    /// PAH62: array element read on a NaN-boxed value (a = raw bits,
    /// b = canonical I64 index, dst F64 raw element bits).
    pub const DYN_INDEX: u8 = 134;
    /// Release an array allocation (a = array pointer). Emitted before
    /// every D1 function return for its per-call locals frame; other
    /// arrays live for the process lifetime under the bump-only model.
    pub const FREE_ARR: u8 = 135;
    pub const PRINT_DYN: u8 = 136;
}

/// PAH62: the runtime kind decoded from a NaN-boxed dynamic slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynKind {
    Num,
    Str,
    Arr,
    Obj,
    Bool,
    Null,
    Undef,
}

/// PAH62: classify a raw dynamic-slot word. Undefined is the PAH56 marker
/// or the Ptr sentinel; the tag prefixes are disjoint from canonical NaN.
pub fn dyn_kind(bits: i64) -> DynKind {
    let u = bits as u64;
    if u == anagama_tir::UNDEF_MARKER_BITS || bits == UNDEF_STR {
        return DynKind::Undef;
    }
    match u & anagama_tir::DYN_TAG_MASK {
        anagama_tir::DYN_TAG_STR => DynKind::Str,
        anagama_tir::DYN_TAG_ARR => DynKind::Arr,
        anagama_tir::DYN_TAG_OBJ => DynKind::Obj,
        anagama_tir::DYN_TAG_BOOL => DynKind::Bool,
        anagama_tir::DYN_TAG_NULL => DynKind::Null,
        _ => DynKind::Num,
    }
}

/// PAH62: the 48-bit payload of a tagged dynamic word (the heap/ptr or bool
/// bit; undefined for untagged numbers).
pub fn dyn_tag_payload(bits: i64) -> u64 {
    (bits as u64) & anagama_tir::DYN_PAYLOAD_MASK
}

/// PAH62: box a pointer/bool payload with a kind tag, or a null tag.
pub fn dyn_box(tag: u64, payload: u64) -> i64 {
    (tag | (payload & anagama_tir::DYN_PAYLOAD_MASK)) as i64
}

/// PAH62: tag a string pointer as a dynamic string value.
pub fn dyn_box_str(ptr: i64) -> i64 {
    dyn_box(anagama_tir::DYN_TAG_STR, ptr as u64)
}

/// PAH62: the undefined marker raw bits (a reserved NaN payload).
pub fn dyn_undef_bits() -> i64 {
    anagama_tir::UNDEF_MARKER_BITS as i64
}

/// The shared JS-regex engine (canonical in `anagama-interp`) so the
/// LIR reference VM and the compiled-tier hosts run identical
/// pattern translation and matching.
pub mod regex_engine {
    pub use anagama_interp::regex::*;
}

/// RefVm global store (Batch FI): (module_id, index) -> bits.
/// Process-global like the clif host store; module ids are unique
/// per lower_dyn_to_lir call so parallel tests cannot collide.
pub static GLOBAL_STORE: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(u32, u32), i64>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Synthetic function-pointer values in the reference interpreter:
/// fnptr(idx) = FNPTR_BASE + idx. Real backends use native addresses.
pub const FNPTR_BASE: i64 = 1_000_000_000;

/// Fixed 32-byte LIR instruction (ADR-11). Field order avoids padding.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Inst {
    pub dst: u32,
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub imm: i64,
    pub aux: u32,
    pub op: u8,
    pub ty: u8,
    pub pad: [u8; 2],
}

pub const NO_DST: u32 = u32::MAX;

impl Inst {
    #[allow(clippy::too_many_arguments)]
    pub fn new(op: u8, ty: LTy, dst: u32, a: u32, b: u32, c: u32, imm: i64, aux: u32) -> Self {
        Self {
            dst,
            a,
            b,
            c,
            imm,
            aux,
            op,
            ty: ty.code(),
            pad: [0; 2],
        }
    }
    pub fn ty(&self) -> LTy {
        LTy::from_code(self.ty).unwrap_or(LTy::Void)
    }
}

const _: () = assert!(
    std::mem::size_of::<Inst>() == 32,
    "LIR inst must be 32 bytes"
);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LTerm {
    Return(Option<u32>),
    Branch {
        block: usize,
        args: Vec<u32>,
    },
    CondBranch {
        cond: u32,
        then_block: usize,
        then_args: Vec<u32>,
        else_block: usize,
        else_args: Vec<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LBlock {
    pub param_tys: Vec<LTy>,
    pub param_ids: Vec<u32>,
    pub insts: Vec<Inst>,
    pub term: LTerm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LShape {
    pub name: String,
    pub fields: Vec<(String, LTy)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LirFunction {
    pub name: String,
    pub params: Vec<LTy>,
    pub ret: LTy,
    pub blocks: Vec<LBlock>,
    pub consts: Vec<f64>,
    pub strings: Vec<String>,
    pub arg_pool: Vec<u32>,
    pub value_count: u32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LirModule {
    pub shapes: Vec<LShape>,
    pub functions: Vec<LirFunction>,
}

impl LirModule {
    pub fn function(&self, name: &str) -> Option<&LirFunction> {
        self.functions.iter().find(|f| f.name == name)
    }
    pub fn to_text(&self) -> String {
        let mut s = String::from("lir v0 (32B insts)\n");
        for (i, sh) in self.shapes.iter().enumerate() {
            s.push_str(&format!("shape {i} {} {sh:?}\n", sh.name));
        }
        for f in &self.functions {
            s.push_str(&format!(
                "fn {}({:?}) -> {:?} consts={:?} strings={:?}\n",
                f.name, f.params, f.ret, f.consts, f.strings
            ));
            for (bi, b) in f.blocks.iter().enumerate() {
                s.push_str(&format!(
                    "  bb{bi}({:?} ids={:?}):\n",
                    b.param_tys, b.param_ids
                ));
                for inst in &b.insts {
                    s.push_str(&format!(
                        "    dst={} op={} ty={:?} a={} b={} c={} imm={} aux={}\n",
                        inst.dst,
                        inst.op,
                        inst.ty(),
                        inst.a,
                        inst.b,
                        inst.c,
                        inst.imm,
                        inst.aux
                    ));
                }
                s.push_str(&format!("    {:?}\n", b.term));
            }
        }
        s
    }
}

/// ADR-20 rooting-safe emitter values: `Managed` borrows the emitter and is
/// not `Clone`; collecting emissions take `&mut self`. `Plain` is a freely
/// copyable scalar handle obtained by consuming a `Managed`.
#[derive(Debug)]
pub struct Managed<'e> {
    id: u32,
    _e: PhantomData<&'e mut ()>,
}
impl<'e> Managed<'e> {
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn plain(self) -> Plain {
        Plain(self.id)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plain(pub u32);

pub struct LirEmitter {
    pub blocks: Vec<LBlock>,
    pub cur: usize,
    pub consts: Vec<f64>,
    pub strings: Vec<String>,
    pub arg_pool: Vec<u32>,
    next_id: u32,
    fn_index: HashMap<String, u32>,
}

impl LirEmitter {
    pub fn new(param_count: u32) -> Self {
        Self {
            blocks: vec![LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: vec![],
                term: LTerm::Return(None),
            }],
            cur: 0,
            consts: Vec::new(),
            strings: Vec::new(),
            arg_pool: Vec::new(),
            next_id: param_count,
            fn_index: HashMap::new(),
        }
    }
    pub fn set_fn_index(&mut self, m: HashMap<String, u32>) {
        self.fn_index = m;
    }
    pub fn fn_index(&self, name: &str) -> Option<u32> {
        self.fn_index.get(name).copied()
    }
    pub fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    pub fn value_count(&self) -> u32 {
        self.next_id
    }
    pub fn new_block(&mut self, tys: Vec<LTy>) -> (usize, Vec<Plain>) {
        let mut ids = Vec::new();
        for _ in &tys {
            ids.push(self.alloc_id());
        }
        self.blocks.push(LBlock {
            param_tys: tys,
            param_ids: ids.clone(),
            insts: vec![],
            term: LTerm::Return(None),
        });
        (self.blocks.len() - 1, ids.into_iter().map(Plain).collect())
    }
    pub fn const_num(&mut self, v: f64) -> Managed<'_> {
        let idx = self.consts.len() as i64;
        self.consts.push(v);
        let dst = self.alloc_id();
        self.blocks[self.cur]
            .insts
            .push(Inst::new(op::CONST_NUM, LTy::F64, dst, 0, 0, 0, idx, 0));
        Managed {
            id: dst,
            _e: PhantomData,
        }
    }
    pub fn const_int(&mut self, v: i64) -> Managed<'_> {
        let dst = self.alloc_id();
        self.blocks[self.cur]
            .insts
            .push(Inst::new(op::CONST_INT, LTy::I64, dst, 0, 0, 0, v, 0));
        Managed {
            id: dst,
            _e: PhantomData,
        }
    }
    pub fn emit(&mut self, inst: Inst) -> Managed<'_> {
        let id = inst.dst;
        self.blocks[self.cur].insts.push(inst);
        Managed {
            id,
            _e: PhantomData,
        }
    }
}

/// TIR -> LIR lowering (through LIR only, ADR-11: never TIR->Cranelift directly).
pub fn lower_module(m: &anagama_tir::Module) -> Result<LirModule, Vec<String>> {
    let mut errors = Vec::new();
    let fn_index: HashMap<String, u32> = m
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name.clone(), i as u32))
        .collect();
    let shapes: Vec<LShape> = m
        .shapes
        .iter()
        .map(|s| LShape {
            name: s.name.clone(),
            fields: s
                .fields
                .iter()
                .map(|(n, t)| (n.clone(), map_ty(t)))
                .collect(),
        })
        .collect();
    let mut functions = Vec::new();
    for f in &m.functions {
        if f.rest.is_some() {
            errors.push(format!(
                "{}: rest parameters are T0-only (run --tier t0; D0 for dynamic tiers)",
                f.name
            ));
            continue;
        }
        match lower_function(m, f, &fn_index) {
            Ok(lf) => functions.push(lf),
            Err(e) => errors.push(format!("{}: {e}", f.name)),
        }
    }
    if errors.is_empty() {
        Ok(LirModule { shapes, functions })
    } else {
        Err(errors)
    }
}

pub fn map_ty(t: &anagama_tir::Ty) -> LTy {
    // Stratum-M ABI authority lives in anagama-repr (ADR-29); LIR consumes it.
    match anagama_repr::abi_of(t) {
        anagama_repr::Abi::F64 | anagama_repr::Abi::Boxed => LTy::F64,
        anagama_repr::Abi::I64 => LTy::I64,
        anagama_repr::Abi::Ptr => LTy::Ptr,
        anagama_repr::Abi::Void => LTy::Void,
    }
}

/// Element-type chain for an array type: [elem, elem-of-elem, ...] as LIR
/// types. E.g. Arr(Arr(Obj)) -> [Ptr, Ptr]; Arr(Num) -> [F64].
/// Batch PW: canonical array-index-first field ordering —
/// duplicate of anagama-lower-dyn's ordered_field_indices (that
/// crate depends on this one, so it cannot be imported here).
fn ordered_field_indices_lir(names: &[String]) -> Vec<usize> {
    fn canon(s: &str) -> Option<u64> {
        if s.is_empty()
            || (s.len() > 1 && s.starts_with('0'))
            || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        s.parse::<u64>().ok().filter(|n| *n < 4_294_967_295)
    }
    let mut idx: Vec<usize> = (0..names.len()).collect();
    idx.sort_by_key(|&i| canon(&names[i]).map(|n| (0, n)).unwrap_or((1, 0)));
    idx
}

/// Batch PAA: PRINT_ARR kind-chain code for an Arr-typed SSA
/// (3 bits/level element kind; extracted mirror of the Print
/// arm's local chain_code so search/join conversion can share it).
fn arr_chain_code(ty: &anagama_tir::Ty) -> Option<u32> {
    fn digit(ty: &anagama_tir::Ty) -> Option<u32> {
        match ty {
            anagama_tir::Ty::Num | anagama_tir::Ty::Any => Some(0),
            anagama_tir::Ty::Bool => Some(1),
            anagama_tir::Ty::Str => Some(2),
            anagama_tir::Ty::Obj(_) => Some(3),
            anagama_tir::Ty::Arr(_) => Some(4),
            _ => None,
        }
    }
    fn chain(ty: &anagama_tir::Ty, depth: u32) -> Option<u32> {
        if depth > 10 {
            return None;
        }
        match ty {
            anagama_tir::Ty::Arr(elem) => {
                let rest = if matches!(&**elem, anagama_tir::Ty::Arr(_)) {
                    chain(elem, depth + 1)?
                } else {
                    0
                };
                Some(digit(elem)? | (rest << 3))
            }
            _ => None,
        }
    }
    chain(ty, 0)
}

fn ty_chain(t: &anagama_tir::Ty) -> Vec<LTy> {
    let mut v = Vec::new();
    let mut cur = t;
    while let anagama_tir::Ty::Arr(elem) = cur {
        v.push(map_ty(elem));
        cur = elem;
    }
    v
}

fn lower_function(
    m: &anagama_tir::Module,
    f: &anagama_tir::Function,
    fn_index: &HashMap<String, u32>,
) -> Result<LirFunction, String> {
    // PAH62: mixed scalar unions now cross call/return boundaries in their
    // NaN-tagged dynamic representation; homogeneous object unions and the
    // existing untagged scalar families remain supported. A union with
    // T0-only members (Map/Set/Iter/Fn) still has no LIR representation.
    for (_, t) in f
        .params
        .iter()
        .chain(std::iter::once(&("ret".into(), f.ret.clone())))
    {
        if let anagama_tir::Ty::Union(u) = t {
            let all_obj = u.iter().all(|x| matches!(x, anagama_tir::Ty::Obj(_)));
            let num_void = u.contains(&anagama_tir::Ty::Void)
                && u.iter()
                    .all(|x| matches!(x, anagama_tir::Ty::Num | anagama_tir::Ty::Void));
            let str_void = u.contains(&anagama_tir::Ty::Void)
                && u.iter()
                    .all(|x| matches!(x, anagama_tir::Ty::Str | anagama_tir::Ty::Void));
            let tagged = !num_void
                && !str_void
                && u.iter().all(|x| {
                    matches!(
                        x,
                        anagama_tir::Ty::Num
                            | anagama_tir::Ty::Str
                            | anagama_tir::Ty::Bool
                            | anagama_tir::Ty::Null
                            | anagama_tir::Ty::Void
                            | anagama_tir::Ty::Obj(_)
                            | anagama_tir::Ty::Arr(_)
                    )
                });
            if !all_obj && !tagged {
                return Err("scalar union unsupported in LIR M1 subset".into());
            }
        }
    }
    let mut em = LirEmitter::new(f.params.len() as u32);
    em.set_fn_index(fn_index.clone());
    let mut idmap: HashMap<u32, u32> = HashMap::new();
    let mut tymap: HashMap<u32, LTy> = HashMap::new();
    // Element-type chain per array lid ([elem, elem-of-elem, ...]),
    // recorded at ArrayNew/params/returns/fields so ArrayGet can emit
    // correctly-typed LOAD_ARR at any nesting depth (Ptr for
    // object/string elements, F64 for numeric). Arrays arriving via
    // untyped slots have no entry and default to F64.
    let mut arr_chains: HashMap<u32, Vec<LTy>> = HashMap::new();
    // TIR type per value lid (parallel to tymap's LTy): PRINT lowering
    // needs Str-vs-Obj discrimination that LTy::Ptr conflates. Seeded at
    // params/block-params and at producing ops in lower_inst.
    let mut tir_ty: HashMap<u32, anagama_tir::Ty> = HashMap::new();
    for (i, (_, t)) in f.params.iter().enumerate() {
        idmap.insert(i as u32, i as u32);
        tymap.insert(i as u32, map_ty(t));
        tir_ty.insert(i as u32, t.clone());
        if let anagama_tir::Ty::Arr(_) = t {
            arr_chains.insert(i as u32, ty_chain(t));
        }
    }
    let map_id = |em: &mut LirEmitter, idmap: &mut HashMap<u32, u32>, tir_id: u32| -> u32 {
        if let Some(v) = idmap.get(&tir_id) {
            return *v;
        }
        let v = em.alloc_id();
        idmap.insert(tir_id, v);
        v
    };
    let mut blocks: Vec<LBlock> = Vec::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi == 0 {
            em.blocks[0].param_tys = vec![];
            em.blocks[0].param_ids = vec![];
        } else {
            em.new_block(b.params.iter().map(map_ty).collect());
        }
        em.cur = bi;
        for (tid, ty) in b.param_ids.iter().zip(b.params.iter()) {
            // new_block already allocated ids in order for bi>0
            let lid = if bi == 0 {
                map_id(&mut em, &mut idmap, *tid)
            } else {
                em.blocks[bi].param_ids[b.param_ids.iter().position(|x| x == tid).unwrap()]
            };
            idmap.insert(*tid, lid);
            tymap.insert(lid, map_ty(ty));
            tir_ty.insert(lid, ty.clone());
            if let anagama_tir::Ty::Arr(_) = ty {
                arr_chains.insert(lid, ty_chain(ty));
            }
        }
        for inst in &b.insts {
            lower_inst(
                &mut em,
                m,
                inst,
                &mut idmap,
                &mut tymap,
                &mut arr_chains,
                &mut tir_ty,
            )?;
        }
        // terminator
        let term = match &b.term {
            anagama_tir::Terminator::Return(v) => LTerm::Return(v.map(|tid| idmap[&tid])),
            anagama_tir::Terminator::Branch(t) => LTerm::Branch {
                block: t.block,
                args: t.args.iter().map(|tid| idmap[tid]).collect(),
            },
            anagama_tir::Terminator::CondBranch { cond, then, els } => LTerm::CondBranch {
                cond: idmap[cond],
                then_block: then.block,
                then_args: then.args.iter().map(|tid| idmap[tid]).collect(),
                else_block: els.block,
                else_args: els.args.iter().map(|tid| idmap[tid]).collect(),
            },
            anagama_tir::Terminator::Throw(_)
            | anagama_tir::Terminator::JumpFinally { .. }
            | anagama_tir::Terminator::EndFinally { .. } => {
                return Err(
                    "try/catch/finally and throw are T0-only (run --tier t0; D0 for dynamic tiers)"
                        .into(),
                );
            }
        };
        em.blocks[bi].term = term;
        blocks = em.blocks.clone();
    }
    Ok(LirFunction {
        name: f.name.clone(),
        params: f.params.iter().map(|(_, t)| map_ty(t)).collect(),
        ret: map_ty(&f.ret),
        blocks,
        value_count: em.value_count(),
        consts: std::mem::take(&mut em.consts),
        strings: std::mem::take(&mut em.strings),
        arg_pool: std::mem::take(&mut em.arg_pool),
    })
}

/// D8: convert an F64 element index to a canonical I64 index.
///
/// `TO_INT_F` truncates and saturates, so a non-canonical key would alias
/// an element (`1.9` and `NaN` both reach element 1/0). Compare the
/// converted index with its F64 round-trip and OR a poison mask (-1) into
/// it: the existing unsigned bounds guard then rejects it branchlessly
/// (reads yield the OOB sentinel, stores hit the D6 out-of-bounds path).
fn canon_index(em: &mut LirEmitter, x: u32, dst: u32) {
    let dst = if dst == NO_DST { em.alloc_id() } else { dst };
    let ti = em.alloc_id();
    em.emit(Inst::new(op::TO_INT_F, LTy::I64, ti, x, 0, 0, 0, 0));
    let back = em.alloc_id();
    em.emit(Inst::new(op::TO_NUM_I, LTy::F64, back, ti, 0, 0, 0, 0));
    let eq = em.alloc_id();
    em.emit(Inst::new(op::CMP_F, LTy::I64, eq, back, x, 0, 0, 0));
    let one = em.const_int(1).plain().0;
    let mask = em.alloc_id();
    em.emit(Inst::new(op::SUB_I, LTy::I64, mask, eq, one, 0, 0, 0));
    em.emit(Inst::new(op::OR_I, LTy::I64, dst, ti, mask, 0, 0, 0));
}

/// PAH62: reinterpret an F64 SSA word as I64 bits for a tag/inspection op.
fn word64(em: &mut LirEmitter, tymap: &HashMap<u32, LTy>, id: u32) -> u32 {
    if tymap.get(&id) == Some(&LTy::F64) {
        let d = em.alloc_id();
        em.emit(Inst::new(op::COPY, LTy::I64, d, id, 0, 0, 0, 0));
        d
    } else {
        id
    }
}

fn lower_inst(
    em: &mut LirEmitter,
    m: &anagama_tir::Module,
    inst: &anagama_tir::Inst,
    idmap: &mut HashMap<u32, u32>,
    tymap: &mut HashMap<u32, LTy>,
    arr_chains: &mut HashMap<u32, Vec<LTy>>,
    tir_ty: &mut HashMap<u32, anagama_tir::Ty>,
) -> Result<(), String> {
    let dst_lid = |em: &mut LirEmitter,
                   idmap: &mut HashMap<u32, u32>,
                   tymap: &mut HashMap<u32, LTy>,
                   ty: LTy|
     -> u32 {
        let d = match inst.dst {
            Some(tid) => {
                if let Some(v) = idmap.get(&tid) {
                    *v
                } else {
                    let v = em.alloc_id();
                    idmap.insert(tid, v);
                    v
                }
            }
            None => NO_DST,
        };
        if d != NO_DST {
            tymap.insert(d, ty);
        }
        d
    };
    let a = |idmap: &HashMap<u32, u32>, t: u32| idmap[&t];
    use anagama_tir::Op as T;
    match &inst.op {
        T::ConstNull => {
            let managed = em.const_int(0);
            if let Some(tid) = inst.dst {
                idmap.insert(tid, managed.id());
                tymap.insert(managed.id(), LTy::Ptr);
                tir_ty.insert(managed.id(), anagama_tir::Ty::Null);
            }
        }
        T::ConstUndef => {
            // Ptr-typed sentinel (not a string handle): print, STR_EQ and
            // typeof treat it as the real undefined value.
            let managed = em.const_int(UNDEF_STR);
            if let Some(tid) = inst.dst {
                idmap.insert(tid, managed.id());
                tymap.insert(managed.id(), LTy::Ptr);
                tir_ty.insert(managed.id(), anagama_tir::Ty::Void);
            }
        }
        T::ConstNum(n) => {
            let managed = em.const_num(*n);
            if let Some(tid) = inst.dst {
                idmap.insert(tid, managed.id());
                tymap.insert(managed.id(), LTy::F64);
                tir_ty.insert(managed.id(), anagama_tir::Ty::Num);
            }
        }
        T::ConstBool(b) => {
            let managed = em.const_int(if *b { 1 } else { 0 });
            if let Some(tid) = inst.dst {
                idmap.insert(tid, managed.id());
                tymap.insert(managed.id(), LTy::I64);
                tir_ty.insert(managed.id(), anagama_tir::Ty::Bool);
            }
        }
        T::ConstStr(s) => {
            if !em.strings.iter().any(|x| x == s) {
                em.strings.push(s.clone());
            }
            let idx = em.strings.iter().position(|x| x == s).unwrap() as u32;
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Str);
            }
            em.emit(Inst::new(op::CONST_STR, LTy::Ptr, d, 0, 0, 0, 0, idx));
        }
        T::BinOp(bop, x, y) => {
            use anagama_tir::BinOp as B;
            let (lx, ly) = (a(idmap, *x), a(idmap, *y));
            let xt = tymap.get(&lx).copied().unwrap_or(LTy::F64);
            let d = dst_lid(em, idmap, tymap, xt);
            if d != NO_DST
                && (tir_ty.get(&lx) == Some(&anagama_tir::Ty::Str)
                    || tir_ty.get(&ly) == Some(&anagama_tir::Ty::Str))
            {
                tir_ty.insert(d, anagama_tir::Ty::Str);
            }
            let opcode = match (bop, xt) {
                (B::Add, LTy::F64) => op::ADD_F,
                (B::Sub, LTy::F64) => op::SUB_F,
                (B::Mul, LTy::F64) => op::MUL_F,
                (B::Div, LTy::F64) => op::DIV_F,
                (B::Rem, LTy::F64) => op::REM_F,
                (B::Pow, LTy::F64) => op::POW_F,
                (B::Add, _) => op::ADD_I,
                (B::Sub, _) => op::SUB_I,
                (B::Mul, _) => op::MUL_I,
                (B::BitOr, _) => op::OR_I,
                (B::BitAnd, _) => op::AND_I,
                (B::BitXor, _) => op::XOR_I,
                (B::Shl, _) => op::SHL_I,
                (B::Shr, _) => op::SHR_I,
                (B::UShr, _) => op::USHR_I,
                (B::Div, _) => op::DIV_F,
                (B::Rem, _) => op::REM_F,
                (B::Pow, _) => op::POW_F,
            };
            // JS bitwise/shift semantics (Batch EL): operands are
            // ToInt32'd (ToUint32 for >>>), results are int32.
            // i64-domain ops alone mis-handle negatives and overflow
            // (-1 >>> 33 printed 2^63 instead of 2147483647).
            let bitwise = matches!(
                bop,
                B::BitOr | B::BitAnd | B::BitXor | B::Shl | B::Shr | B::UShr
            );
            let (lx, ly) = if bitwise {
                // f64 -> i64 truncation first when needed.
                let to_i = |em: &mut LirEmitter, v: u32, ty: LTy| -> u32 {
                    if ty == LTy::F64 {
                        // Batch PAH3 (sealed sweep D4): JS ToInt32 maps
                        // non-finite to 0, but saturating TO_INT_F maps
                        // +Inf to i64::MAX (low 32 bits = -1). Fold
                        // `v*0 + v`: the identity for finite v, NaN for
                        // ±Inf/NaN, which TO_INT_F turns into 0.
                        let zero = em.const_num(0.0).plain().0;
                        let prod = em.alloc_id();
                        em.emit(Inst::new(op::MUL_F, LTy::F64, prod, v, zero, 0, 0, 0));
                        let fin = em.alloc_id();
                        em.emit(Inst::new(op::ADD_F, LTy::F64, fin, prod, v, 0, 0, 0));
                        let d = em.alloc_id();
                        em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, fin, 0, 0, 0, 0));
                        d
                    } else {
                        v
                    }
                };
                let yt = tymap.get(&ly).copied().unwrap_or(LTy::F64);
                let x0 = to_i(em, lx, xt);
                let y0 = to_i(em, ly, yt);
                // wrap32: sign-extend low 32 (x<<32; x>>32 arithmetic).
                let wrap32 = |em: &mut LirEmitter, v: u32| -> u32 {
                    let c32 = em.const_int(32).plain().0;
                    let sh = em.alloc_id();
                    em.emit(Inst::new(op::SHL_I, LTy::I64, sh, v, c32, 0, 0, 0));
                    let r = em.alloc_id();
                    em.emit(Inst::new(op::SHR_I, LTy::I64, r, sh, c32, 0, 0, 0));
                    r
                };
                // zext32: zero-extend low 32 (for >>> left operand).
                let zext32 = |em: &mut LirEmitter, v: u32| -> u32 {
                    let c32 = em.const_int(32).plain().0;
                    let sh = em.alloc_id();
                    em.emit(Inst::new(op::SHL_I, LTy::I64, sh, v, c32, 0, 0, 0));
                    let r = em.alloc_id();
                    em.emit(Inst::new(op::USHR_I, LTy::I64, r, sh, c32, 0, 0, 0));
                    r
                };
                let x32 = if matches!(bop, B::UShr) {
                    zext32(em, x0)
                } else {
                    wrap32(em, x0)
                };
                let y32 = wrap32(em, y0);
                (x32, y32)
            } else {
                (lx, ly)
            };
            // JS shift counts mask &31 (HW masks &63 — normalize here).
            let (lx, ly) = if matches!(bop, B::Shl | B::Shr | B::UShr) {
                let cid = em.const_int(31).plain().0;
                let masked = em.alloc_id();
                em.emit(Inst::new(op::AND_I, LTy::I64, masked, ly, cid, 0, 0, 0));
                (lx, masked)
            } else {
                (lx, ly)
            };
            let rty = if matches!(
                bop,
                B::BitOr | B::BitAnd | B::BitXor | B::Shl | B::Shr | B::UShr
            ) {
                LTy::I64
            } else {
                xt
            };
            if rty != xt && inst.dst.is_some() {
                tymap.insert(d, rty);
            }
            if rty == LTy::I64
                && matches!(
                    bop,
                    B::BitOr | B::BitAnd | B::BitXor | B::Shl | B::Shr | B::UShr
                )
            {
                // JS bitwise/shift results are numbers (f64): convert back so
                // downstream arithmetic/returns see F64 (found by test262 skeleton).
                let tmp = em.alloc_id();
                em.emit(Inst::new(opcode, LTy::I64, tmp, lx, ly, 0, 0, 0));
                // Shl/Shr/Bit* results must be int32 again (1<<31 is
                // -2147483648 in JS); >>> already yields uint32.
                let tmp = if matches!(bop, B::UShr) {
                    tmp
                } else {
                    let c32 = em.const_int(32).plain().0;
                    let sh = em.alloc_id();
                    em.emit(Inst::new(op::SHL_I, LTy::I64, sh, tmp, c32, 0, 0, 0));
                    let w = em.alloc_id();
                    em.emit(Inst::new(op::SHR_I, LTy::I64, w, sh, c32, 0, 0, 0));
                    w
                };
                em.emit(Inst::new(op::TO_NUM_I, LTy::F64, d, tmp, 0, 0, 0, 0));
                if inst.dst.is_some() {
                    tymap.insert(d, LTy::F64);
                }
            } else {
                em.emit(Inst::new(opcode, rty, d, lx, ly, 0, 0, 0));
            }
        }
        T::Cmp(cop, x, y) => {
            let (lx, ly) = (a(idmap, *x), a(idmap, *y));
            let xt = tymap.get(&lx).copied().unwrap_or(LTy::F64);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            let opcode = if xt == LTy::I64 { op::CMP_I } else { op::CMP_F };
            em.emit(Inst::new(opcode, LTy::I64, d, lx, ly, 0, 0, cop_code(cop)));
        }
        T::Neg(x) => {
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(op::NEG_F, LTy::F64, d, lx, 0, 0, 0, 0));
        }
        T::Not(x) => {
            let lx = a(idmap, *x);
            let xt = tymap.get(&lx).copied().unwrap_or(LTy::I64);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            if xt == LTy::F64 {
                // Batch PAB4 (S1): !x for numbers is (x == 0 || NaN)
                // — cop 1 (Ne) inverted truthiness for every nonzero.
                let zero = em.const_num(0.0).id();
                let tmp = em.alloc_id();
                em.emit(Inst::new(op::CMP_F, LTy::I64, tmp, lx, zero, 0, 0, 0)); // Eq
                let nan = em.alloc_id();
                em.emit(Inst::new(op::CMP_F, LTy::I64, nan, lx, lx, 0, 0, 1)); // Ne self
                em.emit(Inst::new(op::OR_I, LTy::I64, d, tmp, nan, 0, 0, 0));
            } else {
                em.emit(Inst::new(op::NOT_I, LTy::I64, d, lx, 0, 0, 0, 0));
            }
        }
        T::ToInt(x) => {
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            let xt = tymap.get(&lx).copied().unwrap_or(LTy::F64);
            if d != NO_DST {
                if xt == LTy::I64 {
                    // Already an integer: canonical by construction.
                    em.emit(Inst::new(op::COPY, LTy::I64, d, lx, 0, 0, 0, 0));
                } else {
                    canon_index(em, lx, d);
                }
            }
        }
        T::Guard { kind, value } => {
            let lv = a(idmap, *value);
            let vt = tymap.get(&lv).copied().unwrap_or(LTy::F64);
            let d = dst_lid(em, idmap, tymap, vt);
            if d != NO_DST
                && let Some(ty) = tir_ty.get(&lv).cloned()
            {
                tir_ty.insert(d, ty);
            }
            let aux = guard_kind_code(kind);
            em.emit(Inst::new(op::GUARD, vt, d, lv, 0, 0, 0, aux));
        }
        T::Call { func, args } => {
            let fidx = em
                .fn_index(func)
                .ok_or_else(|| format!("call to unknown {func}"))?;
            let start = em.arg_pool.len() as i64;
            let largs: Vec<u32> = args.iter().map(|t| a(idmap, *t)).collect();
            em.arg_pool.extend(largs.iter().copied());
            let ret_ty = m.function(func).map(|f| map_ty(&f.ret)).unwrap_or(LTy::F64);
            let d = dst_lid(em, idmap, tymap, ret_ty);
            if let Some(ret) = m.function(func).map(|f| f.ret.clone()) {
                if d != NO_DST {
                    tir_ty.insert(d, ret.clone());
                }
                let ch = ty_chain(&ret);
                if !ch.is_empty() {
                    arr_chains.insert(d, ch);
                }
            }
            em.emit(Inst::new(op::CALL, ret_ty, d, 0, 0, 0, start, fidx));
            // argc encoded in arg_pool slice length: store in c = argc
            let n = em.blocks[em.cur].insts.len() - 1;
            em.blocks[em.cur].insts[n].c = largs.len() as u32;
        }
        T::ObjectKeys { obj, shape, mode } => {
            // Batch PW: decompose over the static shape (no new
            // opcode): ALLOC_ARR + CONST_STR/LOAD_SLOT/STORE_ARR,
            // inner pairs for entries. Canonical integer-first
            // order; __sym_ fields are not string keys.
            let lo = a(idmap, *obj);
            let fields = m
                .shapes
                .get(*shape as usize)
                .map(|s| s.fields.clone())
                .unwrap_or_default();
            let names: Vec<String> = fields.iter().map(|(n, _)| n.clone()).collect();
            let kept: Vec<usize> = ordered_field_indices_lir(&names)
                .into_iter()
                .filter(|&i| !fields[i].0.starts_with("__sym_"))
                .collect();
            let elem_ty = match mode {
                2 => anagama_tir::Ty::Arr(Box::new(anagama_tir::Ty::Str)),
                1 => kept
                    .first()
                    .map(|&i| fields[i].1.clone())
                    .unwrap_or(anagama_tir::Ty::Num),
                _ => anagama_tir::Ty::Str,
            };
            let result_ty = anagama_tir::Ty::Arr(Box::new(elem_ty));
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            if d != NO_DST {
                tir_ty.insert(d, result_ty.clone());
                let ch = ty_chain(&result_ty);
                if !ch.is_empty() {
                    arr_chains.insert(d, ch);
                }
            }
            em.emit(Inst::new(
                op::ALLOC_ARR,
                LTy::Ptr,
                d,
                0,
                0,
                0,
                0,
                kept.len() as u32,
            ));
            for (pos, &slot) in kept.iter().enumerate() {
                let (name, fty) = &fields[slot];
                if !em.strings.iter().any(|x| x == name) {
                    em.strings.push(name.clone());
                }
                let sidx = em.strings.iter().position(|x| x == name).unwrap() as u32;
                let kid = em.alloc_id();
                em.emit(Inst::new(op::CONST_STR, LTy::Ptr, kid, 0, 0, 0, 0, sidx));
                let elem = match mode {
                    0 => kid,
                    _ => {
                        let vid = em.alloc_id();
                        em.emit(Inst::new(
                            op::LOAD_SLOT,
                            map_ty(fty),
                            vid,
                            lo,
                            0,
                            0,
                            0,
                            slot as u32,
                        ));
                        if *mode == 1 {
                            vid
                        } else {
                            let inner = em.alloc_id();
                            em.emit(Inst::new(op::ALLOC_ARR, LTy::Ptr, inner, 0, 0, 0, 0, 2));
                            let z = em.const_int(0).plain().0;
                            em.emit(Inst::new(
                                op::STORE_ARR,
                                LTy::Void,
                                NO_DST,
                                inner,
                                z,
                                kid,
                                0,
                                0,
                            ));
                            let one = em.const_int(1).plain().0;
                            em.emit(Inst::new(
                                op::STORE_ARR,
                                LTy::Void,
                                NO_DST,
                                inner,
                                one,
                                vid,
                                0,
                                0,
                            ));
                            inner
                        }
                    }
                };
                let ia = em.const_int(pos as i64).plain().0;
                em.emit(Inst::new(
                    op::STORE_ARR,
                    LTy::Void,
                    NO_DST,
                    d,
                    ia,
                    elem,
                    0,
                    0,
                ));
            }
        }
        T::TryBegin { .. }
        | T::TryEnd
        | T::EnterFinally { .. }
        | T::CatchValue
        | T::SlotGet { .. }
        | T::SlotSet { .. }
        | T::FieldGetDyn { .. } => {
            // T0 exception regions own runtime handler/slot state that
            // only the TIR interpreter has; D0 implements the same
            // semantics over its own bytecode.
            return Err(
                "try/catch/finally and throw are T0-only (run --tier t0; D0 for dynamic tiers)"
                    .into(),
            );
        }
        T::FieldSetDyn { .. }
        | T::IndexGetDyn { .. }
        | T::IndexSetDyn { .. }
        | T::TruthyDyn(_)
        | T::DynArith { .. }
        | T::DynCmp { .. }
        | T::LooseEqDyn(..)
        | T::ObjectKeysDyn { .. } => {
            // T0 dynamic any-typed access, truthiness, dynamic arithmetic
            // and runtime Object.keys use runtime values; the sealed LIR
            // tier has no such surface.
            return Err(
                "dynamic any-typed access is T0-only (run --tier t0; D0 for dynamic tiers)".into(),
            );
        }
        T::ObjectIntegrity { .. } | T::ObjectDefineProperties { .. } => {
            // Batch PAH48: the integrity statics own a runtime attribute
            // side table that only the T0 interpreter has; the dynamic
            // tier implements them in anagama-lower-dyn.
            return Err(
                "Object integrity statics are T0-only (run --tier t0; D0 for dynamic tiers)".into(),
            );
        }
        T::IterInit { .. }
        | T::IterStep { .. }
        | T::IterValue { .. }
        | T::IterClose { .. }
        | T::IterToArray(_) => {
            // PAH52: native iterator ops back T0's for-of protocol;
            // other tiers keep the index-loop or D0 protocol desugar.
            return Err(
                "native iterator ops are T0-only (run --tier t0; D0 for dynamic tiers)".into(),
            );
        }
        T::MapNew { .. }
        | T::SetNew { .. }
        | T::WeakMapNew { .. }
        | T::WeakSetNew { .. }
        | T::CollSize(_)
        | T::MapGet { .. }
        | T::MapSet { .. }
        | T::MapHas { .. }
        | T::MapDelete { .. }
        | T::SetAdd { .. }
        | T::SetHas { .. }
        | T::SetDelete { .. }
        | T::CollIter { .. }
        | T::CollMethodDyn { .. }
        | T::ArrConcat { .. } => {
            // T0-only Map/Set surface; D0 implements the same semantics
            // over its own object model.
            return Err(
                "Map/Set collection ops are T0-only (run --tier t0; D0 for dynamic tiers)".into(),
            );
        }
        T::IsError(_) => {
            // T0's builtin Error identity has no LIR representation; D0
            // implements instanceof over real prototype links.
            return Err("Error instanceof is T0-only (run --tier t0; D0 for dynamic tiers)".into());
        }
        T::SetLoc { .. } => {
            // T0 call-frame source position; the sealed tiers have no
            // Error.stack frames.
        }
        T::ErrorStack { .. }
        | T::GetStackTraceLimit
        | T::SetStackTraceLimit(_)
        | T::CaptureStackTrace { .. } => {
            return Err(
                "Error.stack frames and captureStackTrace are T0-only (run --tier t0; D0/D1 for dynamic tiers)".into(),
            );
        }
        T::TypeOfDyn(x) => {
            let lx = a(idmap, *x);
            let bits = word64(em, tymap, lx);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Str);
            }
            em.emit(Inst::new(op::TYPEOF_DYN, LTy::Ptr, d, bits, 0, 0, 0, 0));
        }
        T::BoxDyn { kind, value } => {
            let lv = a(idmap, *value);
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Any);
            }
            match *kind {
                anagama_tir::DYN_KIND_NUM => {
                    // Numbers stay raw; canonicalization is emitted by the
                    // TIR producer (slot_encode / CanonNan).
                    em.emit(Inst::new(op::COPY, LTy::F64, d, lv, 0, 0, 0, 0));
                }
                anagama_tir::DYN_KIND_STR
                | anagama_tir::DYN_KIND_ARR
                | anagama_tir::DYN_KIND_OBJ => {
                    let tag = match *kind {
                        anagama_tir::DYN_KIND_STR => anagama_tir::DYN_TAG_STR,
                        anagama_tir::DYN_KIND_ARR => anagama_tir::DYN_TAG_ARR,
                        _ => anagama_tir::DYN_TAG_OBJ,
                    };
                    let bits = word64(em, tymap, lv);
                    let m = em.const_int(anagama_tir::DYN_PAYLOAD_MASK as i64).plain().0;
                    let masked = em.alloc_id();
                    em.emit(Inst::new(op::AND_I, LTy::I64, masked, bits, m, 0, 0, 0));
                    let tagc = em.const_int(tag as i64).plain().0;
                    let tagged = em.alloc_id();
                    em.emit(Inst::new(op::OR_I, LTy::I64, tagged, masked, tagc, 0, 0, 0));
                    em.emit(Inst::new(op::COPY, LTy::F64, d, tagged, 0, 0, 0, 0));
                }
                anagama_tir::DYN_KIND_BOOL => {
                    let bits = word64(em, tymap, lv);
                    let tagc = em.const_int(anagama_tir::DYN_TAG_BOOL as i64).plain().0;
                    let tagged = em.alloc_id();
                    em.emit(Inst::new(op::OR_I, LTy::I64, tagged, tagc, bits, 0, 0, 0));
                    em.emit(Inst::new(op::COPY, LTy::F64, d, tagged, 0, 0, 0, 0));
                }
                anagama_tir::DYN_KIND_NULL => {
                    let c = em
                        .const_num(f64::from_bits(anagama_tir::DYN_TAG_NULL))
                        .plain()
                        .0;
                    em.emit(Inst::new(op::COPY, LTy::F64, d, c, 0, 0, 0, 0));
                }
                anagama_tir::DYN_KIND_UNDEF => {
                    let c = em.const_num(anagama_tir::undef_marker()).plain().0;
                    em.emit(Inst::new(op::COPY, LTy::F64, d, c, 0, 0, 0, 0));
                }
                anagama_tir::DYN_KIND_ANY => {
                    return Err("T0-only dynamic value cannot be boxed in the sealed tier".into());
                }
                _ => return Err(format!("unknown DYN_KIND {kind}")),
            }
        }
        T::EqDyn(x, y) | T::SameValueDyn(x, y) => {
            let lx = word64(em, tymap, a(idmap, *x));
            let ly = word64(em, tymap, a(idmap, *y));
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            let opc = if matches!(inst.op, T::EqDyn(..)) {
                op::EQ_DYN
            } else {
                op::SAME_VALUE_DYN
            };
            em.emit(Inst::new(opc, LTy::I64, d, lx, ly, 0, 0, 0));
        }
        T::DynIndex { obj, idx } => {
            let lo = word64(em, tymap, a(idmap, *obj));
            let li = a(idmap, *idx);
            let li = if tymap.get(&li) == Some(&LTy::I64) {
                li
            } else {
                let gi = em.alloc_id();
                canon_index(em, li, gi);
                gi
            };
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Any);
            }
            em.emit(Inst::new(op::DYN_INDEX, LTy::F64, d, lo, li, 0, 0, 0));
        }
        T::FnRef { .. }
        | T::ClosureNew { .. }
        | T::CallValue { .. }
        | T::CallValueApply { .. }
        | T::BindFn { .. } => {
            // PAH53: T0 function values and indirect calls (user
            // iterator protocol); the sealed LIR tier has no indirect
            // call surface.
            return Err("function values are T0-only (run --tier t0; D0 for dynamic tiers)".into());
        }
        T::FieldGet { obj, shape, offset } => {
            let lo = a(idmap, *obj);
            let field_ty = m
                .shapes
                .get(*shape as usize)
                .and_then(|s| s.fields.get(*offset as usize))
                .map(|(_, t)| t.clone());
            let fty = field_ty.as_ref().map(map_ty).unwrap_or(LTy::F64);
            let d = dst_lid(em, idmap, tymap, fty);
            if d != NO_DST
                && let Some(ft) = &field_ty
            {
                tir_ty.insert(d, ft.clone());
            }
            if let Some(ft) = &field_ty {
                let ch = ty_chain(ft);
                if !ch.is_empty() {
                    arr_chains.insert(d, ch);
                }
            }
            em.emit(Inst::new(op::LOAD_SLOT, fty, d, lo, 0, 0, 0, *offset));
        }
        T::FieldSet {
            obj, offset, val, ..
        } => {
            let (lo, lv) = (a(idmap, *obj), a(idmap, *val));
            em.emit(Inst::new(
                op::STORE_SLOT,
                LTy::Void,
                NO_DST,
                lo,
                lv,
                0,
                0,
                *offset,
            ));
        }
        T::ObjectNew { shape, values } => {
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Obj(*shape));
            }
            em.emit(Inst::new(
                op::ALLOC_OBJ,
                LTy::Ptr,
                d,
                0,
                0,
                0,
                *shape as i64,
                values.len() as u32,
            ));
            for (i, v) in values.iter().enumerate() {
                let lv = a(idmap, *v);
                em.emit(Inst::new(
                    op::STORE_SLOT,
                    LTy::Void,
                    NO_DST,
                    d,
                    lv,
                    0,
                    0,
                    i as u32,
                ));
            }
        }
        T::ArrayNew { values } => {
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            // Batch PAH3 (sealed sweep D5): record the chain even for
            // an empty literal (placeholder F64 element) and for
            // `tir_ty`; previously `[[],[]].join` seeded the outer
            // chain from `[]` with only [Ptr], so the host formatted
            // inner array pointers as numbers (garbage bits).
            {
                let first = values.first().and_then(|f| idmap.get(f)).copied();
                let (elem_lty, elem_ty) = match first {
                    Some(lv) => (
                        tymap.get(&lv).copied().unwrap_or(LTy::F64),
                        tir_ty.get(&lv).cloned().unwrap_or(anagama_tir::Ty::Any),
                    ),
                    None => (LTy::F64, anagama_tir::Ty::Any),
                };
                let mut chain = vec![elem_lty];
                if let Some(inner) = first.and_then(|lv| arr_chains.get(&lv)) {
                    chain.extend(inner.iter().copied());
                }
                if d != NO_DST {
                    arr_chains.insert(d, chain);
                    tir_ty.insert(d, anagama_tir::Ty::Arr(Box::new(elem_ty)));
                }
            }
            em.emit(Inst::new(
                op::ALLOC_ARR,
                LTy::Ptr,
                d,
                0,
                0,
                0,
                0,
                values.len() as u32,
            ));
            for (i, v) in values.iter().enumerate() {
                let lv = a(idmap, *v);
                let idx = em.const_int(i as i64).plain().0;
                em.emit(Inst::new(
                    op::STORE_ARR,
                    LTy::Void,
                    NO_DST,
                    d,
                    idx,
                    lv,
                    0,
                    0,
                ));
            }
        }
        T::ArrayGet { arr, idx } => {
            let (la, li) = (a(idmap, *arr), a(idmap, *idx));
            // D8: a computed F64 index is canonicality-guarded before the
            // element access; an I64 index is already an integer.
            let li = if tymap.get(&li) == Some(&LTy::I64) {
                li
            } else {
                let gi = em.alloc_id();
                canon_index(em, li, gi);
                gi
            };
            let chain = arr_chains.get(&la).cloned().unwrap_or_default();
            let et = chain.first().copied().unwrap_or(LTy::F64);
            let d = dst_lid(em, idmap, tymap, et);
            if d != NO_DST {
                let elem_ty = match tir_ty.get(&la) {
                    Some(anagama_tir::Ty::Arr(e)) => (**e).clone(),
                    _ => anagama_tir::Ty::Any,
                };
                tir_ty.insert(d, elem_ty);
            }
            if chain.len() > 1 {
                arr_chains.insert(d, chain[1..].to_vec());
            }
            em.emit(Inst::new(op::LOAD_ARR, et, d, la, li, 0, 0, 0));
        }
        T::ArraySet { arr, idx, val } => {
            let (la, li, lv) = (a(idmap, *arr), a(idmap, *idx), a(idmap, *val));
            // D8: same canonicality guard as ArrayGet; a poisoned index is
            // rejected by the unsigned bounds guard (D6 store policy).
            let li = if tymap.get(&li) == Some(&LTy::I64) {
                li
            } else {
                let gi = em.alloc_id();
                canon_index(em, li, gi);
                gi
            };
            em.emit(Inst::new(
                op::STORE_ARR,
                LTy::Void,
                NO_DST,
                la,
                li,
                lv,
                0,
                0,
            ));
        }
        T::ArrayLen(x) => {
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            // D9: strings count UTF-16 code units, arrays count elements.
            // The operand type is known here, so the CG backends get a
            // distinct op instead of having to guess at a raw pointer.
            let opcode = if tir_ty.get(&lx) == Some(&anagama_tir::Ty::Str) {
                op::STR_LEN
            } else {
                op::ARR_LEN
            };
            em.emit(Inst::new(opcode, LTy::I64, d, lx, 0, 0, 0, 0));
            // JS length is a number (f64): convert for consumers expecting F64.
            // Consumers in TIR treat it as Num; LIR consumers that need F64 will
            // see I64 — fix by converting here when dst used as Num. Easiest:
            // keep I64 len and let CmpF sites convert (handled in ref interp
            // via tag). CG sites: cmp on len vs f64 bound needs conversion —
            // lower_binop/cmp conversions are the caller's; we convert now:
            if let Some(tid) = inst.dst {
                let conv = em.alloc_id();
                em.blocks[em.cur].insts.push(Inst::new(
                    op::TO_NUM_I,
                    LTy::F64,
                    conv,
                    d,
                    0,
                    0,
                    0,
                    0,
                ));
                idmap.insert(tid, conv);
                tymap.insert(conv, LTy::F64);
            }
        }
        T::StrConcat(x, y) => {
            let (lx, ly) = (a(idmap, *x), a(idmap, *y));
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_CONCAT, LTy::Ptr, d, lx, ly, 0, 0, 0));
        }
        T::NumToStr(x) => {
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::NUM_TO_STR, LTy::Ptr, d, lx, 0, 0, 0, 0));
        }
        T::BoolToStr(x) => {
            // Batch PO fix (audit P0): sealed Bool SSA values are
            // already I64 0/1 — a TO_INT_F here fed i64 bits into an
            // f64->i64 convert and crashed the Clif verifier.
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::BOOL_TO_STR, LTy::Ptr, d, lx, 0, 0, 0, 0));
        }
        T::StrPad {
            src,
            target,
            pad,
            start,
        } => {
            let ls = a(idmap, *src);
            let lt = a(idmap, *target);
            let ti = em.alloc_id();
            em.emit(Inst::new(op::TO_INT_F, LTy::I64, ti, lt, 0, 0, 0, 0));
            let lp = match pad {
                Some(p) => a(idmap, *p),
                None => {
                    if !em.strings.iter().any(|x| x == " ") {
                        em.strings.push(" ".into());
                    }
                    let idx = em.strings.iter().position(|x| x == " ").unwrap() as u32;
                    em.const_str_plain(idx)
                }
            };
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            tir_ty.insert(d, anagama_tir::Ty::Str);
            em.emit(Inst::new(
                op::STR_PAD,
                LTy::Ptr,
                d,
                ls,
                ti,
                lp,
                0,
                if *start { 0 } else { 1 },
            ));
        }
        T::StrSplit { src, sep, limit } => {
            let ls = a(idmap, *src);
            let ln = a(idmap, *sep);
            let lc = match limit {
                Some(x) => {
                    let lx = a(idmap, *x);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lx, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(i64::MAX).plain().0,
            };
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            // Batch PAB4 (S2): seed Arr(Str) typing — without it,
            // element loads default to F64 and print pointer bits.
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Arr(Box::new(anagama_tir::Ty::Str)));
                arr_chains.insert(d, vec![LTy::Ptr]);
            }
            em.emit(Inst::new(op::STR_SPLIT, LTy::Ptr, d, ls, ln, lc, 0, 0));
        }
        T::StrSubstring {
            src,
            a: start_id,
            b,
            substr,
        } => {
            let ls = a(idmap, *src);
            let la = a(idmap, *start_id);
            let ti = em.alloc_id();
            em.emit(Inst::new(op::TO_INT_F, LTy::I64, ti, la, 0, 0, 0, 0));
            let tc = match b {
                Some(x) => {
                    let lx = a(idmap, *x);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lx, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(i64::MAX).plain().0,
            };
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            tir_ty.insert(d, anagama_tir::Ty::Str);
            em.emit(Inst::new(
                op::STR_SUBSTRING,
                LTy::Ptr,
                d,
                ls,
                ti,
                tc,
                0,
                if *substr { 1 } else { 0 },
            ));
        }
        T::StrAt { src, idx } => {
            let ls = a(idmap, *src);
            let li = a(idmap, *idx);
            let ti = em.alloc_id();
            em.emit(Inst::new(op::TO_INT_F, LTy::I64, ti, li, 0, 0, 0, 0));
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            tir_ty.insert(d, anagama_tir::Ty::Str);
            em.emit(Inst::new(op::STR_AT, LTy::Ptr, d, ls, ti, 0, 0, 0));
        }
        T::StrReplace {
            src,
            needle,
            repl,
            global,
        } => {
            let ls = a(idmap, *src);
            let ln = a(idmap, *needle);
            let lr = a(idmap, *repl);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(
                op::STR_REPLACE,
                LTy::Ptr,
                d,
                ls,
                ln,
                lr,
                0,
                if *global { 1 } else { 0 },
            ));
        }
        T::StrUpper(src) => {
            let ls = a(idmap, *src);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_UPPER, LTy::Ptr, d, ls, 0, 0, 0, 0));
        }
        T::StrLower(src) => {
            let ls = a(idmap, *src);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_LOWER, LTy::Ptr, d, ls, 0, 0, 0, 0));
        }
        T::StrTrim(src) => {
            let ls = a(idmap, *src);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_TRIM, LTy::Ptr, d, ls, 0, 0, 0, 0));
        }
        T::StrSliceT { src, start, end } => {
            let ls = a(idmap, *src);
            let to_int = |em: &mut LirEmitter, v: u32| {
                let d = em.alloc_id();
                em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, v, 0, 0, 0, 0));
                d
            };
            let lt = match start {
                Some(s) => to_int(em, a(idmap, *s)),
                None => em.const_int(0).plain().0,
            };
            let le = match end {
                Some(e) => to_int(em, a(idmap, *e)),
                None => em.const_int(i64::MAX).plain().0,
            };
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            tir_ty.insert(d, anagama_tir::Ty::Str);
            em.emit(Inst::new(op::STR_SLICE, LTy::Ptr, d, ls, lt, le, 0, 0));
        }
        T::StrTrimStart(src) => {
            let ls = a(idmap, *src);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_TRIM_START, LTy::Ptr, d, ls, 0, 0, 0, 0));
        }
        T::StrTrimEnd(src) => {
            let ls = a(idmap, *src);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_TRIM_END, LTy::Ptr, d, ls, 0, 0, 0, 0));
        }
        T::StrChar { src, idx } => {
            let ls = a(idmap, *src);
            let li = a(idmap, *idx);
            // D8: a property index arrives already canonicality-guarded as
            // I64; charAt's raw F64 key keeps plain truncation (JS
            // ToIntegerOrInfinity).
            let ti = if tymap.get(&li) == Some(&LTy::I64) {
                li
            } else {
                let t = em.alloc_id();
                em.emit(Inst::new(op::TO_INT_F, LTy::I64, t, li, 0, 0, 0, 0));
                t
            };
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            tir_ty.insert(d, anagama_tir::Ty::Str);
            em.emit(Inst::new(op::STR_CHAR, LTy::Ptr, d, ls, ti, 0, 0, 0));
        }
        T::StrCharCode { src, idx, mode } => {
            let ls = a(idmap, *src);
            let li = a(idmap, *idx);
            let ti = if tymap.get(&li) == Some(&LTy::I64) {
                li
            } else {
                let t = em.alloc_id();
                em.emit(Inst::new(op::TO_INT_F, LTy::I64, t, li, 0, 0, 0, 0));
                t
            };
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(
                op::STR_CHAR_CODE,
                LTy::F64,
                d,
                ls,
                ti,
                0,
                0,
                *mode as u32,
            ));
        }
        T::StrRepeat { src, count } => {
            let ls = a(idmap, *src);
            let lc = a(idmap, *count);
            let ti = em.alloc_id();
            em.emit(Inst::new(op::TO_INT_F, LTy::I64, ti, lc, 0, 0, 0, 0));
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::STR_REPEAT, LTy::Ptr, d, ls, ti, 0, 0, 0));
        }
        T::ParseNum { mode, src, radix } => {
            let ls = a(idmap, *src);
            let lr = match radix {
                Some(r) => {
                    let lv = a(idmap, *r);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lv, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(0).plain().0,
            };
            let lm = em.const_int(*mode as i64).plain().0;
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(op::PARSE_NUM, LTy::F64, d, ls, lr, lm, 0, 0));
        }
        // Batch PAC: includes with fromIndex routes via
        // STR_INDEX_OF >= 0 (STR_INCLUDES is 2-operand everywhere).
        T::StrIncludes { recv, needle, from } => {
            let (lr, ln) = (a(idmap, *recv), a(idmap, *needle));
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            match from {
                None => {
                    em.emit(Inst::new(op::STR_INCLUDES, LTy::I64, d, lr, ln, 0, 0, 0));
                }
                Some(f) => {
                    let lf = a(idmap, *f);
                    let lc = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, lc, lf, 0, 0, 0, 0));
                    let tmp = em.alloc_id();
                    em.emit(Inst::new(op::STR_INDEX_OF, LTy::I64, tmp, lr, ln, lc, 0, 0));
                    let zero = em.const_int(0).plain().0;
                    em.emit(Inst::new(op::CMP_I, LTy::I64, d, tmp, zero, 0, 0, 5));
                }
            }
        }
        T::StrIndexOf { recv, needle, from } => {
            let lr = a(idmap, *recv);
            let ln = a(idmap, *needle);
            let lc = match from {
                Some(f) => {
                    let lf = a(idmap, *f);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lf, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(0).plain().0,
            };
            let tmp = em.alloc_id();
            em.emit(Inst::new(op::STR_INDEX_OF, LTy::I64, tmp, lr, ln, lc, 0, 0));
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(op::TO_NUM_I, LTy::F64, d, tmp, 0, 0, 0, 0));
        }
        T::StrLastIndexOf { recv, needle, from } => {
            let lr = a(idmap, *recv);
            let ln = a(idmap, *needle);
            let lc = match from {
                Some(f) => {
                    let lf = a(idmap, *f);
                    // Batch PAH3 (sealed sweep D10): NaN position
                    // means +inf in JS (TO_INT_F would give 0).
                    let li = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, li, lf, 0, 0, 0, 0));
                    let nanflag = em.alloc_id();
                    em.emit(Inst::new(op::CMP_F, LTy::I64, nanflag, lf, lf, 0, 0, 1)); // Ne self
                    let zero = em.const_int(0).plain().0;
                    let mask = em.alloc_id();
                    em.emit(Inst::new(op::SUB_I, LTy::I64, mask, zero, nanflag, 0, 0, 0));
                    let minus_one = em.const_int(-1).plain().0;
                    let notmask = em.alloc_id();
                    em.emit(Inst::new(
                        op::XOR_I,
                        LTy::I64,
                        notmask,
                        mask,
                        minus_one,
                        0,
                        0,
                        0,
                    ));
                    let keep = em.alloc_id();
                    em.emit(Inst::new(op::AND_I, LTy::I64, keep, li, notmask, 0, 0, 0));
                    let imax = em.const_int(i64::MAX).plain().0;
                    let hi = em.alloc_id();
                    em.emit(Inst::new(op::AND_I, LTy::I64, hi, mask, imax, 0, 0, 0));
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::OR_I, LTy::I64, d, keep, hi, 0, 0, 0));
                    d
                }
                None => em.const_int(i64::MAX).plain().0,
            };
            let tmp = em.alloc_id();
            em.emit(Inst::new(
                op::STR_LAST_INDEX_OF,
                LTy::I64,
                tmp,
                lr,
                ln,
                lc,
                0,
                0,
            ));
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(op::TO_NUM_I, LTy::F64, d, tmp, 0, 0, 0, 0));
        }
        // Batch PAA: sealed array search/join (single host ops;
        // conversion cannot split blocks). aux = PRINT_ARR chain
        // code of the array operand's tir_ty (ArrayGet precedent).
        T::ArrIndexOf { arr, needle, from } => {
            let la = a(idmap, *arr);
            let ln = a(idmap, *needle);
            let lc = match from {
                Some(f) => {
                    let lf = a(idmap, *f);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lf, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(0).plain().0,
            };
            let aux = tir_ty.get(&la).and_then(arr_chain_code).unwrap_or(0);
            let tmp = em.alloc_id();
            em.emit(Inst::new(
                op::ARR_INDEX_OF,
                LTy::I64,
                tmp,
                la,
                ln,
                lc,
                0,
                aux,
            ));
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(op::TO_NUM_I, LTy::F64, d, tmp, 0, 0, 0, 0));
        }
        T::ArrIncludes { arr, needle, from } => {
            let la = a(idmap, *arr);
            let ln = a(idmap, *needle);
            let lc = match from {
                Some(f) => {
                    let lf = a(idmap, *f);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lf, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(0).plain().0,
            };
            let aux = tir_ty.get(&la).and_then(arr_chain_code).unwrap_or(0);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            em.emit(Inst::new(op::ARR_INCLUDES, LTy::I64, d, la, ln, lc, 0, aux));
        }
        T::ArrJoin { arr, sep } => {
            let la = a(idmap, *arr);
            let lb = match sep {
                Some(s) => a(idmap, *s),
                None => {
                    if !em.strings.iter().any(|x| x == ",") {
                        em.strings.push(",".into());
                    }
                    let idx = em.strings.iter().position(|x| x == ",").unwrap() as u32;
                    em.const_str_plain(idx)
                }
            };
            let lc = em.const_int(0).plain().0;
            let aux = tir_ty.get(&la).and_then(arr_chain_code).unwrap_or(0);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(op::ARR_JOIN, LTy::Ptr, d, la, lb, lc, 0, aux));
        }
        T::StrStartsWith { recv, needle, from } => {
            let lr = a(idmap, *recv);
            let ln = a(idmap, *needle);
            let lc = match from {
                Some(f) => {
                    let lf = a(idmap, *f);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lf, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(0).plain().0,
            };
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            em.emit(Inst::new(
                op::STR_STARTS_WITH,
                LTy::I64,
                d,
                lr,
                ln,
                lc,
                0,
                0,
            ));
        }
        T::StrEndsWith { recv, needle, from } => {
            let lr = a(idmap, *recv);
            let ln = a(idmap, *needle);
            let lc = match from {
                Some(f) => {
                    let lf = a(idmap, *f);
                    let d = em.alloc_id();
                    em.emit(Inst::new(op::TO_INT_F, LTy::I64, d, lf, 0, 0, 0, 0));
                    d
                }
                None => em.const_int(i64::MAX).plain().0,
            };
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            em.emit(Inst::new(op::STR_ENDS_WITH, LTy::I64, d, lr, ln, lc, 0, 0));
        }
        T::StrEq(x, y) => {
            let (lx, ly) = (a(idmap, *x), a(idmap, *y));
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            em.emit(Inst::new(op::STR_EQ, LTy::I64, d, lx, ly, 0, 0, 0));
        }
        T::NumPred(x, pred) => {
            // Batch OQ: decomposition mirroring the ObjectIsNum
            // arm below (CMP_F aux: 0 Eq, 1 Ne, 3 Le, 5 Ge).
            // isInteger via saturating TO_INT_F: NaN->0, ±Inf and
            // overflow saturate — all compare unequal, correctly.
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            let mk = |em: &mut LirEmitter, ty: LTy, opcode: u8, a0: u32, b0: u32, aux: u32| {
                let dst = em.alloc_id();
                em.emit(Inst::new(opcode, ty, dst, a0, b0, 0, 0, aux));
                dst
            };
            let is_int = |em: &mut LirEmitter| {
                let t = mk(em, LTy::I64, op::TO_INT_F, lx, 0, 0);
                let f = mk(em, LTy::F64, op::TO_NUM_I, t, 0, 0);
                mk(em, LTy::I64, op::CMP_F, f, lx, 0)
            };
            let res = match *pred {
                anagama_tir::NUMPRED_IS_NAN => mk(em, LTy::I64, op::CMP_F, lx, lx, 1),
                anagama_tir::NUMPRED_IS_FINITE => {
                    let mx = em.const_num(f64::MAX).plain().0;
                    let le = mk(em, LTy::I64, op::CMP_F, lx, mx, 3);
                    let nmx = em.const_num(-f64::MAX).plain().0;
                    let ge = mk(em, LTy::I64, op::CMP_F, lx, nmx, 5);
                    mk(em, LTy::I64, op::AND_I, le, ge, 0)
                }
                anagama_tir::NUMPRED_IS_INTEGER => is_int(em),
                _ => {
                    let ii = is_int(em);
                    let mx = em.const_num(9_007_199_254_740_991.0).plain().0;
                    let le = mk(em, LTy::I64, op::CMP_F, lx, mx, 3);
                    let nmx = em.const_num(-9_007_199_254_740_991.0).plain().0;
                    let ge = mk(em, LTy::I64, op::CMP_F, lx, nmx, 5);
                    let bnd = mk(em, LTy::I64, op::AND_I, le, ge, 0);
                    mk(em, LTy::I64, op::AND_I, ii, bnd, 0)
                }
            };
            em.emit(Inst::new(op::COPY, LTy::I64, d, res, 0, 0, 0, 0));
            if inst.dst.is_some() {
                tymap.insert(d, LTy::I64);
            }
        }
        T::ObjectIsNum(x, y) => {
            let (lx, ly) = (a(idmap, *x), a(idmap, *y));
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            // eq && (!both_zero || signs equal) || both_nan, with icmp
            // results kept i8-safe via TO_NUM_I before CMP_I compares.
            let mk = |em: &mut LirEmitter, ty: LTy, opcode: u8, a0: u32, b0: u32, aux: u32| {
                let dst = em.alloc_id();
                em.emit(Inst::new(opcode, ty, dst, a0, b0, 0, 0, aux));
                dst
            };
            let eq = mk(em, LTy::I64, op::CMP_F, lx, ly, 0);
            let nan_x = mk(em, LTy::I64, op::CMP_F, lx, lx, 1);
            let nan_y = mk(em, LTy::I64, op::CMP_F, ly, ly, 1);
            let both_nan = mk(em, LTy::I64, op::AND_I, nan_x, nan_y, 0);
            let z = em.const_num(0.0).plain().0;
            let za = mk(em, LTy::I64, op::CMP_F, lx, z, 0);
            let zb = mk(em, LTy::I64, op::CMP_F, ly, z, 0);
            let both_zero = mk(em, LTy::I64, op::AND_I, za, zb, 0);
            let one = em.const_num(1.0).plain().0;
            let inv_x = mk(em, LTy::F64, op::DIV_F, one, lx, 0);
            let inv_y = mk(em, LTy::F64, op::DIV_F, one, ly, 0);
            let neg_x = mk(em, LTy::I64, op::CMP_F, inv_x, z, 2);
            let neg_y = mk(em, LTy::I64, op::CMP_F, inv_y, z, 2);
            let sign_xor = mk(em, LTy::I64, op::XOR_I, neg_x, neg_y, 0);
            let sx_f = mk(em, LTy::F64, op::TO_NUM_I, sign_xor, 0, 0);
            let bz_f = mk(em, LTy::F64, op::TO_NUM_I, both_zero, 0, 0);
            let sign_same = mk(em, LTy::I64, op::CMP_F, sx_f, z, 0);
            let not_bz = mk(em, LTy::I64, op::CMP_F, bz_f, z, 0);
            let zero_ok = mk(em, LTy::I64, op::OR_I, sign_same, not_bz, 0);
            let eq_part = mk(em, LTy::I64, op::AND_I, eq, zero_ok, 0);
            let res = mk(em, LTy::I64, op::OR_I, eq_part, both_nan, 0);
            em.emit(Inst::new(op::COPY, LTy::I64, d, res, 0, 0, 0, 0));
            if inst.dst.is_some() {
                tymap.insert(d, LTy::I64);
            }
        }
        // PAH56: exact bit test for the reserved undefined NaN payload
        // (the T0 Void sentinel is not an f64 and never reaches LIR).
        T::UndefNumFlag(x) => {
            let lx = a(idmap, *x);
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            let bits = em.alloc_id();
            em.emit(Inst::new(op::BITCAST, LTy::I64, bits, lx, 0, 0, 0, 0));
            let mark_f = em
                .const_num(f64::from_bits(anagama_interp::UNDEF_NUM_BITS))
                .plain()
                .0;
            let mark = em.alloc_id();
            em.emit(Inst::new(op::BITCAST, LTy::I64, mark, mark_f, 0, 0, 0, 0));
            em.emit(Inst::new(op::CMP_I, LTy::I64, d, bits, mark, 0, 0, 0));
            if inst.dst.is_some() {
                tymap.insert(d, LTy::I64);
            }
        }
        T::PtrEq(x, y) => {
            let (lx, ly) = (a(idmap, *x), a(idmap, *y));
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            em.emit(Inst::new(
                op::CMP_I,
                LTy::I64,
                d,
                lx,
                ly,
                0,
                0,
                cop_code(&anagama_tir::CmpOp::Eq),
            ));
        }
        T::SameBits(x, y) => {
            // PAH56: bit-pattern equality. F64 words are reinterpreted
            // through a cross-typed COPY (a raw word move in RefVm; a
            // real bitcast in the CG backends), then compared as I64.
            let word = |em: &mut LirEmitter, id: u32| -> u32 {
                if tymap.get(&id) != Some(&LTy::F64) {
                    return id;
                }
                let d = em.alloc_id();
                em.emit(Inst::new(op::COPY, LTy::I64, d, id, 0, 0, 0, 0));
                d
            };
            let lx = word(em, a(idmap, *x));
            let ly = word(em, a(idmap, *y));
            let d = dst_lid(em, idmap, tymap, LTy::I64);
            em.emit(Inst::new(
                op::CMP_I,
                LTy::I64,
                d,
                lx,
                ly,
                0,
                0,
                cop_code(&anagama_tir::CmpOp::Eq),
            ));
        }
        T::CanonNan(x) => {
            // PAH56: branchless NaN-payload canonicalization on the raw
            // bits: mask = 0 - is_nan; result = (bits & !mask) | (mask &
            // CANON). Non-F64 operands (the undefined Ptr sentinel) pass
            // through untouched, so no F64 phi ever receives a Ptr.
            let lx = a(idmap, *x);
            if tymap.get(&lx) != Some(&LTy::F64) {
                if let Some(tid) = inst.dst {
                    idmap.insert(tid, lx);
                }
            } else {
                let d = dst_lid(em, idmap, tymap, LTy::F64);
                if d != NO_DST {
                    let bits = em.alloc_id();
                    em.emit(Inst::new(op::COPY, LTy::I64, bits, lx, 0, 0, 0, 0));
                    let nan = em.alloc_id();
                    em.emit(Inst::new(op::CMP_F, LTy::I64, nan, lx, lx, 0, 0, 1));
                    let zero = em.const_int(0).plain().0;
                    let mask = em.alloc_id();
                    em.emit(Inst::new(op::SUB_I, LTy::I64, mask, zero, nan, 0, 0, 0));
                    let m1 = em.const_int(-1).plain().0;
                    let notmask = em.alloc_id();
                    em.emit(Inst::new(op::XOR_I, LTy::I64, notmask, mask, m1, 0, 0, 0));
                    let canon = em.const_int(anagama_tir::CANON_NAN_BITS as i64).plain().0;
                    let kept = em.alloc_id();
                    em.emit(Inst::new(op::AND_I, LTy::I64, kept, bits, notmask, 0, 0, 0));
                    let repl = em.alloc_id();
                    em.emit(Inst::new(op::AND_I, LTy::I64, repl, mask, canon, 0, 0, 0));
                    let res = em.alloc_id();
                    em.emit(Inst::new(op::OR_I, LTy::I64, res, kept, repl, 0, 0, 0));
                    em.emit(Inst::new(op::COPY, LTy::F64, d, res, 0, 0, 0, 0));
                }
            }
        }
        T::HostCall { kind, args } => {
            let start = em.arg_pool.len() as i64;
            let largs: Vec<u32> = args
                .iter()
                .collect::<Vec<_>>()
                .iter()
                .map(|tid| a(idmap, **tid))
                .collect();
            em.arg_pool.extend(largs.iter().copied());
            let rty = if *kind == anagama_host::HOST_READ_FILE {
                LTy::Ptr
            } else {
                LTy::F64
            };
            let d = dst_lid(em, idmap, tymap, rty);
            em.emit(Inst::new(
                op::HOST_IO,
                rty,
                d,
                0,
                0,
                largs.len() as u32,
                start,
                *kind as u32,
            ));
        }
        T::Intrinsic { kind, args } => {
            let start = em.arg_pool.len() as i64;
            let largs: Vec<u32> = args.iter().map(|t| a(idmap, *t)).collect();
            em.arg_pool.extend(largs.iter().copied());
            let d = dst_lid(em, idmap, tymap, LTy::F64);
            em.emit(Inst::new(
                op::HOST_CALL,
                LTy::F64,
                d,
                0,
                0,
                largs.len() as u32,
                start,
                *kind as u32,
            ));
        }
        T::JsonDecodeInto { shape, src, dst } => {
            let (ls, ld) = (a(idmap, *src), a(idmap, *dst));
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            em.emit(Inst::new(
                op::JSON_DECODE_INTO,
                LTy::Ptr,
                d,
                ls,
                ld,
                0,
                0,
                *shape,
            ));
        }
        T::JsonParse { shape, src } => {
            let ls = a(idmap, *src);
            let d = dst_lid(em, idmap, tymap, LTy::Ptr);
            if d != NO_DST {
                tir_ty.insert(d, anagama_tir::Ty::Obj(*shape));
            }
            em.emit(Inst::new(op::JSON_PARSE, LTy::Ptr, d, ls, 0, 0, 0, *shape));
        }
        T::Print { value, newline } => {
            let lv = a(idmap, *value);
            let vt = tymap.get(&lv).copied().unwrap_or(LTy::F64);
            // Kind-chain encoding for PRINT_ARR aux: 3 bits per nesting
            // level, level 0 = outermost element kind
            // (0 num, 1 bool, 2 str, 3 obj, 4 array). Single-level codes
            // 0..3 are the depth-1 special case.
            let arr_kind_code = {
                // aux digits are per-level ELEMENT kinds (3 bits each):
                // Arr(Num) -> 0, Arr(Arr(Str)) -> 4 | (2 << 3) = 20.
                fn digit(ty: &anagama_tir::Ty) -> Option<u32> {
                    match ty {
                        anagama_tir::Ty::Num | anagama_tir::Ty::Any => Some(0),
                        anagama_tir::Ty::Bool => Some(1),
                        anagama_tir::Ty::Str => Some(2),
                        anagama_tir::Ty::Obj(_) => Some(3),
                        anagama_tir::Ty::Arr(_) => Some(4),
                        _ => None,
                    }
                }
                fn chain_code(ty: &anagama_tir::Ty, depth: u32) -> Option<u32> {
                    if depth > 10 {
                        return None;
                    }
                    match ty {
                        anagama_tir::Ty::Arr(elem) => {
                            let rest = if matches!(&**elem, anagama_tir::Ty::Arr(_)) {
                                chain_code(elem, depth + 1)?
                            } else {
                                0
                            };
                            Some(digit(elem)? | (rest << 3))
                        }
                        _ => None,
                    }
                }
                match tir_ty.get(&lv) {
                    Some(ty @ anagama_tir::Ty::Arr(_)) => chain_code(ty, 0),
                    _ => None,
                }
            };
            let mut operand = lv;
            let opcode = if matches!(tir_ty.get(&lv), Some(anagama_tir::Ty::Obj(_))) {
                // Object values print via PRINT_OBJ on every backend
                // (PRINT_STR on an object pointer is garbage on CG tiers).
                op::PRINT_OBJ
            } else if arr_kind_code.is_some() {
                op::PRINT_ARR
            } else if matches!(tir_ty.get(&lv), Some(anagama_tir::Ty::Null)) {
                // ConstNull lowers to pointer 0, which has no string handle
                // to render; print JS "null" directly.
                if !em.strings.iter().any(|s| s == "null") {
                    em.strings.push("null".into());
                }
                let idx = em.strings.iter().position(|s| s == "null").unwrap() as u32;
                operand = em.const_str_plain(idx);
                op::PRINT_STR
            } else if matches!(tir_ty.get(&lv), Some(anagama_tir::Ty::Void)) && vt == LTy::Ptr {
                // The undefined sentinel is a reserved pointer, not a
                // string handle; print JS "undefined" directly.
                if !em.strings.iter().any(|s| s == "undefined") {
                    em.strings.push("undefined".into());
                }
                let idx = em.strings.iter().position(|s| s == "undefined").unwrap() as u32;
                operand = em.const_str_plain(idx);
                op::PRINT_STR
            } else if matches!(tir_ty.get(&lv), Some(anagama_tir::Ty::Any)) && vt == LTy::F64 {
                // Dynamic values carry their runtime kind in NaN-boxed
                // bits; the host decodes str/bool/null/undefined before
                // printing instead of treating every F64 as a number.
                op::PRINT_DYN
            } else {
                match vt {
                    LTy::F64 => op::PRINT_NUM,
                    LTy::I64 => op::PRINT_BOOL,
                    // Strings (and, as a recorded approximation, arrays:
                    // JS array display has no LIR op yet).
                    LTy::Ptr => op::PRINT_STR,
                    LTy::Void => op::PRINT_NUM,
                }
            };
            let aux = if opcode == op::PRINT_ARR {
                arr_kind_code.unwrap_or(0)
            } else {
                0
            };
            em.emit(Inst::new(opcode, LTy::Void, NO_DST, operand, 0, 0, 0, aux));
            if *newline {
                if !em.strings.iter().any(|s| s == "\n") {
                    em.strings.push("\n".into());
                }
                let idx = em.strings.iter().position(|s| s == "\n").unwrap() as u32;
                let sp = em.const_str_plain(idx);
                em.emit(Inst::new(op::PRINT_STR, LTy::Void, NO_DST, sp, 0, 0, 0, 0));
            }
        }
    }
    Ok(())
}

pub fn cop_code(c: &anagama_tir::CmpOp) -> u32 {
    match c {
        anagama_tir::CmpOp::Eq => 0,
        anagama_tir::CmpOp::Ne => 1,
        anagama_tir::CmpOp::Lt => 2,
        anagama_tir::CmpOp::Le => 3,
        anagama_tir::CmpOp::Gt => 4,
        anagama_tir::CmpOp::Ge => 5,
    }
}

pub fn guard_kind_code(kind: &str) -> u32 {
    match kind {
        "number" => 0,
        "string" => 1,
        "boolean" => 2,
        "object" => 3,
        _ => 4,
    }
}

impl LirEmitter {
    pub fn const_str_plain(&mut self, idx: u32) -> u32 {
        let dst = self.alloc_id();
        self.blocks[self.cur]
            .insts
            .push(Inst::new(op::CONST_STR, LTy::Ptr, dst, 0, 0, 0, 0, idx));
        dst
    }
}

fn arg_pool_span(inst: &Inst, pool_len: usize) -> (bool, usize, usize) {
    let start = inst.imm;
    if start < 0 {
        return (false, 0, 0);
    }
    let cnt = i64::from(inst.c);
    let Some(end) = start.checked_add(cnt) else {
        return (false, 0, 0);
    };
    if end > pool_len as i64 {
        return (false, 0, 0);
    }
    (true, start as usize, cnt as usize)
}

pub fn validate(m: &LirModule) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    for f in &m.functions {
        if f.blocks.is_empty() {
            errs.push(format!("{}: no blocks", f.name));
            continue;
        }
        let value_count = f.value_count;
        if f.params.len() as u32 > value_count {
            errs.push(format!(
                "{}: {} params exceed value_count {value_count}",
                f.name,
                f.params.len()
            ));
        }
        for b in &f.blocks {
            if b.param_ids.len() != b.param_tys.len() {
                errs.push(format!(
                    "{}: {} param tys but {} param ids",
                    f.name,
                    b.param_tys.len(),
                    b.param_ids.len()
                ));
            }
            for id in &b.param_ids {
                if *id >= value_count {
                    errs.push(format!("{}: param id {id} >= value_count", f.name));
                }
            }
        }
        for (bi, b) in f.blocks.iter().enumerate() {
            for inst in &b.insts {
                if inst.dst != NO_DST && inst.dst >= value_count {
                    errs.push(format!("{} bb{bi}: dst {} out of range", f.name, inst.dst));
                }
                // Pool/index checks for ops whose operands index module
                // tables (RefVm and backends assume these hold).
                match inst.op {
                    op::CONST_NUM => {
                        if inst.imm < 0 || inst.imm as usize >= f.consts.len() {
                            errs.push(format!(
                                "{} bb{bi}: const_num index {} out of range (consts={})",
                                f.name,
                                inst.imm,
                                f.consts.len()
                            ));
                        }
                    }
                    op::CONST_STR => {
                        if inst.aux as usize >= f.strings.len() {
                            errs.push(format!(
                                "{} bb{bi}: const_str index {} out of range (strings={})",
                                f.name,
                                inst.aux,
                                f.strings.len()
                            ));
                        }
                    }
                    op::CALL | op::CALL_INDIRECT => {
                        if inst.aux as usize >= m.functions.len() {
                            errs.push(format!(
                                "{} bb{bi}: call target {} out of range (functions={})",
                                f.name,
                                inst.aux,
                                m.functions.len()
                            ));
                        }
                    }
                    op::JSON_PARSE | op::JSON_DECODE_INTO
                        if inst.aux as usize >= m.shapes.len() =>
                    {
                        errs.push(format!(
                            "{} bb{bi}: json shape {} out of range (shapes={})",
                            f.name,
                            inst.aux,
                            m.shapes.len()
                        ));
                    }
                    _ => {}
                }
                match inst_uses(f, inst) {
                    Ok(uses) => {
                        for u in uses {
                            if (u as usize) >= f.value_count as usize {
                                errs.push(format!("{} bb{bi}: use v{u} out of range", f.name));
                            }
                        }
                    }
                    Err(msg) => errs.push(format!("{} bb{bi}: {msg}", f.name)),
                }
            }
            let check_branch = |block: usize, args: &[u32], errs: &mut Vec<String>| {
                match f.blocks.get(block) {
                    Some(tb) => {
                        if tb.param_ids.len() != args.len() {
                            errs.push(format!(
                                "{} bb{bi}: branch arity {} != {}",
                                f.name,
                                args.len(),
                                tb.param_ids.len()
                            ));
                        }
                    }
                    None => errs.push(format!("{} bb{bi}: missing block {block}", f.name)),
                }
                for u in args {
                    if *u >= value_count {
                        errs.push(format!("{} bb{bi}: branch use v{u} out of range", f.name));
                    }
                }
            };
            match &b.term {
                LTerm::Return(v) => {
                    if let Some(id) = v
                        && *id >= value_count
                    {
                        errs.push(format!("{} bb{bi}: return use v{id} out of range", f.name));
                    }
                }
                LTerm::Branch { block, args } => check_branch(*block, args, &mut errs),
                LTerm::CondBranch {
                    cond,
                    then_block,
                    then_args,
                    else_block,
                    else_args,
                } => {
                    if *cond >= value_count {
                        errs.push(format!("{} bb{bi}: cond use v{cond} out of range", f.name));
                    }
                    check_branch(*then_block, then_args, &mut errs);
                    check_branch(*else_block, else_args, &mut errs);
                }
            }
        }
        errs.extend(check_lir_ssa(f));
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

fn inst_uses(f: &LirFunction, inst: &Inst) -> Result<Vec<u32>, &'static str> {
    Ok(match inst.op {
        op::CONST_NUM
        | op::CONST_INT
        | op::CONST_STR
        | op::ALLOC_OBJ
        | op::ALLOC_ARR
        | op::NOP
        | op::CONST_FN
        | op::LOAD_GLOBAL => vec![],
        op::JSON_STRINGIFY_OBJ | op::JSON_ESCAPE_STR | op::STORE_GLOBAL | op::FREE_ARR => {
            vec![inst.a]
        }
        op::CALL_INDIRECT => {
            let (ok, start, cnt) = arg_pool_span(inst, f.arg_pool.len());
            if !ok {
                return Err("indirect call arg pool out of range");
            }
            let mut v = f.arg_pool[start..start + cnt].to_vec();
            v.push(inst.a);
            v
        }
        op::HOST_CALL | op::HOST_IO => {
            let (ok, start, cnt) = arg_pool_span(inst, f.arg_pool.len());
            if !ok {
                return Err("host call arg pool out of range");
            }
            f.arg_pool[start..start + cnt].to_vec()
        }
        op::CALL => {
            let (ok, start, cnt) = arg_pool_span(inst, f.arg_pool.len());
            if !ok {
                return Err("call arg pool out of range");
            }
            f.arg_pool[start..start + cnt].to_vec()
        }
        _ => vec![inst.a, inst.b, inst.c],
    })
}

fn lterm_successors(term: &LTerm, n: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut push = |b: usize| {
        if b < n {
            out.push(b);
        }
    };
    match term {
        LTerm::Branch { block, .. } => push(*block),
        LTerm::CondBranch {
            then_block,
            else_block,
            ..
        } => {
            push(*then_block);
            push(*else_block);
        }
        LTerm::Return(_) => {}
    }
    out
}

fn lterm_uses(term: &LTerm) -> Vec<u32> {
    match term {
        LTerm::Return(Some(id)) => vec![*id],
        LTerm::Branch { args, .. } => args.clone(),
        LTerm::CondBranch {
            cond,
            then_args,
            else_args,
            ..
        } => {
            let mut out = vec![*cond];
            out.extend_from_slice(then_args);
            out.extend_from_slice(else_args);
            out
        }
        LTerm::Return(None) => Vec::new(),
    }
}

/// SSA def-before-use: every value is defined once (function param, block
/// param, or instruction dst) and every use is dominated by its definition.
/// Unreachable blocks are exempt from dominance but still require a single
/// in-range definition.
fn check_lir_ssa(f: &LirFunction) -> Vec<String> {
    let mut errs = Vec::new();
    if f.blocks.is_empty() {
        return errs;
    }
    let vc = f.value_count as usize;
    let n = f.blocks.len();
    let succs: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| lterm_successors(&b.term, n))
        .collect();
    let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, ss) in succs.iter().enumerate() {
        for &s in ss {
            preds[s].push(b);
        }
    }
    let mut reachable = vec![false; n];
    reachable[0] = true;
    let mut stack = vec![0usize];
    while let Some(b) = stack.pop() {
        for &s in &succs[b] {
            if !reachable[s] {
                reachable[s] = true;
                stack.push(s);
            }
        }
    }
    let mut dom = vec![vec![false; n]; n];
    for b in 0..n {
        if reachable[b] {
            dom[b].copy_from_slice(&reachable);
        }
    }
    if reachable[0] {
        dom[0] = vec![false; n];
        dom[0][0] = true;
    }
    loop {
        let mut changed = false;
        for b in 1..n {
            if !reachable[b] {
                continue;
            }
            let mut newset: Option<Vec<bool>> = None;
            for &p in &preds[b] {
                if !reachable[p] {
                    continue;
                }
                match &mut newset {
                    None => newset = Some(dom[p].clone()),
                    Some(acc) => {
                        for x in 0..n {
                            acc[x] = acc[x] && dom[p][x];
                        }
                    }
                }
            }
            let mut newset = newset.unwrap_or_else(|| vec![false; n]);
            newset[b] = true;
            if newset != dom[b] {
                dom[b] = newset;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut def_count = vec![0u32; vc];
    let mut def_blocks: Vec<Vec<usize>> = vec![Vec::new(); vc];
    for id in 0..(f.params.len() as u32).min(f.value_count) {
        def_count[id as usize] += 1;
        def_blocks[id as usize].push(0);
    }
    for (bi, b) in f.blocks.iter().enumerate() {
        for id in &b.param_ids {
            if (*id as usize) < vc {
                def_count[*id as usize] += 1;
                def_blocks[*id as usize].push(bi);
            }
        }
        for inst in &b.insts {
            if inst.dst != NO_DST && (inst.dst as usize) < vc {
                def_count[inst.dst as usize] += 1;
                def_blocks[inst.dst as usize].push(bi);
            }
        }
    }
    for (id, &count) in def_count.iter().enumerate() {
        if count > 1 {
            errs.push(format!(
                "{}: value v{id} defined {count} times (SSA)",
                f.name
            ));
        }
    }
    for (bi, b) in f.blocks.iter().enumerate() {
        let mut avail = vec![false; vc];
        if reachable[bi] {
            for id in 0..(f.params.len() as u32).min(f.value_count) {
                avail[id as usize] = true;
            }
            for (d, dominated) in dom[bi].iter().enumerate() {
                if d == bi || !*dominated {
                    continue;
                }
                for (id, blocks) in def_blocks.iter().enumerate() {
                    if blocks.contains(&d) && def_count[id] == 1 {
                        avail[id] = true;
                    }
                }
            }
        } else {
            for (id, blocks) in def_blocks.iter().enumerate() {
                if !blocks.is_empty() && def_count[id] == 1 {
                    avail[id] = true;
                }
            }
        }
        for id in &b.param_ids {
            if (*id as usize) < vc {
                avail[*id as usize] = true;
            }
        }
        for inst in &b.insts {
            if let Ok(uses) = inst_uses(f, inst) {
                for u in uses {
                    if (u as usize) >= vc {
                        continue;
                    }
                    if !avail[u as usize] {
                        errs.push(format!(
                            "{} bb{bi}: use of v{u} before its definition",
                            f.name
                        ));
                    }
                }
            }
            if inst.dst != NO_DST && (inst.dst as usize) < vc {
                avail[inst.dst as usize] = true;
            }
        }
        for u in lterm_uses(&b.term) {
            if (u as usize) >= vc {
                continue;
            }
            if !avail[u as usize] {
                errs.push(format!(
                    "{} bb{bi}: terminator uses v{u} before its definition",
                    f.name
                ));
            }
        }
    }
    errs
}

// ---------- reference interpreter over LIR ----------

#[derive(Debug, Clone)]
pub enum HeapObj {
    Slots(Vec<i64>),
    Str(String),
    Arr(Vec<i64>),
}

pub struct RefVm<'m> {
    pub module: &'m LirModule,
    host: Option<Box<dyn anagama_host::Host>>,
    pub heap: hashbrown::HashMap<i64, HeapObj, foldhash::fast::RandomState>,
    next_heap: i64,
    pub output: Vec<String>,
    line: String,
    line_has_arg: bool,
    depth: usize,
    step_limit: u64,
}

fn fbits(v: f64) -> i64 {
    v.to_bits() as i64
}
fn frombits(v: i64) -> f64 {
    f64::from_bits(v as u64)
}

/// PAH56: display of a raw F64 slot; the reserved marker is `undefined`.
pub fn fmt_slot_num(bits: i64) -> String {
    if bits as u64 == anagama_tir::UNDEF_MARKER_BITS {
        "undefined".into()
    } else {
        fmt_num(frombits(bits))
    }
}

/// PAH56: join/ToString of a raw F64 slot; `undefined` is empty text.
pub fn fmt_join_num(bits: i64) -> String {
    if bits as u64 == anagama_tir::UNDEF_MARKER_BITS {
        String::new()
    } else {
        fmt_num(frombits(bits))
    }
}

impl<'m> RefVm<'m> {
    pub fn new(module: &'m LirModule) -> Self {
        let mut heap = hashbrown::HashMap::with_hasher(foldhash::fast::RandomState::default());
        // The undefined sentinel renders as "undefined" through the
        // ordinary string path (print, concat, length), while STR_EQ
        // still distinguishes it by identity.
        heap.insert(UNDEF_STR, HeapObj::Str("undefined".into()));
        Self {
            module,
            heap,
            next_heap: 1,
            output: Vec::new(),
            line: String::new(),
            line_has_arg: false,
            depth: 0,
            host: None,
            step_limit: 200_000_000,
        }
    }

    /// Cap block-step count (deterministic bounded fuzzing).
    pub fn with_step_limit(mut self, limit: u64) -> Self {
        self.step_limit = limit;
        self
    }

    pub fn with_host(mut self, host: Box<dyn anagama_host::Host>) -> Self {
        self.host = Some(host);
        self
    }
    fn alloc(&mut self, o: HeapObj) -> i64 {
        let id = self.next_heap;
        self.next_heap += 1;
        self.heap.insert(id, o);
        id
    }
    pub fn call(&mut self, name: &str, args: &[i64]) -> Result<i64, String> {
        if self.depth > 4096 {
            return Err("depth".into());
        }
        let f = self
            .module
            .function(name)
            .ok_or_else(|| format!("no fn {name}"))?
            .clone();
        self.depth += 1;
        let r = self.exec(&f, args);
        self.depth -= 1;
        r
    }
    fn truthy(&self, v: i64, ty_map: &HashMap<u32, LTy>, id: u32) -> bool {
        match ty_map.get(&id).copied().unwrap_or(LTy::I64) {
            LTy::F64 => frombits(v) != 0.0,
            _ => v != 0,
        }
    }
    fn exec(&mut self, f: &LirFunction, args: &[i64]) -> Result<i64, String> {
        let mut vals: Vec<i64> = vec![0; f.value_count as usize];
        for (i, a) in args.iter().enumerate() {
            vals[i] = *a;
        }
        // type map by scanning inst tys + params + block params
        let mut tymap: HashMap<u32, LTy> = HashMap::new();
        for (i, t) in f.params.iter().enumerate() {
            tymap.insert(i as u32, *t);
        }
        for b in &f.blocks {
            for (id, t) in b.param_ids.iter().zip(b.param_tys.iter()) {
                tymap.insert(*id, *t);
            }
            for inst in &b.insts {
                if inst.dst != NO_DST {
                    tymap.insert(inst.dst, inst.ty());
                }
            }
        }
        let mut bi = 0usize;
        let mut steps: u64 = 0;
        loop {
            steps += 1;
            if steps > self.step_limit {
                return Err("step limit".into());
            }
            let block = f.blocks[bi].clone();
            for inst in &block.insts {
                self.exec_inst(f, inst, &mut vals)?;
            }
            match &block.term {
                LTerm::Return(v) => return Ok(v.map(|id| vals[id as usize]).unwrap_or(0)),
                LTerm::Branch { block: tb, args } => {
                    let av: Vec<i64> = args.iter().map(|id| vals[*id as usize]).collect();
                    for (id, v) in f.blocks[*tb].param_ids.iter().zip(av) {
                        vals[*id as usize] = v;
                    }
                    bi = *tb;
                }
                LTerm::CondBranch {
                    cond,
                    then_block,
                    then_args,
                    else_block,
                    else_args,
                } => {
                    let c = vals[*cond as usize];
                    let take = self.truthy(c, &tymap, *cond);
                    let (tb, ta) = if take {
                        (*then_block, then_args)
                    } else {
                        (*else_block, else_args)
                    };
                    let av: Vec<i64> = ta.iter().map(|id| vals[*id as usize]).collect();
                    for (id, v) in f.blocks[tb].param_ids.iter().zip(av) {
                        vals[*id as usize] = v;
                    }
                    bi = tb;
                }
            }
        }
    }
    fn exec_inst(&mut self, f: &LirFunction, inst: &Inst, vals: &mut [i64]) -> Result<(), String> {
        let get = |vals: &[i64], i: u32| -> i64 { vals[i as usize] };
        let set = |vals: &mut [i64], inst: &Inst, v: i64| {
            if inst.dst != NO_DST {
                vals[inst.dst as usize] = v;
            }
        };
        match inst.op {
            op::NOP => {}
            op::CONST_NUM => set(vals, inst, fbits(f.consts[inst.imm as usize])),
            op::CONST_INT => set(vals, inst, inst.imm),
            op::CONST_STR => {
                let s = f.strings[inst.aux as usize].clone();
                let id = self.alloc(HeapObj::Str(s));
                set(vals, inst, id);
            }
            op::ADD_F | op::SUB_F | op::MUL_F | op::DIV_F | op::REM_F | op::POW_F => {
                let (x, y) = (frombits(get(vals, inst.a)), frombits(get(vals, inst.b)));
                let r = match inst.op {
                    op::ADD_F => x + y,
                    op::SUB_F => x - y,
                    op::MUL_F => x * y,
                    op::DIV_F => x / y,
                    // Batch PAH3 (D11): JS-exact pow.
                    op::POW_F => anagama_interp::js_pow(x, y),
                    _ => x % y,
                };
                set(vals, inst, fbits(r));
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
                let (x, y) = (get(vals, inst.a), get(vals, inst.b));
                let r = match inst.op {
                    op::ADD_I => x.wrapping_add(y),
                    op::SUB_I => x.wrapping_sub(y),
                    op::MUL_I => x.wrapping_mul(y),
                    op::AND_I => x & y,
                    op::OR_I => x | y,
                    op::XOR_I => x ^ y,
                    // i64 shift counts mask &63 on every hardware
                    // backend (LSLV/x86 cl/wasm i64.shl); JS &31
                    // masking is emitted at lowering. RefVm must
                    // match the LIR contract (Batch EM fix: &31
                    // here broke 32-bit wrapping sequences).
                    op::SHL_I => x << (y as u32 & 63),
                    op::SHR_I => x >> (y as u32 & 63),
                    _ => ((x as u64) >> (y as u32 & 63)) as i64,
                };
                set(vals, inst, r);
            }
            op::CMP_F | op::CMP_I => {
                let r = if inst.op == op::CMP_F {
                    let (x, y) = (frombits(get(vals, inst.a)), frombits(get(vals, inst.b)));
                    cmp_op(inst.aux, x == y, x != y, x < y, x <= y, x > y, x >= y)
                } else {
                    let (x, y) = (get(vals, inst.a), get(vals, inst.b));
                    cmp_op(inst.aux, x == y, x != y, x < y, x <= y, x > y, x >= y)
                };
                set(vals, inst, if r { 1 } else { 0 });
            }
            op::NEG_F => set(vals, inst, fbits(-frombits(get(vals, inst.a)))),
            op::NOT_I => set(vals, inst, if get(vals, inst.a) == 0 { 1 } else { 0 }),
            op::TO_INT_F => set(vals, inst, frombits(get(vals, inst.a)).trunc() as i64),
            op::TO_NUM_I => set(vals, inst, fbits(get(vals, inst.a) as f64)),
            op::COPY => set(vals, inst, get(vals, inst.a)),
            // PAH56: the raw 8-byte slot representation is already the
            // bit pattern for both F64 and I64, so a reinterpret is a move.
            op::BITCAST => set(vals, inst, get(vals, inst.a)),
            op::PRINT_DYN => {
                let bits = get(vals, inst.a);
                let s = self.dyn_display(bits);
                self.push_out(&s);
            }
            op::TYPEOF_DYN => {
                let bits = get(vals, inst.a);
                let name = match dyn_kind(bits) {
                    DynKind::Num => "number",
                    DynKind::Str => "string",
                    DynKind::Arr | DynKind::Obj | DynKind::Null => "object",
                    DynKind::Bool => "boolean",
                    DynKind::Undef => "undefined",
                };
                let id = self.alloc(HeapObj::Str(name.to_string()));
                set(vals, inst, id);
            }
            op::EQ_DYN | op::SAME_VALUE_DYN => {
                let ba = get(vals, inst.a);
                let bb = get(vals, inst.b);
                let ka = dyn_kind(ba);
                let kb = dyn_kind(bb);
                let same = inst.op == op::SAME_VALUE_DYN;
                let r = match (ka, kb) {
                    (DynKind::Num, DynKind::Num) => {
                        let x = frombits(ba);
                        let y = frombits(bb);
                        if same {
                            x.to_bits() == y.to_bits()
                        } else {
                            x == y
                        }
                    }
                    (DynKind::Str, DynKind::Str) => {
                        let sa = self.str_of(dyn_tag_payload(ba) as i64);
                        let sb = self.str_of(dyn_tag_payload(bb) as i64);
                        anagama_interp::js_units(&sa) == anagama_interp::js_units(&sb)
                    }
                    (DynKind::Arr, DynKind::Arr) | (DynKind::Obj, DynKind::Obj) => {
                        dyn_tag_payload(ba) == dyn_tag_payload(bb)
                    }
                    (DynKind::Bool, DynKind::Bool) => dyn_tag_payload(ba) == dyn_tag_payload(bb),
                    (DynKind::Null, DynKind::Null) | (DynKind::Undef, DynKind::Undef) => true,
                    _ => false,
                };
                set(vals, inst, if r { 1 } else { 0 });
            }
            op::DYN_INDEX => {
                let bits = get(vals, inst.a);
                let idx = get(vals, inst.b);
                let undef = anagama_tir::UNDEF_MARKER_BITS as i64;
                let r = match dyn_kind(bits) {
                    DynKind::Arr => {
                        let id = dyn_tag_payload(bits) as i64;
                        match self.heap.get(&id) {
                            Some(HeapObj::Arr(a))
                                if idx >= 0 && (idx as usize) < a[0].max(0) as usize =>
                            {
                                a[(idx as usize) + 1]
                            }
                            _ => undef,
                        }
                    }
                    DynKind::Str => {
                        let id = dyn_tag_payload(bits) as i64;
                        let s = self.str_of(id);
                        if idx >= 0 {
                            match anagama_interp::utf16_char_at(&s, idx as usize) {
                                Some(ch) => {
                                    let sid = self.alloc(HeapObj::Str(ch));
                                    anagama_tir::DYN_TAG_STR as i64 | sid
                                }
                                None => undef,
                            }
                        } else {
                            undef
                        }
                    }
                    _ => undef,
                };
                set(vals, inst, r);
            }
            op::GUARD => {
                let v = get(vals, inst.a);
                let kind_ok = match inst.aux {
                    4 => true,
                    3 => matches!(
                        self.heap.get(&v),
                        Some(HeapObj::Slots(_)) | Some(HeapObj::Arr(_))
                    ),
                    1 => matches!(self.heap.get(&v), Some(HeapObj::Str(_))),
                    _ => true,
                };
                if !kind_ok {
                    return Err("guard failed in LIR ref interp".into());
                }
                set(vals, inst, v);
            }
            op::LOAD_SLOT => {
                let o = get(vals, inst.a);
                let r = match self.heap.get(&o) {
                    Some(HeapObj::Slots(s)) => s.get(inst.aux as usize).copied().unwrap_or(0),
                    _ => 0,
                };
                set(vals, inst, r);
            }
            op::STORE_SLOT => {
                let o = get(vals, inst.a);
                let v = get(vals, inst.b);
                if let Some(HeapObj::Slots(s)) = self.heap.get_mut(&o) {
                    if inst.aux as usize >= s.len() {
                        return Err(format!(
                            "RefVm STORE_SLOT index {} out of range (slots={}) in {}",
                            inst.aux,
                            s.len(),
                            f.name
                        ));
                    }
                    s[inst.aux as usize] = v;
                }
            }
            op::ALLOC_OBJ => {
                let id = self.alloc(HeapObj::Slots(vec![0; inst.aux as usize]));
                set(vals, inst, id);
            }
            op::ALLOC_ARR => {
                let mut v = vec![0i64; inst.aux as usize + 1];
                v[0] = inst.aux as i64;
                let id = self.alloc(HeapObj::Arr(v));
                set(vals, inst, id);
            }
            op::FREE_ARR => {
                let o = get(vals, inst.a);
                self.heap.remove(&o);
            }
            op::LOAD_ARR => {
                // Batch OD (agent6 S1): bounds-checked load —
                // out-of-range reads yield undefined bits (NaN
                // for F64/I64, null for Ptr) instead of panics
                // or wrapped garbage.
                let o = get(vals, inst.a);
                let i = get(vals, inst.b);
                let undef = if inst.ty() == LTy::Ptr {
                    0
                } else {
                    f64::NAN.to_bits() as i64
                };
                let r = match self.heap.get(&o) {
                    Some(HeapObj::Arr(a)) => {
                        let len = (a[0] as usize).min(a.len().saturating_sub(1));
                        if i >= 0 && (i as usize) < len {
                            a[(i as usize) + 1]
                        } else {
                            undef
                        }
                    }
                    _ => undef,
                };
                set(vals, inst, r);
            }
            op::STORE_ARR => {
                // D6: out-of-range stores are a loud Err with T0's
                // exact message (negative indices included).
                let o = get(vals, inst.a);
                let i = get(vals, inst.b);
                let v = get(vals, inst.c);
                if let Some(HeapObj::Arr(a)) = self.heap.get_mut(&o) {
                    let len = (a[0] as usize).min(a.len().saturating_sub(1));
                    if i < 0 || (i as usize) >= len {
                        return Err(format!("array index {i} out of bounds (len {len})"));
                    }
                    a[(i as usize) + 1] = v;
                }
            }
            op::ARR_LEN => {
                let o = get(vals, inst.a);
                let n = match self.heap.get(&o) {
                    Some(HeapObj::Arr(a)) => a[0],
                    Some(HeapObj::Str(s)) => anagama_interp::utf16_len(s) as i64,
                    _ => 0,
                };
                set(vals, inst, n);
            }
            op::STR_LEN => {
                // D9: always UTF-16 code units; a non-string operand has
                // no units (0), mirroring ARR_LEN's unknown-object arm.
                let o = get(vals, inst.a);
                let n = match self.heap.get(&o) {
                    Some(HeapObj::Str(s)) => anagama_interp::utf16_len(s) as i64,
                    _ => 0,
                };
                set(vals, inst, n);
            }
            op::STR_CONCAT => {
                let sa = self.str_of(get(vals, inst.a));
                let sb = self.str_of(get(vals, inst.b));
                let id = self.alloc(HeapObj::Str(anagama_interp::js_concat(&sa, &sb)));
                set(vals, inst, id);
            }
            op::STR_EQ => {
                let (a, b) = (get(vals, inst.a), get(vals, inst.b));
                // The undefined sentinel is only === itself, never the
                // real string "undefined".
                let r = if a == UNDEF_STR || b == UNDEF_STR {
                    a == b
                } else {
                    let sa = self.str_of(a);
                    let sb = self.str_of(b);
                    anagama_interp::js_units(&sa) == anagama_interp::js_units(&sb)
                };
                set(vals, inst, if r { 1 } else { 0 });
            }
            op::STR_CHAR_AT => {
                let s = self.str_of(get(vals, inst.a));
                let idx = get(vals, inst.b);
                // D9: UTF-16 code-unit index (trailing surrogate unit
                // reads ""), shared with the T0 helper and the hosts.
                let ch = if idx < 0 {
                    "undefined".to_string()
                } else {
                    anagama_interp::utf16_char_at(&s, idx as usize)
                        .unwrap_or_else(|| "undefined".to_string())
                };
                let id = self.alloc(HeapObj::Str(ch));
                set(vals, inst, id);
            }
            op::STR_UPPER
            | op::STR_LOWER
            | op::STR_TRIM
            | op::STR_TRIM_START
            | op::STR_TRIM_END => {
                let s = self.str_of(get(vals, inst.a));
                let out = match inst.op {
                    op::STR_UPPER => s.to_uppercase(),
                    op::STR_LOWER => s.to_lowercase(),
                    op::STR_TRIM_START => anagama_interp::str_trim_start(&s),
                    op::STR_TRIM_END => anagama_interp::str_trim_end(&s),
                    _ => anagama_interp::str_trim(&s),
                };
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::STR_INCLUDES => {
                let s = self.str_of(get(vals, inst.a));
                let needle = self.str_of(get(vals, inst.b));
                set(
                    vals,
                    inst,
                    if anagama_interp::utf16_includes(&s, &needle, 0) {
                        1
                    } else {
                        0
                    },
                );
            }
            op::INT_TO_STR => {
                let n = get(vals, inst.a);
                let id = self.alloc(HeapObj::Str(n.to_string()));
                set(vals, inst, id);
            }
            op::TYPEOF_ARRIDX => {
                let flag = get(vals, inst.a);
                let code = get(vals, inst.b);
                let s = if flag == 0 {
                    "undefined"
                } else if flag == 2 {
                    "boolean"
                } else {
                    match code {
                        0 => "number",
                        1 => "boolean",
                        2 => "string",
                        _ => "object",
                    }
                };
                let id = self.alloc(HeapObj::Str(s.to_string()));
                set(vals, inst, id);
            }
            op::BOOL_TO_STR => {
                let n = get(vals, inst.a);
                let id = self.alloc(HeapObj::Str(
                    if n != 0 { "true" } else { "false" }.to_string(),
                ));
                set(vals, inst, id);
            }
            op::NUM_TO_STR => {
                let n = frombits(get(vals, inst.a));
                let s = anagama_interp::js_num_to_string(n);
                let id = self.alloc(HeapObj::Str(s));
                set(vals, inst, id);
            }
            op::STR_SLICE => {
                let s = self.str_of(get(vals, inst.a));
                let start = get(vals, inst.b);
                let end = get(vals, inst.c);
                // D9: positions and the result are UTF-16 code units.
                let len = anagama_interp::utf16_len(&s) as i64;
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
                let out = anagama_interp::utf16_slice(&s, lo, hi).to_string();
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::STR_INDEX_OF | op::STR_LAST_INDEX_OF | op::STR_STARTS_WITH | op::STR_ENDS_WITH => {
                let s = self.str_of(get(vals, inst.a));
                let needle = self.str_of(get(vals, inst.b));
                let pos = get(vals, inst.c);
                // D9: every position and result is a UTF-16 code unit.
                // JS clamps a negative position to 0 and one past the end
                // to the length (i64::MAX is the "to the end" sentinel).
                let len = anagama_interp::utf16_len(&s) as i64;
                let p = pos.clamp(0, len) as usize;
                let r: i64 = match inst.op {
                    op::STR_INDEX_OF => anagama_interp::utf16_index_of(&s, &needle, p),
                    op::STR_LAST_INDEX_OF => anagama_interp::utf16_last_index_of(&s, &needle, p),
                    op::STR_STARTS_WITH => anagama_interp::utf16_starts_with(&s, &needle, p) as i64,
                    _ => anagama_interp::utf16_ends_with(&s, &needle, p) as i64,
                };
                set(vals, inst, r);
            }
            op::STR_CHAR_CODE => {
                let s = self.str_of(get(vals, inst.a));
                let i = get(vals, inst.b);
                let n = str_char_code_at_mode(&s, i, inst.aux);
                set(vals, inst, n.to_bits() as i64);
            }
            op::STR_REPEAT => {
                let s = self.str_of(get(vals, inst.a));
                let n = get(vals, inst.b);
                let out = if n <= 0 || n > 1_000_000 {
                    String::new()
                } else {
                    s.repeat(n as usize)
                };
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::STR_CHAR => {
                let s = self.str_of(get(vals, inst.a));
                let i = get(vals, inst.b);
                // D9: UTF-16 code-unit index (trailing surrogate unit
                // is unrepresentable and reads "").
                let out = if i < 0 {
                    String::new()
                } else {
                    anagama_interp::utf16_char_at(&s, i as usize).unwrap_or_default()
                };
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::STR_SPLIT => {
                let s = self.str_of(get(vals, inst.a));
                let sep = self.str_of(get(vals, inst.b));
                let lim = get(vals, inst.c);
                let parts = anagama_interp::str_split(&s, &sep, lim);
                // Header-first layout (len at [0], elems after), like ALLOC_ARR.
                let mut v: Vec<i64> = vec![parts.len() as i64];
                for p in &parts {
                    let id = self.alloc(HeapObj::Str(p.clone()));
                    v.push(id);
                }
                let id = self.alloc(HeapObj::Arr(v));
                set(vals, inst, id);
            }
            op::REGEX_OP => {
                use crate::regex_engine as rx;
                let start = inst.imm as usize;
                let arg = |i: usize| vals[f.arg_pool[start + i] as usize];
                let pat = self.str_of(arg(0));
                let flags = self.str_of(arg(1));
                let subject = self.str_of(arg(2));
                let out = match inst.aux {
                    0 => {
                        // PAH53: test honors lastIndex for g/y regexes.
                        let obj = arg(3);
                        let start = match self.heap.get(&obj) {
                            Some(HeapObj::Arr(a)) => a.get(1).copied().unwrap_or(0),
                            _ => 0,
                        };
                        let (b, next) = rx::test_at(&pat, &flags, &subject, start)?;
                        if let Some(HeapObj::Arr(a)) = self.heap.get_mut(&obj)
                            && a.len() > 1
                        {
                            a[1] = next;
                        }
                        fbits(if b { 1.0 } else { 0.0 })
                    }
                    1 => {
                        // PAH53: exec honors lastIndex for g/y regexes.
                        let obj = arg(3);
                        let start = match self.heap.get(&obj) {
                            Some(HeapObj::Arr(a)) => a.get(1).copied().unwrap_or(0),
                            _ => 0,
                        };
                        let (m, next) = rx::exec_at(&pat, &flags, &subject, start)?;
                        if let Some(HeapObj::Arr(a)) = self.heap.get_mut(&obj)
                            && a.len() > 1
                        {
                            a[1] = next;
                        }
                        let elems: Vec<i64> = match m {
                            None => Vec::new(),
                            Some(m) => {
                                // Layout: [full, captures..., index, input].
                                // A non-participating capture is the
                                // undefined sentinel; index/input are
                                // hidden trailing metadata (the lowering
                                // subtracts 2 from exposed lengths).
                                let mut v = Vec::new();
                                for g in &m.groups {
                                    let id = match g {
                                        Some(s) => self.alloc(HeapObj::Str(s.clone())),
                                        None => UNDEF_STR,
                                    };
                                    v.push(id);
                                }
                                v.push(self.alloc(HeapObj::Str(m.index.to_string())));
                                v.push(self.alloc(HeapObj::Str(subject.clone())));
                                v
                            }
                        };
                        let mut v = vec![elems.len() as i64];
                        v.extend(elems);
                        self.alloc(HeapObj::Arr(v))
                    }
                    2 => {
                        let all = rx::host_match(&pat, &flags, &subject)?;
                        // Match arrays share the exec layout
                        // [matches..., index, input] with trailing hidden
                        // metadata so D1 consumers can treat every regex
                        // array uniformly. An empty result stays the empty
                        // no-match carrier (JS match returns null).
                        if all.is_empty() {
                            self.alloc(HeapObj::Arr(vec![0]))
                        } else {
                            let mut v = vec![(all.len() + 2) as i64];
                            for s in all {
                                v.push(self.alloc(HeapObj::Str(s)));
                            }
                            v.push(self.alloc(HeapObj::Str("0".to_string())));
                            v.push(self.alloc(HeapObj::Str(subject.clone())));
                            self.alloc(HeapObj::Arr(v))
                        }
                    }
                    3 => fbits(rx::host_search(&pat, &flags, &subject)? as f64),
                    4 => {
                        let limit = get(vals, f.arg_pool[start + 3]);
                        let parts = rx::host_split(&pat, &flags, &subject, limit)?;
                        let mut v = vec![parts.len() as i64];
                        for p in parts {
                            // A non-participating capture is real
                            // undefined, not the text "undefined".
                            let id = match p {
                                Some(s) => self.alloc(HeapObj::Str(s)),
                                None => UNDEF_STR,
                            };
                            v.push(id);
                        }
                        self.alloc(HeapObj::Arr(v))
                    }
                    5 | 6 => {
                        let repl = self.str_of(arg(3));
                        let global = inst.aux == 6 || flags.contains('g');
                        let s = rx::host_replace(&pat, &flags, &subject, &repl, global)?;
                        self.alloc(HeapObj::Str(s))
                    }
                    other => {
                        return Err(format!("RefVm REGEX_OP bad aux {other} in {}", f.name));
                    }
                };
                set(vals, inst, out);
            }
            // Batch PAA: sealed array search/join on raw slot bits.
            op::ARR_INDEX_OF | op::ARR_INCLUDES => {
                let arr_id = get(vals, inst.a);
                let needle = get(vals, inst.b);
                let from = get(vals, inst.c);
                let digit = inst.aux & 7;
                let slots: Vec<i64> = match self.heap.get(&arr_id) {
                    Some(HeapObj::Arr(v)) => v[1..].to_vec(),
                    _ => Vec::new(),
                };
                let len = slots.len() as i64;
                let start = if from < 0 {
                    (len + from).max(0)
                } else {
                    from.min(len)
                } as usize;
                let svz = inst.op == op::ARR_INCLUDES;
                let mut found: Option<usize> = None;
                for (i, &slot) in slots.iter().enumerate().skip(start) {
                    let hit = match digit {
                        0 => {
                            let (x, y) = (frombits(slot), frombits(needle));
                            x == y || (svz && x.is_nan() && y.is_nan())
                        }
                        1 => (slot != 0) == (needle != 0),
                        2 => self.str_of(slot) == self.str_of(needle),
                        _ => slot == needle,
                    };
                    if hit {
                        found = Some(i);
                        break;
                    }
                }
                let r = match (inst.op == op::ARR_INDEX_OF, found) {
                    (true, Some(i)) => i as i64,
                    (true, None) => -1,
                    (false, Some(_)) => 1,
                    (false, None) => 0,
                };
                set(vals, inst, r);
            }
            op::ARR_JOIN => {
                fn fmt_join(vm: &RefVm, id: i64, aux: u32, sep: &str, top: bool) -> String {
                    let kind = aux & 7;
                    let rest = aux >> 3;
                    match vm.heap.get(&id) {
                        Some(HeapObj::Arr(a)) => {
                            let use_sep = if top { sep } else { "," };
                            a[1..]
                                .iter()
                                .map(|v| match kind {
                                    4 => fmt_join(vm, *v, rest, use_sep, false),
                                    1 => {
                                        if *v != 0 {
                                            "true".to_string()
                                        } else {
                                            "false".to_string()
                                        }
                                    }
                                    2 => {
                                        // JS join renders a non-participating
                                        // capture (undefined) as empty text.
                                        if *v == UNDEF_STR {
                                            String::new()
                                        } else {
                                            vm.str_of(*v)
                                        }
                                    }
                                    3 => "[object Object]".to_string(),
                                    // PAH54: RegExp element -> /pattern/flags.
                                    5 => match vm.heap.get(v) {
                                        Some(HeapObj::Arr(p)) if p.len() >= 4 => {
                                            format!("/{}/{}", vm.str_of(p[2]), vm.str_of(p[3]))
                                        }
                                        _ => String::new(),
                                    },
                                    7 => match vm.heap.get(v) {
                                        Some(HeapObj::Arr(p)) if p.len() >= 3 => match p[1] {
                                            0 => String::new(),
                                            3 => vm.str_of(p[2]),
                                            _ => fmt_join_num(p[2]),
                                        },
                                        _ => String::new(),
                                    },
                                    _ => fmt_join_num(*v),
                                })
                                .collect::<Vec<_>>()
                                .join(use_sep)
                        }
                        _ => String::new(),
                    }
                }
                let sep = self.str_of(get(vals, inst.b));
                let s = fmt_join(self, get(vals, inst.a), inst.aux, &sep, true);
                let id = self.alloc(HeapObj::Str(s));
                set(vals, inst, id);
            }
            op::STR_SUBSTRING => {
                let s = self.str_of(get(vals, inst.a));
                let x = get(vals, inst.b);
                let y = get(vals, inst.c);
                // D9: positions are UTF-16 code units.
                let out = if inst.aux == 1 {
                    anagama_interp::utf16_substr(&s, x, y)
                } else {
                    anagama_interp::utf16_substring(&s, x, y)
                };
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::STR_AT => {
                let s = self.str_of(get(vals, inst.a));
                let i = get(vals, inst.b);
                // D9: UTF-16 code-unit index, negative from the end.
                let len = anagama_interp::utf16_len(&s) as i64;
                let i = if i < 0 { len + i } else { i };
                let out = if i < 0 {
                    None
                } else {
                    anagama_interp::utf16_char_at(&s, i as usize)
                };
                // Out of range is the real undefined sentinel, not text.
                let id = match out {
                    Some(c) => self.alloc(HeapObj::Str(c)),
                    None => UNDEF_STR,
                };
                set(vals, inst, id);
            }
            op::STR_REPLACE => {
                let s = self.str_of(get(vals, inst.a));
                let n = self.str_of(get(vals, inst.b));
                let r = self.str_of(get(vals, inst.c));
                let out = anagama_interp::str_replace(&s, &n, &r, inst.aux == 1);
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::STR_PAD => {
                let s = self.str_of(get(vals, inst.a));
                let target = get(vals, inst.b);
                let pad = self.str_of(get(vals, inst.c));
                // D9: target length is in UTF-16 code units.
                let out = anagama_interp::utf16_pad(&s, target, &pad, inst.aux == 0);
                let id = self.alloc(HeapObj::Str(out));
                set(vals, inst, id);
            }
            op::PARSE_NUM => {
                let s = self.str_of(get(vals, inst.a));
                let radix = get(vals, inst.b);
                let mode = get(vals, inst.c);
                set(
                    vals,
                    inst,
                    parse_str_to_num(&s, mode as u32, radix).to_bits() as i64,
                );
            }
            op::CONST_FN => {
                set(vals, inst, FNPTR_BASE + inst.aux as i64);
            }
            op::CALL_INDIRECT => {
                let start = inst.imm as usize;
                let cnt = inst.c as usize;
                let argv: Vec<i64> = f.arg_pool[start..start + cnt]
                    .iter()
                    .map(|id| vals[*id as usize])
                    .collect();
                let ptr = get(vals, inst.a);
                let idx = (ptr - FNPTR_BASE) as usize;
                if idx >= self.module.functions.len() {
                    // Native-address fnptr (from Cranelift-compiled code paths
                    // are not executed by RefVm; CONST_FN is the only source).
                    return Err(format!("indirect call through unknown fnptr {ptr}"));
                }
                let r = self.call(&self.module.functions[idx].name.clone(), &argv)?;
                set(vals, inst, r);
            }
            op::HOST_IO => {
                let start = inst.imm as usize;
                let read_path = if inst.aux as u8 == anagama_host::HOST_READ_FILE {
                    Some(self.str_of(get(vals, f.arg_pool[start])))
                } else {
                    None
                };
                let host = self
                    .host
                    .as_mut()
                    .ok_or("no host bound (capability unavailable)")?;
                let v = match inst.aux as u8 {
                    anagama_host::HOST_NOW_MS => fbits(host.now_ms() as f64),
                    anagama_host::HOST_RANDOM => fbits(host.random_f64()),
                    anagama_host::HOST_READ_FILE => {
                        let text = host.read_file(read_path.as_deref().unwrap())?;
                        self.alloc(HeapObj::Str(anagama_interp::js_encode_str(&text)))
                    }
                    _ => return Err("bad host io kind".into()),
                };
                set(vals, inst, v);
            }
            op::HOST_CALL => {
                let kind = anagama_std::IntrinsicKind::from_code(inst.aux as u8)
                    .ok_or("bad intrinsic kind")?;
                let start = inst.imm as usize;
                let cnt = inst.c as usize;
                let argv: Vec<f64> = f.arg_pool[start..start + cnt]
                    .iter()
                    .map(|id| frombits(vals[*id as usize]))
                    .collect();
                set(vals, inst, fbits(anagama_std::eval(kind, &argv)));
            }
            op::CALL => {
                let start = inst.imm as usize;
                let cnt = inst.c as usize;
                let argv: Vec<i64> = f.arg_pool[start..start + cnt]
                    .iter()
                    .map(|id| vals[*id as usize])
                    .collect();
                let callee = self.module.functions[inst.aux as usize].clone();
                let r = self.call(&callee.name.clone(), &argv)?;
                set(vals, inst, r);
            }
            op::PRINT_PHIBOOL => {
                let flag = get(vals, inst.a);
                let elem = frombits(get(vals, inst.b));
                let s = if flag == 0 {
                    "undefined".to_string()
                } else if flag == 2 {
                    if elem != 0.0 && !elem.is_nan() {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    }
                } else {
                    fmt_num(elem)
                };
                self.push_out(&s);
            }
            op::PRINT_NUM => {
                let s = fmt_num(frombits(get(vals, inst.a)));
                self.push_out(&s);
            }
            op::PRINT_STR => {
                let s = self.str_of(get(vals, inst.a));
                self.push_out(&s);
            }
            op::PRINT_BOOL => {
                let s = if get(vals, inst.a) != 0 {
                    "true"
                } else {
                    "false"
                };
                self.push_out(s);
            }
            op::PRINT_OBJ => self.push_out("[object Object]"),
            op::PRINT_ARR => {
                fn fmt_arr(vm: &RefVm, id: i64, aux: u32) -> String {
                    let kind = aux & 7;
                    let rest = aux >> 3;
                    match vm.heap.get(&id) {
                        Some(HeapObj::Arr(a)) => a[1..]
                            .iter()
                            .map(|v| match kind {
                                4 => fmt_arr(vm, *v, rest),
                                1 => {
                                    if *v != 0 {
                                        "true".to_string()
                                    } else {
                                        "false".to_string()
                                    }
                                }
                                // PAH59: the undefined sentinel (a
                                // non-participating capture) is JS undefined,
                                // which array toString renders as empty text.
                                2 if *v == UNDEF_STR => String::new(),
                                2 => vm.str_of(*v),
                                3 => "[object Object]".to_string(),
                                // PAH54: RegExp element -> /pattern/flags
                                // from its payload [len, lastIndex, pat, flags].
                                5 => match vm.heap.get(v) {
                                    Some(HeapObj::Arr(p)) if p.len() >= 4 => {
                                        format!("/{}/{}", vm.str_of(p[2]), vm.str_of(p[3]))
                                    }
                                    _ => String::new(),
                                },
                                // Void|Num element: undefined marker vs number.
                                6 if *v == 0x7ff8_0000_0000_0001i64 => "undefined".to_string(),
                                6 => fmt_slot_num(*v),
                                // Num|Str|Void element: [flag, bits] pair.
                                7 => match vm.heap.get(v) {
                                    Some(HeapObj::Arr(p)) if p.len() >= 3 => match p[1] {
                                        0 => "undefined".to_string(),
                                        3 => vm.str_of(p[2]),
                                        _ => fmt_slot_num(p[2]),
                                    },
                                    _ => "undefined".to_string(),
                                },
                                _ => fmt_slot_num(*v),
                            })
                            .collect::<Vec<_>>()
                            .join(","),
                        _ => String::new(),
                    }
                }
                let s = fmt_arr(self, get(vals, inst.a), inst.aux);
                self.push_out(&s);
            }
            op::JSON_DECODE_INTO => {
                let src = self.str_of(get(vals, inst.a));
                let obj_ptr = get(vals, inst.b);
                let shape = self.module.shapes[inst.aux as usize].clone();
                if let Some(HeapObj::Slots(slots)) = self.heap.get(&obj_ptr)
                    && slots.len() < shape.fields.len()
                {
                    return Err(format!(
                        "RefVm JSON_DECODE_INTO slot count {} < shape fields {} in {}",
                        slots.len(),
                        shape.fields.len(),
                        f.name
                    ));
                }
                let obj_json = match json::parse_json(&src)? {
                    json::Json::Obj(m) => m,
                    _ => return Err("guard failed: JSON root not object".into()),
                };
                let mut str_fields: Vec<(usize, String)> = Vec::new();
                for (i, (name, ty)) in shape.fields.iter().enumerate() {
                    match (ty, obj_json.get(name)) {
                        (LTy::F64, Some(json::Json::Num(n))) => {
                            if let Some(HeapObj::Slots(slots)) = self.heap.get_mut(&obj_ptr) {
                                slots[i] = fbits(*n);
                            }
                        }
                        (LTy::Ptr, Some(json::Json::Str(s))) => str_fields.push((i, s.clone())),
                        (LTy::I64, Some(json::Json::Bool(b))) => {
                            if let Some(HeapObj::Slots(slots)) = self.heap.get_mut(&obj_ptr) {
                                slots[i] = *b as i64;
                            }
                        }
                        (_, None) => {}
                        _ => return Err(format!("guard failed: JSON field {name}")),
                    }
                }
                for (i, s) in str_fields {
                    let sid = self.alloc(HeapObj::Str(s));
                    if let Some(HeapObj::Slots(slots)) = self.heap.get_mut(&obj_ptr) {
                        slots[i] = sid;
                    }
                }
                set(vals, inst, obj_ptr);
            }
            op::JSON_PARSE => {
                let src = self.str_of(get(vals, inst.a));
                let shape = self.module.shapes[inst.aux as usize].clone();
                let obj_json = match json::parse_json(&src)? {
                    json::Json::Obj(m) => m,
                    _ => return Err("guard failed: JSON root not object".into()),
                };
                let mut slots = vec![0i64; shape.fields.len()];
                let mut str_fields: Vec<(usize, String)> = Vec::new();
                for (i, (name, ty)) in shape.fields.iter().enumerate() {
                    match (ty, obj_json.get(name)) {
                        (LTy::F64, Some(json::Json::Num(n))) => slots[i] = fbits(*n),
                        (LTy::Ptr, Some(json::Json::Str(s))) => str_fields.push((i, s.clone())),
                        (LTy::I64, Some(json::Json::Bool(b))) => slots[i] = *b as i64,
                        (LTy::I64, Some(json::Json::Num(n))) => slots[i] = *n as i64,
                        (_, None) => {}
                        _ => return Err(format!("guard failed: JSON field {name}")),
                    }
                }
                let id = self.alloc(HeapObj::Slots(slots));
                for (i, s) in str_fields {
                    let sid = self.alloc(HeapObj::Str(s));
                    if let Some(HeapObj::Slots(slots)) = self.heap.get_mut(&id) {
                        slots[i] = sid;
                    }
                }
                set(vals, inst, id);
            }
            op::LOAD_GLOBAL => {
                let v = GLOBAL_STORE
                    .lock()
                    .unwrap()
                    .get(&(inst.aux >> 16, inst.aux & 0xFFFF))
                    .copied()
                    .unwrap_or(0);
                set(vals, inst, v);
            }
            op::STORE_GLOBAL => {
                GLOBAL_STORE
                    .lock()
                    .unwrap()
                    .insert((inst.aux >> 16, inst.aux & 0xFFFF), get(vals, inst.a));
            }
            op::JSON_ESCAPE_STR => {
                let s = self.str_of(get(vals, inst.a));
                let id = self.alloc(HeapObj::Str(json_escape(&s)));
                set(vals, inst, id);
            }
            op::JSON_STRINGIFY_OBJ => {
                let obj_ptr = get(vals, inst.a);
                let shape = self.module.shapes[inst.aux as usize].clone();
                let slots: Vec<i64> = match self.heap.get(&obj_ptr) {
                    Some(HeapObj::Slots(s)) => s.clone(),
                    _ => Vec::new(),
                };
                let text = serialize_obj_fields(
                    &shape.fields,
                    |i| slots.get(i).copied(),
                    |bits| self.str_of(bits),
                );
                let id = self.alloc(HeapObj::Str(text));
                set(vals, inst, id);
            }
            _ => return Err(format!("unknown LIR op {}", inst.op)),
        }
        Ok(())
    }
    pub fn line_is_empty(&self) -> bool {
        self.line.is_empty()
    }
    pub fn take_line(&mut self) -> String {
        self.line_has_arg = false;
        std::mem::take(&mut self.line)
    }
    fn push_out(&mut self, s: &str) {
        if s == "\n" {
            self.output.push(std::mem::take(&mut self.line));
            self.line_has_arg = false;
        } else {
            if self.line_has_arg {
                self.line.push(' ');
            }
            self.line.push_str(&anagama_interp::js_decode_lossy(s));
            self.line_has_arg = true;
        }
    }
    fn dyn_display(&self, bits: i64) -> String {
        match dyn_kind(bits) {
            DynKind::Num => fmt_num(frombits(bits)),
            DynKind::Str => self.str_of(dyn_tag_payload(bits) as i64),
            DynKind::Arr => self.dyn_arr_display(dyn_tag_payload(bits) as i64),
            DynKind::Obj => "[object Object]".into(),
            DynKind::Bool => (dyn_tag_payload(bits) != 0).to_string(),
            DynKind::Null => "null".into(),
            DynKind::Undef => "undefined".into(),
        }
    }
    fn dyn_arr_display(&self, ptr: i64) -> String {
        match self.heap.get(&ptr) {
            Some(HeapObj::Arr(a)) => a[1..]
                .iter()
                .map(|v| self.dyn_display(*v))
                .collect::<Vec<_>>()
                .join(","),
            _ => self.str_of(ptr),
        }
    }
    fn str_of(&self, id: i64) -> String {
        match self.heap.get(&id) {
            Some(HeapObj::Str(s)) => s.clone(),
            Some(HeapObj::Slots(_)) => "[object Object]".into(),
            Some(HeapObj::Arr(a)) => a[1..]
                .iter()
                .map(|v| fmt_join_num(*v))
                .collect::<Vec<_>>()
                .join(","),
            None => String::new(),
        }
    }
}

/// JSON string escaping shared by the RefVm serializer and the
/// clif host serializer (Batch FC), matching D0's json_stringify
/// escaping rules for the flat-object slice.
pub fn json_escape(s: &str) -> String {
    let units = anagama_interp::js_units(s);
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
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
            continue;
        }
        if (0xD800..=0xDFFF).contains(&u) {
            out.push_str(&format!("\\u{u:04x}"));
            i += 1;
            continue;
        }
        match u {
            0x22 => out.push_str("\\\""),
            0x5C => out.push_str("\\\\"),
            0x0A => out.push_str("\\n"),
            0x0D => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            c if c < 0x20 => out.push_str(&format!("\\u{:04x}", c)),
            c => out.push(char::from_u32(c as u32).unwrap_or('\u{FFFD}')),
        }
        i += 1;
    }
    out.push('"');
    anagama_interp::js_encode_str(&out)
}

/// Serialize flat shape fields to compact JSON (Batch FC).
/// `get(i)` returns slot bits for field i (None = missing/omitted);
/// `str_of` resolves string-pointer bits to text. Void fields are
/// omitted (undefined semantics).
pub fn serialize_obj_fields(
    fields: &[(String, LTy)],
    get: impl Fn(usize) -> Option<i64>,
    str_of: impl Fn(i64) -> String,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (i, (name, ty)) in fields.iter().enumerate() {
        if *ty == LTy::Void {
            continue;
        }
        let Some(bits) = get(i) else {
            continue;
        };
        let v = match ty {
            LTy::F64 => fmt_num(f64::from_bits(bits as u64)),
            LTy::I64 => {
                if bits != 0 {
                    "true".to_string()
                } else {
                    "false".to_string()
                }
            }
            LTy::Ptr => json_escape(&str_of(bits)),
            LTy::Void => unreachable!(),
        };
        parts.push(format!("{}:{}", json_escape(name), v));
    }
    format!("{{{}}}", parts.join(","))
}

/// Batch OU: shared JS string-to-number parse (canonical in
/// anagama-interp, like js_num_to_string; D0/D1/clif use it).
pub fn parse_str_to_num(s: &str, mode: u32, radix: i64) -> f64 {
    anagama_interp::parse_str_to_num(s, mode, radix)
}

/// Batch OW: charCodeAt / repeat delegations (canonical in interp).
pub fn str_char_code_at(s: &str, idx: i64) -> f64 {
    anagama_interp::str_char_code_at(s, idx)
}

/// Batch PV4: STR_CHAR_CODE semantics by aux. 0 keeps the legacy
/// char-indexed code point used by the relational-compare loop;
/// 1 is charCodeAt (UTF-16 code unit); 2 is codePointAt (code-unit
/// index with surrogate-pair combination).
pub fn str_char_code_at_mode(s: &str, idx: i64, mode: u32) -> f64 {
    match mode {
        1 => anagama_interp::utf16_char_code_at(s, idx),
        // PAH56: codePointAt OOB is JS undefined, carried as the reserved
        // quiet-NaN payload so it stays distinguishable from a real NaN.
        2 => {
            let v = anagama_interp::utf16_code_point_at(s, idx);
            if v.is_nan() {
                f64::from_bits(anagama_interp::UNDEF_NUM_BITS)
            } else {
                v
            }
        }
        _ => anagama_interp::str_char_code_at(s, idx),
    }
}

pub fn str_repeat(s: &str, count: i64) -> String {
    anagama_interp::str_repeat(s, count)
}

/// Batch PF: charAt delegation (canonical in interp).
pub fn str_char_at(s: &str, idx: i64) -> String {
    anagama_interp::str_char_at(s, idx)
}

/// Batch PO2: split delegation (canonical in interp).
pub fn str_split(s: &str, sep: &str, limit: i64) -> Vec<String> {
    anagama_interp::str_split(s, sep, limit)
}

/// Batch PO: substring/substr/at delegations (canonical in interp).
pub fn str_substring(s: &str, a: i64, b: i64) -> String {
    anagama_interp::str_substring(s, a, b)
}

pub fn str_substr(s: &str, start: i64, len: i64) -> String {
    anagama_interp::str_substr(s, start, len)
}

pub fn str_at(s: &str, idx: i64) -> String {
    anagama_interp::str_at(s, idx)
}

/// D9: UTF-16 code-unit helpers (canonical in interp). Shared by the
/// LIR reference VM, the dyn tier and the compiled-tier hosts so every
/// tier agrees on `.length`, indexing, slicing and search positions.
pub fn utf16_len(s: &str) -> usize {
    anagama_interp::utf16_len(s)
}

pub fn utf16_char_at(s: &str, unit: usize) -> Option<String> {
    anagama_interp::utf16_char_at(s, unit)
}

pub fn utf16_slice(s: &str, start: usize, end: usize) -> String {
    anagama_interp::utf16_slice(s, start, end)
}

pub fn utf16_index_of(s: &str, needle: &str, from: usize) -> i64 {
    anagama_interp::utf16_index_of(s, needle, from)
}

pub fn utf16_last_index_of(s: &str, needle: &str, pos: usize) -> i64 {
    anagama_interp::utf16_last_index_of(s, needle, pos)
}

pub fn utf16_starts_with(s: &str, needle: &str, pos: usize) -> bool {
    anagama_interp::utf16_starts_with(s, needle, pos)
}

pub fn utf16_ends_with(s: &str, needle: &str, end: usize) -> bool {
    anagama_interp::utf16_ends_with(s, needle, end)
}

pub fn utf16_includes(s: &str, needle: &str, from: usize) -> bool {
    anagama_interp::utf16_includes(s, needle, from)
}

pub fn utf16_substring(s: &str, a: i64, b: i64) -> String {
    anagama_interp::utf16_substring(s, a, b)
}

pub fn utf16_substr(s: &str, start: i64, len: i64) -> String {
    anagama_interp::utf16_substr(s, start, len)
}

pub fn utf16_pad(s: &str, target: i64, pad: &str, start: bool) -> String {
    anagama_interp::utf16_pad(s, target, pad, start)
}

/// Canonical JS string concatenation (recombines split surrogate pairs).
pub fn js_concat(a: &str, b: &str) -> String {
    anagama_interp::js_concat(a, b)
}

/// Internal JS string encoding helpers (canonical in interp).
pub fn js_from_units(units: &[u16]) -> String {
    anagama_interp::js_from_units(units)
}

pub fn js_encode_str(s: &str) -> String {
    anagama_interp::js_encode_str(s)
}

pub fn js_decode_lossy(s: &str) -> String {
    anagama_interp::js_decode_lossy(s)
}

pub fn js_json_text(s: &str) -> String {
    anagama_interp::js_json_text(s)
}

/// Canonical JS string equality (UTF-16 code-unit equality).
pub fn str_eq_units(a: &str, b: &str) -> bool {
    anagama_interp::js_units(a) == anagama_interp::js_units(b)
}

/// Batch PI: str_replace delegation (canonical in interp).
pub fn str_replace(s: &str, needle: &str, repl: &str, global: bool) -> String {
    anagama_interp::str_replace(s, needle, repl, global)
}

/// Batch PH: trimStart/trimEnd delegations (canonical in interp).
pub fn str_trim_start(s: &str) -> String {
    anagama_interp::str_trim_start(s)
}

pub fn str_trim_end(s: &str) -> String {
    anagama_interp::str_trim_end(s)
}

pub fn str_trim(s: &str) -> String {
    anagama_interp::str_trim(s)
}

/// Batch PA: padStart/padEnd delegation (canonical in interp).
pub fn pad_str(s: &str, target: i64, pad: &str, start: bool) -> String {
    anagama_interp::pad_str(s, target, pad, start)
}

pub fn fmt_num(n: f64) -> String {
    // Batch OB: shared JS Number::toString (was Rust Display:
    // inf/1e21/5e-324 divergences on lir/clif/patch/wasm).
    anagama_interp::js_num_to_string(n)
}

fn cmp_op(aux: u32, eq: bool, ne: bool, lt: bool, le: bool, gt: bool, ge: bool) -> bool {
    match aux {
        0 => eq,
        1 => ne,
        2 => lt,
        3 => le,
        4 => gt,
        _ => ge,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn op_consts_are_unique() {
        // Guard (Batch AY): every LIR opcode const must be distinct.
        // (BOOL_TO_STR once took CALL's value 80; only downstream
        // unreachable-pattern warnings caught it.)
        let all: &[(&str, u8)] = &[
            ("CONST_NUM", op::CONST_NUM),
            ("CONST_INT", op::CONST_INT),
            ("CONST_STR", op::CONST_STR),
            ("ADD_F", op::ADD_F),
            ("SUB_F", op::SUB_F),
            ("MUL_F", op::MUL_F),
            ("DIV_F", op::DIV_F),
            ("REM_F", op::REM_F),
            ("POW_F", op::POW_F),
            ("TYPEOF_ARRIDX", op::TYPEOF_ARRIDX),
            ("PRINT_PHIBOOL", op::PRINT_PHIBOOL),
            ("CMP_F", op::CMP_F),
            ("CMP_I", op::CMP_I),
            ("ADD_I", op::ADD_I),
            ("SUB_I", op::SUB_I),
            ("MUL_I", op::MUL_I),
            ("AND_I", op::AND_I),
            ("OR_I", op::OR_I),
            ("XOR_I", op::XOR_I),
            ("SHL_I", op::SHL_I),
            ("SHR_I", op::SHR_I),
            ("USHR_I", op::USHR_I),
            ("NEG_F", op::NEG_F),
            ("NOT_I", op::NOT_I),
            ("TO_INT_F", op::TO_INT_F),
            ("TO_NUM_I", op::TO_NUM_I),
            ("GUARD", op::GUARD),
            ("COPY", op::COPY),
            ("LOAD_SLOT", op::LOAD_SLOT),
            ("STORE_SLOT", op::STORE_SLOT),
            ("ALLOC_OBJ", op::ALLOC_OBJ),
            ("ALLOC_ARR", op::ALLOC_ARR),
            ("LOAD_ARR", op::LOAD_ARR),
            ("STORE_ARR", op::STORE_ARR),
            ("ARR_LEN", op::ARR_LEN),
            ("STR_LEN", op::STR_LEN),
            ("STR_CONCAT", op::STR_CONCAT),
            ("STR_EQ", op::STR_EQ),
            ("STR_CHAR_AT", op::STR_CHAR_AT),
            ("STR_UPPER", op::STR_UPPER),
            ("STR_LOWER", op::STR_LOWER),
            ("STR_TRIM", op::STR_TRIM),
            ("STR_INCLUDES", op::STR_INCLUDES),
            ("STR_SLICE", op::STR_SLICE),
            ("STR_INDEX_OF", op::STR_INDEX_OF),
            ("STR_LAST_INDEX_OF", op::STR_LAST_INDEX_OF),
            ("STR_STARTS_WITH", op::STR_STARTS_WITH),
            ("STR_ENDS_WITH", op::STR_ENDS_WITH),
            ("PARSE_NUM", op::PARSE_NUM),
            ("STR_CHAR_CODE", op::STR_CHAR_CODE),
            ("STR_REPEAT", op::STR_REPEAT),
            ("STR_PAD", op::STR_PAD),
            ("STR_CHAR", op::STR_CHAR),
            ("STR_TRIM_START", op::STR_TRIM_START),
            ("STR_TRIM_END", op::STR_TRIM_END),
            ("STR_REPLACE", op::STR_REPLACE),
            ("STR_SUBSTRING", op::STR_SUBSTRING),
            ("STR_AT", op::STR_AT),
            ("STR_SPLIT", op::STR_SPLIT),
            ("ARR_INDEX_OF", op::ARR_INDEX_OF),
            ("ARR_INCLUDES", op::ARR_INCLUDES),
            ("ARR_JOIN", op::ARR_JOIN),
            ("INT_TO_STR", op::INT_TO_STR),
            ("NUM_TO_STR", op::NUM_TO_STR),
            ("BOOL_TO_STR", op::BOOL_TO_STR),
            ("CALL", op::CALL),
            ("CALL_INDIRECT", op::CALL_INDIRECT),
            ("CONST_FN", op::CONST_FN),
            ("PRINT_NUM", op::PRINT_NUM),
            ("PRINT_STR", op::PRINT_STR),
            ("PRINT_BOOL", op::PRINT_BOOL),
            ("PRINT_OBJ", op::PRINT_OBJ),
            ("PRINT_ARR", op::PRINT_ARR),
            ("JSON_PARSE", op::JSON_PARSE),
            ("JSON_STRINGIFY_OBJ", op::JSON_STRINGIFY_OBJ),
            ("JSON_ESCAPE_STR", op::JSON_ESCAPE_STR),
            ("LOAD_GLOBAL", op::LOAD_GLOBAL),
            ("STORE_GLOBAL", op::STORE_GLOBAL),
            ("JSON_DECODE_INTO", op::JSON_DECODE_INTO),
            ("HOST_CALL", op::HOST_CALL),
            ("HOST_IO", op::HOST_IO),
            ("NOP", op::NOP),
            ("BITCAST", op::BITCAST),
            ("TYPEOF_DYN", op::TYPEOF_DYN),
            ("PRINT_DYN", op::PRINT_DYN),
            ("EQ_DYN", op::EQ_DYN),
            ("SAME_VALUE_DYN", op::SAME_VALUE_DYN),
            ("DYN_INDEX", op::DYN_INDEX),
            ("FREE_ARR", op::FREE_ARR),
        ];
        assert_eq!(all.len(), 89, "op const added/removed: update this list");
        let mut seen = std::collections::HashSet::new();
        for (name, v) in all {
            assert!(seen.insert(*v), "duplicate opcode {v} ({name})");
        }
    }

    #[test]
    fn inst_is_32_bytes() {
        assert_eq!(std::mem::size_of::<Inst>(), 32);
    }

    fn hand_fn(name: &str, insts: Vec<Inst>, value_count: u32) -> LirFunction {
        LirFunction {
            name: name.into(),
            params: vec![],
            ret: LTy::F64,
            blocks: vec![LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts,
                term: LTerm::Return(Some(0)),
            }],
            consts: vec![1.0],
            strings: vec!["s".into()],
            arg_pool: vec![],
            value_count,
        }
    }

    #[test]
    fn validate_rejects_table_index_oob() {
        // CONST_NUM imm=5 with one const, CONST_STR aux=9 with one string,
        // CALL aux=7 with one function: all must be reported in one pass.
        let f = hand_fn(
            "main",
            vec![
                Inst::new(op::CONST_NUM, LTy::F64, 0, 0, 0, 0, 5, 0),
                Inst::new(op::CONST_STR, LTy::Ptr, 1, 0, 0, 0, 0, 9),
                Inst::new(op::CALL, LTy::F64, 2, 0, 0, 0, 0, 7),
            ],
            3,
        );
        let m = LirModule {
            shapes: vec![],
            functions: vec![f],
        };
        let errs = validate(&m).unwrap_err();
        let joined = errs.join("\n");
        assert!(joined.contains("const_num index 5"), "{joined}");
        assert!(joined.contains("const_str index 9"), "{joined}");
        assert!(joined.contains("call target 7"), "{joined}");
    }

    #[test]
    fn refvm_store_slot_oob_is_err() {
        let f = hand_fn(
            "main",
            vec![
                Inst::new(op::ALLOC_OBJ, LTy::Ptr, 0, 0, 0, 0, 0, 1),
                Inst::new(op::CONST_NUM, LTy::F64, 1, 0, 0, 0, 0, 0),
                Inst::new(op::STORE_SLOT, LTy::Void, NO_DST, 0, 1, 0, 0, 5),
            ],
            2,
        );
        let m = LirModule {
            shapes: vec![],
            functions: vec![f],
        };
        let mut vm = RefVm::new(&m);
        let err = vm.call("main", &[]).unwrap_err();
        assert!(err.contains("STORE_SLOT index 5"), "{err}");
    }

    #[test]
    fn print_arr_matches_t0() {
        let src = "export type P = {x: number};\nconst a: number[] = [10, 20, 30];\nconsole.log(a);\nconst s: string[] = [\"hi\", \"yo\"];\nconsole.log(s);\nconst b: boolean[] = [true, false];\nconsole.log(b);\nconst o: P[] = [{x: 1}, {x: 2}];\nconsole.log(o);\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_v, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
        assert_eq!(lines1[0], "10,20,30");
        // Nested arrays print JS-style (flattened by commas).
        let src2 = "const a: number[][] = [[1, 2], [3, 4]];\nconsole.log(a);\nconst s: string[][] = [[\"a\", \"b\"], [\"c\"]];\nconsole.log(s);\n";
        let out2 = anagama_syntax::parse_source(src2);
        let resolved2 = anagama_types::from_syntax(&out2.module, "test");
        let tir2 = anagama_lower::lower_module(&out2.module, &resolved2).unwrap();
        let lir2 = lower_module(&tir2).unwrap();
        let (_v2, lines02) = anagama_interp::run_entry(&tir2, "main").unwrap();
        let mut vm2 = RefVm::new(&lir2);
        vm2.call("main", &[]).unwrap();
        let lines12: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines02, lines12, "\n{}", lir2.to_text());
        assert_eq!(lines12, vec!["1,2,3,4".to_string(), "a,b,c".to_string()]);
    }

    #[test]
    fn refvm_print_dynamic_array_slots_match_t0() {
        let src = "const a: any = [\"a\", \"b\"];\nconst b: any = [1, undefined];\nconsole.log(a);\nconsole.log(b);\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(lines0, vec!["a,b", "1,undefined"]);
        assert_eq!(vm.output, lines0);
    }

    #[test]
    fn refvm_print_preserves_spaces_for_empty_args() {
        let src = "console.log(\"\", \"x\");\nconsole.log(\"\", \"\");\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(lines0, vec![" x", " "]);
        assert_eq!(vm.output, lines0);
    }

    #[test]
    fn any_returns_null_string_bool_number_refvm() {
        let src = "function sideNull(): any { return null; }\nfunction sideStr(): any { return \"hi\"; }\nfunction sideBool(): any { return true; }\nfunction sideNum(): any { return 42; }\nconsole.log(sideNull(), sideStr(), sideBool(), sideNum());\nconsole.log(typeof sideNull(), typeof sideStr(), typeof sideBool(), typeof sideNum());\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(
            lines0,
            vec!["null hi true 42", "object string boolean number"]
        );
        assert_eq!(vm.output, lines0);
    }

    #[test]
    fn lir_matches_t0() {
        let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1) + fib(n-2); }\nconsole.log(fib(12));\nconsole.log(\"hi\");\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (v0, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let _ = v0;
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
    }

    #[test]
    fn str_at_oob_is_undefined_refvm() {
        // PAH52: STR_AT OOB is the undefined Ptr sentinel, so RefVm's
        // print/typeof/=== agree with T0 and Node; in-range and negative
        // indices keep their old answers.
        let src = "console.log(\"abc\".at(9));\nconsole.log(typeof \"abc\".at(9));\nconsole.log(\"abc\".at(9) === undefined);\nconsole.log(\"abc\".at(9) === \"undefined\");\nconsole.log(\"abc\".at(0));\nconsole.log(\"abc\".at(-1));\nconsole.log(\"abc\".at(-9));\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
        // Node-verified: undefined, undefined, true, false, a, c, undefined.
        assert_eq!(
            lines1,
            vec![
                "undefined",
                "undefined",
                "true",
                "false",
                "a",
                "c",
                "undefined"
            ]
        );
    }

    #[test]
    fn code_point_at_oob_is_undefined_refvm() {
        // PAH54: codePointAt OOB is NaN in the F64 op; the sealed
        // lowering tags it so print/typeof/===/Object.is agree with T0
        // and Node, while in-range code points stay numeric and
        // charCodeAt OOB stays NaN.
        let src = "console.log(\"a\".codePointAt(9));\nconsole.log(\"a\".codePointAt(0));\nconsole.log(typeof \"a\".codePointAt(9));\nconsole.log(typeof \"a\".codePointAt(0));\nconsole.log(\"a\".codePointAt(9) === undefined);\nconsole.log(\"a\".codePointAt(0) === 97);\nconsole.log(\"a\".codePointAt(9) === null);\nconsole.log(\"a\".codePointAt(9) !== undefined);\nconsole.log(Object.is(\"a\".codePointAt(9), undefined));\nconsole.log(Object.is(\"a\".codePointAt(0), 97));\nconsole.log(Object.is(\"a\".codePointAt(9), null));\nconsole.log(\"a\".charCodeAt(9));\nconsole.log(\"a\".charCodeAt(0));\n";
        let out = anagama_syntax::parse_source(src);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
        // Node-verified.
        assert_eq!(
            lines1,
            vec![
                "undefined",
                "97",
                "undefined",
                "number",
                "true",
                "true",
                "false",
                "false",
                "true",
                "true",
                "false",
                "NaN",
                "97"
            ]
        );
    }

    #[test]
    fn code_point_at_oob_through_locals_returns_refvm() {
        // PAH55: the codePointAt OOB tag survives locals, if phi joins,
        // returns, String() and template display on the RefVm tier, and
        // in-range values keep the numeric path (relational compare
        // untouched). Node-verified.
        let src = "const x = \"a\".codePointAt(9);\nconsole.log(x);\nconsole.log(typeof x);\nconsole.log(x === undefined);\nconst y = \"a\".codePointAt(0);\nconsole.log(y);\nconsole.log(y === undefined);\nconsole.log(y < 98);\nfunction f(): number { return \"a\".codePointAt(9); }\nconsole.log(f());\nconsole.log(typeof f());\nconsole.log(String(x));\nconsole.log(`t${x}`);\nlet z = \"a\".codePointAt(9);\nif (y === 97) { z = \"a\".codePointAt(0); }\nconsole.log(z);\nconsole.log(typeof z);\n";
        let out = anagama_syntax::parse_source(src);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
        assert_eq!(
            lines1,
            vec![
                "undefined",
                "undefined",
                "true",
                "97",
                "false",
                "true",
                "undefined",
                "undefined",
                "undefined",
                "tundefined",
                "97",
                "number",
            ]
        );
    }

    #[test]
    fn nan_join_not_mistaken_for_undefined_refvm() {
        // PAH56: a join mixing an OOB codePointAt (undefined marker) with a
        // genuine NaN must not mislabel the NaN. Node-verified output.
        let src = "const x = 0/0;\nconst y = \"a\".codePointAt(9);\nlet j = x;\nif (y === 0) { j = y; }\nconsole.log(j);\nconsole.log(typeof j);\nlet k = x;\nif (y !== 0) { k = y; }\nconsole.log(k);\nconsole.log(typeof k);\nconsole.log(x === x);\nconsole.log(y === y);\nconst z = Math.sqrt(-1);\nconsole.log(z);\nconsole.log(z === z);\nconsole.log(typeof z);\nconsole.log(Object.is(z, z));\n";
        let out = anagama_syntax::parse_source(src);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
        assert_eq!(
            lines1,
            vec![
                "NaN",
                "number",
                "undefined",
                "undefined",
                "false",
                "true",
                "NaN",
                "false",
                "number",
                "true",
            ]
        );
    }

    #[test]
    fn code_point_at_oob_through_fields_elements_refvm() {
        // PAH56: the codePointAt OOB tag survives object fields and array
        // elements as the reserved quiet-NaN marker; a real NaN stored in
        // the same slot is not mistaken for undefined. Node-verified.
        let src = "const o = { x: \"a\".codePointAt(9) };\nconsole.log(o.x);\nconsole.log(typeof o.x);\nconsole.log(o.x === undefined);\nconsole.log(Object.is(o.x, undefined));\nconsole.log(String(o.x));\no.x = NaN;\nconsole.log(o.x);\nconsole.log(o.x === undefined);\nconst a = [\"a\".codePointAt(9)];\nconsole.log(a[0]);\nconsole.log(typeof a[0]);\nconsole.log(a[0] === undefined);\na[0] = NaN;\nconsole.log(a[0]);\nconsole.log(a[0] === undefined);\nconsole.log(Object.is(a[0], undefined));\n";
        let out = anagama_syntax::parse_source(src);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        anagama_tir::validate(&tir).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let lines1: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines0, lines1, "\n{}", lir.to_text());
        assert_eq!(
            lines1,
            vec![
                "undefined",
                "undefined",
                "true",
                "true",
                "undefined",
                "NaN",
                "false",
                "undefined",
                "undefined",
                "true",
                "NaN",
                "false",
                "false",
            ]
        );
    }

    #[test]
    fn utf16_string_length_refvm() {
        // D9: the ARR_LEN/STR_LEN split must make RefVm agree with T0
        // (Node: "é" 1, "🙂" 2, "a🙂b" 4) and for-of must still visit
        // each code point exactly once.
        let src = "console.log(\"é\".length);\nconsole.log(\"🙂\".length);\nconsole.log(\"a🙂b\".length);\nfunction f(): void { let n: number = 0; for (const c of \"a🙂b\") { n = n + 1; } console.log(n); }\nf();\n";
        // RefVm/LIR cannot lower the iterator-protocol for-of (PAH51).
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let tir = anagama_lower::lower_module(&out.module, &resolved).unwrap();
        let lir = lower_module(&tir).unwrap();
        validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let (_, lines0) = anagama_interp::run_entry(&tir, "main").unwrap();
        let mut vm = RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, lines0, "\n{}", lir.to_text());
        assert_eq!(vm.output, vec!["1", "2", "4", "3"]);
    }
}

/// Hand-built LIR fixture for indirect-dispatch measurements (used by
/// backend tests and driver benches; not produced by TIR lowering).
pub mod witness_demo {
    use super::*;

    pub struct FB {
        pub blocks: Vec<LBlock>,
        pub consts: Vec<f64>,
        pub pool: Vec<u32>,
        pub next: u32,
    }

    impl FB {
        pub fn new() -> Self {
            Self {
                blocks: Vec::new(),
                consts: Vec::new(),
                pool: Vec::new(),
                next: 0,
            }
        }
        pub fn alloc(&mut self) -> u32 {
            let id = self.next;
            self.next += 1;
            id
        }
        pub fn block(&mut self, params: &[(LTy, u32)]) -> usize {
            let mut param_tys = Vec::new();
            let mut param_ids = Vec::new();
            for (t, id) in params {
                param_tys.push(*t);
                param_ids.push(*id);
            }
            self.blocks.push(LBlock {
                param_tys,
                param_ids,
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
            self.blocks.len() - 1
        }
        pub fn emit(&mut self, bi: usize, inst: Inst) -> u32 {
            let d = inst.dst;
            self.blocks[bi].insts.push(inst);
            d
        }
        #[allow(clippy::too_many_arguments)]
        pub fn fresh(
            &mut self,
            bi: usize,
            op: u8,
            ty: LTy,
            a: u32,
            b: u32,
            c: u32,
            imm: i64,
            aux: u32,
        ) -> u32 {
            let d = self.alloc();
            self.emit(bi, Inst::new(op, ty, d, a, b, c, imm, aux));
            d
        }
        pub fn const_f(&mut self, bi: usize, v: f64) -> u32 {
            let idx = self.consts.len() as i64;
            self.consts.push(v);
            self.fresh(bi, op::CONST_NUM, LTy::F64, 0, 0, 0, idx, 0)
        }
        pub fn const_i(&mut self, bi: usize, v: i64) -> u32 {
            self.fresh(bi, op::CONST_INT, LTy::I64, 0, 0, 0, v, 0)
        }
        pub fn args(&mut self, ids: &[u32]) -> (i64, u32) {
            let start = self.pool.len() as i64;
            self.pool.extend(ids.iter().copied());
            (start, ids.len() as u32)
        }
        pub fn term(&mut self, bi: usize, t: LTerm) {
            self.blocks[bi].term = t;
        }
        pub fn finish(self, name: &str, params: Vec<LTy>, ret: LTy) -> LirFunction {
            LirFunction {
                name: name.to_string(),
                params,
                ret,
                blocks: self.blocks,
                consts: self.consts,
                strings: Vec::new(),
                arg_pool: self.pool,
                value_count: self.next,
            }
        }
    }

    impl Default for FB {
        fn default() -> Self {
            Self::new()
        }
    }

    fn area_a() -> LirFunction {
        let mut fb = FB::new();
        fb.next = 1; // param x occupies id 0
        let b0 = fb.block(&[]);
        let r = fb.fresh(b0, op::MUL_F, LTy::F64, 0, 0, 0, 0, 0);
        fb.term(b0, LTerm::Return(Some(r)));
        fb.finish("area_a", vec![LTy::F64], LTy::F64)
    }
    fn area_b() -> LirFunction {
        let mut fb = FB::new();
        fb.next = 1; // param x occupies id 0
        let b0 = fb.block(&[]);
        let c = fb.const_f(b0, 3.0);
        let r = fb.fresh(b0, op::MUL_F, LTy::F64, 0, c, 0, 0, 0);
        fb.term(b0, LTerm::Return(Some(r)));
        fb.finish("area_b", vec![LTy::F64], LTy::F64)
    }

    pub fn witness_module() -> LirModule {
        let shapes = vec![LShape {
            name: "existential".into(),
            fields: vec![("fn".into(), LTy::Ptr), ("v".into(), LTy::F64)],
        }];
        // --- bench_direct ---
        let direct = {
            let mut fb = FB::new();
            let entry = fb.block(&[]);
            let i0 = fb.const_f(entry, 0.0);
            let s0 = fb.const_f(entry, 0.0);
            let hi = fb.alloc();
            let hs = fb.alloc();
            let head = fb.block(&[(LTy::F64, hi), (LTy::F64, hs)]);
            let exc_i = fb.alloc();
            let exc_s = fb.alloc();
            let exit = fb.block(&[(LTy::F64, exc_i), (LTy::F64, exc_s)]);
            let _ = exit;
            let body = fb.block(&[]);
            fb.term(
                entry,
                LTerm::Branch {
                    block: head,
                    args: vec![i0, s0],
                },
            );
            let lim = fb.const_f(head, 20000.0);
            let cmp = fb.fresh(head, op::CMP_F, LTy::I64, hi, lim, 0, 0, 2);
            fb.term(
                head,
                LTerm::CondBranch {
                    cond: cmp,
                    then_block: body,
                    then_args: vec![],
                    else_block: exit,
                    else_args: vec![hi, hs],
                },
            );
            let three = fb.const_f(body, 3.0);
            let (st, cnt) = fb.args(&[three]);
            let ra = fb.fresh(body, op::CALL, LTy::F64, 0, 0, cnt, st, 0);
            let four = fb.const_f(body, 4.0);
            let (st, cnt) = fb.args(&[four]);
            let rb = fb.fresh(body, op::CALL, LTy::F64, 0, 0, cnt, st, 1);
            let sum1 = fb.fresh(body, op::ADD_F, LTy::F64, ra, rb, 0, 0, 0);
            let sum2 = fb.fresh(body, op::ADD_F, LTy::F64, hs, sum1, 0, 0, 0);
            let one = fb.const_f(body, 1.0);
            let ni = fb.fresh(body, op::ADD_F, LTy::F64, hi, one, 0, 0, 0);
            fb.term(
                body,
                LTerm::Branch {
                    block: head,
                    args: vec![ni, sum2],
                },
            );
            fb.term(exit, LTerm::Return(Some(exc_s)));
            fb.finish("bench_direct", vec![], LTy::F64)
        };
        // --- shared loop skeleton for witness/existential ---
        let make_loop = |existential: bool| -> LirFunction {
            let mut fb = FB::new();
            let entry = fb.block(&[]);
            let tbl = fb.fresh(entry, op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 2);
            let fa = fb.fresh(entry, op::CONST_FN, LTy::I64, 0, 0, 0, 0, 0);
            let zi = fb.const_i(entry, 0);
            fb.emit(
                entry,
                Inst::new(op::STORE_ARR, LTy::Void, NO_DST, tbl, zi, fa, 0, 0),
            );
            let fb_id = fb.fresh(entry, op::CONST_FN, LTy::I64, 0, 0, 0, 0, 1);
            let oi = fb.const_i(entry, 1);
            fb.emit(
                entry,
                Inst::new(op::STORE_ARR, LTy::Void, NO_DST, tbl, oi, fb_id, 0, 0),
            );
            let i0 = fb.const_f(entry, 0.0);
            let s0 = fb.const_f(entry, 0.0);
            let hi = fb.alloc();
            let hs = fb.alloc();
            let ht = fb.alloc();
            let head = fb.block(&[(LTy::F64, hi), (LTy::F64, hs), (LTy::Ptr, ht)]);
            let exc_i = fb.alloc();
            let exc_s = fb.alloc();
            let exc_t = fb.alloc();
            let exit = fb.block(&[(LTy::F64, exc_i), (LTy::F64, exc_s), (LTy::Ptr, exc_t)]);
            let body = fb.block(&[]);
            fb.term(
                entry,
                LTerm::Branch {
                    block: head,
                    args: vec![i0, s0, tbl],
                },
            );
            let lim = fb.const_f(head, 20000.0);
            let cmp = fb.fresh(head, op::CMP_F, LTy::I64, hi, lim, 0, 0, 2);
            fb.term(
                head,
                LTerm::CondBranch {
                    cond: cmp,
                    then_block: body,
                    then_args: vec![],
                    else_block: exit,
                    else_args: vec![hi, hs, ht],
                },
            );
            // body: idx = i % 2 -> toint -> load table
            let two = fb.const_f(body, 2.0);
            let rem = fb.fresh(body, op::REM_F, LTy::F64, hi, two, 0, 0, 0);
            let idxi = fb.fresh(body, op::TO_INT_F, LTy::I64, rem, 0, 0, 0, 0);
            let fnptr = fb.fresh(body, op::LOAD_ARR, LTy::I64, ht, idxi, 0, 0, 0);
            let (call_fn, call_arg) = if existential {
                let obj = fb.fresh(body, op::ALLOC_OBJ, LTy::Ptr, 0, 0, 0, 0, 2);
                fb.emit(
                    body,
                    Inst::new(op::STORE_SLOT, LTy::Void, NO_DST, obj, fnptr, 0, 0, 0),
                );
                let three = fb.const_f(body, 3.0);
                fb.emit(
                    body,
                    Inst::new(op::STORE_SLOT, LTy::Void, NO_DST, obj, three, 0, 0, 1),
                );
                let f2 = fb.fresh(body, op::LOAD_SLOT, LTy::I64, obj, 0, 0, 0, 0);
                let a2 = fb.fresh(body, op::LOAD_SLOT, LTy::F64, obj, 0, 0, 0, 1);
                (f2, a2)
            } else {
                let three = fb.const_f(body, 3.0);
                (fnptr, three)
            };
            let (st, cnt) = fb.args(&[call_arg]);
            let r = fb.fresh(body, op::CALL_INDIRECT, LTy::F64, call_fn, 0, cnt, st, 0);
            let sum2 = fb.fresh(body, op::ADD_F, LTy::F64, hs, r, 0, 0, 0);
            let one = fb.const_f(body, 1.0);
            let ni = fb.fresh(body, op::ADD_F, LTy::F64, hi, one, 0, 0, 0);
            fb.term(
                body,
                LTerm::Branch {
                    block: head,
                    args: vec![ni, sum2, ht],
                },
            );
            fb.term(exit, LTerm::Return(Some(exc_s)));
            fb.finish(
                if existential {
                    "bench_existential"
                } else {
                    "bench_witness"
                },
                vec![],
                LTy::F64,
            )
        };
        let witness = make_loop(false);
        let existential = make_loop(true);
        LirModule {
            shapes,
            functions: vec![area_a(), area_b(), direct, witness, existential],
        }
    }
}

#[cfg(test)]
mod witness_tests {
    use super::*;

    fn oob_store_module(idx: i64) -> LirModule {
        use witness_demo::FB;
        let mut fb = FB::new();
        let b0 = fb.block(&[]);
        let arr = fb.fresh(b0, op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 3);
        let i = fb.const_i(b0, idx);
        let v = fb.const_i(b0, 5);
        fb.emit(
            b0,
            Inst::new(op::STORE_ARR, LTy::Void, NO_DST, arr, i, v, 0, 0),
        );
        fb.term(b0, LTerm::Return(None));
        LirModule {
            shapes: vec![],
            functions: vec![fb.finish("main", vec![], LTy::Void)],
        }
    }

    #[test]
    fn store_arr_oob_errs_refvm() {
        // D6: RefVm reports T0's exact message instead of skipping.
        for (idx, msg) in [
            (9, "array index 9 out of bounds (len 3)"),
            (-1, "array index -1 out of bounds (len 3)"),
        ] {
            let m = oob_store_module(idx);
            validate(&m).unwrap_or_else(|e| panic!("{e:?}\n{}", m.to_text()));
            let mut vm = RefVm::new(&m);
            let err = vm.call("main", &[]).unwrap_err();
            assert_eq!(err, msg);
        }
    }

    #[test]
    fn witness_demo_refvm() {
        let m = witness_demo::witness_module();
        validate(&m).unwrap_or_else(|e| panic!("{e:?}\n{}", m.to_text()));
        let mut vm = RefVm::new(&m);
        let r = vm.call("bench_direct", &[]).unwrap();
        assert_eq!(f64::from_bits(r as u64), 420000.0);
        let mut vm = RefVm::new(&m);
        let r = vm.call("bench_witness", &[]).unwrap();
        assert_eq!(f64::from_bits(r as u64), 180000.0);
        let mut vm = RefVm::new(&m);
        let r = vm.call("bench_existential", &[]).unwrap();
        assert_eq!(f64::from_bits(r as u64), 180000.0);
    }
}

#[cfg(test)]
mod fuzz_tests {
    use super::*;

    struct FuzzRng(u64);

    impl FuzzRng {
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

    const ATTR_OPS: &[u8] = &[
        op::CONST_NUM,
        op::CONST_INT,
        op::CONST_STR,
        op::ADD_F,
        op::SUB_F,
        op::MUL_F,
        op::DIV_F,
        op::NEG_F,
        op::TO_INT_F,
        op::GUARD,
        op::COPY,
        op::ALLOC_OBJ,
        op::ALLOC_ARR,
        op::LOAD_ARR,
        op::STORE_ARR,
        op::ARR_LEN,
        op::PRINT_NUM,
        op::PRINT_STR,
        op::JSON_PARSE,
        op::JSON_DECODE_INTO,
        op::CALL,
        op::CALL_INDIRECT,
        op::HOST_CALL,
        op::HOST_IO,
        op::NOP,
    ];

    fn random_inst(rng: &mut FuzzRng, vc: u32, consts: usize, strings: usize) -> Inst {
        let id = |r: &mut FuzzRng| r.below(vc + 2);
        let op_dst = rng.pick_op();
        let dst = if rng.coin() {
            NO_DST
        } else {
            rng.below(vc + 2)
        };
        let imm = if op_dst == op::CONST_NUM && consts > 0 {
            i64::from(rng.below(consts as u32))
        } else {
            match rng.below(8) {
                0 => -1,
                1 => 0,
                2 => 1,
                3 => i64::MAX,
                4 => i64::MIN,
                _ => i64::from(rng.below(6)) - 2,
            }
        };
        let aux = if op_dst == op::CONST_STR && strings > 0 {
            rng.below(strings as u32)
        } else {
            rng.below(4)
        };
        Inst::new(op_dst, LTy::F64, dst, id(rng), id(rng), id(rng), imm, aux)
    }

    impl FuzzRng {
        fn pick_op(&mut self) -> u8 {
            if self.coin() {
                ATTR_OPS[self.below(ATTR_OPS.len() as u32) as usize]
            } else {
                self.below(136) as u8
            }
        }
    }

    fn random_module(rng: &mut FuzzRng) -> LirModule {
        let shapes: Vec<LShape> = (0..rng.below(3))
            .map(|i| LShape {
                name: format!("S{i}"),
                fields: (0..rng.below(4))
                    .map(|j| (format!("f{j}"), LTy::F64))
                    .collect(),
            })
            .collect();
        let vc = rng.below(6);
        let consts: Vec<f64> = (0..rng.below(3)).map(|_| f64::from(rng.below(9))).collect();
        let strings: Vec<String> = (0..rng.below(3)).map(|i| format!("s{i}")).collect();
        let arg_pool: Vec<u32> = (0..rng.below(4)).map(|_| rng.below(vc + 2)).collect();
        let block_count = 1 + rng.below(3) as usize;
        let mut blocks: Vec<LBlock> = (0..block_count)
            .map(|_| {
                let pn = rng.below(3);
                let param_tys: Vec<LTy> = (0..pn).map(|_| LTy::F64).collect();
                let param_ids: Vec<u32> = (0..pn).map(|_| rng.below(vc + 2)).collect();
                let insts: Vec<Inst> = (0..rng.below(4))
                    .map(|_| random_inst(rng, vc, consts.len(), strings.len()))
                    .collect();
                let term = match rng.below(4) {
                    0 => LTerm::Return(rng.coin().then(|| rng.below(vc + 2))),
                    1 => LTerm::Branch {
                        block: rng.below(block_count as u32 + 1) as usize,
                        args: (0..rng.below(3)).map(|_| rng.below(vc + 2)).collect(),
                    },
                    2 => LTerm::CondBranch {
                        cond: rng.below(vc + 2),
                        then_block: rng.below(block_count as u32 + 1) as usize,
                        then_args: (0..rng.below(3)).map(|_| rng.below(vc + 2)).collect(),
                        else_block: rng.below(block_count as u32 + 1) as usize,
                        else_args: (0..rng.below(3)).map(|_| rng.below(vc + 2)).collect(),
                    },
                    _ => LTerm::Return(None),
                };
                LBlock {
                    param_tys,
                    param_ids,
                    insts,
                    term,
                }
            })
            .collect();
        blocks[0].param_tys.clear();
        blocks[0].param_ids.clear();
        let params: Vec<LTy> = (0..rng.below(3)).map(|_| LTy::F64).collect();
        LirModule {
            shapes,
            functions: vec![LirFunction {
                name: "main".into(),
                params,
                ret: LTy::F64,
                blocks,
                consts,
                strings,
                arg_pool,
                value_count: vc,
            }],
        }
    }

    fn assert_invariants(m: &LirModule) {
        for f in &m.functions {
            assert!(f.params.len() as u32 <= f.value_count);
            for b in &f.blocks {
                for id in &b.param_ids {
                    assert!(*id < f.value_count);
                }
                for inst in &b.insts {
                    if inst.dst != NO_DST {
                        assert!(inst.dst < f.value_count);
                    }
                    if matches!(
                        inst.op,
                        op::CALL | op::CALL_INDIRECT | op::HOST_CALL | op::HOST_IO
                    ) {
                        let start = inst.imm;
                        let cnt = i64::from(inst.c);
                        assert!(start >= 0);
                        assert!(
                            start
                                .checked_add(cnt)
                                .is_some_and(|e| e <= f.arg_pool.len() as i64)
                        );
                    }
                }
                match &b.term {
                    LTerm::Return(Some(id)) => assert!(*id < f.value_count),
                    LTerm::Branch { args, .. } => {
                        for id in args {
                            assert!(*id < f.value_count);
                        }
                    }
                    LTerm::CondBranch {
                        cond,
                        then_args,
                        else_args,
                        ..
                    } => {
                        assert!(*cond < f.value_count);
                        for id in then_args.iter().chain(else_args) {
                            assert!(*id < f.value_count);
                        }
                    }
                    LTerm::Return(None) => {}
                }
            }
        }
    }

    fn empty_module(blocks: Vec<LBlock>, value_count: u32, params: Vec<LTy>) -> LirModule {
        LirModule {
            shapes: vec![],
            functions: vec![LirFunction {
                name: "main".into(),
                params,
                ret: LTy::F64,
                blocks,
                consts: vec![1.0],
                strings: vec![],
                arg_pool: vec![],
                value_count,
            }],
        }
    }

    fn block(insts: Vec<Inst>, term: LTerm) -> LBlock {
        LBlock {
            param_tys: vec![],
            param_ids: vec![],
            insts,
            term,
        }
    }

    #[test]
    fn validate_rejects_bad_arg_pool_spans() {
        for (opc, imm, c) in [
            (op::CALL, -1, 1),
            (op::CALL, i64::MAX, 1),
            (op::HOST_CALL, i64::MAX, 1),
            (op::CALL_INDIRECT, 3, 2),
        ] {
            let m = empty_module(
                vec![block(
                    vec![Inst::new(opc, LTy::F64, NO_DST, 0, 0, c, imm, 0)],
                    LTerm::Return(None),
                )],
                1,
                vec![],
            );
            assert!(
                validate(&m).is_err(),
                "bad arg pool span must be rejected for op {opc}: imm={imm} c={c}"
            );
        }
    }

    #[test]
    fn validate_rejects_out_of_range_uses() {
        let m = empty_module(
            vec![block(
                vec![Inst::new(op::ADD_F, LTy::F64, 0, 0, 0, 0, 0, 0)],
                LTerm::Return(None),
            )],
            0,
            vec![],
        );
        assert!(validate(&m).is_err(), "value 0 must not pass value_count=0");

        let m = empty_module(vec![block(vec![], LTerm::Return(Some(4)))], 1, vec![]);
        assert!(validate(&m).is_err(), "return value must be range-checked");

        let m = empty_module(
            vec![block(
                vec![],
                LTerm::Branch {
                    block: 0,
                    args: vec![4],
                },
            )],
            1,
            vec![],
        );
        assert!(validate(&m).is_err(), "branch arg must be range-checked");

        let m = empty_module(
            vec![block(
                vec![],
                LTerm::CondBranch {
                    cond: 4,
                    then_block: 0,
                    then_args: vec![],
                    else_block: 0,
                    else_args: vec![],
                },
            )],
            1,
            vec![],
        );
        assert!(validate(&m).is_err(), "cond must be range-checked");

        let m = empty_module(vec![block(vec![], LTerm::Return(None))], 0, vec![LTy::F64]);
        assert!(validate(&m).is_err(), "params exceed value_count");
    }

    #[test]
    fn fuzz_validator_never_panics_and_is_sound() {
        for seed in 0..1500u64 {
            let mut rng = FuzzRng::new(seed);
            let m = random_module(&mut rng);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| validate(&m)));
            assert!(outcome.is_ok(), "seed {seed}: validator panicked");
            if outcome.unwrap().is_ok() {
                assert_invariants(&m);
            }
        }
    }

    #[test]
    fn fuzz_validated_acyclic_modules_execute_without_panic() {
        const NUM_OPS: &[u8] = &[
            op::CONST_NUM,
            op::CONST_INT,
            op::ADD_F,
            op::SUB_F,
            op::MUL_F,
            op::DIV_F,
            op::NEG_F,
            op::TO_INT_F,
            op::COPY,
            op::PRINT_NUM,
            op::NOP,
        ];
        for seed in 0..600u64 {
            let mut rng = FuzzRng::new(seed ^ 0xABCD);
            let vc = 1 + rng.below(5);
            let consts: Vec<f64> = (0..1 + rng.below(3)).map(|i| i as f64 + 0.5).collect();
            let insts: Vec<Inst> = (0..rng.below(6))
                .map(|_| {
                    let opc = NUM_OPS[rng.below(NUM_OPS.len() as u32) as usize];
                    let dst = if rng.coin() { NO_DST } else { rng.below(vc) };
                    let a = rng.below(vc);
                    let b = rng.below(vc);
                    let imm = if opc == op::CONST_NUM {
                        rng.below(consts.len() as u32) as i64
                    } else {
                        0
                    };
                    Inst::new(opc, LTy::F64, dst, a, b, 0, imm, 0)
                })
                .collect();
            let term = if rng.coin() {
                LTerm::Return(Some(rng.below(vc)))
            } else {
                LTerm::Return(None)
            };
            let m = LirModule {
                shapes: vec![],
                functions: vec![LirFunction {
                    name: "main".into(),
                    params: vec![],
                    ret: LTy::F64,
                    blocks: vec![block(insts, term)],
                    consts,
                    strings: vec![],
                    arg_pool: vec![],
                    value_count: vc,
                }],
            };
            if validate(&m).is_err() {
                continue;
            }
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = RefVm::new(&m);
                let _ = vm.call("main", &[]);
            }));
            assert!(
                outcome.is_ok(),
                "seed {seed}: RefVm panicked on validated LIR"
            );
        }
    }

    #[test]
    fn validate_rejects_ssa_violations() {
        let m = empty_module(
            vec![block(
                vec![
                    Inst::new(op::CONST_NUM, LTy::F64, 0, 0, 0, 0, 0, 0),
                    Inst::new(op::CONST_NUM, LTy::F64, 0, 0, 0, 0, 0, 0),
                ],
                LTerm::Return(Some(0)),
            )],
            2,
            vec![],
        );
        let errs = validate(&m).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("defined 2 times")),
            "{errs:?}"
        );

        let m = empty_module(
            vec![block(
                vec![Inst::new(op::ADD_F, LTy::F64, 0, 1, 0, 0, 0, 0)],
                LTerm::Return(Some(0)),
            )],
            2,
            vec![],
        );
        let errs = validate(&m).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("before its definition")),
            "{errs:?}"
        );

        let m = LirModule {
            shapes: vec![],
            functions: vec![LirFunction {
                name: "main".into(),
                params: vec![],
                ret: LTy::F64,
                blocks: vec![
                    LBlock {
                        param_tys: vec![],
                        param_ids: vec![],
                        insts: vec![
                            Inst::new(op::CONST_NUM, LTy::F64, 0, 0, 0, 0, 0, 0),
                            Inst::new(op::CONST_NUM, LTy::F64, 1, 0, 0, 0, 0, 0),
                        ],
                        term: LTerm::CondBranch {
                            cond: 0,
                            then_block: 1,
                            then_args: vec![],
                            else_block: 2,
                            else_args: vec![],
                        },
                    },
                    LBlock {
                        param_tys: vec![],
                        param_ids: vec![],
                        insts: vec![],
                        term: LTerm::Return(Some(2)),
                    },
                    LBlock {
                        param_tys: vec![],
                        param_ids: vec![],
                        insts: vec![Inst::new(op::CONST_NUM, LTy::F64, 2, 0, 0, 0, 0, 0)],
                        term: LTerm::Return(Some(2)),
                    },
                ],
                consts: vec![1.0],
                strings: vec![],
                arg_pool: vec![],
                value_count: 3,
            }],
        };
        let errs = validate(&m).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("v2 before its definition")),
            "{errs:?}"
        );
    }

    fn lir_emit(
        insts: &mut Vec<Inst>,
        avail: &mut Vec<u32>,
        next: &mut u32,
        opc: u8,
        imm: i64,
        aux: u32,
    ) -> u32 {
        let d = *next;
        *next += 1;
        let a = avail.first().copied().unwrap_or(0);
        let b = avail.get(1).copied().unwrap_or(a);
        let c = avail.last().copied().unwrap_or(a);
        insts.push(Inst::new(opc, LTy::F64, d, a, b, c, imm, aux));
        avail.push(d);
        d
    }

    fn random_ssa_loop_module(rng: &mut FuzzRng) -> LirModule {
        let consts = vec![0.5, 1.5, 2.5, 3.5];
        let mut next = 0u32;
        let mut entry_insts = Vec::new();
        let mut entry_avail = Vec::new();
        let c0 = lir_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            op::CONST_NUM,
            0,
            0,
        );
        lir_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            op::CONST_NUM,
            1,
            0,
        );
        for _ in 0..1 + rng.below(2) {
            let (opc, imm) = match rng.below(5) {
                0 => (op::ADD_F, 0),
                1 => (op::SUB_F, 0),
                2 => (op::MUL_F, 0),
                3 => (op::NEG_F, 0),
                _ => (op::CMP_F, i64::from(rng.below(6))),
            };
            lir_emit(&mut entry_insts, &mut entry_avail, &mut next, opc, imm, 0);
        }
        let arg = lir_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            op::CONST_NUM,
            2,
            0,
        );
        let body_param = next;
        next += 1;
        let exit_param = next;
        next += 1;
        let mut body_insts = Vec::new();
        let mut body_avail = entry_avail.clone();
        body_avail.push(body_param);
        for _ in 0..1 + rng.below(2) {
            const OPS: &[u8] = &[op::ADD_F, op::SUB_F, op::MUL_F, op::NEG_F, op::TO_INT_F];
            let opc = OPS[rng.below(OPS.len() as u32) as usize];
            lir_emit(&mut body_insts, &mut body_avail, &mut next, opc, 0, 0);
        }
        let body_cond = lir_emit(
            &mut body_insts,
            &mut body_avail,
            &mut next,
            op::CMP_F,
            i64::from(rng.below(6)),
            0,
        );
        let body_val = lir_emit(
            &mut body_insts,
            &mut body_avail,
            &mut next,
            op::CONST_NUM,
            3,
            0,
        );
        let mut exit_insts = Vec::new();
        let mut exit_avail = entry_avail.clone();
        exit_avail.push(exit_param);
        for _ in 0..1 + rng.below(2) {
            const OPS: &[u8] = &[op::ADD_F, op::SUB_F, op::MUL_F, op::COPY];
            let opc = OPS[rng.below(OPS.len() as u32) as usize];
            lir_emit(&mut exit_insts, &mut exit_avail, &mut next, opc, 0, 0);
        }
        let exit_out = lir_emit(&mut exit_insts, &mut exit_avail, &mut next, op::COPY, 0, 0);
        LirModule {
            shapes: vec![],
            functions: vec![LirFunction {
                name: "main".into(),
                params: vec![],
                ret: LTy::F64,
                blocks: vec![
                    LBlock {
                        param_tys: vec![],
                        param_ids: vec![],
                        insts: entry_insts,
                        term: LTerm::CondBranch {
                            cond: c0,
                            then_block: 1,
                            then_args: vec![c0],
                            else_block: 2,
                            else_args: vec![arg],
                        },
                    },
                    LBlock {
                        param_tys: vec![LTy::F64],
                        param_ids: vec![body_param],
                        insts: body_insts,
                        term: LTerm::CondBranch {
                            cond: body_cond,
                            then_block: 1,
                            then_args: vec![body_cond],
                            else_block: 2,
                            else_args: vec![body_val],
                        },
                    },
                    LBlock {
                        param_tys: vec![LTy::F64],
                        param_ids: vec![exit_param],
                        insts: exit_insts,
                        term: LTerm::Return(Some(exit_out)),
                    },
                ],
                consts,
                strings: vec![],
                arg_pool: vec![],
                value_count: next,
            }],
        }
    }

    #[test]
    fn fuzz_ssa_loop_modules_execute_with_bounded_steps() {
        for seed in 0..400u64 {
            let mut rng = FuzzRng::new(seed ^ 0x1006);
            let m = random_ssa_loop_module(&mut rng);
            validate(&m).unwrap_or_else(|e| {
                panic!(
                    "seed {seed}: generated SSA loop rejected: {e:?}\n{}",
                    m.to_text()
                )
            });
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut vm = RefVm::new(&m).with_step_limit(128);
                let _ = vm.call("main", &[]);
            }));
            assert!(
                outcome.is_ok(),
                "seed {seed}: RefVm panicked on validated SSA loop"
            );
        }
    }
}
