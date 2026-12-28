//! TIR v0: typed CFG SSA carrying TS semantics (ADR-11). Block params, no phis.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Ty {
    Null,
    Num,
    Bool,
    Str,
    Void,
    Any,
    /// Fixed-layout object shape (index into `Module::shapes`).
    Obj(u32),
    /// Scalar union; object unions merge into one `Obj` shape at lowering.
    Union(Vec<Ty>),
    Arr(Box<Ty>),
    /// T0-only insertion-ordered `Map`/`Set` collection. The sealed LIR
    /// tier rejects the ops that produce them, so these types never reach
    /// code generation.
    Map,
    Set,
    /// T0-only native iterator; the payload is the item type the for-of
    /// desugar sees through `__t0_iter_value`.
    Iter(Box<Ty>),
    /// T0-only function value (function expression or top-level function
    /// reference). Produced by `ClosureNew`/`FnRef`; never reaches LIR.
    /// The payload is the syntactically summarised return type (`Any`
    /// when the summary is not available).
    Fn(Box<Ty>),
}

impl Ty {
    pub fn is_num_like(&self) -> bool {
        matches!(self, Ty::Num | Ty::Any)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shape {
    pub name: String,
    pub fields: Vec<(String, Ty)>,
}

impl Shape {
    pub fn offset(&self, field: &str) -> Option<usize> {
        self.fields.iter().position(|(n, _)| n == field)
    }
    pub fn field_ty(&self, field: &str) -> Option<Ty> {
        self.fields
            .iter()
            .find(|(n, _)| n == field)
            .map(|(_, t)| t.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitOr,
    BitAnd,
    BitXor,
    Shl,
    Shr,
    UShr,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Op {
    ConstNull,
    /// JS `undefined` (distinct from `null`): Ptr sentinel at the LIR level.
    ConstUndef,
    ConstNum(f64),
    ConstBool(bool),
    ConstStr(String),
    BinOp(BinOp, u32, u32),
    Cmp(CmpOp, u32, u32),
    Neg(u32),
    Not(u32),
    /// f64 -> truncating integer-valued f64 (array indices).
    ToInt(u32),
    Call {
        func: String,
        args: Vec<u32>,
    },
    FieldGet {
        obj: u32,
        shape: u32,
        offset: u32,
    },
    FieldSet {
        obj: u32,
        shape: u32,
        offset: u32,
        val: u32,
    },
    ObjectNew {
        shape: u32,
        values: Vec<u32>,
    },
    ArrayNew {
        values: Vec<u32>,
    },
    ArrayGet {
        arr: u32,
        idx: u32,
    },
    ArraySet {
        arr: u32,
        idx: u32,
        val: u32,
    },
    ArrayLen(u32),
    /// PAH52: native iterator over an array/string value (T0 runtime
    /// surface for the for-of protocol). `IterInit` makes the iterator,
    /// `IterStep` advances and returns done, `IterValue` reads the item
    /// the last step produced, `IterClose` releases it. PAH53: `IterInit`
    /// also accepts an object carrying a callable `@@iterator`
    /// (`__sym_iterator`), driving user iterator objects with their own
    /// `next()`/`return()`; built-in array/string iterators have no
    /// `return`, so close stays a no-op for them.
    IterInit {
        coll: u32,
    },
    IterStep {
        iter: u32,
    },
    IterValue {
        iter: u32,
    },
    IterClose {
        iter: u32,
    },
    /// T0-only: materialize a value's default iteration items into an
    /// array (`[...x]` spread). Arrays yield elements (holes as
    /// undefined), strings code points, a Map entry pairs, a Set its
    /// values and a user iterable the items its iterator protocol
    /// produces.
    IterToArray(u32),
    /// T0-only Map/Set surface. `new Map(init)` / `new Set(init)` build an
    /// insertion-ordered collection from an optional iterable (`None` is
    /// the empty constructor; `undefined`/`null` init is also empty).
    /// `CollSize` is `.size`, the member ops mirror the prototype subset,
    /// and `CollIter` returns a native iterator value for
    /// keys/values/entries (`COLL_ITER_*`). The sealed LIR tier rejects
    /// every one of these.
    MapNew {
        init: Option<u32>,
    },
    SetNew {
        init: Option<u32>,
    },
    /// T0-only WeakMap/WeakSet: a Map/Set without size or iteration
    /// (the oracle keeps strong references; GC is not observable).
    WeakMapNew {
        init: Option<u32>,
    },
    WeakSetNew {
        init: Option<u32>,
    },
    CollSize(u32),
    MapGet {
        map: u32,
        key: u32,
    },
    MapSet {
        map: u32,
        key: u32,
        val: u32,
    },
    MapHas {
        map: u32,
        key: u32,
    },
    MapDelete {
        map: u32,
        key: u32,
    },
    SetAdd {
        set: u32,
        val: u32,
    },
    SetHas {
        set: u32,
        val: u32,
    },
    SetDelete {
        set: u32,
        val: u32,
    },
    CollIter {
        coll: u32,
        mode: u8,
    },
    /// T0-only dynamic Map/Set method call: `method` is the prototype
    /// name and `args` the already-lowered arguments. The runtime
    /// dispatches on the value kind, so an `any`-typed Map/Set keeps its
    /// methods. The sealed LIR tier rejects it.
    CollMethodDyn {
        coll: u32,
        method: String,
        args: Vec<u32>,
    },
    /// PAH53: a top-level function used as a value (T0 function surface:
    /// no closures, no captures). `name` is the TIR function name.
    FnRef {
        name: String,
    },
    /// A fresh function value for a function expression: `name` is the TIR
    /// function and `captures` are the boxed outer bindings passed to its
    /// trailing capture parameters. Unlike `FnRef`, each evaluation yields
    /// a distinct function identity.
    ClosureNew {
        name: String,
        captures: Vec<u32>,
    },
    /// PAH53: call a function value held in `func` (T0 only; the callee is
    /// resolved at run time, so this is the indirect call the sealed LIR
    /// tier rejects). `this` carries the receiver for a member call
    /// (`o.m()`); a callee that expects a receiver takes it as its leading
    /// `__this_*` parameter.
    CallValue {
        func: u32,
        args: Vec<u32>,
        #[serde(default)]
        this: Option<u32>,
    },
    /// T0 `Function.prototype.apply`: call `func` with `this` and the
    /// elements of the array in `array` as its arguments. `array` is
    /// `None` for an omitted/undefined argument list; a non-array value
    /// is a run-time TypeError.
    CallValueApply {
        func: u32,
        #[serde(default)]
        array: Option<u32>,
        #[serde(default)]
        this: Option<u32>,
    },
    /// T0 `Function.prototype.bind`: produce a fresh function value that
    /// calls `func` with the fixed receiver `this` and `args` prepended.
    BindFn {
        func: u32,
        args: Vec<u32>,
        #[serde(default)]
        this: Option<u32>,
    },
    StrConcat(u32, u32),
    StrEq(u32, u32),
    /// Batch OT: string search (agent9 slices 2-3).
    /// `from` is an optional position value id.
    /// Batch PAC: includes with optional fromIndex (conversion
    /// routes Some(_) via STR_INDEX_OF >= 0).
    StrIncludes {
        recv: u32,
        needle: u32,
        from: Option<u32>,
    },
    StrIndexOf {
        recv: u32,
        needle: u32,
        from: Option<u32>,
    },
    StrLastIndexOf {
        recv: u32,
        needle: u32,
        from: Option<u32>,
    },
    StrStartsWith {
        recv: u32,
        needle: u32,
        from: Option<u32>,
    },
    StrEndsWith {
        recv: u32,
        needle: u32,
        from: Option<u32>,
    },
    /// Batch OU: Str -> F64 parse. mode 0 ToNumber, 1
    /// parseFloat, 2 parseInt (optional radix value).
    ParseNum {
        mode: u8,
        src: u32,
        radix: Option<u32>,
    },
    /// Batch OW: char code at index (Num result). mode 0 is the legacy
    /// char-indexed code point (relational compare), 1 is charCodeAt
    /// (UTF-16 code unit), 2 is codePointAt (code-unit index, pair
    /// combined). A trailing surrogate unit is derived from the whole
    /// scalar: the value type stores scalars, so both halves of a pair
    /// are computable but a lone half is not storable.
    StrCharCode {
        src: u32,
        idx: u32,
        mode: u8,
    },
    /// Batch OW: string repeat (Str result).
    StrRepeat {
        src: u32,
        count: u32,
    },
    /// Batch PF: charAt (Str result; "" out of range).
    StrChar {
        src: u32,
        idx: u32,
    },
    /// Batch PH: trimStart / trimEnd (Str result).
    StrTrimStart(u32),
    StrTrimEnd(u32),
    /// Batch PI: string-pattern replace/replaceAll.
    StrReplace {
        src: u32,
        needle: u32,
        repl: u32,
        global: bool,
    },
    /// Batch PO: substring (b omitted = MAX) / substr (b is a
    /// length; omitted = rest).
    StrSubstring {
        src: u32,
        a: u32,
        b: Option<u32>,
        substr: bool,
    },
    /// Batch PO: at() (negative from end; OOB -> "undefined" text).
    StrAt {
        src: u32,
        idx: u32,
    },
    /// Batch PO2: string split (Str result array).
    StrSplit {
        src: u32,
        sep: u32,
        limit: Option<u32>,
    },
    /// Batch PAA: sealed array search/join (host ops 126/127/128;
    /// conversion cannot split blocks, so these are single ops).
    ArrIndexOf {
        arr: u32,
        needle: u32,
        from: Option<u32>,
    },
    ArrIncludes {
        arr: u32,
        needle: u32,
        from: Option<u32>,
    },
    ArrJoin {
        arr: u32,
        sep: Option<u32>,
    },
    /// T0-only array concat: a fresh array of `arr`'s elements followed by
    /// each item (arrays spread one level, other values appended as-is).
    /// Backs the dynamic-spread desugar `[...x]`.
    ArrConcat {
        arr: u32,
        items: Vec<u32>,
    },
    /// Batch PQ: legacy sealed string transforms (existing LIR ops).
    StrUpper(u32),
    StrLower(u32),
    StrTrim(u32),
    /// Batch PQ: sealed slice (start omitted = 0, end omitted = MAX).
    StrSliceT {
        src: u32,
        start: Option<u32>,
        end: Option<u32>,
    },
    /// Batch PA: padStart/padEnd (start=true is padStart).
    StrPad {
        src: u32,
        target: u32,
        pad: Option<u32>,
        start: bool,
    },
    /// Batch PA: String(x) for a Num operand (exists NUM_TO_STR).
    NumToStr(u32),
    /// Batch PA: String(x) for a Bool operand (exists BOOL_TO_STR).
    BoolToStr(u32),
    /// Object.is SameValue on f64 operands -> Bool.
    ObjectIsNum(u32, u32),
    /// PAH56: true when the operand is the reserved quiet-NaN payload that
    /// marks the codePointAt out-of-range result (or the T0 Void sentinel
    /// for it). Every real NaN is normalized by `CanonNan`, so this exact
    /// payload is unreachable as an ordinary number.
    UndefNumFlag(u32),
    /// PAH56: exact bit-pattern equality of two F64 words -> Bool.
    /// Unlike `Cmp(Eq, ..)`, NaNs compare equal when their payloads are
    /// identical, so a reserved quiet-NaN marker stored in a bare F64
    /// slot (object field / array element) can be decoded exactly.
    /// Lowered as a bitcast `COPY` to I64 plus `CMP_I`; T0 compares the
    /// value bits directly (Void reads as the marker bits).
    SameBits(u32, u32),
    /// PAH56: replace a numeric NaN payload with the canonical quiet NaN;
    /// every other value is unchanged. Non-F64 operands pass through, so
    /// storing `undefined` (a Ptr sentinel) into an F64 slot stays legal.
    CanonNan(u32),
    /// Batch PW: Object.keys(0)/values(1)/entries(2) on a static
    /// shape -> Arr; decomposed at LIR conversion (no new opcode).
    ObjectKeys {
        obj: u32,
        shape: u32,
        mode: u8,
    },
    /// Batch PAH48: Object integrity statics on a value. `mode` is one of
    /// the OBJECT_INTEGRITY_* codes; mutation modes return `obj`, query
    /// modes return Bool. Sealed-tier only (LIR conversion rejects it).
    ObjectIntegrity {
        mode: u8,
        obj: u32,
    },
    /// Batch PAH48: Object.defineProperties(target, props). `props` is the
    /// descriptor container with static shape `shape`; descriptor objects
    /// are read by name at run time. Sealed-tier only.
    ObjectDefineProperties {
        target: u32,
        props: u32,
        shape: u32,
    },
    /// Batch OQ: numeric predicate (NUMPRED_* code) -> Bool.
    /// Decomposed to CMP_F/TO_INT_F at LIR conversion + in D1.
    NumPred(u32, u8),
    /// Reference identity for objects (Obj === Obj).
    PtrEq(u32, u32),
    /// Runtime guard at a trust boundary (ADR-49): kind = expected type name.
    Guard {
        kind: String,
        value: u32,
    },
    /// Schema-directed JSON decode (ADR-9): fill `shape` fields from JSON text.
    JsonParse {
        shape: u32,
        src: u32,
    },
    /// Schema-directed JSON decode INTO an existing object (wedge): fills
    /// present fields only; missing fields unchanged. No allocation.
    JsonDecodeInto {
        shape: u32,
        src: u32,
        dst: u32,
    },
    Print {
        value: u32,
        newline: bool,
    },
    /// anagama-std intrinsic (kind code per anagama_std::IntrinsicKind).
    Intrinsic {
        kind: u8,
        args: Vec<u32>,
    },
    /// Host capability call (kind code per anagama_host::HOST_* constants).
    HostCall {
        kind: u8,
        args: Vec<u32>,
    },
    /// T0 exception region entry: push a runtime handler. Exactly one of
    /// `catch`/`finally` is set (the syntax tier desugars
    /// try/catch/finally into nested TryCatch inside TryFinally).
    /// `catch` is the handler block; `finally` is the finalizer block and
    /// `site` names its completion slot. Sealed-tier only.
    TryBegin {
        catch: Option<usize>,
        finally: Option<usize>,
        site: u32,
    },
    /// Pop the innermost handler on normal completion of the region.
    TryEnd,
    /// Normal completion of a try/finally body: pop the handler, save a
    /// Normal completion for `site`, then branch to the finalizer.
    EnterFinally {
        site: u32,
    },
    /// The exception value delivered to the current catch block.
    CatchValue,
    /// T0 frame slot read/write (variables that survive exception edges).
    SlotGet {
        slot: u32,
    },
    SlotSet {
        slot: u32,
        value: u32,
    },
    /// T0-only dynamic field read (`any`-typed receiver): the runtime
    /// looks the name up on the value. The sealed LIR tier rejects it.
    FieldGetDyn {
        obj: u32,
        name: String,
    },
    /// T0-only dynamic field write (`any`-typed receiver): the runtime
    /// resolves the name on the value. The sealed LIR tier rejects it.
    FieldSetDyn {
        obj: u32,
        name: String,
        val: u32,
    },
    /// T0-only dynamic keyed read (`any`-typed receiver): numeric keys
    /// index arrays/strings, string keys look up object fields and
    /// properties. The sealed LIR tier rejects it.
    IndexGetDyn {
        obj: u32,
        key: u32,
    },
    /// T0-only dynamic keyed write (`any`-typed receiver). The sealed LIR
    /// tier rejects it.
    IndexSetDyn {
        obj: u32,
        key: u32,
        val: u32,
    },
    /// Runtime JS truthiness of a dynamic (`any`/function-union) value.
    /// T0 classifies its tagged `Value`; the sealed LIR tier rejects it.
    TruthyDyn(u32),
    /// T0-only dynamic arithmetic on runtime values (heterogeneous unions
    /// carrying function/collection values): applies JS ToPrimitive /
    /// ToNumber coercion. The sealed LIR tier rejects it.
    DynArith {
        op: BinOp,
        a: u32,
        b: u32,
    },
    /// T0-only dynamic relational comparison on runtime values (JS
    /// ToPrimitive / ToNumber semantics). The sealed LIR tier rejects it.
    DynCmp {
        op: CmpOp,
        a: u32,
        b: u32,
    },
    /// T0-only `Object.keys`/`values`/`entries` over a runtime receiver
    /// (`any` or a T0-only union), including dynamically added fields.
    /// The sealed LIR tier rejects it.
    ObjectKeysDyn {
        obj: u32,
        mode: u8,
    },
    /// T0-only builtin Error identity (`x instanceof Error`): true when
    /// the runtime value is an object carrying the Error shape (the T0
    /// stand-in for the Error prototype). The sealed LIR tier rejects it.
    IsError(u32),
    /// Dynamic `typeof` on an `any`/mixed-union value: returns the runtime
    /// type name (the undefined marker/sentinel maps to `"undefined"`).
    /// T0 classifies its tagged `Value`; the sealed tiers decode the
    /// NaN-boxed runtime tag.
    TypeOfDyn(u32),
    /// Box a concrete value into the NaN-tagged dynamic representation used
    /// by `Any` and mixed scalar-union slots. `kind` is a `DYN_KIND_*`
    /// code. T0 is identity (its `Value` already carries the kind).
    BoxDyn {
        kind: u8,
        value: u32,
    },
    /// Strict equality (`===`) on two dynamically represented values.
    EqDyn(u32, u32),
    /// T0-only loose equality (`==`) on two dynamically represented values
    /// (JS Abstract Equality, including nullish/primitive coercions).
    LooseEqDyn(u32, u32),
    /// `Object.is` SameValue on two dynamically represented values.
    SameValueDyn(u32, u32),
    /// Array element read on a dynamically represented receiver
    /// (`any[number]`); a non-array or out-of-range receiver yields
    /// `undefined`.
    DynIndex {
        obj: u32,
        idx: u32,
    },
    /// T0-only: set the current source position (1-based line, UTF-16
    /// column) of the innermost call frame for `Error.stack` frames. The
    /// sealed LIR tier rejects it.
    SetLoc {
        line: u32,
        column: u32,
    },
    /// T0-only: build the Error `.stack` text for constructor `name` and
    /// message `msg` from the runtime call stack. The sealed LIR tier
    /// rejects it.
    ErrorStack {
        name: u32,
        msg: u32,
    },
    /// T0-only: read/write `Error.stackTraceLimit` (default 10).
    GetStackTraceLimit,
    SetStackTraceLimit(u32),
    /// T0-only: `Error.captureStackTrace(target[, ctor])`: write the
    /// captured stack text into the target's `stack` field (shape and
    /// offset resolved at lower time), omitting frames through `ctor`.
    CaptureStackTrace {
        target: u32,
        shape: u32,
        offset: u32,
        ctor: Option<u32>,
    },
}

/// Dynamic-slot box kinds for [`Op::BoxDyn`].
pub const DYN_KIND_NUM: u8 = 0;
pub const DYN_KIND_STR: u8 = 1;
pub const DYN_KIND_ARR: u8 = 2;
pub const DYN_KIND_OBJ: u8 = 3;
pub const DYN_KIND_BOOL: u8 = 4;
pub const DYN_KIND_NULL: u8 = 5;
pub const DYN_KIND_UNDEF: u8 = 6;
/// T0-only dynamic value that already carries its runtime kind (function
/// values, collections, mixed T0 unions). T0 `BoxDyn` is identity; the
/// sealed LIR tier rejects this kind explicitly.
pub const DYN_KIND_ANY: u8 = 7;

/// PAH62: NaN-boxed dynamic value tags. The top 16 bits select the kind and
/// the low 48 bits carry the payload (heap pointer or bool bit). Ordinary
/// numbers occupy every other bit pattern; NaN results are canonicalized so
/// an untagged word is always a number. The undefined marker keeps its
/// PAH56 payload (0x7ff8_0000_0000_0001), which is outside the tag prefixes.
pub const DYN_TAG_MASK: u64 = 0xFFFF_0000_0000_0000;
pub const DYN_PAYLOAD_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
pub const DYN_TAG_STR: u64 = 0x7ff9_0000_0000_0000;
pub const DYN_TAG_ARR: u64 = 0x7ffa_0000_0000_0000;
pub const DYN_TAG_OBJ: u64 = 0x7ffb_0000_0000_0000;
pub const DYN_TAG_BOOL: u64 = 0x7ffc_0000_0000_0000;
pub const DYN_TAG_NULL: u64 = 0x7ffd_0000_0000_0000;

/// PAH56: reserved quiet-NaN payload that carries JS `undefined` in a
/// bare F64 slot (object field / array element). All other numeric NaNs
/// are normalized to [`CANON_NAN_BITS`] on store, so this exact pattern
/// is unambiguous.
pub const UNDEF_MARKER_BITS: u64 = 0x7ff8_0000_0000_0001;
/// PAH56: canonical quiet NaN every numeric NaN store is normalized to.
pub const CANON_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;

/// PAH56: the undefined marker as an f64 constant.
pub fn undef_marker() -> f64 {
    f64::from_bits(UNDEF_MARKER_BITS)
}
/// PAH56: the canonical NaN as an f64 constant.
pub fn canon_nan() -> f64 {
    f64::from_bits(CANON_NAN_BITS)
}

/// T0-only `Op::CollIter` mode codes: the iterator a collection method
/// returns. `Set.keys()` and `Set.values()` both yield the values.
pub const COLL_ITER_KEYS: u8 = 0;
pub const COLL_ITER_VALUES: u8 = 1;
pub const COLL_ITER_ENTRIES: u8 = 2;

/// Batch PAH48: `Op::ObjectIntegrity` mode codes.
pub const OBJECT_INTEGRITY_FREEZE: u8 = 0;
pub const OBJECT_INTEGRITY_IS_FROZEN: u8 = 1;
pub const OBJECT_INTEGRITY_SEAL: u8 = 2;
pub const OBJECT_INTEGRITY_IS_SEALED: u8 = 3;
pub const OBJECT_INTEGRITY_PREVENT_EXTENSIONS: u8 = 4;
pub const OBJECT_INTEGRITY_IS_EXTENSIBLE: u8 = 5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Inst {
    pub dst: Option<u32>,
    pub op: Op,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BranchTarget {
    pub block: usize,
    pub args: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Terminator {
    Return(Option<u32>),
    Branch(BranchTarget),
    CondBranch {
        cond: u32,
        then: BranchTarget,
        els: BranchTarget,
    },
    /// Throw a value (JS `throw` or a propagated VM error). The runtime
    /// unwinds to the innermost handler or aborts the call. Sealed-tier
    /// only: the LIR tier rejects it.
    Throw(Option<u32>),
    /// `break`/`continue` that leaves `unwind_to` handlers (each finally
    /// runs first with a saved Jump completion). Sealed-tier only.
    JumpFinally {
        target: usize,
        unwind_to: usize,
    },
    /// Finalizer tail: resume the completion saved for `site`. A Normal
    /// completion continues at `normal`.
    EndFinally {
        site: u32,
        normal: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub params: Vec<Ty>,
    /// SSA value id of each param (assigned at block creation by lower).
    pub param_ids: Vec<u32>,
    pub insts: Vec<Inst>,
    pub term: Terminator,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Function {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub blocks: Vec<Block>,
    /// Value ids of block params are allocated before inst dsts; ids are dense.
    pub value_count: u32,
    /// T0 frame slots for variables that cross exception edges (sealed
    /// tiers carry these through block params instead).
    #[serde(default)]
    pub slots: u32,
    /// Index of a rest parameter in `params` (T0-only): the runtime binds
    /// it to an array of the arguments past the fixed parameters.
    #[serde(default)]
    pub rest: Option<usize>,
    /// Original source slice for `Function.prototype.toString` and
    /// function-to-string coercion; None for synthetic/desugared entries.
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Module {
    pub shapes: Vec<Shape>,
    pub functions: Vec<Function>,
    /// Entry module path when parsed from a file (Error.stack frame
    /// positions); None for in-memory sources.
    #[serde(default)]
    pub file: Option<String>,
    /// The source resolved as an ES module (top-level frame label).
    #[serde(default)]
    pub is_module: bool,
}

impl Module {
    pub fn function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }
    pub fn to_text(&self) -> String {
        let mut s = String::from("tir v0\n");
        for (i, sh) in self.shapes.iter().enumerate() {
            s.push_str(&format!("shape {i} {} {{", sh.name));
            for (n, t) in &sh.fields {
                s.push_str(&format!(" {n}: {t:?};"));
            }
            s.push_str(" }\n");
        }
        for f in &self.functions {
            s.push_str(&format!("fn {}(", f.name));
            for (i, (n, t)) in f.params.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                s.push_str(&format!("{n}: {t:?}"));
            }
            s.push_str(&format!(") -> {:?} {{\n", f.ret));
            for (bi, b) in f.blocks.iter().enumerate() {
                s.push_str(&format!("  bb{bi}({:?}):\n", b.params));
                for inst in &b.insts {
                    match inst.dst {
                        Some(d) => s.push_str(&format!("    v{d} = {:?}\n", inst.op)),
                        None => s.push_str(&format!("    {:?}\n", inst.op)),
                    }
                }
                s.push_str(&format!("    {:?}\n", b.term));
            }
            s.push_str("}\n");
        }
        s
    }
}

/// ADR-40 (v0): certificates discharged by scanning emitted TIR, never asserted.
pub fn certificates(f: &Function) -> Vec<String> {
    let mut certs = vec!["no-indirect-call".to_string(), "no-vm-boundary".to_string()];
    let mut alloc = false;
    let mut indirect = false;
    for b in &f.blocks {
        for i in &b.insts {
            match &i.op {
                Op::ObjectNew { .. }
                | Op::ArrayNew { .. }
                | Op::MapNew { .. }
                | Op::SetNew { .. }
                | Op::JsonParse { .. } => alloc = true,
                Op::JsonDecodeInto { .. } => {
                    if !certs.iter().any(|c| c == "schema-directed-decode") {
                        certs.push("schema-directed-decode".into());
                    }
                }
                Op::Call { func, .. } if func.starts_with("dyn:") => indirect = true,
                Op::Guard { .. } if !certs.iter().any(|c| c == "guards-discharged") => {
                    certs.push("guards-discharged".into());
                }
                _ => {}
            }
        }
    }
    if !alloc {
        certs.push("no-alloc".into());
    }
    if !indirect {
        certs.push("no-indirect-call".into());
    }
    certs.dedup();
    certs
}

/// Lightweight structural check (ADR-11 validator, TIR level).
pub fn validate(m: &Module) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    for f in &m.functions {
        if f.blocks.is_empty() {
            errs.push(format!("{}: no blocks", f.name));
            continue;
        }
        if let Some(ri) = f.rest
            && ri >= f.params.len()
        {
            errs.push(format!("{}: rest index {ri} >= params", f.name));
        }
        if f.params.len() as u32 > f.value_count {
            errs.push(format!(
                "{}: {} params exceed value_count {}",
                f.name,
                f.params.len(),
                f.value_count
            ));
        }
        // Param ids occupy [0, params.len()); dsts must be < value_count, dense not required.
        let known_ty = |id: u32| -> bool { id < f.value_count };
        for (bi, b) in f.blocks.iter().enumerate() {
            if b.params.len() != b.param_ids.len() {
                errs.push(format!(
                    "{} bb{bi}: {} params but {} param ids",
                    f.name,
                    b.params.len(),
                    b.param_ids.len()
                ));
            }
            for id in &b.param_ids {
                if !known_ty(*id) {
                    errs.push(format!(
                        "{} bb{bi}: block param id v{id} >= value_count",
                        f.name
                    ));
                }
            }
            let check_ids = |ids: &[u32], where_: &str, errs: &mut Vec<String>| {
                for id in ids {
                    if !known_ty(*id) {
                        errs.push(format!("{} bb{bi} {where_}: unknown value v{id}", f.name));
                    }
                }
            };
            for inst in &b.insts {
                if let Some(d) = inst.dst
                    && d >= f.value_count
                {
                    errs.push(format!("{} bb{bi}: dst v{d} >= value_count", f.name));
                }
                let mut used = Vec::new();
                collect_used(&inst.op, &mut used);
                check_ids(&used, "inst", &mut errs);
                match &inst.op {
                    Op::FieldGet { shape, offset, .. } | Op::FieldSet { shape, offset, .. } => {
                        match m.shapes.get(*shape as usize) {
                            Some(sh) if (*offset as usize) < sh.fields.len() => {}
                            _ => errs.push(format!(
                                "{} bb{bi}: bad field access shape{shape}[{offset}]",
                                f.name
                            )),
                        }
                    }
                    Op::JsonParse { shape, .. } | Op::JsonDecodeInto { shape, .. }
                        if m.shapes.get(*shape as usize).is_none() =>
                    {
                        errs.push(format!("{} bb{bi}: bad json shape{shape}", f.name));
                    }
                    _ => {}
                }
                if let Op::ObjectDefineProperties { shape, .. } = &inst.op
                    && m.shapes.get(*shape as usize).is_none()
                {
                    errs.push(format!(
                        "{} bb{bi}: bad object-define-properties shape{shape}",
                        f.name
                    ));
                }
                if let Op::ObjectNew { shape, values } = &inst.op {
                    match m.shapes.get(*shape as usize) {
                        Some(sh) if sh.fields.len() == values.len() => {}
                        _ => errs.push(format!("{} bb{bi}: object arity vs shape{shape}", f.name)),
                    }
                }
                match &inst.op {
                    Op::SlotGet { slot } | Op::SlotSet { slot, .. } if *slot >= f.slots => {
                        errs.push(format!("{} bb{bi}: slot {slot} >= slots", f.name));
                    }
                    Op::TryBegin { catch: Some(t), .. }
                    | Op::TryBegin {
                        finally: Some(t), ..
                    } if *t >= f.blocks.len() => {
                        errs.push(format!("{} bb{bi}: try handler bb{t} missing", f.name));
                    }
                    _ => {}
                }
            }
            let check_target = |t: &BranchTarget, errs: &mut Vec<String>| {
                match f.blocks.get(t.block) {
                    Some(tb) => {
                        if tb.params.len() != t.args.len() {
                            errs.push(format!(
                                "{} bb{bi}: branch arity {} != {} params of bb{}",
                                f.name,
                                t.args.len(),
                                tb.params.len(),
                                t.block
                            ));
                        }
                    }
                    None => errs.push(format!(
                        "{} bb{bi}: branch to missing bb{}",
                        f.name, t.block
                    )),
                }
                check_ids(&t.args, "branch", errs);
            };
            match &b.term {
                Terminator::Return(v) => {
                    if let Some(id) = v {
                        check_ids(&[*id], "return", &mut errs);
                    }
                }
                Terminator::Branch(t) => check_target(t, &mut errs),
                Terminator::CondBranch { cond, then, els } => {
                    check_ids(&[*cond], "cond", &mut errs);
                    check_target(then, &mut errs);
                    check_target(els, &mut errs);
                }
                Terminator::Throw(v) => {
                    if let Some(id) = v {
                        check_ids(&[*id], "throw", &mut errs);
                    }
                }
                Terminator::JumpFinally { target, .. } => {
                    if *target >= f.blocks.len() {
                        errs.push(format!(
                            "{} bb{bi}: jump-finally bb{target} missing",
                            f.name
                        ));
                    }
                }
                Terminator::EndFinally { normal, .. } => {
                    if *normal >= f.blocks.len() {
                        errs.push(format!("{} bb{bi}: end-finally bb{normal} missing", f.name));
                    }
                }
            }
        }
        errs.extend(check_ssa(f));
    }
    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

fn term_successors(term: &Terminator, n: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut push = |b: usize| {
        if b < n {
            out.push(b);
        }
    };
    match term {
        Terminator::Branch(t) => push(t.block),
        Terminator::CondBranch { then, els, .. } => {
            push(then.block);
            push(els.block);
        }
        Terminator::JumpFinally { target, .. } => push(*target),
        Terminator::EndFinally { normal, .. } => push(*normal),
        Terminator::Return(_) | Terminator::Throw(_) => {}
    }
    out
}

fn term_uses(term: &Terminator) -> Vec<u32> {
    match term {
        Terminator::Return(Some(id)) | Terminator::Throw(Some(id)) => vec![*id],
        Terminator::Branch(t) => t.args.clone(),
        Terminator::CondBranch { cond, then, els } => {
            let mut out = vec![*cond];
            out.extend_from_slice(&then.args);
            out.extend_from_slice(&els.args);
            out
        }
        Terminator::Return(None)
        | Terminator::Throw(None)
        | Terminator::JumpFinally { .. }
        | Terminator::EndFinally { .. } => Vec::new(),
    }
}

/// SSA def-before-use: every value is defined once (function param, block
/// param, or instruction dst) and every use is dominated by its definition.
/// Unreachable blocks are exempt from dominance but still require a single
/// in-range definition.
fn check_ssa(f: &Function) -> Vec<String> {
    let mut errs = Vec::new();
    if f.blocks.is_empty() {
        return errs;
    }
    let vc = f.value_count as usize;
    let n = f.blocks.len();
    let succs: Vec<Vec<usize>> = f
        .blocks
        .iter()
        .map(|b| term_successors(&b.term, n))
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
            if let Some(d) = inst.dst
                && (d as usize) < vc
            {
                def_count[d as usize] += 1;
                def_blocks[d as usize].push(bi);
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
            let mut used = Vec::new();
            collect_used(&inst.op, &mut used);
            for id in used {
                if (id as usize) >= vc {
                    continue;
                }
                if !avail[id as usize] {
                    errs.push(format!(
                        "{} bb{bi}: use of v{id} before its definition",
                        f.name
                    ));
                }
            }
            if let Some(d) = inst.dst
                && (d as usize) < vc
            {
                avail[d as usize] = true;
            }
        }
        for id in term_uses(&b.term) {
            if (id as usize) >= vc {
                continue;
            }
            if !avail[id as usize] {
                errs.push(format!(
                    "{} bb{bi}: terminator uses v{id} before its definition",
                    f.name
                ));
            }
        }
    }
    errs
}

/// Batch OQ: numeric-predicate codes (strict Number.* forms).
/// Codes 4/5 (coercing global isNaN/isFinite) exist only in the
/// dyn ByteInst encoding (anagama-lower-dyn), never in TIR.
pub const NUMPRED_IS_NAN: u8 = 0;
pub const NUMPRED_IS_FINITE: u8 = 1;
pub const NUMPRED_IS_INTEGER: u8 = 2;
pub const NUMPRED_IS_SAFE_INTEGER: u8 = 3;

pub fn num_pred_code(name: &str) -> Option<u8> {
    match name {
        "isNaN" => Some(NUMPRED_IS_NAN),
        "isFinite" => Some(NUMPRED_IS_FINITE),
        "isInteger" => Some(NUMPRED_IS_INTEGER),
        "isSafeInteger" => Some(NUMPRED_IS_SAFE_INTEGER),
        _ => None,
    }
}

fn collect_used(op: &Op, out: &mut Vec<u32>) {
    match op {
        Op::ConstNull | Op::ConstUndef | Op::ConstNum(_) | Op::ConstBool(_) | Op::ConstStr(_) => {}
        Op::BinOp(_, a, b)
        | Op::Cmp(_, a, b)
        | Op::StrConcat(a, b)
        | Op::StrEq(a, b)
        | Op::PtrEq(a, b)
        | Op::ObjectIsNum(a, b)
        | Op::SameBits(a, b)
        | Op::EqDyn(a, b)
        | Op::LooseEqDyn(a, b)
        | Op::SameValueDyn(a, b) => {
            out.push(*a);
            out.push(*b);
        }
        Op::BoxDyn { value, .. } => out.push(*value),
        Op::DynIndex { obj, idx } => {
            out.push(*obj);
            out.push(*idx);
        }
        Op::FieldSetDyn { obj, val, .. } => out.extend([*obj, *val]),
        Op::IndexGetDyn { obj, key } => out.extend([*obj, *key]),
        Op::IndexSetDyn { obj, key, val } => out.extend([*obj, *key, *val]),
        Op::TruthyDyn(a) => out.push(*a),
        Op::DynArith { a, b, .. } | Op::DynCmp { a, b, .. } => {
            out.push(*a);
            out.push(*b);
        }
        Op::ObjectKeys { obj, .. } | Op::ObjectKeysDyn { obj, .. } => out.push(*obj),
        Op::ObjectIntegrity { obj, .. } => out.push(*obj),
        Op::UndefNumFlag(a) | Op::CanonNan(a) => out.push(*a),
        Op::ObjectDefineProperties { target, props, .. } => {
            out.push(*target);
            out.push(*props);
        }
        Op::StrIncludes { recv, needle, from }
        | Op::StrIndexOf { recv, needle, from }
        | Op::StrLastIndexOf { recv, needle, from }
        | Op::StrStartsWith { recv, needle, from }
        | Op::StrEndsWith { recv, needle, from } => {
            out.push(*recv);
            out.push(*needle);
            if let Some(f) = from {
                out.push(*f);
            }
        }
        Op::ParseNum { src, radix, .. } => {
            out.push(*src);
            if let Some(r) = radix {
                out.push(*r);
            }
        }
        Op::StrCharCode { src, idx, .. }
        | Op::StrRepeat { src, count: idx }
        | Op::StrChar { src, idx } => {
            out.push(*src);
            out.push(*idx);
        }
        Op::StrPad {
            src, target, pad, ..
        } => {
            out.push(*src);
            out.push(*target);
            if let Some(p) = pad {
                out.push(*p);
            }
        }
        Op::NumToStr(a)
        | Op::BoolToStr(a)
        | Op::StrTrimStart(a)
        | Op::StrTrimEnd(a)
        | Op::StrUpper(a)
        | Op::StrLower(a)
        | Op::StrTrim(a) => out.push(*a),
        Op::StrSliceT { src, start, end } => {
            out.push(*src);
            if let Some(s) = start {
                out.push(*s);
            }
            if let Some(e) = end {
                out.push(*e);
            }
        }
        Op::StrReplace {
            src, needle, repl, ..
        } => {
            out.push(*src);
            out.push(*needle);
            out.push(*repl);
        }
        Op::StrSubstring { src, a, b, .. } => {
            out.push(*src);
            out.push(*a);
            if let Some(x) = b {
                out.push(*x);
            }
        }
        Op::StrAt { src, idx } => {
            out.push(*src);
            out.push(*idx);
        }
        Op::StrSplit { src, sep, limit } => {
            out.push(*src);
            out.push(*sep);
            if let Some(x) = limit {
                out.push(*x);
            }
        }
        Op::ArrIndexOf { arr, needle, from } | Op::ArrIncludes { arr, needle, from } => {
            out.push(*arr);
            out.push(*needle);
            if let Some(f) = from {
                out.push(*f);
            }
        }
        Op::ArrJoin { arr, sep } => {
            out.push(*arr);
            if let Some(s) = sep {
                out.push(*s);
            }
        }
        Op::Neg(a)
        | Op::Not(a)
        | Op::ToInt(a)
        | Op::ArrayLen(a)
        | Op::IterInit { coll: a }
        | Op::IterStep { iter: a }
        | Op::IterValue { iter: a }
        | Op::IterClose { iter: a }
        | Op::IterToArray(a)
        | Op::NumPred(a, _)
        | Op::IsError(a)
        | Op::TypeOfDyn(a)
        | Op::Print { value: a, .. } => out.push(*a),
        Op::Call { args, .. } => out.extend(args.iter().copied()),
        Op::CallValue { args, this, .. } => {
            out.extend(args.iter().copied());
            out.extend(this.iter().copied());
        }
        Op::CallValueApply { func, array, this } => {
            out.push(*func);
            out.extend(array.iter().copied());
            out.extend(this.iter().copied());
        }
        Op::BindFn { func, args, this } => {
            out.push(*func);
            out.extend(args.iter().copied());
            out.extend(this.iter().copied());
        }
        Op::ClosureNew { captures, .. } => out.extend(captures.iter().copied()),
        Op::FnRef { .. } => {}
        Op::FieldGet { obj, .. } => out.push(*obj),
        Op::FieldSet { obj, val, .. } => out.extend([*obj, *val]),
        Op::ObjectNew { values, .. } | Op::ArrayNew { values } => {
            out.extend(values.iter().copied())
        }
        Op::MapNew { init }
        | Op::SetNew { init }
        | Op::WeakMapNew { init }
        | Op::WeakSetNew { init } => {
            if let Some(i) = init {
                out.push(*i);
            }
        }
        Op::CollSize(c) | Op::CollIter { coll: c, .. } => out.push(*c),
        Op::CollMethodDyn { coll, args, .. } => {
            out.push(*coll);
            out.extend(args.iter().copied());
        }
        Op::ArrConcat { arr, items } => {
            out.push(*arr);
            out.extend(items.iter().copied());
        }
        Op::MapGet { map, key } | Op::MapHas { map, key } | Op::MapDelete { map, key } => {
            out.push(*map);
            out.push(*key);
        }
        Op::MapSet { map, key, val } => {
            out.push(*map);
            out.push(*key);
            out.push(*val);
        }
        Op::SetAdd { set, val } | Op::SetHas { set, val } | Op::SetDelete { set, val } => {
            out.push(*set);
            out.push(*val);
        }
        Op::ArrayGet { arr, idx } => out.extend([*arr, *idx]),
        Op::ArraySet { arr, idx, val } => out.extend([*arr, *idx, *val]),
        Op::Guard { value, .. } => out.push(*value),
        Op::JsonParse { src, .. } => out.push(*src),
        Op::JsonDecodeInto { src, dst, .. } => out.extend([*src, *dst]),
        Op::Intrinsic { args, .. } | Op::HostCall { args, .. } => out.extend(args.iter().copied()),
        Op::TryBegin { .. } | Op::TryEnd | Op::EnterFinally { .. } | Op::CatchValue => {}
        Op::SlotGet { .. } => {}
        Op::SlotSet { value, .. } | Op::FieldGetDyn { obj: value, .. } => out.push(*value),
        Op::SetLoc { .. } | Op::GetStackTraceLimit => {}
        Op::SetStackTraceLimit(v) => out.push(*v),
        Op::ErrorStack { name, msg } => out.extend([*name, *msg]),
        Op::CaptureStackTrace { target, ctor, .. } => {
            out.push(*target);
            if let Some(c) = ctor {
                out.push(*c);
            }
        }
    }
}

#[cfg(test)]
mod tests {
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

    fn random_kind(rng: &mut FuzzRng) -> String {
        const KINDS: &[&str] = &[
            "any", "number", "string", "boolean", "object", "", "Number", "💥", "null",
        ];
        if rng.coin() {
            KINDS[rng.below(KINDS.len() as u32) as usize].to_string()
        } else {
            let n = rng.below(12);
            (0..n)
                .map(|_| char::from(b'a' + rng.below(26) as u8))
                .collect()
        }
    }

    fn random_ty(rng: &mut FuzzRng, shape_count: u32) -> Ty {
        match rng.below(10) {
            0 => Ty::Null,
            1 => Ty::Num,
            2 => Ty::Bool,
            3 => Ty::Str,
            4 => Ty::Void,
            5 => Ty::Any,
            6 => Ty::Arr(Box::new(Ty::Num)),
            7 => Ty::Union(vec![Ty::Num, Ty::Str]),
            8 => Ty::Obj(rng.below(shape_count + 1)),
            _ => Ty::Fn(Box::new(Ty::Any)),
        }
    }

    fn random_op(rng: &mut FuzzRng, vc: u32, shapes: u32, blocks: usize, slots: u32) -> Op {
        let id = |r: &mut FuzzRng| r.below(vc + 2);
        let ids = |r: &mut FuzzRng| {
            let n = r.below(4);
            (0..n).map(|_| id(r)).collect::<Vec<_>>()
        };
        match rng.below(24) {
            0 => Op::ConstNull,
            1 => Op::ConstNum(f64::from(rng.below(50)) / 3.0),
            2 => Op::ConstBool(rng.coin()),
            3 => Op::ConstStr("x".into()),
            4 => Op::BinOp(BinOp::Add, id(rng), id(rng)),
            5 => Op::Cmp(CmpOp::Lt, id(rng), id(rng)),
            6 => Op::Guard {
                kind: random_kind(rng),
                value: id(rng),
            },
            7 => Op::FieldGet {
                obj: id(rng),
                shape: rng.below(shapes + 1),
                offset: rng.below(4),
            },
            8 => Op::FieldSet {
                obj: id(rng),
                shape: rng.below(shapes + 1),
                offset: rng.below(4),
                val: id(rng),
            },
            9 => Op::ObjectNew {
                shape: rng.below(shapes + 1),
                values: ids(rng),
            },
            10 => Op::ArrayNew { values: ids(rng) },
            11 => Op::ArrayGet {
                arr: id(rng),
                idx: id(rng),
            },
            12 => Op::Print {
                value: id(rng),
                newline: rng.coin(),
            },
            13 => Op::Call {
                func: if rng.coin() {
                    "main".into()
                } else {
                    "missing".into()
                },
                args: ids(rng),
            },
            14 => Op::TryBegin {
                catch: rng.coin().then(|| rng.below(blocks as u32 + 1) as usize),
                finally: rng.coin().then(|| rng.below(blocks as u32 + 1) as usize),
                site: rng.below(8),
            },
            15 => Op::TryEnd,
            16 => Op::SlotGet {
                slot: rng.below(slots + 2),
            },
            17 => Op::SlotSet {
                slot: rng.below(slots + 2),
                value: id(rng),
            },
            18 => Op::JsonParse {
                shape: rng.below(shapes + 1),
                src: id(rng),
            },
            19 => Op::JsonDecodeInto {
                shape: rng.below(shapes + 1),
                src: id(rng),
                dst: id(rng),
            },
            20 => Op::ObjectDefineProperties {
                target: id(rng),
                props: id(rng),
                shape: rng.below(shapes + 1),
            },
            21 => Op::Intrinsic {
                kind: rng.below(8) as u8,
                args: ids(rng),
            },
            22 => Op::TypeOfDyn(id(rng)),
            _ => Op::IterStep { iter: id(rng) },
        }
    }

    fn random_module(rng: &mut FuzzRng) -> Module {
        let shape_count = rng.below(3);
        let shapes: Vec<Shape> = (0..shape_count)
            .map(|i| Shape {
                name: format!("S{i}"),
                fields: (0..rng.below(4))
                    .map(|j| (format!("f{j}"), random_ty(rng, shape_count)))
                    .collect(),
            })
            .collect();
        let vc = 1 + rng.below(6);
        let slots = rng.below(4);
        let block_count = 1 + rng.below(3) as usize;
        let mut blocks: Vec<Block> = (0..block_count)
            .map(|_| {
                let pn = rng.below(3);
                let params: Vec<Ty> = (0..pn).map(|_| random_ty(rng, shape_count)).collect();
                let param_ids: Vec<u32> = (0..pn).map(|_| rng.below(vc + 2)).collect();
                let insts: Vec<Inst> = (0..rng.below(4))
                    .map(|_| Inst {
                        dst: rng.coin().then(|| rng.below(vc + 2)),
                        op: random_op(rng, vc, shape_count, block_count, slots),
                    })
                    .collect();
                let term = match rng.below(6) {
                    0 => Terminator::Return(rng.coin().then(|| rng.below(vc + 2))),
                    1 => Terminator::Branch(BranchTarget {
                        block: rng.below(block_count as u32 + 1) as usize,
                        args: (0..rng.below(3)).map(|_| rng.below(vc + 2)).collect(),
                    }),
                    2 => Terminator::CondBranch {
                        cond: rng.below(vc + 2),
                        then: BranchTarget {
                            block: rng.below(block_count as u32 + 1) as usize,
                            args: (0..rng.below(3)).map(|_| rng.below(vc + 2)).collect(),
                        },
                        els: BranchTarget {
                            block: rng.below(block_count as u32 + 1) as usize,
                            args: (0..rng.below(3)).map(|_| rng.below(vc + 2)).collect(),
                        },
                    },
                    3 => Terminator::Throw(rng.coin().then(|| rng.below(vc + 2))),
                    4 => Terminator::JumpFinally {
                        target: rng.below(block_count as u32 + 1) as usize,
                        unwind_to: rng.below(block_count as u32 + 1) as usize,
                    },
                    _ => Terminator::EndFinally {
                        site: rng.below(8),
                        normal: rng.below(block_count as u32 + 1) as usize,
                    },
                };
                Block {
                    params,
                    param_ids,
                    insts,
                    term,
                }
            })
            .collect();
        // Keep the entry block param-free so completed modules are callable.
        blocks[0].params.clear();
        blocks[0].param_ids.clear();
        let params: Vec<(String, Ty)> = (0..rng.below(3))
            .map(|i| (format!("p{i}"), random_ty(rng, shape_count)))
            .collect();
        Module {
            shapes,
            functions: vec![Function {
                name: "main".into(),
                params,
                ret: Ty::Void,
                blocks,
                value_count: vc,
                slots,
                rest: rng.coin().then(|| rng.below(vc + 2) as usize),
                source: None,
            }],
            file: None,
            is_module: false,
        }
    }

    fn validate_ok(m: &Module) -> bool {
        validate(m).is_ok()
    }

    fn assert_invariants(m: &Module) {
        for f in &m.functions {
            for b in &f.blocks {
                for id in &b.param_ids {
                    assert!(*id < f.value_count, "block param id {id}");
                }
                for inst in &b.insts {
                    let mut used = Vec::new();
                    collect_used(&inst.op, &mut used);
                    for id in used {
                        assert!(id < f.value_count, "op operand v{id}");
                    }
                    match &inst.op {
                        Op::FieldGet { shape, offset, .. } | Op::FieldSet { shape, offset, .. } => {
                            let sh = &m.shapes[*shape as usize];
                            assert!((*offset as usize) < sh.fields.len());
                        }
                        Op::JsonParse { shape, .. }
                        | Op::JsonDecodeInto { shape, .. }
                        | Op::ObjectDefineProperties { shape, .. } => {
                            assert!((*shape as usize) < m.shapes.len());
                        }
                        _ => {}
                    }
                }
                match &b.term {
                    Terminator::Return(Some(id)) | Terminator::Throw(Some(id)) => {
                        assert!(*id < f.value_count, "term value v{id}");
                    }
                    Terminator::CondBranch { cond, .. } => {
                        assert!(*cond < f.value_count, "cond v{cond}");
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn validate_rejects_bad_field_set_offset() {
        let m = Module {
            shapes: vec![Shape {
                name: "S".into(),
                fields: vec![("a".into(), Ty::Num)],
            }],
            functions: vec![Function {
                name: "main".into(),
                params: vec![],
                ret: Ty::Void,
                blocks: vec![Block {
                    params: vec![],
                    param_ids: vec![],
                    insts: vec![
                        Inst {
                            dst: Some(0),
                            op: Op::ConstNum(1.0),
                        },
                        Inst {
                            dst: None,
                            op: Op::FieldSet {
                                obj: 0,
                                shape: 0,
                                offset: 9,
                                val: 0,
                            },
                        },
                    ],
                    term: Terminator::Return(None),
                }],
                value_count: 1,
                slots: 0,
                rest: None,
                source: None,
            }],
            file: None,
            is_module: false,
        };
        let errs = validate(&m).expect_err("out-of-bounds field set must be rejected");
        assert!(
            errs.iter().any(|e| e.contains("bad field access")),
            "{errs:?}"
        );
    }

    #[test]
    fn validate_rejects_out_of_range_return_and_edge_values() {
        let base = |blocks: Vec<Block>, shapes: Vec<Shape>| Module {
            shapes,
            functions: vec![Function {
                name: "main".into(),
                params: vec![],
                ret: Ty::Void,
                blocks,
                value_count: 1,
                slots: 0,
                rest: None,
                source: None,
            }],
            file: None,
            is_module: false,
        };
        let block = |insts: Vec<Inst>, term: Terminator, param_ids: Vec<u32>| Block {
            params: vec![Ty::Num; param_ids.len()],
            param_ids,
            insts,
            term,
        };

        let m = base(
            vec![block(vec![], Terminator::Return(Some(7)), vec![])],
            vec![],
        );
        assert!(!validate_ok(&m), "return id must be range-checked");

        let m = base(
            vec![block(
                vec![],
                Terminator::Branch(BranchTarget {
                    block: 0,
                    args: vec![3],
                }),
                vec![],
            )],
            vec![],
        );
        assert!(!validate_ok(&m), "branch arg must be range-checked");

        let m = base(
            vec![block(vec![], Terminator::Return(None), vec![5])],
            vec![],
        );
        assert!(!validate_ok(&m), "block param id must be range-checked");

        let m = base(
            vec![block(
                vec![Inst {
                    dst: None,
                    op: Op::JsonParse { shape: 3, src: 0 },
                }],
                Terminator::Return(None),
                vec![],
            )],
            vec![Shape {
                name: "S".into(),
                fields: vec![],
            }],
        );
        assert!(!validate_ok(&m), "json shape must be range-checked");

        let m = base(
            vec![block(
                vec![Inst {
                    dst: None,
                    op: Op::TryBegin {
                        catch: Some(4),
                        finally: None,
                        site: u32::MAX,
                    },
                }],
                Terminator::Return(None),
                vec![],
            )],
            vec![],
        );
        assert!(!validate_ok(&m), "try handler block must exist");
    }

    #[test]
    fn fuzz_validator_never_panics_and_is_sound() {
        for seed in 0..1500u64 {
            let mut rng = FuzzRng::new(seed);
            let m = random_module(&mut rng);
            if validate(&m).is_ok() {
                assert_invariants(&m);
            }
        }
    }

    #[test]
    fn validate_rejects_ssa_violations() {
        let base = |blocks: Vec<Block>, value_count: u32| Module {
            shapes: vec![],
            file: None,
            is_module: false,
            functions: vec![Function {
                name: "main".into(),
                params: vec![],
                ret: Ty::Num,
                blocks,
                value_count,
                slots: 0,
                rest: None,
                source: None,
            }],
        };

        let m = base(
            vec![Block {
                params: vec![],
                param_ids: vec![],
                insts: vec![
                    Inst {
                        dst: Some(0),
                        op: Op::ConstNum(1.0),
                    },
                    Inst {
                        dst: Some(0),
                        op: Op::ConstNum(2.0),
                    },
                ],
                term: Terminator::Return(Some(0)),
            }],
            1,
        );
        let errs = validate(&m).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("defined 2 times")),
            "{errs:?}"
        );

        let m = base(
            vec![Block {
                params: vec![],
                param_ids: vec![],
                insts: vec![Inst {
                    dst: Some(0),
                    op: Op::ConstNum(1.0),
                }],
                term: Terminator::Return(Some(1)),
            }],
            2,
        );
        let errs = validate(&m).unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("before its definition")),
            "{errs:?}"
        );

        let m = base(
            vec![
                Block {
                    params: vec![],
                    param_ids: vec![],
                    insts: vec![Inst {
                        dst: Some(0),
                        op: Op::ConstBool(true),
                    }],
                    term: Terminator::CondBranch {
                        cond: 0,
                        then: BranchTarget {
                            block: 1,
                            args: vec![],
                        },
                        els: BranchTarget {
                            block: 2,
                            args: vec![],
                        },
                    },
                },
                Block {
                    params: vec![],
                    param_ids: vec![],
                    insts: vec![Inst {
                        dst: Some(1),
                        op: Op::ConstNum(3.0),
                    }],
                    term: Terminator::Branch(BranchTarget {
                        block: 3,
                        args: vec![],
                    }),
                },
                Block {
                    params: vec![],
                    param_ids: vec![],
                    insts: vec![Inst {
                        dst: None,
                        op: Op::Print {
                            value: 1,
                            newline: false,
                        },
                    }],
                    term: Terminator::Return(None),
                },
                Block {
                    params: vec![],
                    param_ids: vec![],
                    insts: vec![],
                    term: Terminator::Return(None),
                },
            ],
            2,
        );
        let errs = validate(&m).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.contains("use of v1 before its definition")),
            "{errs:?}"
        );
    }

    fn ssa_fresh(next: &mut u32) -> u32 {
        let id = *next;
        *next += 1;
        id
    }

    fn ssa_emit(insts: &mut Vec<Inst>, avail: &mut Vec<u32>, next: &mut u32, op: Op) -> u32 {
        let d = ssa_fresh(next);
        insts.push(Inst { dst: Some(d), op });
        avail.push(d);
        d
    }

    fn ssa_safe_op(rng: &mut FuzzRng, avail: &[u32]) -> Op {
        if avail.is_empty() {
            return match rng.below(3) {
                0 => Op::ConstNum(f64::from(rng.below(9)) - 4.0),
                1 => Op::ConstStr("s".into()),
                _ => Op::ConstBool(rng.coin()),
            };
        }
        let pick = |r: &mut FuzzRng| avail[r.below(avail.len() as u32) as usize];
        match rng.below(8) {
            0 => Op::BinOp(BinOp::Add, pick(rng), pick(rng)),
            1 => Op::Cmp(CmpOp::Lt, pick(rng), pick(rng)),
            2 => Op::ConstNum(f64::from(rng.below(9)) - 4.0),
            3 => Op::ConstBool(rng.coin()),
            4 => Op::Guard {
                kind: "any".into(),
                value: pick(rng),
            },
            5 => Op::Print {
                value: pick(rng),
                newline: rng.coin(),
            },
            6 => Op::ArrayNew {
                values: vec![pick(rng)],
            },
            _ => Op::ArrayGet {
                arr: pick(rng),
                idx: pick(rng),
            },
        }
    }

    fn random_ssa_loop_module(rng: &mut FuzzRng) -> Module {
        let mut next = 0u32;
        let mut entry_insts = Vec::new();
        let mut entry_avail = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let op = ssa_safe_op(rng, &entry_avail);
            ssa_emit(&mut entry_insts, &mut entry_avail, &mut next, op);
        }
        let cond = ssa_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            Op::ConstBool(true),
        );
        let exit_val = ssa_emit(
            &mut entry_insts,
            &mut entry_avail,
            &mut next,
            Op::ConstNum(1.0),
        );
        let body_param = ssa_fresh(&mut next);
        let exit_param = ssa_fresh(&mut next);
        let mut body_insts = Vec::new();
        let mut body_avail = entry_avail.clone();
        body_avail.push(body_param);
        for _ in 0..1 + rng.below(2) {
            let op = ssa_safe_op(rng, &body_avail);
            ssa_emit(&mut body_insts, &mut body_avail, &mut next, op);
        }
        let body_cond = ssa_emit(
            &mut body_insts,
            &mut body_avail,
            &mut next,
            Op::ConstBool(rng.coin()),
        );
        let body_val = ssa_emit(
            &mut body_insts,
            &mut body_avail,
            &mut next,
            Op::ConstNum(2.0),
        );
        let mut exit_insts = Vec::new();
        let mut exit_avail = entry_avail.clone();
        exit_avail.push(exit_param);
        for _ in 0..rng.below(2) {
            let op = ssa_safe_op(rng, &exit_avail);
            ssa_emit(&mut exit_insts, &mut exit_avail, &mut next, op);
        }
        Module {
            shapes: vec![],
            file: None,
            is_module: false,
            functions: vec![Function {
                name: "main".into(),
                params: vec![],
                ret: Ty::Num,
                blocks: vec![
                    Block {
                        params: vec![],
                        param_ids: vec![],
                        insts: entry_insts,
                        term: Terminator::CondBranch {
                            cond,
                            then: BranchTarget {
                                block: 1,
                                args: vec![cond],
                            },
                            els: BranchTarget {
                                block: 2,
                                args: vec![exit_val],
                            },
                        },
                    },
                    Block {
                        params: vec![Ty::Bool],
                        param_ids: vec![body_param],
                        insts: body_insts,
                        term: Terminator::CondBranch {
                            cond: body_cond,
                            then: BranchTarget {
                                block: 1,
                                args: vec![body_cond],
                            },
                            els: BranchTarget {
                                block: 2,
                                args: vec![body_val],
                            },
                        },
                    },
                    Block {
                        params: vec![Ty::Num],
                        param_ids: vec![exit_param],
                        insts: exit_insts,
                        term: Terminator::Return(Some(exit_param)),
                    },
                ],
                value_count: next,
                slots: 0,
                rest: None,
                source: None,
            }],
        }
    }

    #[test]
    fn fuzz_ssa_loop_modules_validate_and_keep_invariants() {
        for seed in 0..400u64 {
            let mut rng = FuzzRng::new(seed ^ 0x1005);
            let m = random_ssa_loop_module(&mut rng);
            validate(&m)
                .unwrap_or_else(|e| panic!("seed {seed}: generated SSA loop rejected: {e:?}"));
            assert_invariants(&m);
        }
    }
}
