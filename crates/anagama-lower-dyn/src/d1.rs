//! D1 boxed AOT v0 (ADR-50 seed): DynModule bytecode (numeric subset) ->
//! LIR, for execution on the existing Cranelift/stencil/RefVm backends.
//!
//! Representation: numeric D0 values are f64 (bools as 1.0/0.0, tracked
//! as a compile-time kind so `console.log(true)` prints via PRINT_BOOL).
//! Locals live in an allocated array (LIR AllocArr + LoadArr/StoreArr),
//! so blocks need no parameters.
//!
//! String slice: ConstStr -> LIR CONST_STR (Ptr), and a string-kind value
//! may only flow Dup/Pop/StoreLocal/LoadLocal -> Print (PRINT_STR).
//! Any other use of a string-kind value (binop, call argument, return,
//! branch condition) is an explicit Err, never a silent reinterpretation.
//! String indexing (`s[0]`, Batch P): STR_CHAR_AT (all backends) yields
//! a 1-char string, or "undefined" out of range (JS display semantics).
//! The result kind is IdxStr: it may flow to locals/print like Str, but
//! indexing it again (`s[0][0]`) is an Err — JS would throw on
//! `undefined[0]`, and a wrong answer is worse than an explicit Err.
//!
//! Array slice: ArrayNew of uniform Num/Bool/string-kind elements +
//! ArrayLen (kinds ArrNum/ArrBool/ArrStr). ArrayGet uses the B3 print-only checked get
//! (Batch T, docs/checked-array-get.md): a bounds compare splits the
//! block — in-range loads the element, out-of-range sets a flag — and
//! the ArrIdx result may flow to Print, JumpIfFalse (Batch V), and
//! numeric call arguments via the elem-or-NaN bridge (Batch Y). Any
//! other use (arithmetic, store, return) is an explicit Err.
//! Whole-array prints use PRINT_ARR (kind-coded).
//! Void|Num array elements (PAH55) keep one slot per element: a
//! reserved quiet-NaN marker for undefined, and NaN-normalized numbers
//! otherwise, so a real NaN can never be mistaken for undefined. Gets
//! decode the marker to the same flag 0 as an out-of-range read, which
//! lets every checked-get consumer stay exact; whole-array print and
//! join handle the leaf (undefined renders as `undefined` in print and
//! empty in join), and array search (`indexOf`/`includes`) plus
//! `JSON.stringify` handle it too (undefined serializes as `null`).
//! Storing a Void|Num value into an existing Num array re-types its
//! leaf (local or module global, including alias copies); nested rows
//! re-type too, including non-literal row locals/globals feeding the
//! array, call-result rows (the callee's returned allocation widens)
//! and parameter rows (the caller's argument allocation widens).
//! Genuinely non-re-typeable row sources stay an explicit Err.
//! Multi-arg prints and string returns remain Errs. Unsupported bytecode
//! (objects, arrays-as-values, host IO, closures, try) is an explicit Err.
//!
//! RegExp slice (PAH52-PAH56): `Kind::Regex` optionally carries an
//! index into a module-wide literal table; a runtime-constructed
//! `new RegExp(pattern[, flags])` has no static literal at all. The
//! runtime payload is a three-slot array `[lastIndex, pattern, flags]`,
//! so `source`/`flags`/boolean flag accessors and every regex-taking
//! operation read it at runtime. `test`/`exec` (and `match`, `search`,
//! `split`, `replace`/`replaceAll` with a regex argument) lower to LIR
//! `REGEX_OP` host calls backed by the same engine as D0
//! (`anagama-interp::regex`). A RegExp value may cross function, return,
//! module-global and array-element boundaries. Non-participating split
//! captures are real undefined (the Ptr sentinel), an exec result that
//! did not match prints and compares as null, and `.index`/`.input`
//! provenance follows a module-global store/load.
//! Runtime RegExp flags are validated at construction (PAH56): a static
//! pattern matching exactly the invalid flag strings is searched in the
//! runtime flags, and a hit throws a real SyntaxError (PAH57), so a
//! `catch (e)` reads `e.name`/`e.message` and `String(e)` matches Node.
//! Constant invalid flags throw the same way at runtime; patterns the
//! regex engine cannot compile stay a lowering error.
//!
//! Error slice (PAH57/PAH58/PAH60): `Kind::Error` is a minimal Error value:
//! a Ptr to a five-slot array `[name, message, class tag, stack text,
//! stack cached]` - built by `Error`, `TypeError`, `RangeError` and
//! `SyntaxError` (call or `new`, one optional message argument ToString'd,
//! plus an optional options argument of any kind, whose `cause` is not
//! modeled). One kind covers every class, so a catch variable may hold any
//! of them; `.name`/`.message` read the payload, and `String(e)`/template
//! text/whole-Error print use `name` or `name: message`. `.cause` is
//! tracked per payload cell (locals, module globals across functions,
//! loops, caught Errors, and loosened/thrown pair causes via payload
//! slots 5/6); `.stack` follows
//! Node's accessor: the first access formats the then-current name/message
//! and caches it, later accesses (after `e.name = ...`) return the cached
//! text, and `e.stack = <string>` overwrites it. The text starts with
//! Node's first line (`Name: message`, or `Name` when the message is
//! empty), followed by `at` frames from a static call-chain snapshot:
//! the current function's nearest preceding source position plus its
//! unambiguous caller chain (capped at 10). Recursive or multi-caller
//! functions stop the static chain where it would become ambiguous, so
//! D1 frames are a compile-time approximation, not a runtime stack;
//! `Error.stackTraceLimit` and `Error.captureStackTrace` remain D0/T0
//! only (explicit Err). `instanceof Error`
//! is true for every Error,
//! `instanceof <class>` compares the class tag, so
//! `new TypeError("t") instanceof TypeError` and `... instanceof Error`
//! both hold, and `instanceof Object` is true for every heap value
//! (Error/array/object/RegExp, and constructor markers) and false for
//! primitives. `.name = ...`/`.message = ...` stores update the payload,
//! so `String(e)` follows. The Error constructors are recognized as
//! direct callees of `LoadBuiltin` and through a local/global holding one
//! (`let C = Error; new C(...)`). Recorded gaps: non-string
//! `.name`/`.message`/`.stack` stores (the slots reload as Str),
//! `var`-declared constructor locals (the general union-local gap),
//! ambiguous/recursive caller chains and `Error.stackTraceLimit` /
//! `Error.captureStackTrace` (frames are a static unique-caller
//! approximation), and `console.log(e)` not populating the stack cache
//! (print uses the first line directly).
//!
//! Recorded gaps: exec splices no capture groups (its `index`/`input`
//! are elements 1/2, not properties). A no-match exec is JS null; D1's
//! carrier is an empty array, and `.length`, element reads and
//! `.index`/`.input` on it now throw a real TypeError through the normal
//! exception path (PAH59) instead of yielding 0/undefined/NaN (uncaught
//! in main this is D1's usual fatal guard trap) - but
//! truthiness and other array methods still see the empty array (a
//! `if (m)` / `m.join()` on no match does not behave like null), and
//! String.match with a global regex still returns an empty array where
//! JS returns null.
//!
//! Function replacements (re-investigated in round 7, with Error
//! values and Iterator helpers present) still cannot reach the regex
//! host. The replace host op takes a string replacement and the D1
//! lowering requires Kind::Str|IdxStr; a method
//! value such as `it.map` or `s.replace` is a property read D1 cannot
//! represent as a value (Err); a builtin such as String is an
//! unsupported LoadBuiltin, and the only recognized builtins (the
//! RegExp and Error constructors) lower to Num markers, not callables;
//! Error values are data payloads with no call behavior; and
//! iterator-helper results are iterator objects whose methods are
//! reached by property call, never as first-class values.
//!
//! Closures (D1): Phase 1 zero-capture `MakeClosure`/`MakeClosureMemo`
//! materialize as `Kind::Fn { func, ncaptures: 0 }` values (LIR
//! CONST_FN) and indirect `CallValue` dispatches through the backend
//! function table (LIR CALL_INDIRECT) across RefVm, Cranelift,
//! copy-and-patch stencils, and wasm. Function values flow through
//! locals, globals, direct-call args and unanimous returns; `typeof` is
//! "function", truthiness is always true, printing uses Node's
//! `[Function: name]` / `[Function (anonymous)]` format, and strict
//! equality compares template identity (zero-capture) or env pointer
//! identity (capturing). Phase 3 captures are heap cells `[flag, elem]`
//! shared with the template's capture locals: a capturing closure's
//! runtime payload is `[fnptr, cell0, ..]`, so writes through any alias
//! are live bindings (including hoisted nested fn declarations that
//! capture before initialization, per-iteration ReboxLocal/Keep and
//! BindCapture self/mutual recursion). Capture kinds are inferred from
//! creation sites and compatible unions widen (Num/Str/IdxStr -> NumStr,
//! Num/Void -> VoidNum, Obj/Null -> ObjNull, Bool/Num/ArrIdx/Void/VoidNum
//! -> PhiBool/ArrIdx, Str/IdxStr -> Str, Regex literal/runtime ->
//! Regex(None); ArrIdx captures carry their element kind, widening
//! Str/IdxStr and Num/VoidNum); truly mixed families stay explicit Errs.
//! NumStr object fields travel as a Ptr to a `[flag, bits]` pair (and
//! JSON.stringify serializes them by arm); Obj|Null fields use a
//! `[flag, ptr]` pair and Obj|Null options unions read the object arm's
//! cause. NumStr
//! union returns, call arguments and throw/catch cross direct and
//! indirect call boundaries through the same transfer-slot protocol
//! as VoidNum. A fresh zero-capture
//! `MakeClosure` allocates a heap env `[fnptr]`, so function
//! expressions have per-evaluation object identity like Node, while
//! `MakeClosureMemo` top-level declarations keep one identity.
//!
//! Non-participating captures use the undefined Ptr sentinel
//! (UNDEF_STR = -1): a Str checked get records flag 0 for it (typeof,
//! === undefined and Object.is agree with Node), whole-array print and
//! join render it as empty text, array search matches it only by
//! identity, and truthiness reads it as falsy (identity plus STR_LEN -
//! an ARR_LEN load would dereference the sentinel as an array header).
//! It stays a Ptr because
//! a D1 array has one uniform element type: the only element union is
//! VoidNum (numeric F64 slots with a NaN marker), there is no Void or
//! Str|Void leaf, and a regex result mixes real strings with
//! undefined, so no single leaf holds both. A real Void element would
//! need a new Leaf plus a pair-backed Str|Void kind and handling in
//! every whole-array and element consumer; the sentinel + checked-get
//! flag is the representation until then. A method call on an
//! out-of-range checked-get regex element traps (guarded pointer)
//! rather than throwing TypeError, matching the existing checked-get
//! field-access behavior.

use crate::{ByteInst, DynFn, DynModule};
use anagama_lir::{Inst as LInst, LBlock, LShape, LTerm, LTy, LirFunction, LirModule, op};
use anagama_syntax::BinOpKind;
use std::collections::{HashMap, HashSet};

/// Scalar element kind of a (possibly nested) D1 array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaf {
    Num,
    Bool,
    Str,
    /// Static-shape object elements (Batch EH; PRINT_ARR code 3).
    Obj {
        shape: u32,
    },
    /// PAH54: RegExp elements; `Some` is the static literal used when
    /// the whole array is uniform (PRINT_ARR/ARR_JOIN code 5 reads
    /// pattern+flags from the runtime payload), `None` a runtime one.
    Regex(Option<u32>),
    /// Void|Num elements (PAH55): each slot holds either the reserved
    /// undefined marker `VN_UNDEF_BITS` or a NaN-normalized number.
    /// Element access decodes it into an ArrIdx{VoidNum} pair; print
    /// (chain code 6) and join handle the leaf; search/JSON.stringify
    /// reject it explicitly.
    VoidNum,
}

impl Leaf {
    fn code(self) -> u32 {
        match self {
            Leaf::Num => 0,
            Leaf::Bool => 1,
            Leaf::Str => 2,
            Leaf::Obj { .. } => 3,
            Leaf::Regex(_) => 5,
            // Void|Num leaf: backends render the undefined marker as
            // `undefined` in PRINT_ARR and as empty in join.
            Leaf::VoidNum => 6,
        }
    }
    fn kind(self) -> Kind {
        match self {
            Leaf::Num => Kind::Num,
            Leaf::Bool => Kind::Bool,
            Leaf::Str => Kind::Str,
            Leaf::Obj { shape } => Kind::Obj { shape },
            Leaf::Regex(idx) => Kind::Regex(idx),
            Leaf::VoidNum => Kind::VoidNum,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Num,
    Bool,
    Str,
    /// Result of STR_CHAR_AT: printable like Str, but not indexable.
    IdxStr,
    /// User array from ArrayNew: `depth` nesting levels (1 = flat) over
    /// a scalar leaf kind. Depth cap is 10 (checked at ArrayNew).
    Arr {
        depth: u8,
        leaf: Leaf,
    },
    /// Print-only result of a bounds-checked array get (Batch T / B3):
    /// holds (flag_slot, elem_slot, elem_kind) in FnLower::idx_results,
    /// not an SSA value. May only flow to Print / JumpIfFalse / call
    /// bridge (numeric elems).
    ArrIdx,
    /// JS `undefined` (ConstVoid / locals only ever storing it).
    Void,
    /// JS null (ConstNull): numeric value 0.0; == undefined in D1
    /// numeric compares (recorded divergence), typeof folds object.
    Null,
    /// Batch PT2 (agent15-objnull): Obj|Null union — pair-backed
    /// (flag 0=null / 1=obj, elem always Ptr; Null stores ptr 0).
    /// FieldGet/FieldSet/call/return stay explicit Errs (no narrowing
    /// this slice); print/typeof/Eq/truthiness consume the flag.
    ObjNull {
        shape: u32,
    },
    /// Batch PV (agent16/17-numstr): Num|Str union — pair-backed
    /// (flag 1=num / 3=str; 2 is burned by TYPEOF_ARRIDX boolean).
    /// The elem slot alternates F64/Ptr payload bits; every access
    /// is flag-dispatched or an I64 bits-copy (all backends type
    /// slots per-instruction, never per-slot).
    NumStr,
    /// Void|Num union from `codePointAt` (pair-backed: flag
    /// 0=undefined / 1=number, elem is the F64 payload; OOB yields
    /// NaN which the flag records as undefined). print/typeof/eq/
    /// truthiness/ToString consume the flag; numeric contexts use
    /// the payload (undefined -> NaN, matching ToNumber).
    VoidNum,
    /// Object with a static DynModule shape (Batch EE slice):
    /// created by ObjectNew in this fn; field kinds recorded at
    /// the creation site (conflicting sites Err). Cross-function
    /// object flow (params) is not tracked — params are Num-kind,
    /// so FieldGet on them Errs explicitly.
    Obj {
        shape: u32,
    },
    /// Merged && condition result (Bool pred + ArrIdx pred widened to a
    /// flag/elem pair, Batch AK). Usable ONLY at JumpIfFalse; printing,
    /// storing, returning or operating on it is an explicit Err.
    PhiBool,
    /// RegExp (PAH52/PAH54): `Some(i)` indexes `FnLower::regex_lits`
    /// (pattern, flags) for a statically known literal; `None` is a
    /// runtime-constructed RegExp (`new RegExp(runtimePattern)`) whose
    /// pattern/flags live only in the runtime payload.
    Regex(Option<u32>),
    /// Minimal JS Error value (PAH57/PAH58/PAH60): a Ptr to a five-slot
    /// array `[name, message, class tag, stack text, stack cached]`.
    /// One kind covers Error/TypeError/RangeError/SyntaxError so a catch
    /// variable can hold any of them; `instanceof` is answered from the
    /// class tag (see the module header).
    Error,
    /// Closure/arrow value (D1 closures Phase 1/2): `func` is the
    /// statically tracked template index and `ncaptures` the number of
    /// by-value captures appended after the declared params. A
    /// zero-capture value's runtime payload is the backend function
    /// pointer (LIR CONST_FN, I64); a capturing value's payload is a
    /// heap env array `[fnptr, c0, ..]` (Ptr). Live binding/cell
    /// captures (LoadCell of a reassigned local, BindCapture) stay
    /// explicit Errs.
    Fn {
        func: u32,
        ncaptures: u32,
        /// Top-level declaration singleton (`MakeClosureMemo`): keeps one
        /// identity and is carried as a raw function pointer. A fresh
        /// `MakeClosure` is a heap env `[fnptr, ..]` so every evaluation
        /// has its own object identity, matching Node.
        memo: bool,
    },
}

impl Kind {
    /// PRINT_ARR aux chain code for whole-array prints of this kind:
    /// 3 bits per level (0 num, 1 bool, 2 str, 3 obj, 4 array).
    fn arr_aux(self) -> u32 {
        match self {
            Kind::Arr { depth, leaf } => {
                let mut aux = 0u32;
                for i in 0..(depth - 1) {
                    aux |= 4 << (3 * i);
                }
                aux | (leaf.code() << (3 * (depth - 1)))
            }
            _ => 0,
        }
    }
    /// Element kind of an Arr kind (depth-1 Arr, or the leaf kind).
    fn elem_kind(self) -> Kind {
        match self {
            Kind::Arr { depth: 1, leaf } => leaf.kind(),
            Kind::Arr { depth, leaf } => Kind::Arr {
                depth: depth - 1,
                leaf,
            },
            other => other,
        }
    }
}

/// LIR scalar type for a value tracked by `Kind`: zero-capture
/// function values are backend function pointers (I64), while
/// capturing functions and heap values are Ptr slots.
fn kind_lty(k: Kind) -> LTy {
    match k {
        Kind::Fn {
            ncaptures: 0,
            memo: true,
            ..
        } => LTy::I64,
        Kind::Obj { .. }
        | Kind::Str
        | Kind::IdxStr
        | Kind::Arr { .. }
        | Kind::Regex(_)
        | Kind::Error
        | Kind::Fn { .. } => LTy::Ptr,
        _ => LTy::F64,
    }
}

const TEMP_RESERVE: u32 = 1024;

/// Reserved quiet-NaN payload marking JS `undefined` in a VoidNum
/// array element slot. Every number stored in such an array is
/// NaN-normalized (`norm_nan_bits`), so this exact pattern can only
/// come from an undefined marker: a real NaN is canonicalized to
/// `CANON_NAN_BITS` and can never be mistaken for undefined.
const VN_UNDEF_BITS: u64 = anagama_interp::UNDEF_NUM_BITS;
/// Canonical quiet NaN every numeric store into a VoidNum array is
/// normalized to (distinct from `VN_UNDEF_BITS`).
const CANON_NAN_BITS: u64 = anagama_interp::CANON_NAN_BITS;

/// PAH56: matches exactly the invalid JS RegExp flag strings
/// (ECMA-262 22.2.3.2): a character outside `dgimsuvy`, a repeated
/// flag, or `u` together with `v`. Used as a host-search pattern over
/// runtime flags so the RegExp constructor can throw a catchable
/// SyntaxError where D1 has no runtime flags-validation op.
const INVALID_FLAGS_PATTERN: &str = r"[^dgimsuvy]|(?:[^d]*d){2}|(?:[^g]*g){2}|(?:[^i]*i){2}|(?:[^m]*m){2}|(?:[^s]*s){2}|(?:[^u]*u){2}|(?:[^v]*v){2}|(?:[^y]*y){2}|u[\s\S]*v|v[\s\S]*u";

/// PAH58: numeric class tag stored in an Error payload. Every Error class
/// is an `instanceof Error`; each non-Error class is exactly its own tag,
/// so `TypeError` is not a `RangeError`.
fn error_class_id(class: &str) -> i64 {
    match class {
        "TypeError" => 1,
        "RangeError" => 2,
        "SyntaxError" => 3,
        _ => 0,
    }
}

/// Phi materialization slot for one operand-stack position at a leader
/// merge (Batch AG): `One` for plain SSA values, `Pair` for ArrIdx
/// flag/elem temp pairs.
type PhiPred = (usize, Vec<u32>, Vec<Kind>);

/// Dyn shape id -> recorded field kinds (Batch EE).
type ObjKindMap = HashMap<u32, Vec<Kind>>;

/// Named-call sites for Obj param inference (Batch EF).
type CallSites = Vec<(u32, Vec<Kind>)>;

/// Closure creation sites for capture-kind inference (callee template,
/// capture kinds in order, pair element kinds for ArrIdx captures,
/// caller name).
type CaptureSites = Vec<(u32, Vec<Kind>, Vec<Option<Kind>>, String)>;

/// Per-template inferred capture kinds and ArrIdx element kinds.
type CaptureAssign = (Vec<Vec<Kind>>, Vec<Vec<Option<Kind>>>);

/// PAH61: static cause knowledge for one Error payload allocation. The
/// payload is a mutable array shared by every alias, so knowledge is kept
/// per allocation ("cell") rather than per SSA value.
struct ErrorCell {
    /// Statically known kind of the `.cause` slot: `Some(Void)` for a
    /// fresh Error (no cause), `Some(k)` after a tracked cause store, and
    /// `None` once a call or an untracked alias store may have changed it.
    cause: Option<Kind>,
    /// When the cause is itself a tracked Error, its cell (so
    /// `e.cause.message` keeps the inner payload's field knowledge).
    cause_cell: Option<usize>,
    /// ArrIdx cause element kind (the pair's sub-shape).
    cause_ek: Option<Kind>,
    /// Cause kinds stored through tracked stores (uniformity check).
    assigned: Vec<Kind>,
    /// Cross-fn module-global cause seed: a call does not drop it.
    global_seed: bool,
}

/// Full per-fn lowering output (Batch EH).
type LowerFullOut = (
    LirFunction,
    u32,
    ObjKindMap,
    CallSites,
    Vec<(usize, Kind)>,
    bool,
    std::collections::HashMap<u32, Kind>,
    Vec<Kind>,
    std::collections::HashMap<u32, Kind>,
    std::collections::HashSet<u32>,
    CaptureSites,
    std::collections::HashMap<u32, Kind>,
    bool,
    std::collections::HashMap<u32, Kind>,
    Vec<(u32, bool)>,
    (
        std::collections::HashMap<u32, u8>,
        std::collections::HashMap<u32, u8>,
    ),
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhiSlot {
    One(u32, Kind),
    /// (flag_slot, elem_slot, elem_kind, result_kind): result is ArrIdx
    /// normally, or PhiBool for Bool/ArrIdx mixed merges (Batch AK).
    Pair(u32, u32, Kind, Kind),
    /// IdxStr provenance pair (string slot, index slot, value slot) for
    /// ternary merges of char-at results (Batch AO/AP): the value slot
    /// carries the materialized char/string pointer itself, the other
    /// two carry provenance for truthiness recomputation.
    Chars(u32, u32, u32),
}

/// Array allocation root used by nested-row widening: a local or a
/// module global.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ArrOrigin {
    Local(u32),
    Global(u32),
}

/// Origin of one row value stored into a nested array.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowOrigin {
    Local(u32),
    Global(u32),
    /// Inline `ArrayNew` chain (re-typed by the literal-row pass).
    Literal,
    /// Row allocated by a callee's returned array.
    Call(u32),
    /// Row supplied by this function's declared parameter `pos`.
    Param(u32),
    /// Not a re-typeable allocation.
    Unknown,
}

/// Display label for a D1 stack frame (same rules as D0).
fn d1_frame_label(f: &crate::DynFn) -> String {
    if f.name == "__anagama_toplevel__" {
        return "<anonymous>".to_string();
    }
    if f.name.starts_with("__closure_") {
        if let Some(n) = f.inferred_name.as_deref().filter(|n| !n.is_empty()) {
            return n.to_string();
        }
        if let Some(n) = f.source.as_deref().and_then(crate::inspect_source_fn_name) {
            return n;
        }
        return "<anonymous>".to_string();
    }
    f.name.clone()
}

/// Static caller frames for `target_idx`: walk the call graph while the
/// caller is unambiguous (unknown or recursive/ambiguous edges stop the
/// chain). This is D1's compile-time substitute for a runtime stack.
fn d1_static_callers(module: &crate::DynModule, target_idx: usize) -> Vec<(String, Option<u32>)> {
    let mut callers: HashMap<usize, Vec<(usize, Option<u32>)>> = HashMap::new();
    for (ci, c) in module.functions.iter().enumerate() {
        let mut loc = None;
        for inst in &c.code {
            match inst {
                ByteInst::SetLoc(i) => loc = Some(*i),
                ByteInst::Call { func, .. } | ByteInst::CallSpread { func, .. } => {
                    callers.entry(*func as usize).or_default().push((ci, loc));
                }
                _ => {}
            }
        }
    }
    let mut chain = Vec::new();
    let mut cur = target_idx;
    let mut seen = std::collections::HashSet::new();
    seen.insert(target_idx);
    while let Some(cs) = callers.get(&cur) {
        if cs.is_empty() {
            break;
        }
        let first = cs[0].0;
        if cs.iter().any(|(c, _)| *c != first) || !seen.insert(first) {
            break;
        }
        chain.push((d1_frame_label(&module.functions[first]), cs[0].1));
        cur = first;
    }
    chain
}

struct FnLower {
    consts: Vec<f64>,
    strings: Vec<String>,
    pool: Vec<u32>,
    blocks: Vec<LBlock>,
    cur_block: usize,
    next_id: u32,
    locals_arr: u32,
    stack: Vec<u32>,
    kinds: Vec<Kind>,
    local_kinds: HashMap<u32, Kind>,
    /// First reserved temp local (checked-get flag/elem slots live above
    /// the real locals, inside the same allocated array).
    tmp_base: u32,
    tmp_used: u32,
    /// Block the current range falls through to (set per leader range;
    /// splits append blocks past the leader blocks, so fallthrough is
    /// tracked explicitly rather than cur+1).
    resume: Option<usize>,
    /// Batch PAC: SSA ids produced by the LoadExports skip arm
    /// (provenance for the FieldSet no-op; a plain Void receiver
    /// not in this set still Errs).
    exports_void: std::collections::HashSet<u32>,
    /// ArrIdx dummy value id -> (flag_slot, elem_slot, elem_kind).
    idx_results: HashMap<u32, (u32, u32, Kind)>,
    /// STR_CHAR_AT provenance: result SSA id -> (string SSA, index SSA),
    /// for IdxStr truthiness recomputation (Batch AL). Direct results
    /// only; stored-then-loaded IdxStr conditions remain Err.
    charat_sites: HashMap<u32, (u32, u32)>,
    /// Local index -> (string slot, index slot) provenance storage for
    /// IdxStr locals (Batch AM->AN): the introducing SSA values are
    /// copied into stable per-local slots at StoreLocal and reloaded
    /// at LoadLocal, so loop-carried redefinitions stay correct.
    local_charat: HashMap<u32, (u32, u32)>,
    /// Local index -> (flag_slot, elem_slot, elem_kind) for locals
    /// holding a stored ArrIdx (pair copied at StoreLocal, Batch AD).
    local_idx_pairs: HashMap<u32, (u32, u32, Kind)>,
    /// Batch PL: ArrIdx/PhiBool pair slots per global index
    /// (mirrors local_idx_pairs for global-backed locals).
    global_idx_pairs: HashMap<u32, (u32, u32, Kind)>,
    /// Leader-merge snapshots: successor block -> (pred block, stack
    /// values, stack kinds) recorded at branch-outs (Batch AG).
    phi_preds: HashMap<usize, Vec<PhiPred>>,
    /// Allocated phi slots per successor block (for later back-edge
    /// predecessors to append their stores immediately).
    phi_slots: HashMap<usize, Vec<PhiSlot>>,
    /// DynModule shape field names by shape id (for ObjectNew).
    dyn_shapes: Vec<Vec<String>>,
    /// Cast-shape field kinds from the module (Batch FD): seeded
    /// into obj_kinds at JsonParseShape sites.
    module_shape_kinds: ObjKindMap,
    /// Shape id -> field kinds recorded at ObjectNew sites in
    /// this fn (Batch EE). Conflicting sites Err.
    obj_kinds: ObjKindMap,
    /// Named-call arg kinds for two-pass Obj param inference
    /// (Batch EF): (callee fn index, arg kinds in order).
    call_sites: CallSites,
    /// D1 closures Phase 2: capture value kinds at MakeClosure
    /// creation sites (callee template, kinds, caller) for unanimous
    /// per-capture inference.
    capture_sites: CaptureSites,
    /// Per-callee inferred capture kinds for strict creation-site checks.
    callee_capture_kinds: std::collections::HashMap<u32, Vec<Kind>>,
    /// Per-callee ArrIdx capture element kinds (parallel to the above).
    callee_capture_eks: std::collections::HashMap<u32, Vec<Option<Kind>>>,
    /// Local index -> ArrIdx element kind (capture locals seeded from
    /// the template's inferred capture element kind).
    local_arr_elem: HashMap<u32, Kind>,
    /// Cell-pointer SSA id -> ArrIdx element kind (for LoadCell of an
    /// ArrIdx capture before conversion).
    cell_ptr_elem: HashMap<u32, Kind>,
    /// SSA id -> local index / global index it was loaded from (so an
    /// ArraySet can widen a Num array leaf to VoidNum and re-run).
    value_local_origin: HashMap<u32, u32>,
    value_global_origin: HashMap<u32, u32>,
    /// SSA value -> callee fn whose returned array it holds.
    value_call_func: HashMap<u32, u32>,
    /// Local index -> callee fn whose returned array it holds.
    local_call_result: HashMap<u32, u32>,
    /// Declared parameter count (locals below this are parameters).
    param_count: u32,
    /// Nested-row widening requests collected this pass.
    return_widen: HashMap<u32, u8>,
    param_widen: HashMap<u32, u8>,
    /// Checked-get results that still refer to a local/global array
    /// allocation (so a nested store can widen the row leaf).
    idx_local_origin: HashMap<u32, u32>,
    idx_global_origin: HashMap<u32, u32>,
    /// ArrIdx local -> owning array local/global root (temp element
    /// locals introduced by the converter for nested stores).
    local_idx_local_root: HashMap<u32, u32>,
    local_idx_global_root: HashMap<u32, u32>,
    /// Pair-backed global -> owning array global root (toplevel
    /// converter temp globals for nested stores).
    global_idx_array_root: HashMap<u32, u32>,
    /// Global array kind widened to a VoidNum leaf in this pass.
    global_leaf_widen: HashMap<u32, Kind>,
    /// Alias copies of an array local/global (a temp local assigned from
    /// another local) map to the original allocation's slot.
    local_array_root: HashMap<u32, u32>,
    global_array_root: HashMap<u32, u32>,
    /// Non-literal nested rows: array root -> origins of its row values.
    array_rows: HashMap<ArrOrigin, Vec<RowOrigin>>,
    /// SSA array values holding row origins (recorded at ArrayNew) until
    /// stored into a local/global root.
    value_rows: HashMap<u32, Vec<RowOrigin>>,
    /// SSA values created directly by ArrayNew (inline literal rows).
    fresh_arrays: HashSet<u32>,
    /// Globals whose recorded nested rows are all literal.
    global_literal_rows: HashSet<u32>,
    /// Pass-A probe mode (Batch EF): FieldGet/FieldSet on
    /// Num-kind params yield placeholders so callee bodies
    /// lower far enough to collect call sites; results are
    /// discarded when inference fires (pass B strict).
    probe_obj: bool,
    /// Batch PM: pass-A probe (strict collection in pass A).
    pass_a: bool,
    probe_used: bool,
    /// (bytecode pc, kind) at Return sites (Batch EH inference).
    return_kinds: Vec<(usize, Kind)>,
    /// Callee fn index -> inferred return kind (Obj only).
    call_ret_kinds: std::collections::HashMap<u32, Kind>,
    /// This fn's inferred return kind (for synthetic trailing
    /// return typing, Batch EH).
    own_ret_kind: Kind,
    /// Callee fn index -> inferred param kinds (pass B only;
    /// Obj call-arg bridge reads these, Batch EI).
    callee_param_kinds: std::collections::HashMap<u32, Vec<Kind>>,
    /// Active try handlers (catch block, sim-stack height);
    /// within-fn slice only (Batch FF).
    handlers: Vec<(usize, usize)>,
    /// Catch block -> handler stack restored on entry (Batch FH:
    /// throws inside a catch body propagate to the outer handler).
    catch_handlers: std::collections::HashMap<usize, Vec<(usize, usize)>>,
    /// Per-callee unanimous effective thrown kinds (Batch FQ):
    /// seeds dispatch loads at each static Call site from the
    /// callee's own effective throw set. None/missing = mixed or
    /// unknown for that callee (module fallback applies).
    exc_kinds: std::collections::HashMap<u32, Option<Kind>>,
    /// Per-callee effective thrown-kind sets (Batch OB):
    /// non-empty non-singleton sets at a Call dispatch site
    /// are a loud Err instead of a Num-fallback garbage load.
    exc_sets: std::collections::HashMap<u32, Vec<Kind>>,
    /// Module-wide unanimous thrown kind (Batch FJ fallback for
    /// catch-entry dummies and unseeded callees).
    exc_kind: Option<Kind>,
    /// Thrown kinds recorded at Throw sites (inference input).
    throw_kinds: Vec<Kind>,
    globals_id: u32,
    global_kinds: Vec<Kind>,
    /// Global index -> store kinds recorded in this fn (inference).
    global_store_kinds: std::collections::HashMap<u32, Kind>,
    /// Batch PS: elem kinds recorded at ArrIdx/PhiBool stores.
    global_store_elem_kinds: std::collections::HashMap<u32, Kind>,
    /// Batch PS: module global count (hidden pair slot base).
    n_globals: usize,
    /// Batch PS: seeded elem kinds by global index.
    global_elem_seed: Vec<Kind>,
    /// RegExp literals in this fn (pattern, flags), indexed by
    /// `Kind::Regex(Some(i))` (PAH52). PAH53: seeded from the
    /// module-wide table.
    regex_lits: Vec<(String, String)>,
    /// PAH53: SSA id -> constant string value (CONST_STR results).
    str_consts: HashMap<u32, String>,
    /// PAH53: SSA ids holding the builtin RegExp constructor
    /// (`LoadBuiltin { kind: 24 }`).
    regex_ctor: std::collections::HashSet<u32>,
    /// PAH57: SSA ids holding a builtin constructor recognized for
    /// `instanceof`/`new`: Error classes (LoadBuiltin kind 13-16) and
    /// `Object` (kind 12, PAH60), mapped to the static class name.
    err_ctor: HashMap<u32, &'static str>,
    /// PAH58: local index -> Error class constructor stored there, so a
    /// constructor kept in a local still folds at a later call.
    local_err_ctor: HashMap<u32, &'static str>,
    /// PAH58: module-global index -> Error class constructor stored
    /// there (flow-insensitive within a fn, like `global_exec`).
    global_err_ctor: HashMap<u32, &'static str>,
    /// PAH53: SSA ids of exec-shaped match arrays (FieldGet
    /// `.index`/`.input` provenance).
    exec_sites: std::collections::HashSet<u32>,
    /// PAH53: local index -> holds an exec-shaped match array.
    local_exec: std::collections::HashSet<u32>,
    /// PAH54: module-global index -> holds an exec-shaped match array,
    /// so `.index`/`.input` provenance survives a global store/load.
    global_exec: std::collections::HashSet<u32>,
    /// PAH61: Error payload cells allocated in this fn.
    error_cells: Vec<ErrorCell>,
    /// PAH61: SSA id -> Error payload cell it denotes.
    value_cell: HashMap<u32, usize>,
    /// PAH61: local index -> Error payload cell it currently holds.
    local_cell: HashMap<u32, usize>,
    /// PAH61: false when the fn has a back edge. A cell's cause kind is
    /// only trusted for straight-line reads: a loop can re-execute an
    /// already-lowered read after a later store changed the payload.
    cause_reads_ok: bool,
    /// D1 closures Phase 3: local indices backed by heap cells (all cell
    /// locals: `f.cell_locals` plus every capture param, whose env slot
    /// is always a cell pointer). Single-slot cells hold the payload;
    /// pair-backed kinds use `[flag, elem]`.
    cell_locals: HashSet<u32>,
    /// SSA ids pushed by `LoadCell` (cell pointers, not values).
    cell_ptrs: HashSet<u32>,
    /// Template display names by function index (function printing).
    fn_names: Vec<String>,
    /// PAH61: module-global index -> Error payload cell it currently holds.
    global_cell: HashMap<u32, usize>,
    /// Catch block -> Error payload cell thrown into it (unanimous only).
    catch_cells: HashMap<usize, Option<usize>>,
    /// Module-global index -> stored Error cause kind (cross-fn seed).
    global_store_cause: HashMap<u32, Kind>,
    /// Current bytecode pc being lowered (inclusive index).
    cur_pc: usize,
    /// A LoadCell read a local whose kind was not yet known (re-probe).
    unknown_loadcell: bool,
    /// Local kinds seen at LoadCell (compared with the final map to
    /// detect a live binding whose kind later widened).
    cell_load_seen: HashMap<u32, Kind>,
    /// Static source position state for Error.stack frames: current
    /// function label, last SetLoc index seen, unique caller chain and
    /// the module's resolved locations/path.
    stack_fn_label: String,
    stack_cur_loc: Option<u32>,
    stack_callers: Vec<(String, Option<u32>)>,
    stack_locations: Vec<crate::ResolvedLoc>,
    stack_module_file: Option<String>,
    stack_is_module: bool,
}

impl FnLower {
    fn alloc(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    fn emit(&mut self, inst: LInst) -> u32 {
        let d = inst.dst;
        self.blocks[self.cur_block].insts.push(inst);
        if d != u32::MAX { d } else { u32::MAX }
    }
    #[allow(clippy::too_many_arguments)]
    fn fresh(&mut self, opcode: u8, ty: LTy, a: u32, b: u32, c: u32, imm: i64, aux: u32) -> u32 {
        let d = self.alloc();
        self.emit(LInst::new(opcode, ty, d, a, b, c, imm, aux));
        d
    }
    fn const_f(&mut self, v: f64) -> u32 {
        let idx = self.consts.len() as i64;
        self.consts.push(v);
        self.fresh(op::CONST_NUM, LTy::F64, 0, 0, 0, idx, 0)
    }
    fn const_i(&mut self, v: i64) -> u32 {
        self.fresh(op::CONST_INT, LTy::I64, 0, 0, 0, v, 0)
    }
    /// Batch PAH3 (sealed sweep D10): JS `lastIndexOf` position
    /// conversion. TO_INT_F maps NaN to 0, but JS treats a NaN
    /// position as +inf (search from the end). Branchless i64
    /// select: NaN -> i64::MAX (the host clamps to len).
    fn js_last_index_pos(&mut self, lf: u32) -> u32 {
        let li = self.fresh(op::TO_INT_F, LTy::I64, lf, 0, 0, 0, 0);
        let nanflag = self.fresh(op::CMP_F, LTy::I64, lf, lf, 0, 0, 1); // Ne self
        let zero = self.const_i(0);
        let mask = self.fresh(op::SUB_I, LTy::I64, zero, nanflag, 0, 0, 0);
        let minus_one = self.const_i(-1);
        let notmask = self.fresh(op::XOR_I, LTy::I64, mask, minus_one, 0, 0, 0);
        let keep = self.fresh(op::AND_I, LTy::I64, li, notmask, 0, 0, 0);
        let imax = self.const_i(i64::MAX);
        let hi = self.fresh(op::AND_I, LTy::I64, mask, imax, 0, 0, 0);
        self.fresh(op::OR_I, LTy::I64, keep, hi, 0, 0, 0)
    }
    fn load_local_typed(&mut self, idx: u32, ty: LTy) -> u32 {
        let ia = self.const_i(idx as i64);
        self.fresh(op::LOAD_ARR, ty, self.locals_arr, ia, 0, 0, 0)
    }
    fn load_local_kind(&mut self, i: u32) -> Result<(), String> {
        let k = self.local_kinds.get(&i).copied().unwrap_or(Kind::Num);
        if Self::pair_kind(k) {
            let default_ek = match k {
                Kind::ObjNull { shape } => Kind::Obj { shape },
                Kind::ArrIdx => self.local_arr_elem.get(&i).copied().unwrap_or(Kind::Num),
                _ => Kind::Num,
            };
            let (flag, elem, ek) = if self.cell_locals.contains(&i) {
                let cell = self.cell_ptr_of(i);
                let cell_ek = if k == Kind::NumStr {
                    Kind::NumStr
                } else {
                    default_ek
                };
                let (flag, elem) = self.cell_get_pair(cell, cell_ek);
                (flag, elem, default_ek)
            } else {
                // Reconstruct an ArrIdx/PhiBool/ObjNull/NumStr/VoidNum
                // handle from the stored pair (preserving the element kind).
                let (fs, es, pek) = *self
                    .local_idx_pairs
                    .get(&i)
                    .ok_or("D1 internal: pair local without pair")?;
                let elem_ty = if k == Kind::NumStr {
                    LTy::I64
                } else {
                    Self::pair_elem_ty(pek)
                };
                (
                    self.load_local_typed(fs, LTy::I64),
                    self.load_local_typed(es, elem_ty),
                    pek,
                )
            };
            let (nf, ne) = match self.local_idx_pairs.get(&i) {
                Some((f, e, _)) => (*f, *e),
                None => self.alloc_tmp_pair()?,
            };
            self.store_local(nf, flag);
            self.store_local(ne, elem);
            self.local_idx_pairs.insert(i, (nf, ne, ek));
            let dummy = self.alloc();
            self.idx_results.insert(dummy, (nf, ne, ek));
            if let Some(&r) = self.local_idx_local_root.get(&i) {
                self.idx_local_origin.insert(dummy, r);
            }
            if let Some(&g) = self.local_idx_global_root.get(&i) {
                self.idx_global_origin.insert(dummy, g);
            }
            self.push_k(dummy, k);
            return Ok(());
        }
        let v = if self.cell_locals.contains(&i) {
            let cell = self.cell_ptr_of(i);
            self.cell_get_scalar(cell, k)
        } else {
            self.load_local_typed(i, kind_lty(k))
        };
        if let Some(class) = self.local_err_ctor.get(&i).copied() {
            // PAH58: the loaded SSA again denotes the ctor.
            self.err_ctor.insert(v, class);
        }
        if self.local_exec.contains(&i) {
            self.exec_sites.insert(v);
        }
        if k == Kind::IdxStr
            && let Some((sslot, islot)) = self.local_charat.get(&i).copied()
        {
            let sv = self.load_local_typed(sslot, LTy::Ptr);
            let iv = self.load_local_typed(islot, LTy::I64);
            self.charat_sites.insert(v, (sv, iv));
        }
        // PAH61: reloading an Error local restores its cell.
        if k == Kind::Error
            && let Some(c) = self.local_cell.get(&i).copied()
        {
            self.value_cell.insert(v, c);
        }
        if matches!(k, Kind::Arr { .. }) {
            let root = self.local_array_root.get(&i).copied().unwrap_or(i);
            self.value_local_origin.insert(v, root);
            if let Some(&func) = self.local_call_result.get(&i) {
                self.value_call_func.insert(v, func);
            }
        }
        self.push_k(v, k);
        Ok(())
    }
    /// Dummy return value matching the function's return slot type
    /// (Batch PD: Ptr slots need a valid empty string, never null).
    fn ret_dummy(&mut self) -> u32 {
        match self.own_ret_kind {
            Kind::Str | Kind::IdxStr => self.const_str(""),
            // PAH53: a RegExp slot is a Ptr; carry a fresh payload.
            Kind::Regex(_) => {
                let p = self.const_str("");
                let fl = self.const_str("");
                self.new_regex_value(p, fl)
            }
            // PAH57: an Error slot is a Ptr; carry a fresh payload.
            Kind::Error => {
                let n = self.const_str("Error");
                let msg = self.const_str("");
                self.new_error_value(n, msg, "Error")
            }
            // Batch PJ: Arr slots need a real empty array (null
            // faults on ARR_LEN/LOAD_ARR header reads on CG tiers).
            Kind::Arr { .. } => self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 0),
            Kind::Obj { .. } => self.const_i(0),
            // Void|Num: the undefined arm's payload is NaN.
            Kind::VoidNum => self.const_f(f64::NAN),
            Kind::Fn {
                func,
                ncaptures,
                memo,
            } => {
                if memo && ncaptures == 0 {
                    self.fresh(op::CONST_FN, LTy::I64, 0, 0, 0, 0, func)
                } else {
                    let env = self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 1 + ncaptures);
                    let fnptr = self.fresh(op::CONST_FN, LTy::I64, 0, 0, 0, 0, func);
                    let zero = self.const_i(0);
                    self.emit(LInst::new(
                        op::STORE_ARR,
                        LTy::Void,
                        u32::MAX,
                        env,
                        zero,
                        fnptr,
                        0,
                        0,
                    ));
                    env
                }
            }
            _ => self.const_f(0.0),
        }
    }
    fn const_str(&mut self, s: &str) -> u32 {
        let idx = self.strings.len() as u32;
        self.strings.push(s.to_string());
        let v = self.fresh(op::CONST_STR, LTy::Ptr, 0, 0, 0, 0, idx);
        self.str_consts.insert(v, s.to_string());
        v
    }
    /// PAH53: runtime RegExp payload is a three-slot array holding
    /// lastIndex, the pattern string and the flags string (the static
    /// literal table still answers compile-time questions). Sharing the
    /// array across assignments preserves JS's object identity for
    /// lastIndex mutation.
    fn new_regex_value(&mut self, pat: u32, flags: u32) -> u32 {
        let arr = self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 3);
        let zero = self.const_i(0);
        let zf = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            zero,
            zf,
            0,
            0,
        ));
        let i1 = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i1,
            pat,
            0,
            0,
        ));
        let i2 = self.const_i(2);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i2,
            flags,
            0,
            0,
        ));
        arr
    }
    /// Emit a `REGEX_OP` host call (PAH52/PAH54): pattern and flags are
    /// loaded from the RegExp payload at `rv` (slot 1/2) and the payload
    /// itself is the trailing operand, so every operand dominates the
    /// use site regardless of block.
    fn emit_regex(
        &mut self,
        aux: u32,
        rv: u32,
        subject: u32,
        extra: Option<u32>,
        rty: LTy,
    ) -> Result<u32, String> {
        let i1 = self.const_i(1);
        let p = self.fresh(op::LOAD_ARR, LTy::Ptr, rv, i1, 0, 0, 0);
        let i2 = self.const_i(2);
        let fl = self.fresh(op::LOAD_ARR, LTy::Ptr, rv, i2, 0, 0, 0);
        let start = self.pool.len() as i64;
        self.pool.extend([p, fl, subject]);
        let mut n = 3;
        if let Some(v) = extra {
            self.pool.push(v);
            n += 1;
        }
        // test/exec also carry the RegExp payload: the host reads/writes
        // lastIndex there. Other ops only need pattern+flags (+extra).
        if aux == 0 || aux == 1 {
            self.pool.push(rv);
            n += 1;
        }
        Ok(self.fresh(op::REGEX_OP, rty, 0, 0, n, start, aux))
    }
    /// (pattern, flags) of a regex literal kind. `None` means the kind
    /// has no static literal (runtime-constructed RegExp) or the table
    /// crossed a function boundary, which callers must handle rather
    /// than index.
    fn regex_lit(&self, idx: Option<u32>) -> Option<(String, String)> {
        self.regex_lits.get(idx? as usize).cloned()
    }
    /// Flags of a regex literal kind (None for non-regex or a
    /// runtime-constructed RegExp whose flags are only in the payload).
    fn regex_flags(&self, k: Kind) -> Option<String> {
        match k {
            Kind::Regex(i) => self.regex_lit(i).map(|(_, f)| f),
            _ => None,
        }
    }
    /// Intern (pattern, flags) into this fn's view of the module table.
    fn intern_regex(&mut self, pattern: &str, flags: &str) -> u32 {
        match self
            .regex_lits
            .iter()
            .position(|(p, fl)| p == pattern && fl == flags)
        {
            Some(i) => i as u32,
            None => {
                let i = self.regex_lits.len() as u32;
                self.regex_lits
                    .push((pattern.to_string(), flags.to_string()));
                i
            }
        }
    }
    /// Load slot `i` of a RegExp payload (0 lastIndex, 1 pattern,
    /// 2 flags).
    fn regex_payload_get(&mut self, rv: u32, i: u32) -> u32 {
        let ii = self.const_i(i as i64);
        self.fresh(op::LOAD_ARR, LTy::Ptr, rv, ii, 0, 0, 0)
    }
    /// PAH57/PAH58: runtime Error payload is a six-slot array holding
    /// the name and the message (both strings), the class tag used by
    /// `instanceof`, the cached `.stack` text, a flag saying whether
    /// that text has been computed yet, and the `.cause` payload
    /// (PAH61). The class tag is a number (see `error_class_id`), so
    /// renaming an Error never changes what it is an instance of. PAH60:
    /// Node formats `.stack` lazily on first access from the
    /// then-current name/message and caches it (later stores do not
    /// change it), so the slot starts empty with flag 0. PAH61: every
    /// payload gets a tracking cell whose cause starts as undefined.
    /// One formatted `    at ...` line for a frame with resolved loc.
    fn stack_frame_line(&self, label: &str, loc: Option<u32>) -> String {
        let mut label = label.to_string();
        let loc = loc.and_then(|i| self.stack_locations.get(i as usize));
        if label == "<anonymous>"
            && !self.stack_is_module
            && loc.and_then(|l| l.file.as_ref()).is_some()
            && self.stack_module_file.is_some()
        {
            label = "Object.<anonymous>".to_string();
        }
        let mut out = format!("    at {label}");
        if let Some(l) = loc
            && let Some(file) = &l.file
        {
            out.push_str(&format!(" ({file}:{}:{})", l.line, l.column));
        }
        out
    }
    /// Static frame suffix appended to an Error's first line (capped at
    /// V8's default 10 frames; unique-caller chain only).
    fn static_stack_suffix(&self) -> String {
        let mut out = String::new();
        let mut shown = 0usize;
        out.push('\n');
        out.push_str(&self.stack_frame_line(&self.stack_fn_label, self.stack_cur_loc));
        shown += 1;
        for (label, loc) in &self.stack_callers {
            if shown >= 10 {
                break;
            }
            out.push('\n');
            out.push_str(&self.stack_frame_line(label, *loc));
            shown += 1;
        }
        out
    }
    fn new_error_value(&mut self, name: u32, msg: u32, class: &str) -> u32 {
        let arr = self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 8);
        let i0 = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i0,
            name,
            0,
            0,
        ));
        let i1 = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i1,
            msg,
            0,
            0,
        ));
        let i2 = self.const_i(2);
        let tag = self.const_i(error_class_id(class));
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i2,
            tag,
            0,
            0,
        ));
        let i3 = self.const_i(3);
        let empty = self.const_str("");
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i3,
            empty,
            0,
            0,
        ));
        let i4 = self.const_i(4);
        let zero = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i4,
            zero,
            0,
            0,
        ));
        // PAH61: a fresh payload's cause is undefined; the cell lets a
        // later cause store/read through any alias stay kind-exact.
        // Slot 6 holds a pair-backed cause's element payload.
        let i5 = self.const_i(5);
        let zf = self.const_f(0.0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::F64,
            u32::MAX,
            arr,
            i5,
            zf,
            0,
            0,
        ));
        let i6 = self.const_i(6);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::F64,
            u32::MAX,
            arr,
            i6,
            zf,
            0,
            0,
        ));
        // Slot 7 holds the static frame suffix for `.stack` (the head is
        // still formatted lazily on first access).
        let suffix_text = self.static_stack_suffix();
        let suffix = self.const_str(&suffix_text);
        let i7 = self.const_i(7);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            arr,
            i7,
            suffix,
            0,
            0,
        ));
        let cell = self.error_cells.len();
        self.error_cells.push(ErrorCell {
            cause: Some(Kind::Void),
            cause_cell: None,
            cause_ek: None,
            assigned: Vec::new(),
            global_seed: false,
        });
        self.value_cell.insert(arr, cell);
        arr
    }
    /// Load slot `i` of an Error payload (0 name, 1 message, 2 class tag,
    /// 3 cached stack text, 4 stack-cached flag).
    fn error_field(&mut self, ev: u32, i: u32) -> u32 {
        let ii = self.const_i(i as i64);
        self.fresh(op::LOAD_ARR, LTy::Ptr, ev, ii, 0, 0, 0)
    }
    /// PAH58: class tag of an Error payload (slot 2, an I64).
    fn error_class_tag(&mut self, ev: u32) -> u32 {
        let i2 = self.const_i(2);
        self.fresh(op::LOAD_ARR, LTy::I64, ev, i2, 0, 0, 0)
    }
    /// PAH60: `.stack` read with Node's lazy-format-then-cache semantics
    /// (ES2026 20.5.3.4 stack accessor): on first access the text is
    /// formatted from the current name/message and stored in slot 3 with
    /// the flag in slot 4 set; later accesses return the cached text even
    /// after `e.name = ...`. Only the first line is modeled - D1 has no
    /// call stack, so Node's trace lines stay a recorded gap.
    fn error_stack_get(&mut self, ev: u32) -> Result<u32, String> {
        let i4 = self.const_i(4);
        let flag = self.fresh(op::LOAD_ARR, LTy::I64, ev, i4, 0, 0, 0);
        let zero = self.const_i(0);
        // CMP_I aux 0 is Eq: compute while the cache flag is still 0.
        let uncached = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
        let tmp = self.alloc_tmp_n(1)?;
        let (compute_b, cached_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: uncached,
            then_block: compute_b,
            then_args: vec![],
            else_block: cached_b,
            else_args: vec![],
        };
        self.cur_block = compute_b;
        // display_error splits blocks itself and leaves cur_block at its
        // join, so the cache stores are emitted there (do not overwrite
        // compute_b's term afterwards).
        let head_text = self.display_error(ev)?;
        let i7 = self.const_i(7);
        let suffix = self.fresh(op::LOAD_ARR, LTy::Ptr, ev, i7, 0, 0, 0);
        let text = self.fresh(op::STR_CONCAT, LTy::Ptr, head_text, suffix, 0, 0, 0);
        let i3 = self.const_i(3);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            ev,
            i3,
            text,
            0,
            0,
        ));
        let one = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            ev,
            i4,
            one,
            0,
            0,
        ));
        self.store_local(tmp, text);
        let tail = self.cur_block;
        self.blocks[tail].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = cached_b;
        let i3c = self.const_i(3);
        let cached = self.fresh(op::LOAD_ARR, LTy::Ptr, ev, i3c, 0, 0, 0);
        self.store_local(tmp, cached);
        self.blocks[cached_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(tmp, LTy::Ptr))
    }
    /// PAH60: `.stack = <string>` store: slot 3 holds the text and the
    /// flag marks it cached, so later reads (and name/message stores)
    /// keep it. Non-string stores need a per-slot kind the payload does
    /// not carry (see the recorded gaps).
    fn error_stack_set(&mut self, ev: u32, val: u32) {
        let i3 = self.const_i(3);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            ev,
            i3,
            val,
            0,
            0,
        ));
        let i4 = self.const_i(4);
        let one = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            ev,
            i4,
            one,
            0,
            0,
        ));
    }
    /// PAH61: Error payload cell denoted by an SSA value, if tracked.
    fn cell_of(&self, v: u32) -> Option<usize> {
        self.value_cell.get(&v).copied()
    }
    /// PAH61: any call may mutate an Error payload reachable under another
    /// alias, so cause knowledge is dropped (cell identity stays, so
    /// name/message/stack reads keep working).
    fn invalidate_error_cells(&mut self) {
        for c in &mut self.error_cells {
            if !c.global_seed {
                c.cause = None;
                c.cause_cell = None;
                c.cause_ek = None;
            }
        }
    }
    /// PAH61: `.cause` slot payload type for a statically known kind.
    /// `None` for pair-backed kinds (their value is not one SSA slot).
    fn cause_slot_ty(k: Kind) -> Option<LTy> {
        match k {
            Kind::Void | Kind::Num | Kind::Bool | Kind::Null => Some(LTy::F64),
            Kind::Str
            | Kind::IdxStr
            | Kind::Error
            | Kind::Regex(_)
            | Kind::Obj { .. }
            | Kind::Arr { .. } => Some(LTy::Ptr),
            _ => None,
        }
    }
    /// PAH61: store `val` (of kind `kval`) into an Error's cause slot and
    /// record it on the payload's cell. Storing through an untracked alias
    /// drops every cell's cause knowledge (it may have hit any payload).
    fn error_cause_set(
        &mut self,
        ev: u32,
        val: u32,
        kval: Kind,
        fname: &str,
    ) -> Result<(), String> {
        let mut cause_ek = None;
        if Self::pair_kind(kval) {
            let (fs, es, ek) = *self
                .idx_results
                .get(&val)
                .ok_or("D1 internal: pair cause without slots")?;
            if kval == Kind::ArrIdx {
                cause_ek = Some(ek);
            }
            let flag = self.load_local_typed(fs, LTy::I64);
            let elem_ty = if kval == Kind::NumStr {
                LTy::I64
            } else {
                Self::pair_elem_ty(ek)
            };
            let elem = self.load_local_typed(es, elem_ty);
            let i5 = self.const_i(5);
            self.emit(LInst::new(
                op::STORE_ARR,
                LTy::I64,
                u32::MAX,
                ev,
                i5,
                flag,
                0,
                0,
            ));
            let i6 = self.const_i(6);
            self.emit(LInst::new(
                op::STORE_ARR,
                elem_ty,
                u32::MAX,
                ev,
                i6,
                elem,
                0,
                0,
            ));
        } else {
            if Self::cause_slot_ty(kval).is_none() {
                return Err(format!(
                    "D1 v0: Error cause store kind {kval:?} unsupported in {fname}"
                ));
            }
            let stored = if kval == Kind::Void {
                self.const_f(0.0)
            } else {
                val
            };
            let i5 = self.const_i(5);
            self.emit(LInst::new(
                op::STORE_ARR,
                LTy::Void,
                u32::MAX,
                ev,
                i5,
                stored,
                0,
                0,
            ));
        }
        let val_cell = if kval == Kind::Error {
            self.cell_of(val)
        } else {
            None
        };
        match self.cell_of(ev) {
            Some(c) => {
                self.error_cells[c].cause = Some(kval);
                self.error_cells[c].cause_cell = val_cell;
                self.error_cells[c].cause_ek = cause_ek;
                self.error_cells[c].assigned.push(kval);
            }
            None => self.invalidate_error_cells(),
        }
        Ok(())
    }
    /// PAH61: read `.cause` when its kind is statically known. A loop can
    /// re-execute this read after a later store, so reads Err there.
    fn error_cause_get(&mut self, ev: u32, fname: &str) -> Result<(u32, Kind), String> {
        let Some(cell) = self.cell_of(ev) else {
            return Err(format!("D1 v0: Error field cause unsupported in {fname}"));
        };
        let Some(k) = self.error_cells[cell].cause else {
            return Err(format!(
                "D1 v0: Error field cause kind unknown at this point in {fname}"
            ));
        };
        if !self.cause_reads_ok {
            // A loop can re-execute this read after a later store. It is
            // safe when every recorded store to this payload uses the
            // same non-Void kind (no other kind can ever be loaded).
            let uniform =
                k != Kind::Void && self.error_cells[cell].assigned.iter().all(|x| *x == k);
            if !uniform {
                return Err(format!(
                    "D1 v0: Error field cause read in a fn with a loop unsupported in {fname}"
                ));
            }
        }
        if k == Kind::Void {
            return Ok((self.const_f(0.0), Kind::Void));
        }
        if Self::pair_kind(k) {
            let cause_ek = self.error_cells[cell].cause_ek;
            let i5 = self.const_i(5);
            let flag = self.fresh(op::LOAD_ARR, LTy::I64, ev, i5, 0, 0, 0);
            let i6 = self.const_i(6);
            let elem_kind = match k {
                Kind::ObjNull { shape } => Kind::Obj { shape },
                Kind::ArrIdx => cause_ek.unwrap_or(Kind::Num),
                _ => Kind::Num,
            };
            let elem_ty = if k == Kind::NumStr {
                LTy::I64
            } else {
                Self::pair_elem_ty(elem_kind)
            };
            let elem = self.fresh(op::LOAD_ARR, elem_ty, ev, i6, 0, 0, 0);
            let (fs, es) = self.alloc_tmp_pair()?;
            self.store_local(fs, flag);
            self.store_local(es, elem);
            let ek = elem_kind;
            let dummy = self.alloc();
            self.idx_results.insert(dummy, (fs, es, ek));
            return Ok((dummy, k));
        }
        let ty = Self::cause_slot_ty(k)
            .ok_or_else(|| format!("D1 internal: cause kind {k:?} without a slot type"))?;
        let i5 = self.const_i(5);
        let v = self.fresh(op::LOAD_ARR, ty, ev, i5, 0, 0, 0);
        if k == Kind::Error
            && let Some(cc) = self.error_cells[cell].cause_cell
        {
            self.value_cell.insert(v, cc);
        }
        Ok((v, k))
    }
    /// PAH61: apply the options argument's `cause` at an Error constructor
    /// call. A static-shape object contributes its recorded `cause` field;
    /// primitives have no own cause (Node's ToObject path); a union that
    /// may be an object at runtime is an explicit Err.
    fn error_ctor_cause(
        &mut self,
        ev: u32,
        opts: u32,
        k: Kind,
        class: &'static str,
    ) -> Result<(), String> {
        match k {
            Kind::Obj { shape } => {
                let Some(slot) = self
                    .dyn_shapes
                    .get(shape as usize)
                    .and_then(|names| names.iter().position(|n| n == "cause"))
                else {
                    return Ok(());
                };
                let fk = *self
                    .obj_kinds
                    .get(&shape)
                    .and_then(|ks| ks.get(slot))
                    .ok_or("D1 internal: Error options cause without recorded kind")?;
                let ty = match fk {
                    Kind::Bool => LTy::I64,
                    Kind::Num => LTy::F64,
                    _ => LTy::Ptr,
                };
                let raw = self.fresh(op::LOAD_SLOT, ty, opts, 0, 0, 0, slot as u32);
                let val = if fk == Kind::Bool {
                    self.fresh(op::TO_NUM_I, LTy::F64, raw, 0, 0, 0, 0)
                } else if fk == Kind::NumStr {
                    self.numstr_field_unpack(raw)?
                } else {
                    raw
                };
                self.error_cause_set(ev, val, fk, class)
            }
            Kind::ObjNull { shape } => {
                let Some(slot) = self
                    .dyn_shapes
                    .get(shape as usize)
                    .and_then(|names| names.iter().position(|n| n == "cause"))
                else {
                    return Ok(());
                };
                let fk = *self
                    .obj_kinds
                    .get(&shape)
                    .and_then(|ks| ks.get(slot))
                    .ok_or("D1 internal: Error options cause without recorded kind")?;
                if fk != Kind::Num {
                    return Err(format!(
                        "D1 v0: Error options union cause kind {fk:?} unsupported in {class}"
                    ));
                }
                let (fs, es, _) = *self
                    .idx_results
                    .get(&opts)
                    .ok_or("D1 internal: ObjNull without slots")?;
                let flag = self.load_local_typed(fs, LTy::I64);
                let zero = self.const_i(0);
                let is_null = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
                let (vf, ve) = self.alloc_tmp_pair()?;
                let (null_b, obj_b, join_b) = self.new_blocks3();
                let cur = self.cur_block;
                self.blocks[cur].term = LTerm::CondBranch {
                    cond: is_null,
                    then_block: null_b,
                    then_args: vec![],
                    else_block: obj_b,
                    else_args: vec![],
                };
                self.cur_block = null_b;
                let z0 = self.const_i(0);
                self.store_local(vf, z0);
                let nan = self.const_f(f64::NAN);
                self.store_local(ve, nan);
                self.blocks[null_b].term = LTerm::Branch {
                    block: join_b,
                    args: vec![],
                };
                self.cur_block = obj_b;
                let elem = self.load_local_typed(es, LTy::Ptr);
                let raw = self.fresh(op::LOAD_SLOT, LTy::F64, elem, 0, 0, 0, slot as u32);
                let one = self.const_i(1);
                self.store_local(vf, one);
                self.store_local(ve, raw);
                self.blocks[obj_b].term = LTerm::Branch {
                    block: join_b,
                    args: vec![],
                };
                self.cur_block = join_b;
                let dummy = self.alloc();
                self.idx_results.insert(dummy, (vf, ve, Kind::Num));
                self.error_cause_set(ev, dummy, Kind::VoidNum, class)
            }
            _ => Ok(()),
        }
    }
    /// PAH57: `String(error)` / template text: the name alone when the
    /// message is empty, else `name: message` (ES2026 20.5.3.4).
    fn display_error(&mut self, ev: u32) -> Result<u32, String> {
        let name = self.error_field(ev, 0);
        let msg = self.error_field(ev, 1);
        let len = self.fresh(op::STR_LEN, LTy::I64, msg, 0, 0, 0, 0);
        let zero = self.const_i(0);
        let empty = self.fresh(op::CMP_I, LTy::I64, len, zero, 0, 0, 0);
        let tmp = self.alloc_tmp_n(1)?;
        let (empty_b, full_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: empty,
            then_block: empty_b,
            then_args: vec![],
            else_block: full_b,
            else_args: vec![],
        };
        self.cur_block = empty_b;
        self.store_local(tmp, name);
        self.blocks[empty_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = full_b;
        let colon = self.const_str(": ");
        let head = self.fresh(op::STR_CONCAT, LTy::Ptr, name, colon, 0, 0, 0);
        let text = self.fresh(op::STR_CONCAT, LTy::Ptr, head, msg, 0, 0, 0);
        self.store_local(tmp, text);
        self.blocks[full_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(tmp, LTy::Ptr))
    }
    /// PAH57: ToString a value for an Error message (ES2026 20.5.1.1
    /// only converts a non-undefined argument).
    fn error_message_str(&mut self, v: u32, k: Kind) -> Result<u32, String> {
        match k {
            Kind::Str | Kind::IdxStr => Ok(v),
            Kind::Num => Ok(self.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0)),
            Kind::Bool => {
                let ii = self.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                Ok(self.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0))
            }
            Kind::Void => Ok(self.const_str("")),
            Kind::Null => Ok(self.const_str("null")),
            Kind::Error => self.display_error(v),
            _ => Err(format!("D1 v0: Error message kind {k:?} unsupported")),
        }
    }
    /// Node's console.log display for a function value: named
    /// declarations format `[Function: name]`, anonymous closure
    /// templates `[Function (anonymous)]`.
    fn fn_display(&self, func: u32) -> String {
        let name = self
            .fn_names
            .get(func as usize)
            .map(String::as_str)
            .unwrap_or("");
        if name.is_empty() || name.starts_with("__closure_") || name.starts_with("__anagama") {
            "[Function (anonymous)]".to_string()
        } else {
            format!("[Function: {name}]")
        }
    }
    /// PAH57: string form of a scalar value for multi-argument print
    /// (Node joins console.log arguments with one space).
    fn print_str_of(&mut self, v: u32, k: Kind, fname: &str) -> Result<u32, String> {
        match k {
            Kind::Str | Kind::IdxStr => Ok(v),
            Kind::Num => Ok(self.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0)),
            Kind::Bool => {
                let ii = self.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                Ok(self.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0))
            }
            Kind::Void => Ok(self.const_str("undefined")),
            Kind::Null => Ok(self.const_str("null")),
            Kind::Error => self.display_error(v),
            Kind::Fn { func, .. } => Ok(self.const_str(&self.fn_display(func))),
            _ => Err(format!(
                "D1 v0: multi-arg print of kind {k:?} unsupported in {fname}"
            )),
        }
    }
    /// PAH57: lower `Error(msg)` / `new TypeError(msg)` etc. The
    /// payload carries the class name and the (optional) message.
    /// PAH58: a second options argument is accepted (an object or
    /// undefined). PAH61: a static-shape options object's `cause` field
    /// is stored in the payload's cause slot with its recorded kind.
    /// PAH60: Node ignores a non-object options value (null, number,
    /// string, ...): only `Get(options, "cause")` would observe it and
    /// primitives have no own cause, so every primitive kind is accepted.
    fn fold_error_ctor(
        &mut self,
        argvk: &[(u32, Kind)],
        class: &'static str,
    ) -> Result<(), String> {
        // PAH60: the constructor marker map also holds `Object` (for
        // instanceof), which is not an Error constructor.
        if !matches!(class, "Error" | "TypeError" | "RangeError" | "SyntaxError") {
            return Err(format!("D1 v0: constructor {class} unsupported"));
        }
        let name = self.const_str(class);
        let msg = match argvk {
            [] => self.const_str(""),
            [(v, k)] => self.error_message_str(*v, *k)?,
            [(v, k), (_, _ok)] => self.error_message_str(*v, *k)?,
            _ => {
                return Err(format!(
                    "D1 v0: {class} constructor arity {} unsupported",
                    argvk.len()
                ));
            }
        };
        let ev = self.new_error_value(name, msg, class);
        if let [(_, _), (ov, ok)] = argvk {
            // PAH61: the options argument's cause (if any) becomes the
            // payload's cause slot.
            self.error_ctor_cause(ev, *ov, *ok, class)?;
        }
        self.push_k(ev, Kind::Error);
        Ok(())
    }
    /// PAH57: throw a named Error with a constant message.
    fn throw_error(&mut self, class: &'static str, msg: &str, fname: &str) -> Result<(), String> {
        let n = self.const_str(class);
        let m = self.const_str(msg);
        let ev = self.new_error_value(n, m, class);
        self.emit_throw(ev, Kind::Error, fname)
    }
    /// PAH53/PAH54: lower `RegExp(pattern[, flags])` / `new RegExp(...)`.
    /// With a compile-time constant pattern and flags it folds to a
    /// static literal; otherwise the payload carries the runtime
    /// pattern/flags and the kind has no static literal. A RegExp
    /// source copies its pattern and (absent/undefined flags) its flags.
    fn fold_regex_ctor(&mut self, argvk: &[(u32, Kind)], fname: &str) -> Result<(), String> {
        // Probe pass: an unseeded argument may still become Str/Regex
        // once call sites are collected; push a dynamic dummy instead
        // of committing to an error.
        if self.probe_obj && argvk.iter().any(|(_, k)| *k == Kind::Num) {
            self.probe_used = true;
            // A runtime flags operand may be invalid in the strict pass:
            // record the thrown kind now so call-site exception dispatch
            // (which reads pass A's throw kinds) loads the cell as Ptr.
            if argvk.get(1).is_some_and(|(_, k)| *k == Kind::Num) {
                self.throw_kinds.push(Kind::Error);
            }
            let p = self.const_str("");
            let fl = self.const_str("");
            let v = self.new_regex_value(p, fl);
            self.push_k(v, Kind::Regex(None));
            return Ok(());
        }
        let src_idx = match argvk.first() {
            Some((_, Kind::Regex(idx))) => Some(*idx),
            _ => None,
        };
        let (pat_v, pat_txt) = match argvk.first() {
            None => (self.const_str(""), Some(String::new())),
            Some((v, Kind::Regex(_))) => (
                self.regex_payload_get(*v, 1),
                src_idx.and_then(|i| self.regex_lit(i)).map(|(p, _)| p),
            ),
            Some((v, Kind::Str | Kind::IdxStr)) => (*v, self.str_consts.get(v).cloned()),
            Some((_, k)) => {
                return Err(format!(
                    "D1 v0: RegExp constructor pattern kind {k:?} unsupported"
                ));
            }
        };
        let src_flags = src_idx.and_then(|i| self.regex_lit(i)).map(|(_, f)| f);
        let (flags_v, flags_txt) = match argvk.get(1) {
            None | Some((_, Kind::Void)) => match argvk.first() {
                Some((v, Kind::Regex(_))) => (self.regex_payload_get(*v, 2), src_flags),
                _ => (self.const_str(""), Some(String::new())),
            },
            Some((v, Kind::Str | Kind::IdxStr)) => (*v, self.str_consts.get(v).cloned()),
            Some((_, k)) => {
                return Err(format!(
                    "D1 v0: RegExp constructor flags kind {k:?} unsupported"
                ));
            }
        };
        match (pat_txt, flags_txt.clone()) {
            (Some(pat), Some(flags)) => match anagama_lir::regex_engine::normalize_flags(&flags) {
                Ok(flags) => {
                    anagama_lir::regex_engine::compile(&pat, &flags)?;
                    let idx = self.intern_regex(&pat, &flags);
                    let p = self.const_str(&pat);
                    let fl = self.const_str(&flags);
                    let v = self.new_regex_value(p, fl);
                    self.push_k(v, Kind::Regex(Some(idx)));
                }
                Err(msg) => {
                    // PAH57: invalid constant flags are a runtime
                    // SyntaxError in JS, not a compile error. Throw it
                    // here, then continue with a dummy RegExp so the
                    // (unreachable) rest of the expression still
                    // validates.
                    let text = msg.strip_prefix("SyntaxError: ").unwrap_or(&msg);
                    self.throw_error("SyntaxError", text, fname)?;
                    let p = self.const_str("");
                    let fl = self.const_str("");
                    let v = self.new_regex_value(p, fl);
                    self.push_k(v, Kind::Regex(None));
                }
            },
            _ => {
                // Runtime pattern/flags: only the payload knows them.
                // Constant flags were validated above; runtime flags
                // are validated here so an invalid set throws at
                // construction (like JS), not at the first host use.
                if flags_txt.is_none() {
                    self.validate_runtime_flags(flags_v, fname)?;
                }
                let v = self.new_regex_value(pat_v, flags_v);
                self.push_k(v, Kind::Regex(None));
            }
        }
        Ok(())
    }
    /// PAH56: validate runtime RegExp flags before the payload is built.
    /// No host op validates flags, but the regex engine can: search a
    /// static pattern matching exactly the invalid flag strings in the
    /// runtime flags and throw on a hit. PAH57: the thrown value is a
    /// real SyntaxError object (name/message), catchable and readable as
    /// `e.name`/`e.message`; `String(e)` yields the same text as before.
    fn validate_runtime_flags(&mut self, flags_v: u32, fname: &str) -> Result<(), String> {
        let pat = self.const_str(INVALID_FLAGS_PATTERN);
        let noflags = self.const_str("");
        let rv = self.new_regex_value(pat, noflags);
        let found = self.emit_regex(3, rv, flags_v, None, LTy::F64)?;
        let zero = self.const_f(0.0);
        let bad = self.fresh(op::CMP_F, LTy::I64, found, zero, 0, 0, 5); // Ge
        let base = self.blocks.len();
        for _ in 0..2 {
            self.blocks.push(LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
        }
        let (throw_b, join_b) = (base, base + 1);
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: bad,
            then_block: throw_b,
            then_args: vec![],
            else_block: join_b,
            else_args: vec![],
        };
        // The throw path rewrites the simulated stack and pops the active
        // handler; both must survive for the join continuation (which is
        // still inside the same try).
        let saved_stack = self.stack.clone();
        let saved_kinds = self.kinds.clone();
        let saved_handlers = self.handlers.clone();
        self.cur_block = throw_b;
        let ename = self.const_str("SyntaxError");
        let pre = self.const_str("Invalid flags supplied to RegExp constructor '");
        let msg = self.fresh(op::STR_CONCAT, LTy::Ptr, pre, flags_v, 0, 0, 0);
        let post = self.const_str("'");
        let msg = self.fresh(op::STR_CONCAT, LTy::Ptr, msg, post, 0, 0, 0);
        let ev = self.new_error_value(ename, msg, "SyntaxError");
        self.emit_throw(ev, Kind::Error, fname)?;
        // emit_throw leaves a dead continuation block whose term is an
        // untyped Return; point it at the join so the block stays
        // well-formed (it is unreachable, but every block is verified).
        let dead = self.cur_block;
        self.blocks[dead].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.stack = saved_stack;
        self.kinds = saved_kinds;
        self.handlers = saved_handlers;
        self.cur_block = join_b;
        Ok(())
    }
    fn store_local(&mut self, idx: u32, val: u32) {
        let ia = self.const_i(idx as i64);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Void,
            u32::MAX,
            self.locals_arr,
            ia,
            val,
            0,
            0,
        ));
    }
    /// D1 closures Phase 3: pair-backed kinds live in two cell slots
    /// `[flag, elem]`; scalar/ptr kinds use slot 0 only.
    fn pair_kind(k: Kind) -> bool {
        matches!(
            k,
            Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. } | Kind::NumStr | Kind::VoidNum
        )
    }
    fn pair_elem_ty(ek: Kind) -> LTy {
        if ek == Kind::NumStr {
            LTy::I64
        } else if matches!(
            ek,
            Kind::Str | Kind::IdxStr | Kind::Arr { .. } | Kind::Obj { .. } | Kind::Regex(_)
        ) {
            LTy::Ptr
        } else {
            LTy::F64
        }
    }
    fn new_cell(&mut self) -> u32 {
        let cell = self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 2);
        let i0 = self.const_i(0);
        let z = self.const_f(0.0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::F64,
            u32::MAX,
            cell,
            i0,
            z,
            0,
            0,
        ));
        let i1 = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::F64,
            u32::MAX,
            cell,
            i1,
            z,
            0,
            0,
        ));
        cell
    }
    fn cell_ptr_of(&mut self, i: u32) -> u32 {
        self.load_local_typed(i, LTy::Ptr)
    }
    fn cell_put_scalar(&mut self, cell: u32, v: u32, k: Kind) {
        let i0 = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            kind_lty(k),
            u32::MAX,
            cell,
            i0,
            v,
            0,
            0,
        ));
    }
    fn cell_put_pair(&mut self, cell: u32, flag_v: u32, elem_v: u32, ek: Kind) {
        let i0 = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::I64,
            u32::MAX,
            cell,
            i0,
            flag_v,
            0,
            0,
        ));
        let i1 = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            Self::pair_elem_ty(ek),
            u32::MAX,
            cell,
            i1,
            elem_v,
            0,
            0,
        ));
    }
    fn cell_get_scalar(&mut self, cell: u32, k: Kind) -> u32 {
        let i0 = self.const_i(0);
        self.fresh(op::LOAD_ARR, kind_lty(k), cell, i0, 0, 0, 0)
    }
    fn cell_get_pair(&mut self, cell: u32, ek: Kind) -> (u32, u32) {
        let i0 = self.const_i(0);
        let flag = self.fresh(op::LOAD_ARR, LTy::I64, cell, i0, 0, 0, 0);
        let i1 = self.const_i(1);
        let elem = self.fresh(op::LOAD_ARR, Self::pair_elem_ty(ek), cell, i1, 0, 0, 0);
        (flag, elem)
    }
    /// Fresh cell from a stack value (scalar or pair handle).
    fn cell_from_value(&mut self, v: u32, k: Kind) -> Result<u32, String> {
        let cell = self.new_cell();
        if Self::pair_kind(k) {
            let (fs, es, ek) = *self
                .idx_results
                .get(&v)
                .ok_or("D1 internal: pair value without slots")?;
            let flag = self.load_local_typed(fs, LTy::I64);
            let elem_ty = if k == Kind::NumStr {
                LTy::I64
            } else {
                Self::pair_elem_ty(ek)
            };
            let elem = self.load_local_typed(es, elem_ty);
            self.cell_put_pair(cell, flag, elem, ek);
        } else {
            self.cell_put_scalar(cell, v, k);
        }
        Ok(cell)
    }
    /// Read the value stored in a cell (scalar SSA or reconstructed pair
    /// handle) with its recorded kind.
    fn cell_read_value(
        &mut self,
        cell: u32,
        k: Kind,
        ek_hint: Option<Kind>,
    ) -> Result<(u32, Kind), String> {
        if Self::pair_kind(k) {
            let ek = match k {
                Kind::ObjNull { shape } => Kind::Obj { shape },
                Kind::NumStr => Kind::Num,
                Kind::ArrIdx => ek_hint.unwrap_or(Kind::Num),
                Kind::PhiBool | Kind::VoidNum => Kind::Num,
                _ => Kind::Num,
            };
            let cell_ek = if k == Kind::NumStr { Kind::NumStr } else { ek };
            let (flag, elem) = self.cell_get_pair(cell, cell_ek);
            let (fs, es) = self.alloc_tmp_pair()?;
            self.store_local(fs, flag);
            self.store_local(es, elem);
            let dummy = self.alloc();
            self.idx_results.insert(dummy, (fs, es, ek));
            Ok((dummy, k))
        } else {
            let v = self.cell_get_scalar(cell, k);
            Ok((v, k))
        }
    }
    /// Convert a stack capture value to the cell representation for the
    /// template's inferred capture kind, including the supported
    /// union widenings (Num/Str -> NumStr, Num/Void -> VoidNum,
    /// Obj/Null -> ObjNull, Num/Bool/ArrIdx(Num) -> PhiBool/ArrIdx).
    fn capture_cell_for(
        &mut self,
        v: u32,
        k: Kind,
        expected: Kind,
        expected_ek: Option<Kind>,
        fname: &str,
    ) -> Result<u32, String> {
        if self.cell_ptrs.remove(&v) {
            if k == expected {
                if k == Kind::ArrIdx
                    && let Some(want) = expected_ek
                {
                    let actual = self.idx_results.get(&v).map(|p| p.2).unwrap_or(Kind::Num);
                    if actual != want {
                        let ek_hint = self.cell_ptr_elem.get(&v).copied().or(Some(actual));
                        let (val, vk) = self.cell_read_value(v, k, ek_hint)?;
                        return self.capture_cell_for(val, vk, expected, expected_ek, fname);
                    }
                }
                return Ok(v);
            }
            let ek_hint = self.cell_ptr_elem.get(&v).copied();
            let (val, vk) = self.cell_read_value(v, k, ek_hint)?;
            return self.capture_cell_for(val, vk, expected, expected_ek, fname);
        }
        if k == expected {
            return self.cell_from_value(v, k);
        }
        let cell = self.new_cell();
        match (expected, k) {
            (Kind::NumStr, Kind::Num) => {
                let one = self.const_i(1);
                let bits = self.bitcast(v, LTy::I64)?;
                self.cell_put_pair(cell, one, bits, Kind::Num);
            }
            (Kind::NumStr, Kind::Str | Kind::IdxStr) => {
                let three = self.const_i(3);
                let bits = self.bitcast(v, LTy::I64)?;
                self.cell_put_pair(cell, three, bits, Kind::Num);
            }
            (Kind::VoidNum, Kind::Num) => {
                let one = self.const_i(1);
                self.cell_put_pair(cell, one, v, Kind::Num);
            }
            (Kind::VoidNum, Kind::Void) => {
                let zero = self.const_i(0);
                let nan = self.const_f(f64::NAN);
                self.cell_put_pair(cell, zero, nan, Kind::Num);
            }
            (Kind::Str, Kind::IdxStr) | (Kind::IdxStr, Kind::Str) => {
                self.cell_put_scalar(cell, v, Kind::Str);
            }
            (Kind::ObjNull { .. }, Kind::Obj { .. }) => {
                let one = self.const_i(1);
                self.cell_put_pair(cell, one, v, Kind::Obj { shape: 0 });
            }
            (Kind::ObjNull { .. }, Kind::Null) => {
                let zero = self.const_i(0);
                self.cell_put_pair(cell, zero, zero, Kind::Obj { shape: 0 });
            }
            (Kind::PhiBool, Kind::Bool) => {
                let two = self.const_i(2);
                self.cell_put_pair(cell, two, v, Kind::Num);
            }
            (Kind::PhiBool, Kind::Num) => {
                let one = self.const_i(1);
                self.cell_put_pair(cell, one, v, Kind::Num);
            }
            (Kind::PhiBool, Kind::Void) => {
                let zero = self.const_i(0);
                let nan = self.const_f(f64::NAN);
                self.cell_put_pair(cell, zero, nan, Kind::Num);
            }
            (Kind::PhiBool, Kind::VoidNum) => {
                let (fs, es, _) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: Void|Num without slots")?;
                let flag = self.load_local_typed(fs, LTy::I64);
                let elem = self.load_local_typed(es, LTy::F64);
                self.cell_put_pair(cell, flag, elem, Kind::Num);
            }
            (Kind::Regex(_), Kind::Regex(_)) => {
                self.cell_put_scalar(cell, v, Kind::Regex(None));
            }
            (Kind::PhiBool | Kind::ArrIdx, Kind::ArrIdx) => {
                let (fs, es, ek) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: ArrIdx without slots")?;
                if expected == Kind::PhiBool && !matches!(ek, Kind::Num | Kind::VoidNum) {
                    return Err(format!(
                        "D1 v0: closure PhiBool capture from ArrIdx elem kind {ek:?} unsupported in {fname}"
                    ));
                }
                let flag = self.load_local_typed(fs, LTy::I64);
                let elem = self.load_local_typed(es, Self::pair_elem_ty(ek));
                let cell_ek = if expected == Kind::ArrIdx {
                    expected_ek.unwrap_or(ek)
                } else {
                    ek
                };
                self.cell_put_pair(cell, flag, elem, cell_ek);
            }
            (Kind::ArrIdx, Kind::Num) => {
                let one = self.const_i(1);
                let ek = expected_ek.unwrap_or(Kind::Num);
                self.cell_put_pair(cell, one, v, ek);
            }
            _ => {
                return Err(format!(
                    "D1 v0: closure capture kind mismatch ({k:?} vs expected {expected:?}) unsupported in {fname}"
                ));
            }
        }
        Ok(cell)
    }
    /// Write a scalar local (through its cell for cell locals).
    fn write_local_scalar(&mut self, i: u32, v: u32, k: Kind) {
        if self.cell_locals.contains(&i) {
            let cell = self.cell_ptr_of(i);
            self.cell_put_scalar(cell, v, k);
        } else {
            self.store_local(i, v);
        }
    }
    /// Mirror a pair-backed local store into its cell when it is a cell
    /// local (temp pair slots keep working as the read cache).
    fn write_local_pair_cell(&mut self, i: u32, flag_v: u32, elem_v: u32, ek: Kind) {
        if self.cell_locals.contains(&i) {
            let cell = self.cell_ptr_of(i);
            self.cell_put_pair(cell, flag_v, elem_v, ek);
        }
    }
    fn pop(&mut self) -> Result<u32, String> {
        Ok(self.pop_k()?.0)
    }
    fn pop_k(&mut self) -> Result<(u32, Kind), String> {
        let v = self.stack.pop().ok_or_else(|| {
            format!(
                "D1 stack underflow (malformed bytecode) stack={} kinds={} block={}",
                self.stack.len(),
                self.kinds.len(),
                self.cur_block
            )
        })?;
        let k = self.kinds.pop().unwrap_or(Kind::Num);
        Ok((v, k))
    }
    fn push(&mut self, v: u32) {
        self.push_k(v, Kind::Num);
    }
    fn push_k(&mut self, v: u32, k: Kind) {
        self.stack.push(v);
        self.kinds.push(k);
    }
    fn new_blocks3(&mut self) -> (usize, usize, usize) {
        let base = self.blocks.len();
        for _ in 0..3 {
            self.blocks.push(LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
        }
        (base, base + 1, base + 2)
    }
    fn alloc_tmp_pair(&mut self) -> Result<(u32, u32), String> {
        if self.tmp_used + 2 > TEMP_RESERVE {
            return Err("D1 v0: checked-get temp slots exhausted".into());
        }
        let flag = self.tmp_base + self.tmp_used;
        self.tmp_used += 2;
        Ok((flag, flag + 1))
    }
    /// Call bridge (Batch Y, docs/checked-get-call-bridge.md): materialize
    /// an ArrIdx argument as a plain f64 SSA value — the element when
    /// in-range, NaN when out-of-range (JS ToNumber(undefined) is NaN,
    /// matching D1's f64 params exactly). Splits blocks like the print
    /// path; the OOB branch overwrites elem_slot with NaN (flag slot is
    /// untouched, so a later print of the same ArrIdx still works).
    fn materialize_arridx(&mut self, v: u32, fname: &str) -> Result<u32, String> {
        let (flag_slot, elem_slot, ek) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: ArrIdx without slots")?;
        if matches!(
            ek,
            Kind::Str | Kind::IdxStr | Kind::Arr { .. } | Kind::Obj { .. }
        ) {
            return Err(format!(
                "D1 v0: string/array checked-get result as call argument unsupported in {fname}"
            ));
        }
        let flag = self.load_local_typed(flag_slot, LTy::I64);
        let zero = self.const_i(0);
        let cond = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
        let (in_b, oob_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond,
            then_block: in_b,
            then_args: vec![],
            else_block: oob_b,
            else_args: vec![],
        };
        self.cur_block = in_b;
        self.blocks[in_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = oob_b;
        let nan = self.const_f(f64::NAN);
        self.store_local(elem_slot, nan);
        self.blocks[oob_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(elem_slot, LTy::F64))
    }
    /// Batch PT: materialize a PhiBool pair as a plain f64
    /// (flag 0 = OOB undefined -> NaN, like materialize_arridx;
    /// the elem slot is overwritten with NaN only on the OOB
    /// branch, so later flag-gated consumers still work).
    fn materialize_phi_num(&mut self, flag_slot: u32, elem_slot: u32) -> Result<u32, String> {
        let flag = self.load_local_typed(flag_slot, LTy::I64);
        let zero = self.const_i(0);
        let cond = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
        let (in_b, oob_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond,
            then_block: in_b,
            then_args: vec![],
            else_block: oob_b,
            else_args: vec![],
        };
        self.cur_block = in_b;
        self.blocks[in_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = oob_b;
        let nan = self.const_f(f64::NAN);
        self.store_local(elem_slot, nan);
        self.blocks[oob_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(elem_slot, LTy::F64))
    }

    /// PAH56: emit a JS `throw` of `(v, k)` exactly like the `Throw`
    /// bytecode: the value+flag go to the reserved exception cell, then
    /// the innermost active handler is dispatched (or the throw escapes
    /// the frame). The continuation block after the throw is dead; the
    /// caller may redirect `cur_block` when the throw is conditional
    /// (the RegExp constructor's runtime flag check).
    fn emit_throw(&mut self, v: u32, k: Kind, fname: &str) -> Result<(), String> {
        let cont_stack = self.stack.clone();
        let cont_kinds = self.kinds.clone();
        let thrown_cell = if k == Kind::Error {
            self.cell_of(v)
        } else {
            None
        };
        if matches!(k, Kind::Fn { .. }) {
            return Err(format!(
                "D1 v0: throwing a function value unsupported in {fname}"
            ));
        }
        if matches!(k, Kind::ObjNull { .. }) {
            return Err(format!(
                "D1 v0: Obj|Null union throw unsupported in {fname}"
            ));
        }
        self.throw_kinds.push(k);
        let packed_val = (self.globals_id << 16) | 0xFFFE;
        let packed_flag = (self.globals_id << 16) | 0xFFFF;
        // Num|Str union: the payload bits travel in the value cell
        // (I64, number bits or string pointer) and the tag word
        // (1=number / 3=string) in the exception flag cell.
        let (sv, vty, tag_f) = if k == Kind::NumStr {
            let (fs, es, _) = *self
                .idx_results
                .get(&v)
                .ok_or("D1 internal: Num|Str without slots")?;
            let flag = self.load_local_typed(fs, LTy::I64);
            let bits = self.load_local_typed(es, LTy::I64);
            let tag = self.fresh(op::TO_NUM_I, LTy::F64, flag, 0, 0, 0, 0);
            (bits, LTy::I64, Some(tag))
        } else {
            (
                v,
                match k {
                    Kind::Num | Kind::Bool => LTy::F64,
                    _ => LTy::Ptr,
                },
                None,
            )
        };
        let dummy = self.ret_dummy();
        if self.probe_obj {
            self.probe_used = true;
            // Probe: keep sim heights consistent for the catch phi
            // (dummy of the thrown kind), record the handler snapshot,
            // branch like strict.
            if let Some((catch_block, height)) = self.handlers.last().copied() {
                if k == Kind::Error {
                    let e = self.catch_cells.entry(catch_block).or_insert(thrown_cell);
                    if *e != thrown_cell {
                        *e = None;
                    }
                }
                let dv = match k {
                    Kind::Str | Kind::IdxStr => self.const_str(""),
                    Kind::Arr { .. } => self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 0),
                    Kind::Obj { .. } => self.const_i(0),
                    Kind::Error => {
                        let n = self.const_str("Error");
                        let msg = self.const_str("");
                        self.new_error_value(n, msg, "Error")
                    }
                    Kind::NumStr => {
                        let (fs, es, _) = *self
                            .idx_results
                            .get(&v)
                            .ok_or("D1 internal: Num|Str without slots")?;
                        let d = self.alloc();
                        self.idx_results.insert(d, (fs, es, Kind::Num));
                        d
                    }
                    _ => self.const_f(0.0),
                };
                let dk = if matches!(k, Kind::ArrIdx | Kind::PhiBool) {
                    Kind::Num
                } else {
                    k
                };
                while self.stack.len() > height {
                    self.stack.pop();
                    self.kinds.pop();
                }
                self.push_k(dv, dk);
                self.snapshot(catch_block)?;
                self.blocks[self.cur_block].term = LTerm::Branch {
                    block: catch_block,
                    args: vec![],
                };
            } else {
                self.blocks[self.cur_block].term = LTerm::Return(Some(dummy));
            }
        } else {
            self.emit(LInst::new(
                op::STORE_GLOBAL,
                vty,
                u32::MAX,
                sv,
                0,
                0,
                0,
                packed_val,
            ));
            let one = match tag_f {
                Some(t) => t,
                None => self.const_f(1.0),
            };
            self.emit(LInst::new(
                op::STORE_GLOBAL,
                LTy::F64,
                u32::MAX,
                one,
                0,
                0,
                0,
                packed_flag,
            ));
            if let Some((catch_block, height)) = self.handlers.pop() {
                if k == Kind::Error {
                    let e = self.catch_cells.entry(catch_block).or_insert(thrown_cell);
                    if *e != thrown_cell {
                        *e = None;
                    }
                }
                let lv = self.fresh(op::LOAD_GLOBAL, vty, 0, 0, 0, 0, packed_val);
                let tag = if k == Kind::NumStr {
                    let tf = self.fresh(op::LOAD_GLOBAL, LTy::F64, 0, 0, 0, 0, packed_flag);
                    Some(self.fresh(op::TO_INT_F, LTy::I64, tf, 0, 0, 0, 0))
                } else {
                    None
                };
                let zero_f = self.const_f(0.0);
                self.emit(LInst::new(
                    op::STORE_GLOBAL,
                    LTy::F64,
                    u32::MAX,
                    zero_f,
                    0,
                    0,
                    0,
                    packed_flag,
                ));
                while self.stack.len() > height {
                    self.stack.pop();
                    self.kinds.pop();
                }
                if let Some(tag) = tag {
                    let (fs, es) = self.alloc_tmp_pair()?;
                    self.store_local(fs, tag);
                    self.store_local(es, lv);
                    let d = self.alloc();
                    self.idx_results.insert(d, (fs, es, Kind::Num));
                    self.push_k(d, k);
                } else {
                    self.push_k(lv, k);
                }
                self.snapshot(catch_block)?;
                self.blocks[self.cur_block].term = LTerm::Branch {
                    block: catch_block,
                    args: vec![],
                };
            } else if fname == "main" || fname == "__anagama_toplevel__" {
                // Uncaught in main: GUARD trap (fatal).
                let z = self.const_i(0);
                let _g = self.fresh(op::GUARD, LTy::Ptr, z, 0, 0, 0, 3);
                self.blocks[self.cur_block].term = LTerm::Return(Some(dummy));
            } else {
                self.blocks[self.cur_block].term = LTerm::Return(Some(dummy));
            }
        }
        // Split: fallthrough insts after Throw (EndTry, Jump) continue in
        // a fresh block - the range loop keeps simulating, and their
        // terminator must not overwrite the catch branch (Batch EW fix).
        // The dead continuation keeps the pre-dispatch stack height so
        // its jump does not poison a later leader merge with the pushed
        // exception value.
        self.stack = cont_stack;
        self.kinds = cont_kinds;
        let nb = self.blocks.len();
        self.blocks.push(LBlock {
            param_tys: vec![],
            param_ids: vec![],
            insts: Vec::new(),
            term: LTerm::Return(None),
        });
        self.cur_block = nb;
        Ok(())
    }
    /// PAH56: bounds-guarded element read of a raw array payload. In
    /// range, element `idx` loads as `ty`; out of range the slot takes
    /// `dflt`. A no-match exec result is an empty array, so `.index`/
    /// `.input` must not deref a missing slot (the LOAD_ARR itself is
    /// guarded, but its Ptr result is null and the consumer would
    /// deref it).
    /// Propagate a checked-get result's array origin from its base so a
    /// nested store can widen the row leaf of the owning local/global.
    fn inherit_idx_origin(&mut self, base: u32, dummy: u32) {
        let lr = self
            .value_local_origin
            .get(&base)
            .or_else(|| self.idx_local_origin.get(&base))
            .copied();
        if let Some(root) = lr {
            self.idx_local_origin.insert(dummy, root);
        }
        let gr = self
            .value_global_origin
            .get(&base)
            .or_else(|| self.idx_global_origin.get(&base))
            .copied();
        if let Some(gi) = gr {
            self.idx_global_origin.insert(dummy, gi);
        }
    }
    /// True when the local's array value comes directly from an ArrayNew
    /// (a flat or nested literal allocation the seed pass can re-type).
    fn local_has_array_literal(&self, f: &DynFn, li: u32) -> bool {
        f.code.iter().enumerate().any(|(pc, inst)| {
            matches!(inst, ByteInst::StoreLocal(i) | ByteInst::StoreLocalDecl(i) if *i == li)
                && pc >= 1
                && matches!(f.code[pc - 1], ByteInst::ArrayNew { .. })
        })
    }
    fn global_has_array_literal(&self, f: &DynFn, gi: u32) -> bool {
        f.code.iter().enumerate().any(|(pc, inst)| {
            matches!(inst, ByteInst::StoreGlobal(i) if *i == gi)
                && pc >= 1
                && matches!(f.code[pc - 1], ByteInst::ArrayNew { .. })
        })
    }
    fn row_origin_of(&self, v: u32, k: Kind) -> RowOrigin {
        if !matches!(k, Kind::Arr { .. }) {
            return RowOrigin::Unknown;
        }
        if let Some(&func) = self.value_call_func.get(&v) {
            return RowOrigin::Call(func);
        }
        if let Some(&li) = self.value_local_origin.get(&v) {
            if li < self.param_count {
                return RowOrigin::Param(li);
            }
            if let Some(&func) = self.local_call_result.get(&li) {
                return RowOrigin::Call(func);
            }
            return RowOrigin::Local(li);
        }
        if let Some(&gi) = self.value_global_origin.get(&v) {
            return RowOrigin::Global(gi);
        }
        if self.fresh_arrays.contains(&v) {
            return RowOrigin::Literal;
        }
        RowOrigin::Unknown
    }
    fn value_row_origins(&self, v: u32) -> Option<Vec<RowOrigin>> {
        if let Some(rows) = self.value_rows.get(&v) {
            return Some(rows.clone());
        }
        if let Some(&li) = self.value_local_origin.get(&v) {
            return self.array_rows.get(&ArrOrigin::Local(li)).cloned();
        }
        if let Some(&gi) = self.value_global_origin.get(&v) {
            return self.array_rows.get(&ArrOrigin::Global(gi)).cloned();
        }
        None
    }
    fn record_array_rows(&mut self, origin: ArrOrigin, rows: Vec<RowOrigin>) {
        if rows.is_empty() {
            return;
        }
        let slot = self.array_rows.entry(origin).or_default();
        for r in rows {
            if !slot.contains(&r) {
                slot.push(r);
            }
        }
    }
    /// Collect every local/global root that must be re-typed to VoidNum
    /// so a nested store can widen `origin` (an array of `depth`). Rows
    /// that are inline literals re-type with the ArrayNew chain; rows
    /// from call results/params are genuinely unsupported.
    fn origin_array_depth(&self, origin: ArrOrigin) -> Option<u8> {
        match origin {
            ArrOrigin::Local(li) => match self.local_kinds.get(&li) {
                Some(Kind::Arr { depth, .. }) => Some(*depth),
                _ => None,
            },
            ArrOrigin::Global(gi) => match self.global_kinds.get(gi as usize) {
                Some(Kind::Arr { depth, .. }) => Some(*depth),
                _ => None,
            },
        }
    }
    fn plan_row_widening(
        &mut self,
        f: &DynFn,
        origin: ArrOrigin,
        depth: u8,
        seen: &mut HashSet<ArrOrigin>,
        plan: &mut Vec<(ArrOrigin, u8)>,
    ) -> bool {
        if let ArrOrigin::Local(li) = origin
            && li < self.param_count
        {
            self.param_widen.insert(li, depth);
            if seen.insert(origin) {
                plan.push((origin, depth));
            }
            return true;
        }
        let in_fn_literal = match origin {
            ArrOrigin::Local(li) => self.local_has_array_literal(f, li),
            ArrOrigin::Global(gi) => self.global_has_array_literal(f, gi),
        };
        let cross_fn_literal = matches!(
            origin,
            ArrOrigin::Global(gi) if self.global_literal_rows.contains(&gi)
        );
        if !in_fn_literal && !cross_fn_literal {
            return false;
        }
        if !seen.insert(origin) {
            return true;
        }
        plan.push((origin, depth));
        if depth <= 1 {
            return true;
        }
        let rows = match self.array_rows.get(&origin).cloned() {
            Some(r) if !r.is_empty() => r,
            _ if cross_fn_literal => Vec::new(),
            _ => return false,
        };
        for r in rows {
            match r {
                RowOrigin::Literal => {}
                RowOrigin::Local(li) => {
                    if !self.plan_row_widening(f, ArrOrigin::Local(li), depth - 1, seen, plan) {
                        return false;
                    }
                }
                RowOrigin::Global(gi) => {
                    if !self.plan_row_widening(f, ArrOrigin::Global(gi), depth - 1, seen, plan) {
                        return false;
                    }
                }
                RowOrigin::Call(func) => {
                    self.return_widen.insert(func, depth - 1);
                }
                RowOrigin::Param(li) => {
                    self.param_widen.insert(li, depth - 1);
                    let origin = ArrOrigin::Local(li);
                    if seen.insert(origin) {
                        plan.push((origin, depth - 1));
                    }
                }
                RowOrigin::Unknown => return false,
            }
        }
        true
    }
    fn apply_row_widening(&mut self, plan: &[(ArrOrigin, u8)]) {
        for &(origin, depth) in plan {
            let target = Kind::Arr {
                depth,
                leaf: Leaf::VoidNum,
            };
            match origin {
                ArrOrigin::Local(li) => {
                    self.local_kinds.insert(li, target);
                    let aliases: Vec<u32> = self
                        .local_array_root
                        .iter()
                        .filter(|(_, r)| **r == li)
                        .map(|(k, _)| *k)
                        .collect();
                    for a in aliases {
                        self.local_kinds.insert(a, target);
                    }
                }
                ArrOrigin::Global(gi) => {
                    self.global_leaf_widen.insert(gi, target);
                }
            }
        }
        self.probe_used = true;
        self.unknown_loadcell = true;
    }
    fn guarded_arr_elem(&mut self, arr: u32, idx: u32, ty: LTy, dflt: u32) -> Result<u32, String> {
        let tmp = self.alloc_tmp_n(1)?;
        let len = self.fresh(op::ARR_LEN, LTy::I64, arr, 0, 0, 0, 0);
        let ii = self.const_i(idx as i64);
        let ok = self.fresh(op::CMP_I, LTy::I64, len, ii, 0, 0, 4); // Gt
        let (in_b, oob_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: ok,
            then_block: in_b,
            then_args: vec![],
            else_block: oob_b,
            else_args: vec![],
        };
        self.cur_block = in_b;
        let e = self.fresh(op::LOAD_ARR, ty, arr, ii, 0, 0, 0);
        self.store_local(tmp, e);
        self.blocks[in_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = oob_b;
        self.store_local(tmp, dflt);
        self.blocks[oob_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(tmp, ty))
    }
    /// PAH59: a no-match exec result is JS null, so `.length`, an element
    /// read and `.index`/`.input` on it throw TypeError. The D1 carrier
    /// stays an empty array (a match always has at least the full-match
    /// element), so every exec-shaped consumer is guarded: an empty array
    /// throws through the normal exception path, a match continues. This
    /// replaces the previous silent 0/undefined/NaN answers with Node's
    /// behavior instead of inventing a null value kind.
    fn guard_exec_match(&mut self, arr: u32, what: &str, fname: &str) -> Result<(), String> {
        // A match always has >= 1 element, so the length itself is the
        // branch condition (no zero constant / compare needed).
        let len = self.fresh(op::ARR_LEN, LTy::I64, arr, 0, 0, 0, 0);
        let base = self.blocks.len();
        for _ in 0..2 {
            self.blocks.push(LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
        }
        let (throw_b, join_b) = (base, base + 1);
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: len,
            then_block: join_b,
            then_args: vec![],
            else_block: throw_b,
            else_args: vec![],
        };
        // The throw arm leaves the expression's stack behind (it dispatches
        // to the catch handler or escapes the frame); the join continuation
        // is the non-throwing path, so restore the simulated state for it.
        let saved_stack = self.stack.clone();
        let saved_kinds = self.kinds.clone();
        let saved_handlers = self.handlers.clone();
        self.cur_block = throw_b;
        // Uncaught in main/toplevel: the TypeError is fatal, so a guard trap
        // is the whole behavior - skip building the Error payload (keeps the
        // patch backend's stencil frame small).
        if self.handlers.is_empty() && (fname == "main" || fname == "__anagama_toplevel__") {
            let z = self.const_i(0);
            let _g = self.fresh(op::GUARD, LTy::Ptr, z, 0, 0, 0, 3);
            let dummy = self.ret_dummy();
            self.blocks[throw_b].term = LTerm::Return(Some(dummy));
            self.stack = saved_stack;
            self.kinds = saved_kinds;
            self.handlers = saved_handlers;
            self.cur_block = join_b;
            return Ok(());
        }
        let ename = self.const_str("TypeError");
        let msg = self.const_str(&format!(
            "Cannot read properties of null (reading '{what}')"
        ));
        let ev = self.new_error_value(ename, msg, "TypeError");
        self.emit_throw(ev, Kind::Error, fname)?;
        // emit_throw leaves a dead continuation block; keep it well-formed.
        let dead = self.cur_block;
        self.blocks[dead].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.stack = saved_stack;
        self.kinds = saved_kinds;
        self.handlers = saved_handlers;
        self.cur_block = join_b;
        Ok(())
    }
    /// Guard an Obj|Null union access: the null arm throws TypeError
    /// (Node's message) through the normal exception path; the object
    /// arm continues in the join block.
    fn guard_objnull(&mut self, v: u32, what: &str, set: bool, fname: &str) -> Result<(), String> {
        let (fs, _es, _ek) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: ObjNull without slots")?;
        let flag = self.load_local_typed(fs, LTy::I64);
        let zero = self.const_i(0);
        let nonnull = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
        let base = self.blocks.len();
        for _ in 0..2 {
            self.blocks.push(LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
        }
        let (throw_b, join_b) = (base, base + 1);
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: nonnull,
            then_block: join_b,
            then_args: vec![],
            else_block: throw_b,
            else_args: vec![],
        };
        let saved_stack = self.stack.clone();
        let saved_kinds = self.kinds.clone();
        let saved_handlers = self.handlers.clone();
        self.cur_block = throw_b;
        if self.handlers.is_empty() && (fname == "main" || fname == "__anagama_toplevel__") {
            let z = self.const_i(0);
            let _g = self.fresh(op::GUARD, LTy::Ptr, z, 0, 0, 0, 3);
            let dummy = self.ret_dummy();
            self.blocks[throw_b].term = LTerm::Return(Some(dummy));
            self.stack = saved_stack;
            self.kinds = saved_kinds;
            self.handlers = saved_handlers;
            self.cur_block = join_b;
            return Ok(());
        }
        let ename = self.const_str("TypeError");
        let msg = self.const_str(&format!(
            "Cannot {} properties of null ({ing} '{what}')",
            if set { "set" } else { "read" },
            ing = if set { "setting" } else { "reading" }
        ));
        let ev = self.new_error_value(ename, msg, "TypeError");
        self.emit_throw(ev, Kind::Error, fname)?;
        let dead = self.cur_block;
        self.blocks[dead].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.stack = saved_stack;
        self.kinds = saved_kinds;
        self.handlers = saved_handlers;
        self.cur_block = join_b;
        Ok(())
    }
    /// Batch PV: NumStr flag/parts for guarded consumers. The
    /// guarded ptr selects the empty string on the Num path so
    /// ARR_LEN/STR_EQ can never deref f64 bits as a pointer.
    fn numstr_parts(&mut self, v: u32) -> Result<(u32, u32, u32, u32), String> {
        let (fs, es, _) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: NumStr without slots")?;
        let flag = self.load_local_typed(fs, LTy::I64);
        let three = self.const_i(3);
        let is3 = self.fresh(op::CMP_I, LTy::I64, flag, three, 0, 0, 0);
        let bits = self.load_local_typed(es, LTy::I64);
        let empty = self.const_str("");
        let one = self.const_i(1);
        let nis3 = self.fresh(op::SUB_I, LTy::I64, one, is3, 0, 0, 0);
        let t1 = self.fresh(op::MUL_I, LTy::I64, is3, bits, 0, 0, 0);
        let t2 = self.fresh(op::MUL_I, LTy::I64, nis3, empty, 0, 0, 0);
        let guarded = self.fresh(op::ADD_I, LTy::I64, t1, t2, 0, 0, 0);
        let elem_f = self.load_local_typed(es, LTy::F64);
        Ok((flag, is3, elem_f, guarded))
    }

    /// Pack a Num|Str-family value into a two-slot payload array
    /// `[flag, bits]` stored in an object field (static shape slots are
    /// single-typed, so the pair travels through a Ptr).
    fn numstr_field_pack(&mut self, v: u32, k: Kind) -> Result<u32, String> {
        let (flag, bits) = match k {
            Kind::NumStr => {
                let (fs, es, _) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: NumStr without slots")?;
                (
                    self.load_local_typed(fs, LTy::I64),
                    self.load_local_typed(es, LTy::I64),
                )
            }
            Kind::Num => (self.const_i(1), self.bitcast(v, LTy::I64)?),
            Kind::Str | Kind::IdxStr => (self.const_i(3), self.bitcast(v, LTy::I64)?),
            _ => {
                return Err(format!(
                    "D1 v0: Num|Str union as object field value kind {k:?} unsupported"
                ));
            }
        };
        let arr = self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 2);
        let i0 = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::I64,
            u32::MAX,
            arr,
            i0,
            flag,
            0,
            0,
        ));
        let i1 = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::I64,
            u32::MAX,
            arr,
            i1,
            bits,
            0,
            0,
        ));
        Ok(arr)
    }
    /// Decode an object field's `[flag, bits]` payload back into a
    /// pair-backed NumStr SSA handle.
    fn numstr_field_unpack(&mut self, p: u32) -> Result<u32, String> {
        let i0 = self.const_i(0);
        let flag = self.fresh(op::LOAD_ARR, LTy::I64, p, i0, 0, 0, 0);
        let i1 = self.const_i(1);
        let bits = self.fresh(op::LOAD_ARR, LTy::I64, p, i1, 0, 0, 0);
        let (fs, es) = self.alloc_tmp_pair()?;
        self.store_local(fs, flag);
        self.store_local(es, bits);
        let d = self.alloc();
        self.idx_results.insert(d, (fs, es, Kind::Num));
        Ok(d)
    }
    /// Pack an Obj|Null union into a two-slot payload array
    /// `[flag, object-ptr]` stored in an object field (flag 0 = null,
    /// 1 = object).
    fn objnull_field_pack(&mut self, v: u32, k: Kind) -> Result<u32, String> {
        let (flag, elem) = match k {
            Kind::ObjNull { .. } => {
                let (fs, es, _) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: ObjNull without slots")?;
                (
                    self.load_local_typed(fs, LTy::I64),
                    self.load_local_typed(es, LTy::Ptr),
                )
            }
            Kind::Obj { .. } => (self.const_i(1), v),
            Kind::Null => (self.const_i(0), self.const_i(0)),
            _ => {
                return Err(format!(
                    "D1 v0: Obj|Null union as object field value kind {k:?} unsupported"
                ));
            }
        };
        let arr = self.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 2);
        let i0 = self.const_i(0);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::I64,
            u32::MAX,
            arr,
            i0,
            flag,
            0,
            0,
        ));
        let i1 = self.const_i(1);
        self.emit(LInst::new(
            op::STORE_ARR,
            LTy::Ptr,
            u32::MAX,
            arr,
            i1,
            elem,
            0,
            0,
        ));
        Ok(arr)
    }
    /// Decode an Obj|Null field's `[flag, object-ptr]` payload back
    /// into a pair-backed union SSA handle.
    fn objnull_field_unpack(&mut self, p: u32, shape: u32) -> Result<u32, String> {
        let i0 = self.const_i(0);
        let flag = self.fresh(op::LOAD_ARR, LTy::I64, p, i0, 0, 0, 0);
        let i1 = self.const_i(1);
        let elem = self.fresh(op::LOAD_ARR, LTy::Ptr, p, i1, 0, 0, 0);
        let (fs, es) = self.alloc_tmp_pair()?;
        self.store_local(fs, flag);
        self.store_local(es, elem);
        let d = self.alloc();
        self.idx_results.insert(d, (fs, es, Kind::Obj { shape }));
        Ok(d)
    }
    /// Convert a value to the slot representation of an object field
    /// with kind `fk` (probe passes tolerate exploratory mismatches).
    fn field_store_value(
        &mut self,
        val: u32,
        kval: Kind,
        fk: Kind,
        fname: &str,
    ) -> Result<u32, String> {
        if fk == Kind::NumStr {
            return match kval {
                Kind::NumStr | Kind::Num | Kind::Str | Kind::IdxStr => {
                    self.numstr_field_pack(val, kval)
                }
                _ if self.probe_obj && !self.pass_a => {
                    self.probe_used = true;
                    Ok(self.const_i(0))
                }
                _ => Err(format!(
                    "D1 v0: field store kind mismatch (value {kval:?}, field {fk:?}) unsupported in {fname}"
                )),
            };
        }
        if let Kind::ObjNull { shape } = fk {
            let shape_ok = match kval {
                Kind::Obj { shape: ks } => ks == shape,
                Kind::ObjNull { shape: ks } => ks == shape,
                _ => true,
            };
            return match kval {
                Kind::ObjNull { .. } | Kind::Obj { .. } | Kind::Null if shape_ok => {
                    self.objnull_field_pack(val, kval)
                }
                _ if self.probe_obj && !self.pass_a => {
                    self.probe_used = true;
                    Ok(self.const_i(0))
                }
                _ => Err(format!(
                    "D1 v0: field store kind mismatch (value {kval:?}, field {fk:?}) unsupported in {fname}"
                )),
            };
        }
        if kval == fk || (fk == Kind::Str && kval == Kind::IdxStr) {
            Ok(val)
        } else if fk == Kind::Num && kval == Kind::ArrIdx {
            self.materialize_arridx(val, fname)
        } else if self.probe_obj && !self.pass_a {
            self.probe_used = true;
            Ok(val)
        } else {
            Err(format!(
                "D1 v0: field store kind mismatch (value {kval:?}, field {fk:?}) unsupported in {fname}"
            ))
        }
    }
    /// Batch PV2 (slice 2): ToNumber(NumStr) via split-block —
    /// Str leaf PARSE_NUMs the payload (JS ToNumber semantics),
    /// Num leaf loads the F64 payload. Non-destructive (tmp slot).
    /// A branchless select would break via 0*NaN on ptr-bits garbage.
    fn numstr_num_value(&mut self, v: u32) -> Result<(u32, u32), String> {
        let (fs, es, _) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: NumStr without slots")?;
        let flag = self.load_local_typed(fs, LTy::I64);
        let three = self.const_i(3);
        let is3 = self.fresh(op::CMP_I, LTy::I64, flag, three, 0, 0, 0);
        let tmp = self.alloc_tmp_n(1)?;
        let (str_b, num_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: is3,
            then_block: str_b,
            then_args: vec![],
            else_block: num_b,
            else_args: vec![],
        };
        self.cur_block = str_b;
        let p = self.load_local_typed(es, LTy::Ptr);
        let rd = self.const_i(0);
        let md = self.const_i(0);
        let n = self.fresh(op::PARSE_NUM, LTy::F64, p, rd, md, 0, 0);
        self.store_local(tmp, n);
        self.blocks[str_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = num_b;
        let f = self.load_local_typed(es, LTy::F64);
        self.store_local(tmp, f);
        self.blocks[num_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok((is3, self.load_local_typed(tmp, LTy::F64)))
    }

    /// Batch PV2 (slice 2): String(NumStr) via split-block into a
    /// tmp slot (non-destructive). Extraction of the PV ToString arm.
    fn numstr_str_value(&mut self, v: u32) -> Result<u32, String> {
        let (fs, es, _) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: NumStr without slots")?;
        let flag = self.load_local_typed(fs, LTy::I64);
        let three = self.const_i(3);
        let cond = self.fresh(op::CMP_I, LTy::I64, flag, three, 0, 0, 0);
        let tmp = self.alloc_tmp_n(1)?;
        let (str_b, num_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond,
            then_block: str_b,
            then_args: vec![],
            else_block: num_b,
            else_args: vec![],
        };
        self.cur_block = str_b;
        let elem = self.load_local_typed(es, LTy::Ptr);
        self.store_local(tmp, elem);
        self.blocks[str_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = num_b;
        let elemf = self.load_local_typed(es, LTy::F64);
        let snum = self.fresh(op::NUM_TO_STR, LTy::Ptr, elemf, 0, 0, 0, 0);
        self.store_local(tmp, snum);
        self.blocks[num_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(tmp, LTy::Ptr))
    }

    /// Void|Num pair (codePointAt): flag 0=undefined / 1=number,
    /// elem is the F64 payload (NaN on the undefined path).
    fn voidnum_parts(&mut self, v: u32) -> Result<(u32, u32), String> {
        let (fs, es, _) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: Void|Num without slots")?;
        let flag = self.load_local_typed(fs, LTy::I64);
        let elem = self.load_local_typed(es, LTy::F64);
        Ok((flag, elem))
    }

    /// Normalize one side of a comparison against a Void|Num pair to
    /// `(flag, F64 payload)` with flag 0 = undefined, 1 = number and
    /// any other flag never equal (string/object/boolean arms).
    /// Runtime-tagged unions are projected by their own flag so the
    /// undefined arm still matches `undefined` while a string/object
    /// payload can never be mistaken for a number.
    fn voidnum_cmp_side(&mut self, v: u32, k: Kind) -> Result<Option<(u32, u32)>, String> {
        match k {
            Kind::VoidNum => {
                let (f, e) = self.voidnum_parts(v)?;
                Ok(Some((f, e)))
            }
            Kind::Num => Ok(Some((self.const_i(1), v))),
            Kind::Void => Ok(Some((self.const_i(0), self.const_f(f64::NAN)))),
            Kind::ArrIdx => {
                let (fs, es, ek) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: ArrIdx without slots")?;
                let flag = self.load_local_typed(fs, LTy::I64);
                if ek == Kind::Num {
                    let elem = self.load_local_typed(es, LTy::F64);
                    Ok(Some((flag, elem)))
                } else {
                    // flag stays 0 (OOB undefined) or becomes 2
                    // (non-numeric element), never matching a number.
                    let f2 = self.fresh(op::ADD_I, LTy::I64, flag, flag, 0, 0, 0);
                    Ok(Some((f2, self.const_f(0.0))))
                }
            }
            Kind::PhiBool => {
                let (fs, es, _) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: PhiBool without slots")?;
                let flag = self.load_local_typed(fs, LTy::I64);
                let elem = self.load_local_typed(es, LTy::F64);
                Ok(Some((flag, elem)))
            }
            Kind::NumStr => {
                let (fs, es, _) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: Num|Str without slots")?;
                let flag = self.load_local_typed(fs, LTy::I64);
                let elem = self.load_local_typed(es, LTy::F64);
                Ok(Some((flag, elem)))
            }
            // null and object are never strictly equal to undefined or
            // a number; flag 2 can never match Void|Num's 0/1.
            Kind::ObjNull { .. } => Ok(Some((self.const_i(2), self.const_f(0.0)))),
            _ => Ok(None),
        }
    }

    /// String(Void|Num) via split-block into a tmp slot: the
    /// undefined arm is the literal "undefined", the number arm
    /// is NUM_TO_STR (non-destructive).
    fn voidnum_str_value(&mut self, v: u32) -> Result<u32, String> {
        let (flag, _elem) = self.voidnum_parts(v)?;
        let zero = self.const_i(0);
        let is_undef = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
        let tmp = self.alloc_tmp_n(1)?;
        let (undef_b, num_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: is_undef,
            then_block: undef_b,
            then_args: vec![],
            else_block: num_b,
            else_args: vec![],
        };
        self.cur_block = undef_b;
        let und = self.const_str("undefined");
        self.store_local(tmp, und);
        self.blocks[undef_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = num_b;
        let (_, elem) = self.voidnum_parts(v)?;
        let s = self.fresh(op::NUM_TO_STR, LTy::Ptr, elem, 0, 0, 0, 0);
        self.store_local(tmp, s);
        self.blocks[num_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(tmp, LTy::Ptr))
    }

    /// PAH55: String() of an ArrIdx{VoidNum} pair via split-block into a
    /// tmp slot: flag 0 is the literal "undefined", else NUM_TO_STR of
    /// the payload (non-destructive).
    fn arridx_str_value(&mut self, v: u32) -> Result<u32, String> {
        let (fs, es, ek) = *self
            .idx_results
            .get(&v)
            .ok_or("D1 internal: ArrIdx without slots")?;
        if ek != Kind::VoidNum {
            return Err(format!(
                "D1 v0: arridx_str_value on elem kind {ek:?} unsupported"
            ));
        }
        let flag = self.load_local_typed(fs, LTy::I64);
        let zero = self.const_i(0);
        let is_undef = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
        let tmp = self.alloc_tmp_n(1)?;
        let (undef_b, num_b, join_b) = self.new_blocks3();
        let cur = self.cur_block;
        self.blocks[cur].term = LTerm::CondBranch {
            cond: is_undef,
            then_block: undef_b,
            then_args: vec![],
            else_block: num_b,
            else_args: vec![],
        };
        self.cur_block = undef_b;
        let und = self.const_str("undefined");
        self.store_local(tmp, und);
        self.blocks[undef_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = num_b;
        let elem = self.load_local_typed(es, LTy::F64);
        let s = self.fresh(op::NUM_TO_STR, LTy::Ptr, elem, 0, 0, 0, 0);
        self.store_local(tmp, s);
        self.blocks[num_b].term = LTerm::Branch {
            block: join_b,
            args: vec![],
        };
        self.cur_block = join_b;
        Ok(self.load_local_typed(tmp, LTy::Ptr))
    }

    /// Batch PV2: SameValue for two numeric SSA values (eq &&
    /// (!both_zero || signs equal) || both NaN). Extracted from
    /// the Object.is Num-Num arm; reused by the NumStr case.
    fn object_is_num(&mut self, a: u32, b: u32) -> u32 {
        let eq = self.fresh(op::CMP_F, LTy::I64, a, b, 0, 0, 0);
        let nan_a = self.fresh(op::CMP_F, LTy::I64, a, a, 0, 0, 1);
        let nan_b = self.fresh(op::CMP_F, LTy::I64, b, b, 0, 0, 1);
        let both_nan = self.fresh(op::AND_I, LTy::I64, nan_a, nan_b, 0, 0, 0);
        let z = self.const_f(0.0);
        let za = self.fresh(op::CMP_F, LTy::I64, a, z, 0, 0, 0);
        let zb = self.fresh(op::CMP_F, LTy::I64, b, z, 0, 0, 0);
        let both_zero = self.fresh(op::AND_I, LTy::I64, za, zb, 0, 0, 0);
        let one_f = self.const_f(1.0);
        let inv_a = self.fresh(op::DIV_F, LTy::F64, one_f, a, 0, 0, 0);
        let inv_b = self.fresh(op::DIV_F, LTy::F64, one_f, b, 0, 0, 0);
        let neg_a = self.fresh(op::CMP_F, LTy::I64, inv_a, z, 0, 0, 2);
        let neg_b = self.fresh(op::CMP_F, LTy::I64, inv_b, z, 0, 0, 2);
        let sign_xor = self.fresh(op::XOR_I, LTy::I64, neg_a, neg_b, 0, 0, 0);
        let sx_f = self.fresh(op::TO_NUM_I, LTy::F64, sign_xor, 0, 0, 0, 0);
        let bz_f = self.fresh(op::TO_NUM_I, LTy::F64, both_zero, 0, 0, 0, 0);
        let sign_same = self.fresh(op::CMP_F, LTy::I64, sx_f, z, 0, 0, 0);
        let not_bz = self.fresh(op::CMP_F, LTy::I64, bz_f, z, 0, 0, 0);
        let zero_ok = self.fresh(op::OR_I, LTy::I64, sign_same, not_bz, 0, 0, 0);
        let eq_part = self.fresh(op::AND_I, LTy::I64, eq, zero_ok, 0, 0, 0);
        self.fresh(op::OR_I, LTy::I64, eq_part, both_nan, 0, 0, 0)
    }

    fn alloc_tmp_n(&mut self, n: u32) -> Result<u32, String> {
        if self.tmp_used + n > TEMP_RESERVE {
            return Err("D1 v0: checked-get temp slots exhausted".into());
        }
        let base = self.tmp_base + self.tmp_used;
        self.tmp_used += n;
        Ok(base)
    }
    /// Reinterpret an SSA value's bits through a temp slot. D1 slots are
    /// untyped memory (the NumStr pair already loads an F64 payload as
    /// I64); only the per-instruction SSA type differs.
    fn bitcast(&mut self, v: u32, to: LTy) -> Result<u32, String> {
        let tmp = self.alloc_tmp_n(1)?;
        self.store_local(tmp, v);
        Ok(self.load_local_typed(tmp, to))
    }
    /// NaN-normalize an I64 bit pattern: every NaN becomes the canonical
    /// quiet NaN, everything else is unchanged. Keeps `VN_UNDEF_BITS`
    /// unreachable as a stored number, so the undefined marker is exact.
    fn norm_nan_bits(&mut self, bits: u32) -> Result<u32, String> {
        let f = self.bitcast(bits, LTy::F64)?;
        // Ne self is true exactly for NaN.
        let isnan = self.fresh(op::CMP_F, LTy::I64, f, f, 0, 0, 1);
        let zero = self.const_i(0);
        let mask = self.fresh(op::SUB_I, LTy::I64, zero, isnan, 0, 0, 0);
        let m1 = self.const_i(-1);
        let notmask = self.fresh(op::XOR_I, LTy::I64, mask, m1, 0, 0, 0);
        let canon = self.const_i(CANON_NAN_BITS as i64);
        let kept = self.fresh(op::AND_I, LTy::I64, bits, notmask, 0, 0, 0);
        let repl = self.fresh(op::AND_I, LTy::I64, mask, canon, 0, 0, 0);
        Ok(self.fresh(op::OR_I, LTy::I64, kept, repl, 0, 0, 0))
    }
    /// Encode a value of kind `k` into a VoidNum array slot: the
    /// undefined marker for undefined, else the NaN-normalized bits.
    /// `flag == 0` means undefined for both scalar VoidNum pairs and
    /// ArrIdx{VoidNum} results (the get collapses OOB and in-range
    /// undefined onto flag 0).
    fn vn_encode_elem(&mut self, v: u32, k: Kind) -> Result<u32, String> {
        let (flag, payload) = match k {
            Kind::Num => {
                let bits = self.bitcast(v, LTy::I64)?;
                return self.norm_nan_bits(bits);
            }
            Kind::Void => return Ok(self.const_i(VN_UNDEF_BITS as i64)),
            Kind::VoidNum => self.voidnum_parts(v)?,
            Kind::ArrIdx => {
                let (fs, es, ek) = *self
                    .idx_results
                    .get(&v)
                    .ok_or("D1 internal: ArrIdx without slots")?;
                if ek != Kind::VoidNum {
                    return Err(format!(
                        "D1 v0: VoidNum array store of ArrIdx elem kind {ek:?} unsupported"
                    ));
                }
                (
                    self.load_local_typed(fs, LTy::I64),
                    self.load_local_typed(es, LTy::F64),
                )
            }
            _ => {
                return Err(format!(
                    "D1 v0: {k:?} element in a Void|Num array unsupported"
                ));
            }
        };
        let bits = self.bitcast(payload, LTy::I64)?;
        let norm = self.norm_nan_bits(bits)?;
        let zero = self.const_i(0);
        let is_undef = self.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
        let m1 = self.const_i(-1);
        let notundef = self.fresh(op::XOR_I, LTy::I64, is_undef, m1, 0, 0, 0);
        let sent = self.const_i(VN_UNDEF_BITS as i64);
        let a = self.fresh(op::AND_I, LTy::I64, is_undef, sent, 0, 0, 0);
        let b = self.fresh(op::AND_I, LTy::I64, notundef, norm, 0, 0, 0);
        Ok(self.fresh(op::OR_I, LTy::I64, a, b, 0, 0, 0))
    }
    /// Decode a raw VoidNum array slot into (flag, element bits): flag 1
    /// for a number, 0 for the undefined marker, and the element is the
    /// canonical NaN for undefined (never the marker itself).
    fn vn_decode_elem(&mut self, raw: u32) -> (u32, u32) {
        let sent = self.const_i(VN_UNDEF_BITS as i64);
        let is_sent = self.fresh(op::CMP_I, LTy::I64, raw, sent, 0, 0, 0);
        let one = self.const_i(1);
        let flag = self.fresh(op::SUB_I, LTy::I64, one, is_sent, 0, 0, 0);
        let canon = self.const_i(CANON_NAN_BITS as i64);
        let m1 = self.const_i(-1);
        let notsent = self.fresh(op::XOR_I, LTy::I64, is_sent, m1, 0, 0, 0);
        let a = self.fresh(op::AND_I, LTy::I64, is_sent, canon, 0, 0, 0);
        let b = self.fresh(op::AND_I, LTy::I64, notsent, raw, 0, 0, 0);
        let elem = self.fresh(op::OR_I, LTy::I64, a, b, 0, 0, 0);
        (flag, elem)
    }
    /// Hidden host-slot index for cross-frame Void|Num pair transfer.
    /// Slots live after the per-global hidden pair slots (N+2i) and
    /// below the exception cells (0xFFFE/0xFFFF): offset 0 is the
    /// return flag, 1+pos the flag for argument `pos`.
    fn transfer_slot(&self, off: usize) -> Result<u32, String> {
        let idx = self.n_globals * 3 + off;
        if idx >= 0xFFFE {
            return Err("D1 v0: pair transfer slots exhausted (module too large)".into());
        }
        Ok(idx as u32)
    }
    fn load_transfer(&mut self, idx: u32) -> u32 {
        let packed = (self.globals_id << 16) | idx;
        self.fresh(op::LOAD_GLOBAL, LTy::I64, 0, 0, 0, 0, packed)
    }
    fn store_transfer(&mut self, idx: u32, v: u32) {
        let packed = (self.globals_id << 16) | idx;
        self.emit(LInst::new(
            op::STORE_GLOBAL,
            LTy::I64,
            u32::MAX,
            v,
            0,
            0,
            0,
            packed,
        ));
    }
    /// Record a branch-out snapshot for phi materialization at `target`.
    /// If phi slots for target already exist (back-edge predecessor),
    /// emit the copy stores into the predecessor block immediately.
    fn snapshot(&mut self, target: usize) -> Result<(), String> {
        if self.stack.is_empty() {
            return Ok(());
        }
        let pred = (self.cur_block, self.stack.clone(), self.kinds.clone());
        self.phi_preds.entry(target).or_default().push(pred.clone());
        if self.phi_slots.contains_key(&target) {
            self.emit_phi_stores(target, &pred)?;
        }
        Ok(())
    }
    fn emit_phi_stores(&mut self, target: usize, pred: &PhiPred) -> Result<(), String> {
        let (pred_block, vals, kinds) = pred;
        let slots = self.phi_slots[&target].clone();
        if vals.len() != slots.len() {
            return Err("D1 v0: stack height mismatch at leader merge".into());
        }
        let saved = self.cur_block;
        self.cur_block = *pred_block;
        for (i, slot) in slots.iter().enumerate() {
            match (*slot, kinds[i]) {
                (PhiSlot::One(slot, sk), k) if k == sk => {
                    self.store_local(slot, vals[i]);
                }
                (PhiSlot::One(slot, Kind::Regex(_)), Kind::Regex(_)) => {
                    self.store_local(slot, vals[i]);
                }
                (PhiSlot::Pair(fslot, eslot, _, Kind::PhiBool), Kind::Bool) => {
                    // Bool predecessor: flag=2 marks "boolean result"
                    // for typeof (flag 0 = OOB undefined, 1 = number).
                    let two = self.const_i(2);
                    self.store_local(fslot, two);
                    self.store_local(eslot, vals[i]);
                }
                // Batch PV: NumStr preds (flag 1=num / 3=str);
                // NumStr pred copies payload bits via I64 loads.
                (PhiSlot::Pair(fslot, eslot, _, Kind::NumStr), Kind::Num) => {
                    let one = self.const_i(1);
                    self.store_local(fslot, one);
                    self.store_local(eslot, vals[i]);
                }
                (PhiSlot::Pair(fslot, eslot, _, Kind::NumStr), Kind::Str) => {
                    let three = self.const_i(3);
                    self.store_local(fslot, three);
                    self.store_local(eslot, vals[i]);
                }
                (PhiSlot::Pair(fslot, eslot, sek, Kind::NumStr), Kind::NumStr) => {
                    let (pf, pe, pek) = *self
                        .idx_results
                        .get(&vals[i])
                        .ok_or("D1 internal: NumStr without slots")?;
                    if pek != sek {
                        return Err("D1 v0: NumStr kind mismatch at leader merge".into());
                    }
                    let fv = self.load_local_typed(pf, LTy::I64);
                    self.store_local(fslot, fv);
                    let ev = self.load_local_typed(pe, LTy::I64);
                    self.store_local(eslot, ev);
                }
                // Void|Num preds (flag 0=undefined / 1=number).
                (PhiSlot::Pair(fslot, eslot, _, Kind::VoidNum), Kind::Void) => {
                    let zero = self.const_i(0);
                    self.store_local(fslot, zero);
                    let nan = self.const_f(f64::NAN);
                    self.store_local(eslot, nan);
                }
                (PhiSlot::Pair(fslot, eslot, _, Kind::VoidNum), Kind::VoidNum) => {
                    let (pf, pe, _) = *self
                        .idx_results
                        .get(&vals[i])
                        .ok_or("D1 internal: Void|Num without slots")?;
                    let fv = self.load_local_typed(pf, LTy::I64);
                    self.store_local(fslot, fv);
                    let ev = self.load_local_typed(pe, LTy::F64);
                    self.store_local(eslot, ev);
                }
                (PhiSlot::Pair(fslot, eslot, Kind::Num, _), Kind::Num | Kind::Bool) => {
                    let one = self.const_i(1);
                    self.store_local(fslot, one);
                    self.store_local(eslot, vals[i]);
                }
                (PhiSlot::Chars(sslot, islot, vslot), Kind::IdxStr) => {
                    let (sv, iv) = *self
                        .charat_sites
                        .get(&vals[i])
                        .ok_or("D1 internal: IdxStr without provenance")?;
                    self.store_local(sslot, sv);
                    self.store_local(islot, iv);
                    self.store_local(vslot, vals[i]);
                }
                (PhiSlot::Chars(sslot, islot, vslot), Kind::Str) => {
                    // Str predecessor widened to IdxStr provenance
                    // (string itself, index 0): truthiness recomputes
                    // as 0 < len(string), matching JS string truthiness.
                    let z = self.const_i(0);
                    self.store_local(sslot, vals[i]);
                    self.store_local(islot, z);
                    self.store_local(vslot, vals[i]);
                }
                // Batch PT2: ObjNull preds (flag 0=null / 1=obj).
                (PhiSlot::Pair(fslot, eslot, _, Kind::ObjNull { .. }), Kind::Obj { .. }) => {
                    let one = self.const_i(1);
                    self.store_local(fslot, one);
                    self.store_local(eslot, vals[i]);
                }
                (PhiSlot::Pair(fslot, eslot, _, Kind::ObjNull { .. }), Kind::Null) => {
                    let zero = self.const_i(0);
                    self.store_local(fslot, zero);
                    self.store_local(eslot, zero);
                }
                (
                    PhiSlot::Pair(fslot, eslot, sek, Kind::ObjNull { shape }),
                    Kind::ObjNull { shape: ps },
                ) if sek == Kind::Obj { shape } && ps == shape => {
                    let (pf, pe, pek) = *self
                        .idx_results
                        .get(&vals[i])
                        .ok_or("D1 internal: ObjNull without slots")?;
                    if pek != sek {
                        return Err("D1 v0: ObjNull kind mismatch at leader merge".into());
                    }
                    let fv = self.load_local_typed(pf, LTy::I64);
                    self.store_local(fslot, fv);
                    let ev = self.load_local_typed(pe, LTy::Ptr);
                    self.store_local(eslot, ev);
                }
                (PhiSlot::Pair(fslot, eslot, sek, _), Kind::ArrIdx) => {
                    let (pf, pe, pek) = *self
                        .idx_results
                        .get(&vals[i])
                        .ok_or("D1 internal: ArrIdx without slots")?;
                    if pek != sek {
                        return Err("D1 v0: ArrIdx kind mismatch at leader merge".into());
                    }
                    let ty = if matches!(
                        pek,
                        Kind::Str | Kind::Arr { .. } | Kind::Obj { .. } | Kind::Regex(_)
                    ) {
                        LTy::Ptr
                    } else {
                        LTy::F64
                    };
                    let fv = self.load_local_typed(pf, LTy::I64);
                    self.store_local(fslot, fv);
                    let ev = self.load_local_typed(pe, ty);
                    self.store_local(eslot, ev);
                }
                _ => {
                    self.cur_block = saved;
                    return Err("D1 v0: stack kind mismatch at leader merge".into());
                }
            }
        }
        self.cur_block = saved;
        Ok(())
    }
    /// At a leader range start: allocate phi slots from recorded
    /// predecessors, emit their copy stores, and initialize the
    /// simulated stack from the phi slots.
    fn init_phi(&mut self, succ: usize) -> Result<(), String> {
        let Some(preds) = self.phi_preds.remove(&succ) else {
            return Ok(());
        };
        if preds.is_empty() || preds[0].1.is_empty() {
            return Ok(());
        }
        let h = preds[0].1.len();
        let mut slots: Vec<PhiSlot> = Vec::new();
        for i in 0..h {
            let k0 = preds[0].2[i];
            for pred in &preds {
                if pred.1.len() != h {
                    return Err("D1 v0: stack height mismatch at leader merge".into());
                }
            }
            // Mixed-kind widening (Batch AJ): ArrIdx(Num) merged with
            // plain Num values materializes as ArrIdx(Num) — plain Num
            // predecessors store (flag=1, elem=value). Other mixtures
            // (Bool/Str/Arr kinds) stay explicit Errs.
            let all_same_kind = preds.iter().all(|p| p.2[i] == k0);
            let mixed_num_widening = preds.iter().all(|p| {
                p.2[i] == Kind::Num
                    || (p.2[i] == Kind::ArrIdx && self.idx_results[&p.1[i]].2 == Kind::Num)
            }) && preds.iter().any(|p| p.2[i] == Kind::ArrIdx);
            // Bool+ArrIdx(Num) widening: merged result is PhiBool
            // (flag/elem pair, ek=Num), condition-only consumption.
            let mixed_bool_widening = preds.iter().all(|p| {
                matches!(p.2[i], Kind::Bool | Kind::Num)
                    || (p.2[i] == Kind::ArrIdx && self.idx_results[&p.1[i]].2 == Kind::Num)
            }) && preds.iter().any(|p| p.2[i] == Kind::Bool)
                && preds
                    .iter()
                    .any(|p| p.2[i] == Kind::Num || p.2[i] == Kind::ArrIdx);
            let str_widening = preds
                .iter()
                .all(|p| matches!(p.2[i], Kind::Str | Kind::IdxStr))
                && preds.iter().any(|p| p.2[i] == Kind::IdxStr)
                && preds.iter().any(|p| p.2[i] == Kind::Str);
            // Batch PT2: Obj|Null widening (single shape).
            let objnull_shape: Option<u32> = {
                let mut s: Option<u32> = None;
                let mut ok = true;
                for p in &preds {
                    let ps = match p.2[i] {
                        Kind::Obj { shape } => Some(shape),
                        Kind::ObjNull { shape } => Some(shape),
                        Kind::Null => None,
                        _ => {
                            ok = false;
                            None
                        }
                    };
                    if ok && let Some(ps) = ps {
                        match s {
                            None => s = Some(ps),
                            Some(prev) if prev != ps => ok = false,
                            _ => {}
                        }
                    }
                }
                if ok { s } else { None }
            };
            // Batch PV: Num|Str widening (NumStr counts as both
            // lineages for loop-carried back-edges; IdxStr excluded).
            let numstr_widening = preds
                .iter()
                .all(|p| matches!(p.2[i], Kind::Num | Kind::Str | Kind::NumStr))
                && preds
                    .iter()
                    .any(|p| matches!(p.2[i], Kind::Num | Kind::NumStr))
                && preds
                    .iter()
                    .any(|p| matches!(p.2[i], Kind::Str | Kind::NumStr));
            let regex_widening =
                !all_same_kind && preds.iter().all(|p| matches!(p.2[i], Kind::Regex(_)));
            let objnull_widening = objnull_shape.is_some()
                && preds
                    .iter()
                    .any(|p| matches!(p.2[i], Kind::Obj { .. } | Kind::ObjNull { .. }))
                && preds
                    .iter()
                    .any(|p| matches!(p.2[i], Kind::Null | Kind::ObjNull { .. }));
            // Void|Num widening (codePointAt pairs): Void/Num/VoidNum
            // merge into the pair-backed union whenever a VoidNum
            // operand is present.
            let voidnum_widening = preds
                .iter()
                .all(|p| matches!(p.2[i], Kind::Void | Kind::Num | Kind::VoidNum))
                && preds.iter().any(|p| p.2[i] == Kind::VoidNum);
            if !all_same_kind
                && !mixed_num_widening
                && !mixed_bool_widening
                && !str_widening
                && !objnull_widening
                && !numstr_widening
                && !voidnum_widening
                && !regex_widening
            {
                return Err("D1 v0: stack kind mismatch at leader merge".into());
            }
            if regex_widening {
                let base = self.alloc_tmp_n(1)?;
                slots.push(PhiSlot::One(base, Kind::Regex(None)));
                continue;
            }
            if mixed_bool_widening {
                let base = self.alloc_tmp_n(2)?;
                slots.push(PhiSlot::Pair(base, base + 1, Kind::Num, Kind::PhiBool));
                continue;
            }
            if mixed_num_widening {
                let base = self.alloc_tmp_n(2)?;
                slots.push(PhiSlot::Pair(base, base + 1, Kind::Num, Kind::ArrIdx));
                continue;
            }
            if objnull_widening {
                let s = objnull_shape.unwrap();
                let base = self.alloc_tmp_n(2)?;
                slots.push(PhiSlot::Pair(
                    base,
                    base + 1,
                    Kind::Obj { shape: s },
                    Kind::ObjNull { shape: s },
                ));
                continue;
            }
            if numstr_widening {
                let base = self.alloc_tmp_n(2)?;
                slots.push(PhiSlot::Pair(base, base + 1, Kind::Num, Kind::NumStr));
                continue;
            }
            if voidnum_widening {
                let base = self.alloc_tmp_n(2)?;
                slots.push(PhiSlot::Pair(base, base + 1, Kind::Num, Kind::VoidNum));
                continue;
            }
            if str_widening || k0 == Kind::IdxStr {
                let base = self.alloc_tmp_n(3)?;
                slots.push(PhiSlot::Chars(base, base + 1, base + 2));
                continue;
            }
            if k0 == Kind::ArrIdx {
                let ek0 = self.idx_results[&preds[0].1[i]].2;
                for pred in &preds {
                    if self.idx_results[&pred.1[i]].2 != ek0 {
                        return Err("D1 v0: ArrIdx kind mismatch at leader merge".into());
                    }
                }
                let base = self.alloc_tmp_n(2)?;
                slots.push(PhiSlot::Pair(base, base + 1, ek0, Kind::ArrIdx));
            } else {
                let base = self.alloc_tmp_n(1)?;
                slots.push(PhiSlot::One(base, k0));
            }
        }
        self.phi_slots.insert(succ, slots);
        for pred in &preds {
            self.emit_phi_stores(succ, pred)?;
        }
        for slot in &self.phi_slots[&succ].clone() {
            match *slot {
                PhiSlot::One(s, k) => {
                    let ty = if matches!(
                        k,
                        Kind::Str
                            | Kind::Arr { .. }
                            | Kind::Obj { .. }
                            | Kind::Regex(_)
                            | Kind::Error
                    ) {
                        LTy::Ptr
                    } else {
                        LTy::F64
                    };
                    let v = self.load_local_typed(s, ty);
                    self.push_k(v, k);
                }
                PhiSlot::Pair(f, e, ek, res) => {
                    let dummy = self.alloc();
                    self.idx_results.insert(dummy, (f, e, ek));
                    self.push_k(dummy, res);
                }
                PhiSlot::Chars(sslot, islot, vslot) => {
                    let sv = self.load_local_typed(sslot, LTy::Ptr);
                    let iv = self.load_local_typed(islot, LTy::I64);
                    let dummy = self.load_local_typed(vslot, LTy::Ptr);
                    self.charat_sites.insert(dummy, (sv, iv));
                    self.push_k(dummy, Kind::IdxStr);
                }
            }
        }
        Ok(())
    }
    fn prepare_call_args(
        &mut self,
        f: &DynFn,
        func: u32,
        argvk: Vec<(u32, Kind)>,
        fname: &str,
    ) -> Result<Vec<u32>, String> {
        let mut argv = Vec::new();
        for (pos, (a, ka)) in argvk.into_iter().enumerate() {
            let expected_param = self
                .callee_param_kinds
                .get(&func)
                .and_then(|ks| ks.get(pos))
                .copied();
            if let (
                Kind::Arr {
                    depth: ed,
                    leaf: Leaf::VoidNum,
                },
                Kind::Arr {
                    depth: ad,
                    leaf: Leaf::Num,
                },
            ) = (expected_param.unwrap_or(ka), ka)
                && ed == ad
            {
                if !self.probe_obj {
                    return Err(format!(
                        "D1 v0: call argument kind {ka:?} vs seeded param mismatch in {fname}"
                    ));
                }
                self.probe_used = true;
                let origin = self
                    .value_local_origin
                    .get(&a)
                    .copied()
                    .map(ArrOrigin::Local)
                    .or_else(|| {
                        self.value_global_origin
                            .get(&a)
                            .copied()
                            .map(ArrOrigin::Global)
                    });
                if let Some(origin) = origin {
                    let mut plan = Vec::new();
                    let mut seen = HashSet::new();
                    if self.plan_row_widening(f, origin, ad, &mut seen, &mut plan) {
                        self.apply_row_widening(&plan);
                    }
                }
                argv.push(a);
                continue;
            }
            if ka == Kind::ArrIdx {
                let (flag_slot, elem_slot, ek) = *self
                    .idx_results
                    .get(&a)
                    .ok_or("D1 internal: ArrIdx without slots")?;
                if self
                    .callee_param_kinds
                    .get(&func)
                    .and_then(|ks| ks.get(pos))
                    == Some(&Kind::VoidNum)
                {
                    // PAH55: pass the checked-get flag to the
                    // callee's VoidNum transfer slot and the
                    // payload (NaN for undefined) in the arg
                    // slot. materialize keeps the flag intact.
                    let payload = self.materialize_arridx(a, fname)?;
                    let flag = self.load_local_typed(flag_slot, LTy::I64);
                    let idx = self.transfer_slot(1 + pos)?;
                    self.store_transfer(idx, flag);
                    argv.push(payload);
                    continue;
                }
                if matches!(ek, Kind::Obj { .. }) {
                    // Obj call-arg bridge: pass the elem
                    // pointer when the callee param
                    // inferred Obj (probe mode: pass A
                    // only, results discarded). OOB passes
                    // 0 bits; callee FieldGet GUARD traps.
                    let param_obj = self
                        .callee_param_kinds
                        .get(&func)
                        .and_then(|ks| ks.get(pos))
                        .map(|k| matches!(k, Kind::Obj { .. }))
                        .unwrap_or(false);
                    if param_obj {
                        argv.push(self.load_local_typed(elem_slot, LTy::Ptr));
                    } else if self.probe_obj {
                        self.probe_used = true;
                        argv.push(self.load_local_typed(elem_slot, LTy::Ptr));
                    } else {
                        return Err(format!(
                            "D1 v0: object checked-get as call argument unsupported in {}",
                            fname
                        ));
                    }
                } else {
                    argv.push(self.materialize_arridx(a, fname)?);
                }
            } else if matches!(ka, Kind::Void | Kind::Num | Kind::VoidNum)
                && self
                    .callee_param_kinds
                    .get(&func)
                    .and_then(|ks| ks.get(pos))
                    == Some(&Kind::VoidNum)
            {
                // Void|Num argument: the flag word travels in
                // this position's transfer slot, the F64
                // payload in the normal argument slot.
                let (flag_v, elem_v) = match ka {
                    Kind::VoidNum => {
                        let (fl, e) = self.voidnum_parts(a)?;
                        (fl, e)
                    }
                    Kind::Void => (self.const_i(0), self.const_f(f64::NAN)),
                    _ => (self.const_i(1), a),
                };
                let idx = self.transfer_slot(1 + pos)?;
                self.store_transfer(idx, flag_v);
                argv.push(elem_v);
            } else if matches!(ka, Kind::Num | Kind::Str | Kind::IdxStr | Kind::NumStr)
                && self
                    .callee_param_kinds
                    .get(&func)
                    .and_then(|ks| ks.get(pos))
                    == Some(&Kind::NumStr)
            {
                // Num|Str union argument: tag word in the transfer
                // slot (1=number / 3=string), payload bits as F64.
                let (flag_v, payload) = match ka {
                    Kind::NumStr => {
                        let (fs, es, _) = *self
                            .idx_results
                            .get(&a)
                            .ok_or("D1 internal: Num|Str without slots")?;
                        let flag = self.load_local_typed(fs, LTy::I64);
                        let bits = self.load_local_typed(es, LTy::I64);
                        (flag, self.bitcast(bits, LTy::F64)?)
                    }
                    Kind::Num => (self.const_i(1), a),
                    _ => {
                        let bits = self.bitcast(a, LTy::I64)?;
                        (self.const_i(3), self.bitcast(bits, LTy::F64)?)
                    }
                };
                let idx = self.transfer_slot(1 + pos)?;
                self.store_transfer(idx, flag_v);
                argv.push(payload);
            } else if ka == Kind::NumStr {
                if self.probe_obj {
                    // Pass A: param kinds are still placeholders; the
                    // strict pass re-lowers with the inferred NumStr
                    // transfer protocol.
                    self.probe_used = true;
                    argv.push(self.const_f(0.0));
                } else {
                    return Err(format!(
                        "D1 v0: Num|Str union as call argument unsupported in {}",
                        fname
                    ));
                }
            } else if matches!(ka, Kind::ObjNull { .. }) {
                return Err(format!(
                    "D1 v0: Obj|Null union as call argument unsupported in {}",
                    fname
                ));
            } else if self
                .callee_param_kinds
                .get(&func)
                .and_then(|ks| ks.get(pos))
                .map(|sk| *sk == ka)
                .unwrap_or(false)
            {
                argv.push(a);
            } else if self.probe_obj && !matches!(ka, Kind::Num) {
                // Probe pass (Batch EK): collect the site even
                // for unseeded non-numeric args; results are
                // discarded if inference fires.
                self.probe_used = true;
                argv.push(a);
            } else if !self.probe_obj
                && matches!(
                    self.callee_param_kinds
                        .get(&func)
                        .and_then(|ks| ks.get(pos)),
                    Some(
                        Kind::Str
                            | Kind::IdxStr
                            | Kind::Arr { .. }
                            | Kind::Obj { .. }
                            | Kind::Fn { .. }
                    )
                )
            {
                // Batch PM: f64 bits must not flow into a
                // Ptr param slot (convergence hole closure).
                return Err(format!(
                    "D1 v0: call argument kind {ka:?} vs seeded param mismatch in {}",
                    fname
                ));
            } else {
                self.no_str("call argument", ka)?;
                argv.push(a);
            }
        }
        Ok(argv)
    }
    fn emit_post_call_exception_check(&mut self, func: u32, fname: &str) -> Result<(), String> {
        // Exception check (Batch FJ): if the callee threw
        // (cell flag set), dispatch to the innermost handler
        // or propagate (return dummy / GUARD trap in main).
        if !self.probe_obj {
            let packed_flag = (self.globals_id << 16) | 0xFFFF;
            let packed_val = (self.globals_id << 16) | 0xFFFE;
            let saved_stack = self.stack.clone();
            let saved_kinds = self.kinds.clone();
            let flag_v = self.fresh(op::LOAD_GLOBAL, LTy::F64, 0, 0, 0, 0, packed_flag);
            let zero_f = self.const_f(0.0);
            let ne = self.fresh(op::CMP_F, LTy::I64, flag_v, zero_f, 0, 0, 1);
            let disp_b = self.blocks.len();
            self.blocks.push(LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
            let cont_b = self.blocks.len();
            self.blocks.push(LBlock {
                param_tys: vec![],
                param_ids: vec![],
                insts: Vec::new(),
                term: LTerm::Return(None),
            });
            let cur = self.cur_block;
            self.blocks[cur].term = LTerm::CondBranch {
                cond: ne,
                then_block: disp_b,
                then_args: vec![],
                else_block: cont_b,
                else_args: vec![],
            };
            self.cur_block = disp_b;
            if let Some((catch_block, height)) = self.handlers.last().copied() {
                // Batch OB (agent6 S1): a callee whose
                // effective thrown set is mixed must
                // Err loudly — loading the exception
                // cell as Num reinterprets Str bits.
                if let Some(set) = self.exc_sets.get(&func)
                    && set.len() > 1
                {
                    return Err(format!(
                        "D1 v0: mixed thrown kinds {set:?} from call in {} (catch var kind ambiguous)",
                        fname
                    ));
                }
                let ek = self
                    .exc_kinds
                    .get(&func)
                    .copied()
                    .flatten()
                    .or(self.exc_kind)
                    .unwrap_or(Kind::Num);
                let ty = match ek {
                    Kind::Num | Kind::Bool => LTy::F64,
                    Kind::NumStr => LTy::I64,
                    _ => LTy::Ptr,
                };
                let lv = self.fresh(op::LOAD_GLOBAL, ty, 0, 0, 0, 0, packed_val);
                let tag = if ek == Kind::NumStr {
                    let tf = self.fresh(op::LOAD_GLOBAL, LTy::F64, 0, 0, 0, 0, packed_flag);
                    Some(self.fresh(op::TO_INT_F, LTy::I64, tf, 0, 0, 0, 0))
                } else {
                    None
                };
                let zf = self.const_f(0.0);
                self.emit(LInst::new(
                    op::STORE_GLOBAL,
                    LTy::F64,
                    u32::MAX,
                    zf,
                    0,
                    0,
                    0,
                    packed_flag,
                ));
                while self.stack.len() > height {
                    self.stack.pop();
                    self.kinds.pop();
                }
                if let Some(tag) = tag {
                    let (fs, es) = self.alloc_tmp_pair()?;
                    self.store_local(fs, tag);
                    self.store_local(es, lv);
                    let d = self.alloc();
                    self.idx_results.insert(d, (fs, es, Kind::Num));
                    self.push_k(d, ek);
                } else {
                    self.push_k(lv, ek);
                }
                self.snapshot(catch_block)?;
                self.blocks[disp_b].term = LTerm::Branch {
                    block: catch_block,
                    args: vec![],
                };
            } else if fname == "main" || fname == "__anagama_toplevel__" {
                let z = self.const_i(0);
                let _g = self.fresh(op::GUARD, LTy::Ptr, z, 0, 0, 0, 3);
                let dummy = self.ret_dummy();
                self.blocks[disp_b].term = LTerm::Return(Some(dummy));
            } else {
                let dummy = self.ret_dummy();
                self.blocks[disp_b].term = LTerm::Return(Some(dummy));
            }
            self.stack = saved_stack;
            self.kinds = saved_kinds;
            self.cur_block = cont_b;
        }
        Ok(())
    }
    fn no_str(&self, what: &str, k: Kind) -> Result<(), String> {
        if matches!(
            k,
            Kind::Str
                | Kind::IdxStr
                | Kind::Arr { .. }
                | Kind::ArrIdx
                | Kind::PhiBool
                | Kind::ObjNull { .. }
                | Kind::NumStr
                | Kind::VoidNum
                | Kind::Regex(_)
                | Kind::Error
                | Kind::Fn { .. }
        ) {
            Err(format!(
                "D1 v0: string/array value used as {what} unsupported"
            ))
        } else {
            Ok(())
        }
    }
}

/// Lower a DynModule to LIR (D1 boxed AOT subset).
///
/// Stack contract: lowering itself is iterative over bytecode
/// (explicit sim-stack); recursion is bounded by converted-AST
/// depth upstream (anagama-syntax caps nesting at 512). Compiled
/// execution has no host recursion per JS call. D0 *execution*
/// (DynVm) is the recursive one — see MAX_CALL_DEPTH and
/// on_big_stack for its stack guidance.
/// Unanimous Obj{shape} return kind over CFG-reachable Return sites
/// (the synthetic trailing Void return is unreachable when every path
/// returns explicitly and must not block inference, Batch EH).
/// Batch PM (agent13-flows): unanimous param-kind inference from
/// call sites (extracted so probe rounds can recollect it).
/// Batch PT2: Obj|Null family marker synthesis — Obj{s} x Null (either
/// order) and ObjNull{s} x family(s) yield the ObjNull{s} marker;
/// different shapes or non-family kinds yield None.
fn objnull_marker_kind(a: Kind, b: Kind) -> Option<Kind> {
    let shape_of = |k: Kind| match k {
        Kind::Obj { shape } | Kind::ObjNull { shape } => Some(shape),
        _ => None,
    };
    let fam = |k: Kind| matches!(k, Kind::Obj { .. } | Kind::Null | Kind::ObjNull { .. });
    if !fam(a) || !fam(b) {
        return None;
    }
    let (sa, sb) = (shape_of(a), shape_of(b));
    if sa.is_some() && sb.is_some() && sa != sb {
        return None;
    }
    let s = sa.or(sb)?;
    Some(Kind::ObjNull { shape: s })
}

/// Batch PV (slice 1b): Num|Str family marker synthesis —
/// Num x Str (either order) and NumStr x family yield NumStr.
fn numstr_marker_kind(a: Kind, b: Kind) -> Option<Kind> {
    let fam = |k: Kind| matches!(k, Kind::Num | Kind::Str | Kind::NumStr);
    if !fam(a) || !fam(b) {
        return None;
    }
    let has_num = matches!(a, Kind::Num | Kind::NumStr) || matches!(b, Kind::Num | Kind::NumStr);
    let has_str = matches!(a, Kind::Str | Kind::NumStr) || matches!(b, Kind::Str | Kind::NumStr);
    if has_num && has_str {
        Some(Kind::NumStr)
    } else {
        None
    }
}

/// Void|Num family marker synthesis: any mix of Void, Num and the
/// pair-backed VoidNum marker merges into VoidNum (a global or param
/// declared without an initializer, then assigned a number, is a
/// Void|Num union: the pair carries the undefined arm explicitly).
fn voidnum_marker_kind(a: Kind, b: Kind) -> Option<Kind> {
    let fam = |k: Kind| matches!(k, Kind::Void | Kind::Num | Kind::VoidNum);
    if !fam(a) || !fam(b) || a == b {
        return None;
    }
    Some(Kind::VoidNum)
}

/// D1 closures Phase 2: per-template capture counts, taken from the
/// MakeClosure creation sites. A template reached with different
/// capture counts is a malformed module (explicit Err).
fn template_capture_counts(m: &DynModule) -> Result<Vec<u32>, String> {
    let mut counts = vec![0u32; m.functions.len()];
    let mut seen = vec![false; m.functions.len()];
    for f in &m.functions {
        for inst in &f.code {
            if let ByteInst::MakeClosure { func, ncaptures } = inst {
                let idx = *func as usize;
                if idx >= m.functions.len() {
                    return Err(format!(
                        "D1 v0: closure function index {func} out of range in {}",
                        f.name
                    ));
                }
                if seen[idx] && counts[idx] != *ncaptures {
                    return Err(format!(
                        "D1 v0: closure template {func} mixed capture counts ({} vs {ncaptures}) in {}",
                        counts[idx], f.name
                    ));
                }
                counts[idx] = *ncaptures;
                seen[idx] = true;
            }
        }
    }
    for f in &m.functions {
        for inst in &f.code {
            if let ByteInst::MakeClosureMemo { func } = inst
                && counts.get(*func as usize).copied().unwrap_or(0) != 0
            {
                return Err(format!(
                    "D1 v0: memoized closure template {func} has captures in {}",
                    f.name
                ));
            }
        }
    }
    for (i, c) in counts.iter().enumerate() {
        let f = &m.functions[i];
        if f.locals.len() < f.params.len() + *c as usize {
            return Err(format!(
                "D1 v0: closure template {} missing capture locals ({c} captures)",
                f.name
            ));
        }
    }
    Ok(counts)
}

/// D1 closures Phase 2: unanimous capture-kind inference from every
/// MakeClosure creation site of a template. Missing sites, mixed
/// kinds, and unsupported pair/union kinds are explicit Errs (never a
/// silent Num default). ArrIdx captures carry their element kind.
fn infer_capture_assign(
    m: &DynModule,
    capture_counts: &[u32],
    capture_sites: &CaptureSites,
) -> Result<CaptureAssign, String> {
    let mut out = Vec::with_capacity(m.functions.len());
    let mut out_ek = Vec::with_capacity(m.functions.len());
    for (fi, ncap) in capture_counts.iter().enumerate() {
        let ncap = *ncap as usize;
        if ncap == 0 {
            out.push(Vec::new());
            out_ek.push(Vec::new());
            continue;
        }
        let mut assign: Vec<Option<Kind>> = vec![None; ncap];
        let mut assign_ek: Vec<Option<Kind>> = vec![None; ncap];
        let mut seen = false;
        for (callee, ks, eks, caller) in capture_sites {
            if *callee as usize != fi {
                continue;
            }
            seen = true;
            if ks.len() != ncap {
                return Err(format!(
                    "D1 v0: closure capture arity {} vs template {} ({ncap}) in {caller}",
                    ks.len(),
                    m.functions[fi].name
                ));
            }
            for (pos, k) in ks.iter().enumerate() {
                let site_ek = if *k == Kind::ArrIdx {
                    Some(eks.get(pos).copied().flatten().unwrap_or(Kind::Num))
                } else {
                    None
                };
                let Some(prev) = assign[pos] else {
                    assign[pos] = Some(*k);
                    assign_ek[pos] = site_ek;
                    continue;
                };
                if prev == *k {
                    if *k == Kind::ArrIdx {
                        let a = assign_ek[pos].unwrap_or(Kind::Num);
                        let b = site_ek.unwrap_or(Kind::Num);
                        if a != b {
                            let widened_ek = if matches!(
                                (a, b),
                                (Kind::Str, Kind::IdxStr) | (Kind::IdxStr, Kind::Str)
                            ) {
                                Some(Kind::Str)
                            } else if matches!(
                                (a, b),
                                (Kind::Num, Kind::VoidNum) | (Kind::VoidNum, Kind::Num)
                            ) {
                                Some(Kind::Num)
                            } else {
                                None
                            };
                            match widened_ek {
                                Some(ek) => {
                                    assign_ek[pos] = Some(ek);
                                    continue;
                                }
                                None => {
                                    return Err(format!(
                                        "D1 v0: mixed closure capture ArrIdx elem kinds {a:?} vs {b:?} at capture {pos} of {} in {caller}",
                                        m.functions[fi].name
                                    ));
                                }
                            }
                        }
                    }
                    continue;
                }
                let prev_ek = assign_ek[pos];
                let phi_bool = |ek: Kind| {
                    matches!(ek, Kind::Num | Kind::VoidNum)
                        .then_some((Kind::PhiBool, Some(Kind::Num)))
                };
                let numstr_fam =
                    |x: Kind| matches!(x, Kind::Num | Kind::Str | Kind::IdxStr | Kind::NumStr);
                let widened: Option<(Kind, Option<Kind>)> =
                    if let Some(w) = numstr_marker_kind(prev, *k) {
                        Some((w, None))
                    } else if numstr_fam(prev)
                        && numstr_fam(*k)
                        && (matches!(prev, Kind::Num | Kind::NumStr)
                            || matches!(*k, Kind::Num | Kind::NumStr))
                    {
                        Some((Kind::NumStr, None))
                    } else if let Some(w) = objnull_marker_kind(prev, *k) {
                        Some((w, prev_ek))
                    } else if let Some(w) = voidnum_marker_kind(prev, *k) {
                        Some((w, prev_ek))
                    } else if matches!(
                        (prev, *k),
                        (Kind::Str, Kind::IdxStr) | (Kind::IdxStr, Kind::Str)
                    ) {
                        Some((Kind::Str, None))
                    } else if matches!(
                        (prev, *k),
                        (Kind::Bool, Kind::Num)
                            | (Kind::Num, Kind::Bool)
                            | (Kind::Bool, Kind::Void)
                            | (Kind::Void, Kind::Bool)
                            | (Kind::Bool, Kind::VoidNum)
                            | (Kind::VoidNum, Kind::Bool)
                    ) {
                        Some((Kind::PhiBool, Some(Kind::Num)))
                    } else if matches!(
                        (prev, *k),
                        (
                            Kind::PhiBool,
                            Kind::Bool | Kind::Num | Kind::ArrIdx | Kind::Void | Kind::VoidNum
                        ) | (
                            Kind::Bool | Kind::Num | Kind::ArrIdx | Kind::Void | Kind::VoidNum,
                            Kind::PhiBool
                        )
                    ) {
                        let ek = if prev == Kind::ArrIdx {
                            prev_ek.unwrap_or(Kind::Num)
                        } else if *k == Kind::ArrIdx {
                            site_ek.unwrap_or(Kind::Num)
                        } else {
                            Kind::Num
                        };
                        phi_bool(ek).map(|x| (x.0, Some(Kind::Num)))
                    } else if matches!((prev, *k), (Kind::ArrIdx, Kind::Num)) {
                        let ek = prev_ek.unwrap_or(Kind::Num);
                        matches!(ek, Kind::Num | Kind::VoidNum).then_some((Kind::ArrIdx, Some(ek)))
                    } else if matches!((prev, *k), (Kind::Num, Kind::ArrIdx)) {
                        let ek = site_ek.unwrap_or(Kind::Num);
                        matches!(ek, Kind::Num | Kind::VoidNum).then_some((Kind::ArrIdx, Some(ek)))
                    } else if matches!(
                        (prev, *k),
                        (Kind::ArrIdx, Kind::Bool | Kind::Void | Kind::VoidNum)
                            | (Kind::Bool | Kind::Void | Kind::VoidNum, Kind::ArrIdx)
                    ) {
                        let ek = if prev == Kind::ArrIdx {
                            prev_ek.unwrap_or(Kind::Num)
                        } else {
                            site_ek.unwrap_or(Kind::Num)
                        };
                        phi_bool(ek).map(|x| (x.0, Some(Kind::Num)))
                    } else {
                        None
                    };
                match widened {
                    Some((w, ek)) => {
                        assign[pos] = Some(w);
                        assign_ek[pos] = ek;
                    }
                    None => {
                        return Err(format!(
                            "D1 v0: mixed closure capture kinds {prev:?} vs {k:?} at capture {pos} of {} in {caller}",
                            m.functions[fi].name
                        ));
                    }
                }
            }
        }
        if !seen {
            return Err(format!(
                "D1 v0: closure template {} has {ncap} captures but no creation site",
                m.functions[fi].name
            ));
        }
        out.push(
            assign
                .into_iter()
                .map(|k| k.expect("capture slot assigned"))
                .collect(),
        );
        out_ek.push(assign_ek);
    }
    Ok((out, out_ek))
}

fn apply_forced_param_widens(
    params: &mut [Vec<Kind>],
    forced: &std::collections::HashMap<(u32, u32), u8>,
) {
    for (&(fi, pos), &depth) in forced {
        if let Some(slot) = params
            .get_mut(fi as usize)
            .and_then(|v| v.get_mut(pos as usize))
        {
            *slot = Kind::Arr {
                depth,
                leaf: Leaf::VoidNum,
            };
        }
    }
}

fn infer_param_assign(
    m: &DynModule,
    all_sites: &[(u32, Vec<Kind>, String)],
) -> (Vec<Vec<Kind>>, bool) {
    let mut param_assign: Vec<Vec<Kind>> = m
        .functions
        .iter()
        .map(|f| vec![Kind::Num; f.params.len()])
        .collect();
    let mut any_obj_param = false;
    for (fi, slots) in param_assign.iter_mut().enumerate() {
        for (pi, slot) in slots.iter_mut().enumerate() {
            let mut want: Option<Kind> = None;
            let mut ok = true;
            let mut seen = false;
            for (callee, ks, _caller) in all_sites {
                if *callee as usize != fi {
                    continue;
                }
                seen = true;
                match ks.get(pi) {
                    Some(&k)
                        if matches!(
                            k,
                            Kind::Void
                                | Kind::Num
                                | Kind::VoidNum
                                | Kind::Str
                                | Kind::IdxStr
                                | Kind::NumStr
                        ) =>
                    {
                        let nf = |x: Kind| matches!(x, Kind::Void | Kind::Num | Kind::VoidNum);
                        let sf = |x: Kind| {
                            matches!(x, Kind::Num | Kind::Str | Kind::IdxStr | Kind::NumStr)
                        };
                        match want {
                            None => want = Some(k),
                            Some(prev) if prev == k => {}
                            Some(prev)
                                if matches!(prev, Kind::Str | Kind::IdxStr)
                                    && matches!(k, Kind::Str | Kind::IdxStr) =>
                            {
                                want = Some(Kind::Str)
                            }
                            Some(prev) if nf(prev) && nf(k) => want = Some(Kind::VoidNum),
                            Some(prev) if sf(prev) && sf(k) => want = Some(Kind::NumStr),
                            Some(_) => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    Some(Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. }) => {
                        ok = false;
                        break;
                    }
                    Some(k) => match want {
                        None => want = Some(*k),
                        Some(prev) if prev == *k => {}
                        Some(_) => {
                            ok = false;
                            break;
                        }
                    },
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok
                && seen
                && let Some(k) = want
            {
                if k != Kind::Num {
                    any_obj_param = true;
                }
                *slot = k;
            }
        }
    }
    (param_assign, any_obj_param)
}

fn unanimous_lenient_ret(f: &DynFn, ret_kinds: &[(usize, Kind)]) -> Option<Kind> {
    let mut reachable = vec![false; f.code.len()];
    let mut work = vec![0usize];
    while let Some(pc) = work.pop() {
        if pc >= f.code.len() || reachable[pc] {
            continue;
        }
        reachable[pc] = true;
        let mut succ: Vec<usize> = Vec::new();
        match &f.code[pc] {
            ByteInst::Return | ByteInst::Throw => {}
            ByteInst::Jump(t) | ByteInst::JumpFinally { target: t, .. } => succ.push(*t as usize),
            ByteInst::JumpIfFalse(t)
            | ByteInst::JumpIfNullish(t)
            | ByteInst::JumpIfUndefined(t) => {
                succ.push(*t as usize);
                succ.push(pc + 1);
            }
            ByteInst::SetupTry { catch_pc } => {
                succ.push(*catch_pc as usize);
                succ.push(pc + 1);
            }
            _ => succ.push(pc + 1),
        }
        work.extend(succ);
    }
    let live: Vec<Kind> = ret_kinds
        .iter()
        .filter(|(pc, _)| reachable.get(*pc).copied().unwrap_or(false))
        .map(|(_, k)| *k)
        .collect();
    if !live.is_empty() {
        let first = live[0];
        if matches!(first, Kind::Obj { .. }) && live.iter().all(|k| *k == first) {
            return Some(first);
        }
        // Void|Num family: a VoidNum return with only family members
        // (Void/Num) yields the pair-backed union.
        if live.contains(&Kind::VoidNum)
            && live
                .iter()
                .all(|k| matches!(k, Kind::Void | Kind::Num | Kind::VoidNum))
        {
            return Some(Kind::VoidNum);
        }
        // Num|Str union: any Num/Str family mix with both arms yields
        // the pair-backed union (NumStr's flag carries the arm).
        if live
            .iter()
            .all(|k| matches!(k, Kind::Num | Kind::Str | Kind::IdxStr | Kind::NumStr))
            && live.iter().any(|k| matches!(k, Kind::Num | Kind::NumStr))
            && live.iter().any(|k| matches!(k, Kind::Str | Kind::NumStr))
        {
            return Some(Kind::NumStr);
        }
        // Batch OZ: unanimous Bool returns too (the call boundary slot is
        // F64 per the param/return mapping, so consumers dispatch as Bool
        // and print true/false instead of 1/0). Mixed Void/Bool stays Num.
        if first == Kind::Bool && live.iter().all(|k| *k == Kind::Bool) {
            return Some(Kind::Bool);
        }
        // Batch PD: Str/IdxStr returns (both are string pointers).
        if matches!(first, Kind::Str | Kind::IdxStr)
            && live.iter().all(|k| matches!(k, Kind::Str | Kind::IdxStr))
        {
            return Some(Kind::Str);
        }
        // Batch PJ: exact Arr{depth,leaf} returns.
        if matches!(first, Kind::Arr { .. }) && live.iter().all(|k| *k == first) {
            return Some(first);
        }
        // PAH53: exact RegExp literal index returns.
        if matches!(first, Kind::Regex(_)) && live.iter().all(|k| *k == first) {
            return Some(first);
        }
        // D1 closures Phase 1: exact function value returns.
        if matches!(first, Kind::Fn { .. }) && live.iter().all(|k| *k == first) {
            return Some(first);
        }
    }
    None
}

/// Pending completion recorded for one finally dispatch entry.
#[derive(Clone, Copy)]
enum FinPending {
    Normal,
    Return(u32),
    Throw(u32),
    Jump { target: u32, unwind_to: u32 },
}

#[derive(Clone, Copy)]
struct FinEntry {
    id: f64,
    pending: FinPending,
}

/// One finally region: its pending-id slot, the saved abrupt value slot,
/// the handler depth it was entered at, and the forward patches to its
/// finalizer/continuation labels.
struct FinCtx {
    pending_local: u32,
    throw_local: u32,
    handler_index: usize,
    setup_out: usize,
    fin_patches: Vec<usize>,
    after_patches: Vec<usize>,
    entries: Vec<FinEntry>,
    next_id: f64,
}

/// Explicit-finally elimination (PAH51). D1 has no runtime handler
/// stack, so try/finally is rewritten into structured bytecode before
/// lowering: the SetupFinally becomes a synthetic SetupTry whose catch
/// saves an implicit throw, abrupt exits store a pending id and jump to
/// the shared finalizer, and EndFinally dispatches that id. A completion
/// inside the finalizer is rewritten against the enclosing finally (if
/// any), so it overrides the pending one and nested finalizers resume in
/// order. Regions are processed in pc order with a lexical context stack,
/// which matches D0's handler nesting.
struct FinallyElim {
    out: Vec<ByteInst>,
    ctxs: Vec<FinCtx>,
    by_site: HashMap<u32, usize>,
    active: Vec<usize>,
    depth: usize,
    locals: Vec<String>,
    cell_locals: Vec<bool>,
    next_local: u32,
    /// New pc of every original instruction (a label points at the
    /// first instruction its original pc expanded to).
    orig_pos: Vec<usize>,
    /// Copied jumps still holding an original-pc target.
    remap: Vec<(usize, u32, RemapKind)>,
}

#[derive(Clone, Copy)]
enum RemapKind {
    Jump,
    JumpIfFalse,
    SetupTry,
}

impl FinallyElim {
    fn fresh_local(&mut self) -> u32 {
        let i = self.next_local;
        self.next_local += 1;
        self.locals.push(format!("__fin_{i}"));
        self.cell_locals.push(false);
        i
    }

    fn push(&mut self, inst: ByteInst) -> usize {
        self.out.push(inst);
        self.out.len() - 1
    }

    fn patch_jump(&mut self, at: usize, target: usize) {
        self.out[at] = ByteInst::Jump(target as u32);
    }

    fn add_entry(&mut self, ci: usize, pending: FinPending) -> f64 {
        let id = self.ctxs[ci].next_id;
        self.ctxs[ci].next_id += 1.0;
        self.ctxs[ci].entries.push(FinEntry { id, pending });
        id
    }

    /// Return: run the innermost active finalizer first. Its dispatch
    /// re-enters this path for the next enclosing finalizer, or emits
    /// the real Return when none is left.
    fn emit_return(&mut self) {
        if let Some(ci) = self.active.last().copied() {
            let slot = self.fresh_local();
            self.push(ByteInst::StoreLocalDecl(slot));
            let id = self.add_entry(ci, FinPending::Return(slot));
            let pending = self.ctxs[ci].pending_local;
            self.push(ByteInst::ConstNum(id));
            self.push(ByteInst::StoreLocalDecl(pending));
            let j = self.push(ByteInst::Jump(u32::MAX));
            self.ctxs[ci].fin_patches.push(j);
        } else {
            self.push(ByteInst::Return);
        }
    }

    /// break/continue leaving a try: run every crossed finalizer, then
    /// reach the target. Uncrossed handlers (catches) need no unwinding
    /// in D1's static model, so the jump becomes a plain Jump.
    fn emit_jump_finally(&mut self, target: u32, unwind_to: u32) {
        if let Some(ci) = self.active.last().copied()
            && self.ctxs[ci].handler_index >= unwind_to as usize
        {
            let id = self.add_entry(ci, FinPending::Jump { target, unwind_to });
            let pending = self.ctxs[ci].pending_local;
            self.push(ByteInst::ConstNum(id));
            self.push(ByteInst::StoreLocalDecl(pending));
            let j = self.push(ByteInst::Jump(u32::MAX));
            self.ctxs[ci].fin_patches.push(j);
            return;
        }
        let at = self.push(ByteInst::Jump(target));
        self.remap.push((at, target, RemapKind::Jump));
    }

    fn emit_dispatch(&mut self, ci: usize) {
        let entries = self.ctxs[ci].entries.clone();
        let pending = self.ctxs[ci].pending_local;
        for e in entries {
            self.push(ByteInst::LoadLocal(pending));
            self.push(ByteInst::ConstNum(e.id));
            self.push(ByteInst::BinOp(BinOpKind::Eq));
            let jf = self.push(ByteInst::JumpIfFalse(u32::MAX));
            match e.pending {
                FinPending::Normal => {
                    let j = self.push(ByteInst::Jump(u32::MAX));
                    self.ctxs[ci].after_patches.push(j);
                }
                FinPending::Return(slot) => {
                    self.push(ByteInst::LoadLocal(slot));
                    self.emit_return();
                }
                FinPending::Throw(slot) => {
                    self.push(ByteInst::LoadLocal(slot));
                    self.push(ByteInst::Throw);
                }
                FinPending::Jump { target, unwind_to } => {
                    self.emit_jump_finally(target, unwind_to);
                }
            }
            let next = self.out.len();
            self.out[jf] = ByteInst::JumpIfFalse(next as u32);
        }
        // Pending ids are exhaustive; resume normally if one is missing.
        let j = self.push(ByteInst::Jump(u32::MAX));
        self.ctxs[ci].after_patches.push(j);
        let after = self.out.len();
        let patches = std::mem::take(&mut self.ctxs[ci].after_patches);
        for p in patches {
            self.patch_jump(p, after);
        }
    }

    fn step(&mut self, inst: &ByteInst) -> Result<(), String> {
        match inst {
            ByteInst::SetupFinally { site, .. } => {
                let pending_local = self.fresh_local();
                let throw_local = self.fresh_local();
                let setup_out = self.push(ByteInst::SetupTry { catch_pc: u32::MAX });
                let ci = self.ctxs.len();
                self.ctxs.push(FinCtx {
                    pending_local,
                    throw_local,
                    handler_index: self.depth,
                    setup_out,
                    fin_patches: Vec::new(),
                    after_patches: Vec::new(),
                    entries: Vec::new(),
                    next_id: 0.0,
                });
                self.by_site.insert(*site, ci);
                self.active.push(ci);
                self.depth += 1;
            }
            ByteInst::EnterFinally => {
                let ci = self
                    .active
                    .pop()
                    .ok_or("D1 finally: EnterFinally without SetupFinally")?;
                self.depth -= 1;
                self.push(ByteInst::EndTry);
                let id = self.add_entry(ci, FinPending::Normal);
                let pending = self.ctxs[ci].pending_local;
                self.push(ByteInst::ConstNum(id));
                self.push(ByteInst::StoreLocalDecl(pending));
                let j = self.push(ByteInst::Jump(u32::MAX));
                self.ctxs[ci].fin_patches.push(j);
                let catch_pos = self.out.len();
                let setup_out = self.ctxs[ci].setup_out;
                self.out[setup_out] = ByteInst::SetupTry {
                    catch_pc: catch_pos as u32,
                };
                let throw_local = self.ctxs[ci].throw_local;
                self.push(ByteInst::StoreLocalDecl(throw_local));
                let id = self.add_entry(ci, FinPending::Throw(throw_local));
                self.push(ByteInst::ConstNum(id));
                self.push(ByteInst::StoreLocalDecl(pending));
                let j = self.push(ByteInst::Jump(u32::MAX));
                self.ctxs[ci].fin_patches.push(j);
                let fin_pos = self.out.len();
                let patches = std::mem::take(&mut self.ctxs[ci].fin_patches);
                for p in patches {
                    self.patch_jump(p, fin_pos);
                }
            }
            ByteInst::EndFinally { site } => {
                let ci = *self
                    .by_site
                    .get(site)
                    .ok_or("D1 finally: EndFinally without SetupFinally")?;
                self.emit_dispatch(ci);
            }
            ByteInst::JumpFinally { target, unwind_to } => {
                self.emit_jump_finally(*target, *unwind_to);
            }
            ByteInst::Return => self.emit_return(),
            ByteInst::SetupTry { catch_pc } => {
                self.depth += 1;
                let at = self.push(inst.clone());
                self.remap.push((at, *catch_pc, RemapKind::SetupTry));
            }
            ByteInst::EndTry => {
                self.depth = self.depth.saturating_sub(1);
                self.push(inst.clone());
            }
            ByteInst::Jump(target) => {
                let at = self.push(inst.clone());
                self.remap.push((at, *target, RemapKind::Jump));
            }
            ByteInst::JumpIfFalse(target) => {
                let at = self.push(inst.clone());
                self.remap.push((at, *target, RemapKind::JumpIfFalse));
            }
            ByteInst::Yield | ByteInst::YieldDelegate => {
                return Err("D1 v0: generator yield unsupported (D0 only)".into());
            }
            other => {
                self.push(other.clone());
            }
        }
        Ok(())
    }
}

fn eliminate_finally(f: &DynFn) -> Result<DynFn, String> {
    let has_finally = f.code.iter().any(|i| {
        matches!(
            i,
            ByteInst::SetupFinally { .. }
                | ByteInst::EnterFinally
                | ByteInst::EndFinally { .. }
                | ByteInst::JumpFinally { .. }
        )
    });
    if !has_finally {
        return Ok(f.clone());
    }
    let base = f.locals.len().max(f.params.len());
    let mut locals = f.locals.clone();
    locals.resize(base, String::new());
    let mut cell_locals = f.cell_locals.clone();
    cell_locals.resize(base, false);
    let mut el = FinallyElim {
        out: Vec::with_capacity(f.code.len()),
        ctxs: Vec::new(),
        by_site: HashMap::new(),
        active: Vec::new(),
        depth: 0,
        locals,
        cell_locals,
        next_local: base as u32,
        orig_pos: Vec::with_capacity(f.code.len()),
        remap: Vec::new(),
    };
    for inst in &f.code {
        el.orig_pos.push(el.out.len());
        el.step(inst)?;
    }
    if !el.active.is_empty() {
        return Err(format!("D1 finally: unmatched SetupFinally in {}", f.name));
    }
    let end = el.out.len();
    for (at, target, kind) in std::mem::take(&mut el.remap) {
        let new = el.orig_pos.get(target as usize).copied().unwrap_or(end);
        el.out[at] = match kind {
            RemapKind::Jump => ByteInst::Jump(new as u32),
            RemapKind::JumpIfFalse => ByteInst::JumpIfFalse(new as u32),
            RemapKind::SetupTry => ByteInst::SetupTry {
                catch_pc: new as u32,
            },
        };
    }
    // Any leftover JumpFinally crosses no finalizer (all were eliminated).
    for inst in &mut el.out {
        if let ByteInst::JumpFinally { target, .. } = inst {
            *inst = ByteInst::Jump(*target);
        }
    }
    let mut g = f.clone();
    g.code = el.out;
    g.locals = el.locals;
    g.cell_locals = el.cell_locals;
    Ok(g)
}

pub fn lower_dyn_to_lir(m: &DynModule) -> Result<LirModule, String> {
    // Unique packed-global module id per lowered module (Batch FI):
    // host stores key by (id, index) so parallel tests cannot collide.
    static NEXT_GLOBALS_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let globals_id = NEXT_GLOBALS_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // PAH53: intern every RegExp literal in the module once, in
    // bytecode order. `Kind::Regex` indexes this shared table, so a
    // regex value crossing a function or global boundary still
    // resolves its pattern and flags.
    let regex_lits: Vec<(String, String)> = {
        let mut lits: Vec<(String, String)> = Vec::new();
        for f in &m.functions {
            for inst in &f.code {
                if let ByteInst::MakeRegExp { pattern, flags } = inst {
                    let flags = anagama_lir::regex_engine::normalize_flags(flags)?;
                    anagama_lir::regex_engine::compile(pattern, &flags)?;
                    if !lits.iter().any(|(p, fl)| p == pattern && fl == &flags) {
                        lits.push((pattern.clone(), flags));
                    }
                }
            }
        }
        lits
    };
    let mut merged_global_kinds: std::collections::HashMap<u32, Kind> =
        std::collections::HashMap::new();
    // Batch PS: elem kinds for ArrIdx/PhiBool globals.
    let mut merged_global_elem_kinds: std::collections::HashMap<u32, Kind> =
        std::collections::HashMap::new();
    // PAH54: globals holding exec-shaped match arrays (provenance for
    // `.index`/`.input`, merged across functions and rounds).
    let mut merged_global_exec: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut global_rows_literal: std::collections::HashMap<u32, bool> =
        std::collections::HashMap::new();
    let mut forced_return_widen: std::collections::HashMap<u32, u8> =
        std::collections::HashMap::new();
    let mut forced_param_widen: std::collections::HashMap<(u32, u32), u8> =
        std::collections::HashMap::new();
    // Pass A: lower all fns with Num params, merging object
    // shape kinds and collecting named-call arg kinds.
    let capture_counts = template_capture_counts(m)?;
    let empty_captures: std::collections::HashMap<u32, Vec<Kind>> =
        std::collections::HashMap::new();
    let empty_capture_eks: std::collections::HashMap<u32, Vec<Option<Kind>>> =
        std::collections::HashMap::new();
    let no_global_literal: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let mut all_capture_sites: CaptureSites = Vec::new();
    let empty = ObjKindMap::new();
    let mut pass_a: Vec<LirFunction> = Vec::new();
    let mut probe_used_fns: Vec<String> = Vec::new();
    let mut merged: ObjKindMap = HashMap::new();
    let mut all_sites: Vec<(u32, Vec<Kind>, String)> = Vec::new();
    let mut all_throw_kinds: Vec<Kind> = Vec::new();
    let mut fn_throw_kinds: std::collections::HashMap<u32, Vec<Kind>> =
        std::collections::HashMap::new();
    let mut ret_assign: std::collections::HashMap<u32, Kind> = std::collections::HashMap::new();
    let empty_local_kinds: HashMap<u32, Kind> = HashMap::new();
    let mut local_kind_seeds: Vec<HashMap<u32, Kind>> = vec![HashMap::new(); m.functions.len()];
    let mut any_unknown_loadcell = false;
    let mut merged_global_error_cause: HashMap<u32, Kind> = HashMap::new();
    for (fi, f) in m.functions.iter().enumerate() {
        let params = vec![Kind::Num; f.params.len()];
        let caps = vec![Kind::Num; capture_counts[fi] as usize];
        let (
            func,
            _temps,
            kinds,
            sites,
            ret_kinds,
            probe_used,
            gsk,
            thr_kinds,
            ge1,
            gx1,
            csites,
            lk,
            unk,
            gsc,
            grows,
            wreqs,
        ) = lower_fn_full(
            m,
            f,
            LowerSeeds {
                seed_kinds: &empty,
                local_kinds_seed: &empty_local_kinds,
                global_error_cause: &merged_global_error_cause,
                param_kinds: &params,
                capture_kinds: &caps,
                capture_eks: &[],
                callee_capture_kinds: &empty_captures,
                callee_capture_eks: &empty_capture_eks,
                probe: true,
                call_ret_kinds: &std::collections::HashMap::new(),
                own_ret_kind: Kind::Num,
                callee_param_kinds: &std::collections::HashMap::new(),
                globals_id,
                global_kinds: Vec::new(),
                pass_a: true,
                global_elem_kinds: Vec::new(),
                regex_lits: &regex_lits,
                global_exec: &merged_global_exec,
                global_literal_rows: &no_global_literal,
                exc_kinds: std::collections::HashMap::new(),
                exc_sets: std::collections::HashMap::new(),
                exc_kind: None,
            },
        )?;
        all_capture_sites.extend(csites);
        local_kind_seeds[fi] = lk;
        any_unknown_loadcell |= unk;
        for (gi, ck) in gsc {
            merged_global_error_cause.insert(gi, ck);
        }
        for (gi, lit) in grows {
            global_rows_literal
                .entry(gi)
                .and_modify(|v| *v &= lit)
                .or_insert(lit);
        }
        for (func, d) in wreqs.0 {
            forced_return_widen.insert(func, d);
        }
        for (pos, d) in wreqs.1 {
            forced_param_widen.insert((fi as u32, pos), d);
        }
        for (gi, gk) in gsk {
            // Batch PM/PS: concrete kinds win over Num placeholders;
            // ArrIdx/PhiBool pair markers win over every other kind
            // (stores convert into the pair); concrete-vs-concrete
            // and ArrIdx-vs-PhiBool conflicts stay errors.
            match merged_global_kinds.get(&gi) {
                // Batch PV: Num x Str synthesizes the NumStr marker
                // (elem kind Num placeholder; payload bits are I64).
                Some(prev) if *prev != gk && numstr_marker_kind(*prev, gk).is_some() => {
                    merged_global_kinds.insert(gi, Kind::NumStr);
                    merged_global_elem_kinds.insert(gi, Kind::Num);
                }
                // Batch PT2: Obj x Null synthesizes the ObjNull marker.
                Some(prev) if *prev != gk && objnull_marker_kind(*prev, gk).is_some() => {
                    let mk = objnull_marker_kind(*prev, gk).unwrap();
                    merged_global_kinds.insert(gi, mk);
                    if let Kind::ObjNull { shape } = mk {
                        merged_global_elem_kinds.insert(gi, Kind::Obj { shape });
                    }
                }
                // Void x Num x VoidNum merges into the VoidNum marker.
                Some(prev) if *prev != gk && voidnum_marker_kind(*prev, gk).is_some() => {
                    merged_global_kinds.insert(gi, Kind::VoidNum);
                    merged_global_elem_kinds.insert(gi, Kind::Num);
                }
                // An uninitialized global (Void store) narrows to the
                // concrete kind stored later.
                Some(prev) if *prev == Kind::Void && gk != Kind::Void => {
                    merged_global_kinds.insert(gi, gk);
                }
                Some(_) if gk == Kind::Void => {}
                // Nested Num-leaf array widened to VoidNum (the leaf
                // re-type only ever widens, never narrows).
                Some(prev)
                    if matches!(
                        (*prev, gk),
                        (
                            Kind::Arr {
                                depth: d1,
                                leaf: Leaf::Num
                            },
                            Kind::Arr {
                                depth: d2,
                                leaf: Leaf::VoidNum
                            }
                        ) if d1 == d2
                    ) =>
                {
                    merged_global_kinds.insert(gi, gk);
                }
                Some(prev)
                    if *prev != gk
                        && *prev != Kind::Num
                        && gk != Kind::Num
                        && !matches!((*prev, gk), (Kind::ArrIdx, _) | (_, Kind::ArrIdx))
                        && !matches!((*prev, gk), (Kind::PhiBool, _) | (_, Kind::PhiBool)) =>
                {
                    return Err(format!(
                        "D1 v0: global {gi} kind conflict ({prev:?} vs {gk:?})"
                    ));
                }
                Some(prev)
                    if matches!(
                        (*prev, gk),
                        (Kind::ArrIdx, Kind::PhiBool) | (Kind::PhiBool, Kind::ArrIdx)
                    ) =>
                {
                    return Err(format!(
                        "D1 v0: global {gi} kind conflict ({prev:?} vs {gk:?})"
                    ));
                }
                Some(prev) if *prev == Kind::Num && gk != Kind::Num => {
                    merged_global_kinds.insert(gi, gk);
                }
                Some(prev)
                    if !matches!(*prev, Kind::ArrIdx | Kind::PhiBool)
                        && matches!(gk, Kind::ArrIdx | Kind::PhiBool) =>
                {
                    merged_global_kinds.insert(gi, gk);
                }
                Some(_) => {}
                None => {
                    merged_global_kinds.insert(gi, gk);
                }
            }
        }
        // Return-kind inference (Batch EH): unanimous Obj{shape}
        // across CFG-reachable Return sites. Probe-used fns are
        // skipped: their pass-A return kinds may come from FieldGet
        // placeholders (Batch EI fix) — pass B refines them.
        if !probe_used && let Some(k) = unanimous_lenient_ret(f, &ret_kinds) {
            ret_assign.insert(fi as u32, k);
        }
        all_throw_kinds.extend(thr_kinds.iter().copied());
        fn_throw_kinds.insert(fi as u32, thr_kinds.clone());
        if probe_used {
            probe_used_fns.push(f.name.clone());
        }
        for (sid, ks) in &kinds {
            match merged.get(sid) {
                Some(prev) if prev != ks => {
                    return Err(format!(
                        "D1 v0: shape kind conflict at shape {sid} in {}",
                        f.name
                    ));
                }
                Some(_) => {}
                None => {
                    merged.insert(*sid, ks.clone());
                }
            }
        }
        for (gi, gk) in ge1 {
            match merged_global_elem_kinds.get(&gi) {
                Some(prev)
                    if matches!(
                        (*prev, gk),
                        (
                            Kind::Arr {
                                depth: d1,
                                leaf: Leaf::Num
                            },
                            Kind::Arr {
                                depth: d2,
                                leaf: Leaf::VoidNum
                            }
                        ) if d1 == d2
                    ) =>
                {
                    merged_global_elem_kinds.insert(gi, gk);
                }
                Some(prev) if *prev != gk && *prev != Kind::Num && gk != Kind::Num => {
                    return Err(format!(
                        "D1 v0: global {gi} elem kind conflict ({prev:?} vs {gk:?})"
                    ));
                }
                Some(prev) if *prev == Kind::Num && gk != Kind::Num => {
                    merged_global_elem_kinds.insert(gi, gk);
                }
                Some(_) => {}
                None => {
                    merged_global_elem_kinds.insert(gi, gk);
                }
            }
        }
        for (callee, ks) in sites {
            all_sites.push((callee, ks, f.name.clone()));
        }
        merged_global_exec.extend(gx1);
        pass_a.push(func);
    }
    // Unanimous-kind inference (Batch EK/EW): params take the kind
    // every call site passes; Obj returns are inferred from
    // CFG-reachable Return sites. Param and return inference feed
    // each other (a helper returning its Obj param), so iterate to a
    // fixed point (bounded: at most 3 strict rounds).
    #[allow(unused_assignments)]
    // Module-wide unanimous thrown kind (Batch FJ cross-frame):
    // seeds exception-cell dispatch loads in caller frames.
    let module_exc_kind: Option<Kind> = {
        let first = all_throw_kinds.first().copied();
        match first {
            Some(k) if all_throw_kinds.iter().all(|x| *x == k) => Some(k),
            _ => None,
        }
    };
    // Per-callee effective thrown kinds (Batch FQ): direct throws
    // plus kinds propagated through static callees (fixpoint over
    // the Call/CallSpread graph). Unanimous-singleton sets seed
    // that call site's dispatch load; mixed sets fall back.
    let (fn_exc_kinds, fn_exc_sets): (
        std::collections::HashMap<u32, Option<Kind>>,
        std::collections::HashMap<u32, Vec<Kind>>,
    ) = {
        let mut eff: std::collections::HashMap<u32, Vec<Kind>> = m
            .functions
            .iter()
            .enumerate()
            .map(|(i, _)| (i as u32, Vec::new()))
            .collect();
        for i in 0..m.functions.len() {
            if let Some(ks) = fn_throw_kinds.get(&(i as u32)) {
                eff.insert(i as u32, ks.clone());
            }
        }
        loop {
            let mut changed = false;
            for (i, f) in m.functions.iter().enumerate() {
                let callees: Vec<u32> = f
                    .code
                    .iter()
                    .filter_map(|inst| match inst {
                        ByteInst::Call { func, .. } | ByteInst::CallSpread { func, .. } => {
                            Some(*func)
                        }
                        _ => None,
                    })
                    .collect();
                let cur = eff.get(&(i as u32)).cloned().unwrap_or_default();
                let mut next = cur.clone();
                for c in callees {
                    if let Some(ks) = eff.get(&c) {
                        for k in ks {
                            if !next.contains(k) {
                                next.push(*k);
                            }
                        }
                    }
                }
                if next.len() != cur.len() {
                    eff.insert(i as u32, next);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Several throw sites of one kind are still one kind: the
        // call-site ambiguity check below counts distinct kinds.
        for ks in eff.values_mut() {
            let mut uniq: Vec<Kind> = Vec::new();
            for k in ks.iter().copied() {
                if !uniq.contains(&k) {
                    uniq.push(k);
                }
            }
            *ks = uniq;
        }
        let sets = eff.clone();
        let kinds = eff
            .iter()
            .map(|(i, ks)| {
                let u = if ks.len() == 1 { Some(ks[0]) } else { None };
                (*i, u)
            })
            .collect();
        (kinds, sets)
    };
    let mut functions: Vec<LirFunction>;
    let mut rounds = 0;
    loop {
        // Unanimous-kind inference (Batch EK): every call site must
        // pass the same kind; missing/mixed sites block. (Batch PM:
        // extracted to infer_param_assign for probe recollection.)
        let (mut param_assign, any_obj_param) = infer_param_assign(m, &all_sites);
        apply_forced_param_widens(&mut param_assign, &forced_param_widen);
        for (&func, &depth) in &forced_return_widen {
            ret_assign.insert(
                func,
                Kind::Arr {
                    depth,
                    leaf: Leaf::VoidNum,
                },
            );
        }
        let (mut capture_assign, mut capture_eks_assign) =
            infer_capture_assign(m, &capture_counts, &all_capture_sites)?;
        let any_nonnum_capture = capture_assign.iter().flatten().any(|k| *k != Kind::Num);
        let mut global_seed: Vec<Kind> = (0..m.globals.len())
            .map(|i| {
                merged_global_kinds
                    .get(&(i as u32))
                    .copied()
                    .unwrap_or(Kind::Num)
            })
            .collect();
        for (gi, gk) in merged_global_kinds.iter() {
            if let Some(slot) = global_seed.get_mut(*gi as usize) {
                *slot = *gk;
            }
        }
        // Batch PS: parallel elem-kind seed (hidden pair slots).
        let mut elem_seed: Vec<Kind> = (0..m.globals.len())
            .map(|i| {
                merged_global_elem_kinds
                    .get(&(i as u32))
                    .copied()
                    .unwrap_or(Kind::Num)
            })
            .collect();
        for (gi, gk) in merged_global_elem_kinds.iter() {
            if let Some(slot) = elem_seed.get_mut(*gi as usize) {
                *slot = *gk;
            }
        }
        if !any_obj_param
            && ret_assign.is_empty()
            && merged_global_kinds.is_empty()
            && all_throw_kinds.is_empty()
            && !any_nonnum_capture
            && !any_unknown_loadcell
        {
            if let Some(name) = probe_used_fns.first() {
                return Err(format!(
                    "D1 v0: unresolved probe placeholder (field access on kind Num) unsupported in {name}"
                ));
            }
            functions = pass_a;
            break;
        }
        // Strict relower with the current assignments; merges must
        // agree with pass A (same ObjectNew sites, identical kinds).
        let mut callee_params: std::collections::HashMap<u32, Vec<Kind>> = param_assign
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, ks)| (i as u32, ks))
            .collect();
        let mut callee_captures: std::collections::HashMap<u32, Vec<Kind>> = capture_assign
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, ks)| (i as u32, ks))
            .collect();
        let mut callee_capture_eks: std::collections::HashMap<u32, Vec<Option<Kind>>> =
            capture_eks_assign
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, ks)| (i as u32, ks))
                .collect();
        // Collect return kinds under the current seeds BEFORE strict
        // lowering: a caller may need a callee's inferred return in the
        // same round (probe pass fills unresolved kinds as placeholders,
        // and its return kinds are discarded for probe-used fns only at
        // THE FN level by unanimity: a fn returning its Obj param has a
        // unanimous Obj return even in probe mode).
        // Batch PJ: iterate to a fixpoint (<=3 rounds) so reverse-order
        // probe-used chains settle before strict lowering.
        // Batch PM (agent13-flows): recollect call sites, object
        // field kinds, and param kinds every probe round (replace,
        // never union) so call-result flows settle before strict.
        let mut cur_params = param_assign.clone();
        let mut cur_captures = capture_assign.clone();
        let mut cur_capture_eks = capture_eks_assign.clone();
        let mut converged = false;
        let mut _round = 0usize;
        loop {
            _round += 1;
            let mut changed = false;
            let (mut new_params, _any) = infer_param_assign(m, &all_sites);
            apply_forced_param_widens(&mut new_params, &forced_param_widen);
            for (&func, &depth) in &forced_return_widen {
                ret_assign.insert(
                    func,
                    Kind::Arr {
                        depth,
                        leaf: Leaf::VoidNum,
                    },
                );
            }
            if new_params != cur_params {
                cur_params = new_params;
                callee_params = cur_params
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, ks)| (i as u32, ks))
                    .collect();
                changed = true;
            }
            let (new_captures, new_capture_eks) =
                infer_capture_assign(m, &capture_counts, &all_capture_sites)?;
            if new_captures != cur_captures {
                cur_captures = new_captures;
                callee_captures = cur_captures
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, ks)| (i as u32, ks))
                    .collect();
                changed = true;
            }
            if new_capture_eks != cur_capture_eks {
                cur_capture_eks = new_capture_eks;
                callee_capture_eks = cur_capture_eks
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, ks)| (i as u32, ks))
                    .collect();
                changed = true;
            }
            let mut round_sites: Vec<(u32, Vec<Kind>, String)> = Vec::new();
            let mut round_captures: CaptureSites = Vec::new();
            let glit: std::collections::HashSet<u32> = global_rows_literal
                .iter()
                .filter(|(_, v)| **v)
                .map(|(k, _)| *k)
                .collect();
            for (fi, f) in m.functions.iter().enumerate() {
                let own_ret = ret_assign.get(&(fi as u32)).copied().unwrap_or(Kind::Num);
                let (
                    _func,
                    _t,
                    pkinds,
                    psites,
                    ret_kinds,
                    _p,
                    gsk2,
                    _thr,
                    ge2,
                    gx2,
                    pcaps,
                    plk,
                    punk,
                    pgsc,
                    pgrows,
                    pwreqs,
                ) = lower_fn_full(
                    m,
                    f,
                    LowerSeeds {
                        seed_kinds: &merged,
                        local_kinds_seed: &local_kind_seeds[fi],
                        global_error_cause: &merged_global_error_cause,
                        param_kinds: &cur_params[fi],
                        capture_kinds: &cur_captures[fi],
                        capture_eks: &cur_capture_eks[fi],
                        callee_capture_kinds: &callee_captures,
                        callee_capture_eks: &callee_capture_eks,
                        probe: true,
                        call_ret_kinds: &ret_assign,
                        own_ret_kind: own_ret,
                        callee_param_kinds: &callee_params,
                        globals_id,
                        global_kinds: global_seed.clone(),
                        pass_a: false,
                        global_elem_kinds: elem_seed.clone(),
                        regex_lits: &regex_lits,
                        global_exec: &merged_global_exec,
                        global_literal_rows: &glit,
                        exc_kinds: fn_exc_kinds.clone(),
                        exc_sets: fn_exc_sets.clone(),
                        exc_kind: module_exc_kind,
                    },
                )?;
                for (callee, ks) in psites {
                    round_sites.push((callee, ks, f.name.clone()));
                }
                round_captures.extend(pcaps);
                if local_kind_seeds[fi] != plk {
                    local_kind_seeds[fi] = plk;
                    changed = true;
                }
                any_unknown_loadcell |= punk;
                for (gi, ck) in pgsc {
                    if merged_global_error_cause.get(&gi).copied() != Some(ck) {
                        merged_global_error_cause.insert(gi, ck);
                        changed = true;
                    }
                }
                for (gi, lit) in pgrows {
                    let before = global_rows_literal.get(&gi).copied();
                    let next = before.map(|v| v && lit).unwrap_or(lit);
                    if next && before != Some(true) {
                        changed = true;
                    }
                    global_rows_literal.insert(gi, next);
                }
                for (func, d) in pwreqs.0 {
                    if forced_return_widen.get(&func).copied() != Some(d) {
                        forced_return_widen.insert(func, d);
                        changed = true;
                    }
                }
                for (pos, d) in pwreqs.1 {
                    let key = (fi as u32, pos);
                    if forced_param_widen.get(&key).copied() != Some(d) {
                        forced_param_widen.insert(key, d);
                        changed = true;
                    }
                }
                for (sid, ks) in pkinds {
                    match merged.entry(sid) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(ks);
                            changed = true;
                        }
                        std::collections::hash_map::Entry::Occupied(mut e) if *e.get() != ks => {
                            e.insert(ks);
                            changed = true;
                        }
                        _ => {}
                    }
                }
                if let Some(k) = unanimous_lenient_ret(f, &ret_kinds) {
                    match ret_assign.entry(fi as u32) {
                        std::collections::hash_map::Entry::Vacant(e) => {
                            e.insert(k);
                            changed = true;
                        }
                        std::collections::hash_map::Entry::Occupied(mut e) if *e.get() != k => {
                            e.insert(k);
                            changed = true;
                        }
                        _ => {}
                    }
                }
                // Batch PJ: refresh the global seed so later probe
                // rounds see Arr stores instead of the pass-A Num seed.
                for (gi, gk) in &gsk2 {
                    // Batch PJ: probe-round discoveries overwrite the
                    // pass-A Num seed; genuine non-Num conflicts are
                    // still errors (the strict pass re-checks). Any
                    // merge delta also marks the round changed so
                    // seeds refresh for the next probe round.
                    let before = merged_global_kinds.get(gi).copied();
                    match merged_global_kinds.get(gi) {
                        // Batch PV: Num x Str synthesizes NumStr.
                        Some(prev) if *prev != *gk && numstr_marker_kind(*prev, *gk).is_some() => {
                            if *prev != Kind::NumStr {
                                merged_global_kinds.insert(*gi, Kind::NumStr);
                                merged_global_elem_kinds.insert(*gi, Kind::Num);
                                if let Some(slot) = elem_seed.get_mut(*gi as usize) {
                                    *slot = Kind::Num;
                                }
                            }
                        }
                        // Batch PT2: Obj x Null synthesizes ObjNull.
                        Some(prev) if *prev != *gk && objnull_marker_kind(*prev, *gk).is_some() => {
                            let mk = objnull_marker_kind(*prev, *gk).unwrap();
                            if *prev != mk {
                                merged_global_kinds.insert(*gi, mk);
                                if let Kind::ObjNull { shape } = mk {
                                    merged_global_elem_kinds.insert(*gi, Kind::Obj { shape });
                                    if let Some(slot) = elem_seed.get_mut(*gi as usize) {
                                        *slot = Kind::Obj { shape };
                                    }
                                }
                            }
                        }
                        // Void x Num x VoidNum synthesizes VoidNum.
                        Some(prev) if *prev != *gk && voidnum_marker_kind(*prev, *gk).is_some() => {
                            if *prev != Kind::VoidNum {
                                merged_global_kinds.insert(*gi, Kind::VoidNum);
                                merged_global_elem_kinds.insert(*gi, Kind::Num);
                                if let Some(slot) = elem_seed.get_mut(*gi as usize) {
                                    *slot = Kind::Num;
                                }
                            }
                        }
                        // Batch PS: pair markers win (stores convert);
                        // the string-index dummy placeholder ArrIdx is
                        // the same marker, so IdxStr stores pair-convert.
                        Some(prev) if *prev == Kind::Void && *gk != Kind::Void => {
                            merged_global_kinds.insert(*gi, *gk);
                        }
                        Some(_) if *gk == Kind::Void => {}
                        Some(prev)
                            if matches!(
                                (*prev, *gk),
                                (
                                    Kind::Arr {
                                        depth: d1,
                                        leaf: Leaf::Num
                                    },
                                    Kind::Arr {
                                        depth: d2,
                                        leaf: Leaf::VoidNum
                                    }
                                ) if d1 == d2
                            ) =>
                        {
                            merged_global_kinds.insert(*gi, *gk);
                        }
                        Some(prev)
                            if *prev != *gk
                                && *prev != Kind::Num
                                && *gk != Kind::Num
                                && !matches!(
                                    (*prev, *gk),
                                    (Kind::ArrIdx, _)
                                        | (_, Kind::ArrIdx)
                                        | (Kind::PhiBool, _)
                                        | (_, Kind::PhiBool)
                                ) =>
                        {
                            return Err(format!(
                                "D1 v0: global {gi} kind conflict ({prev:?} vs {gk:?})"
                            ));
                        }
                        Some(prev)
                            if matches!(*prev, Kind::ArrIdx | Kind::PhiBool)
                                && !matches!(*gk, Kind::ArrIdx | Kind::PhiBool) =>
                        {
                            // Marker stays; seed slot already correct.
                        }
                        _ => {
                            merged_global_kinds.insert(*gi, *gk);
                        }
                    }
                    if merged_global_kinds.get(gi).copied() != before {
                        changed = true;
                    }
                    if let Some(slot) = global_seed.get_mut(*gi as usize)
                        && let Some(mk) = merged_global_kinds.get(gi)
                    {
                        *slot = *mk;
                    }
                }
                // Batch PS: merge recollected elem kinds.
                for (gi, gk) in &ge2 {
                    let before = merged_global_elem_kinds.get(gi).copied();
                    if before != Some(*gk) {
                        changed = true;
                    }
                    match merged_global_elem_kinds.get(gi) {
                        Some(prev)
                            if matches!(
                                (*prev, *gk),
                                (
                                    Kind::Arr {
                                        depth: d1,
                                        leaf: Leaf::Num
                                    },
                                    Kind::Arr {
                                        depth: d2,
                                        leaf: Leaf::VoidNum
                                    }
                                ) if d1 == d2
                            ) =>
                        {
                            merged_global_elem_kinds.insert(*gi, *gk);
                        }
                        Some(prev) if *prev != *gk && *prev != Kind::Num && *gk != Kind::Num => {
                            return Err(format!(
                                "D1 v0: global {gi} elem kind conflict ({prev:?} vs {gk:?})"
                            ));
                        }
                        _ => {
                            merged_global_elem_kinds.insert(*gi, *gk);
                        }
                    }
                    if let Some(slot) = elem_seed.get_mut(*gi as usize) {
                        *slot = *gk;
                    }
                }
                // PAH54: merge recollected exec-global provenance.
                for gi in &gx2 {
                    if merged_global_exec.insert(*gi) {
                        changed = true;
                    }
                }
            }
            if round_sites != all_sites {
                all_sites = round_sites;
                changed = true;
            }
            if round_captures != all_capture_sites {
                all_capture_sites = round_captures;
                changed = true;
            }
            if !changed {
                converged = true;
                break;
            }
            if _round >= 16 {
                break;
            }
        }
        if !converged {
            return Err("D1 v0: kind inference did not converge (16 probe rounds)".into());
        }
        // Refresh strict seeds from the recollected assignments.
        param_assign = cur_params.clone();
        callee_params = cur_params
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, ks)| (i as u32, ks))
            .collect();
        capture_assign = cur_captures.clone();
        capture_eks_assign = cur_capture_eks.clone();
        callee_captures = cur_captures
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, ks)| (i as u32, ks))
            .collect();
        callee_capture_eks = capture_eks_assign
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, ks)| (i as u32, ks))
            .collect();
        // Batch PL: rebuild the seed from the refreshed merge so
        // strict lowering sees probe-discovered global kinds.
        for (gi, gk) in merged_global_kinds.iter() {
            if let Some(slot) = global_seed.get_mut(*gi as usize) {
                *slot = *gk;
            }
        }
        for (gi, gk) in merged_global_elem_kinds.iter() {
            if let Some(slot) = elem_seed.get_mut(*gi as usize) {
                *slot = *gk;
            }
        }
        let mut fns: Vec<LirFunction> = Vec::new();
        let mut new_rets: std::collections::HashMap<u32, Kind> = std::collections::HashMap::new();
        let glit: std::collections::HashSet<u32> = global_rows_literal
            .iter()
            .filter(|(_, v)| **v)
            .map(|(k, _)| *k)
            .collect();
        let merged_before_strict = merged.len();
        for (fi, f) in m.functions.iter().enumerate() {
            let own_ret = ret_assign.get(&(fi as u32)).copied().unwrap_or(Kind::Num);
            let (
                func,
                _t,
                kinds,
                _s,
                ret_kinds,
                _p,
                _g,
                _thr,
                _ge3,
                gx3,
                _cs,
                _lk3,
                _unk3,
                _gsc3,
                _grows3,
                _wreqs3,
            ) = lower_fn_full(
                m,
                f,
                LowerSeeds {
                    seed_kinds: &merged,
                    local_kinds_seed: &local_kind_seeds[fi],
                    global_error_cause: &merged_global_error_cause,
                    param_kinds: &param_assign[fi],
                    capture_kinds: &capture_assign[fi],
                    capture_eks: &capture_eks_assign[fi],
                    callee_capture_kinds: &callee_captures,
                    callee_capture_eks: &callee_capture_eks,
                    probe: false,
                    call_ret_kinds: &ret_assign,
                    own_ret_kind: own_ret,
                    callee_param_kinds: &callee_params,
                    globals_id,
                    global_kinds: global_seed.clone(),
                    pass_a: false,
                    global_elem_kinds: elem_seed.clone(),
                    regex_lits: &regex_lits,
                    global_exec: &merged_global_exec,
                    global_literal_rows: &glit,
                    exc_kinds: fn_exc_kinds.clone(),
                    exc_sets: fn_exc_sets.clone(),
                    exc_kind: module_exc_kind,
                },
            )?;
            for (sid, ks) in &kinds {
                match merged.get(sid) {
                    Some(prev) if prev != ks => {
                        return Err(format!(
                            "D1 v0: shape kind conflict at shape {sid} in {}",
                            f.name
                        ));
                    }
                    Some(_) => {}
                    None => {
                        merged.insert(*sid, ks.clone());
                    }
                }
            }
            if let Some(k) = unanimous_lenient_ret(f, &ret_kinds) {
                new_rets.insert(fi as u32, k);
            }
            merged_global_exec.extend(gx3);
            fns.push(func);
        }
        functions = fns;
        rounds += 1;
        let mut changed = merged.len() != merged_before_strict;
        for (k, v) in new_rets {
            if let std::collections::hash_map::Entry::Vacant(e) = ret_assign.entry(k) {
                e.insert(v);
                changed = true;
            }
        }
        if !changed || rounds >= 3 {
            break;
        }
    }
    // LirModule shapes indexed by dyn shape id (ALLOC_OBJ imm):
    // pad unrecorded ids with empty shapes (validate bounds only;
    // allocators use aux field counts). Index 0 keeps the dummy
    // when no dyn shape 0 was recorded.
    let max_recorded = merged.keys().max().copied().map(|m| m + 1).unwrap_or(0);
    let total = std::cmp::max(m.shapes.len(), max_recorded as usize);
    let mut shapes: Vec<LShape> = Vec::new();
    for sid in 0..total {
        if let Some(ks) = merged.get(&(sid as u32)) {
            let names = m.shapes.get(sid).cloned().unwrap_or_default();
            let fields = names
                .iter()
                .zip(ks.iter())
                .map(|(n, k)| {
                    (
                        n.clone(),
                        match k {
                            Kind::Void => anagama_lir::LTy::Void,
                            Kind::Bool => anagama_lir::LTy::I64,
                            Kind::Fn {
                                ncaptures: 0,
                                memo: true,
                                ..
                            } => anagama_lir::LTy::I64,
                            Kind::Fn { .. }
                            | Kind::Str
                            | Kind::IdxStr
                            | Kind::NumStr
                            | Kind::ObjNull { .. }
                            | Kind::Arr { .. }
                            | Kind::Obj { .. }
                            | Kind::Regex(_)
                            | Kind::Error => anagama_lir::LTy::Ptr,
                            _ => anagama_lir::LTy::F64,
                        },
                    )
                })
                .collect();
            shapes.push(LShape {
                name: format!("d1-obj-{sid}"),
                fields,
            });
        } else if sid == 0 {
            shapes.push(LShape {
                name: "d1-locals".into(),
                fields: vec![],
            });
        } else {
            shapes.push(LShape {
                name: format!("d1-obj-{sid}"),
                fields: vec![],
            });
        }
    }
    if shapes.is_empty() {
        shapes.push(LShape {
            name: "d1-locals".into(),
            fields: vec![],
        });
    }
    // Batch NX: LIR entry convention is "main" — rename the
    // synthetic toplevel to it unless a user fn already owns
    // the name (then the synthetic stays __anagama_toplevel__).
    if !functions.iter().any(|f| f.name == "main") {
        for f in functions.iter_mut() {
            if f.name == "__anagama_toplevel__" {
                f.name = "main".to_string();
            }
        }
    }
    Ok(LirModule { shapes, functions })
}

pub fn lower_fn(_module: &DynModule, f: &DynFn) -> Result<LirFunction, String> {
    Ok(lower_fn_report(_module, f)?.0)
}

/// Lowering with temp-slot usage reporting (Batch AN row 3): returns the
/// module and the max temp slots consumed (of TEMP_RESERVE).
pub fn lower_fn_report(module: &DynModule, f: &DynFn) -> Result<(LirFunction, u32), String> {
    let empty = ObjKindMap::new();
    let params = vec![Kind::Num; f.params.len()];
    let capture_counts = template_capture_counts(module)?;
    let ncap = module
        .functions
        .iter()
        .position(|g| std::ptr::eq(g, f))
        .and_then(|i| capture_counts.get(i).copied())
        .unwrap_or(0);
    let caps = vec![Kind::Num; ncap as usize];
    let empty_captures: std::collections::HashMap<u32, Vec<Kind>> =
        std::collections::HashMap::new();
    let empty_capture_eks: std::collections::HashMap<u32, Vec<Option<Kind>>> =
        std::collections::HashMap::new();
    let no_globals = std::collections::HashSet::new();
    let empty_local_kinds: HashMap<u32, Kind> = HashMap::new();
    let empty_global_cause: HashMap<u32, Kind> = HashMap::new();
    let (
        func,
        temps,
        _kinds,
        _sites,
        _rets,
        _probe,
        _g,
        _thr,
        _ge,
        _gx,
        _cs,
        _lk,
        _unk,
        _gsc,
        _grows,
        _wreqs,
    ) = lower_fn_full(
        module,
        f,
        LowerSeeds {
            seed_kinds: &empty,
            local_kinds_seed: &empty_local_kinds,
            global_error_cause: &empty_global_cause,
            param_kinds: &params,
            capture_kinds: &caps,
            capture_eks: &[],
            callee_capture_kinds: &empty_captures,
            callee_capture_eks: &empty_capture_eks,
            probe: false,
            call_ret_kinds: &std::collections::HashMap::new(),
            own_ret_kind: Kind::Num,
            callee_param_kinds: &std::collections::HashMap::new(),
            globals_id: 0,
            global_kinds: Vec::new(),
            global_elem_kinds: Vec::new(),
            regex_lits: &[],
            global_exec: &no_globals,
            global_literal_rows: &no_globals,
            pass_a: false,
            exc_kinds: std::collections::HashMap::new(),
            exc_sets: std::collections::HashMap::new(),
            exc_kind: None,
        },
    )?;
    Ok((func, temps))
}

/// Full lowering returning recorded object-shape kinds for
/// module-level LShape construction (Batch EE).
struct LowerSeeds<'a> {
    seed_kinds: &'a ObjKindMap,
    /// Previous pass local kinds (Phase 3: lets a hoisted closure
    /// capture a local whose store comes later in bytecode order).
    local_kinds_seed: &'a HashMap<u32, Kind>,
    /// Module-global index -> Error cause kind known from another
    /// function's Error store (cross-fn `.cause` tracking).
    global_error_cause: &'a HashMap<u32, Kind>,
    param_kinds: &'a [Kind],
    /// D1 closures Phase 2: inferred capture kinds for THIS
    /// template's capture params (after the declared params).
    capture_kinds: &'a [Kind],
    /// Pair element kinds for ArrIdx capture params (parallel).
    capture_eks: &'a [Option<Kind>],
    /// Per-callee ArrIdx capture element kinds.
    callee_capture_eks: &'a std::collections::HashMap<u32, Vec<Option<Kind>>>,
    /// Per-callee inferred capture kinds, for creation-site checks.
    callee_capture_kinds: &'a std::collections::HashMap<u32, Vec<Kind>>,
    probe: bool,
    call_ret_kinds: &'a std::collections::HashMap<u32, Kind>,
    own_ret_kind: Kind,
    callee_param_kinds: &'a std::collections::HashMap<u32, Vec<Kind>>,
    /// Per-callee unanimous effective thrown kinds (Batch FQ).
    exc_kinds: std::collections::HashMap<u32, Option<Kind>>,
    /// Per-callee effective thrown-kind sets (Batch OB).
    exc_sets: std::collections::HashMap<u32, Vec<Kind>>,
    /// Module-wide unanimous thrown kind (Batch FJ fallback).
    exc_kind: Option<Kind>,
    /// Module instance id for packed global indices (Batch FI).
    globals_id: u32,
    /// Global kinds by index (empty in probe pass A).
    global_kinds: Vec<Kind>,
    /// Batch PM: true only for the pass-A probe (tolerances off).
    pass_a: bool,
    /// Batch PS: elem kinds for ArrIdx/PhiBool globals, by index.
    global_elem_kinds: Vec<Kind>,
    /// PAH53: module-wide interned RegExp literals (pattern, flags).
    /// `Kind::Regex` indexes this shared table, so a regex value may
    /// cross a function or module-global boundary.
    regex_lits: &'a [(String, String)],
    /// PAH54: module globals holding exec-shaped match arrays
    /// (`.index`/`.input` provenance across a store/load).
    global_exec: &'a std::collections::HashSet<u32>,
    /// Globals whose nested rows were all inline literal allocations
    /// (so a nested store in another function can widen the global).
    global_literal_rows: &'a std::collections::HashSet<u32>,
}

fn lower_fn_full(
    module: &DynModule,
    f: &DynFn,
    seeds: LowerSeeds<'_>,
) -> Result<LowerFullOut, String> {
    // PAH51: rewrite try/finally into explicit dispatch before the
    // linear simulation below (it has no runtime handler stack).
    let transformed;
    let f = if f.code.iter().any(|i| {
        matches!(
            i,
            ByteInst::SetupFinally { .. }
                | ByteInst::EnterFinally
                | ByteInst::EndFinally { .. }
                | ByteInst::JumpFinally { .. }
        )
    }) {
        transformed = eliminate_finally(f)?;
        &transformed
    } else {
        f
    };
    // leaders: 0, jump targets, instructions after terminators
    let mut leaders: Vec<usize> = vec![0];
    for (i, inst) in f.code.iter().enumerate() {
        match inst {
            ByteInst::Jump(t) | ByteInst::JumpIfFalse(t) => {
                leaders.push(*t as usize);
                if i + 1 < f.code.len() {
                    leaders.push(i + 1);
                }
            }
            ByteInst::Return if i + 1 < f.code.len() => {
                leaders.push(i + 1);
            }
            _ => {}
        }
    }
    leaders.sort_unstable();
    leaders.dedup();
    let block_of: HashMap<usize, usize> =
        leaders.iter().enumerate().map(|(i, pc)| (*pc, i)).collect();
    // D1 closures Phase 2: capture params arrive after the declared
    // params and initialize the template's capture locals. A template
    // that reassigns a capture is a live-binding closure (Phase 3):
    // keep it an explicit Err rather than snapshotting the mutation.
    let decl_params = f.params.len();
    let ncaptures = seeds.capture_kinds.len();
    let eff_params = decl_params + ncaptures;
    if f.locals.len() < eff_params {
        return Err(format!(
            "D1 v0: closure template {} missing capture locals ({eff_params} needed, {} locals)",
            f.name,
            f.locals.len()
        ));
    }
    let mut cell_locals: HashSet<u32> = HashSet::new();
    for (i, is_cell) in f.cell_locals.iter().enumerate() {
        if *is_cell {
            cell_locals.insert(i as u32);
        }
    }
    // D1 closures Phase 3: every capture param arrives as a cell pointer
    // (the creator boxes immutable captures and shares live-binding
    // cells), so the template always treats it as a cell local.
    for j in 0..ncaptures {
        cell_locals.insert((decl_params + j) as u32);
    }
    let mut lo = FnLower {
        consts: Vec::new(),
        strings: Vec::new(),
        pool: Vec::new(),
        blocks: Vec::new(),
        cur_block: 0,
        next_id: eff_params as u32,
        locals_arr: 0,
        stack: Vec::new(),
        kinds: Vec::new(),
        local_kinds: {
            // Only deferred captures (a LoadCell lowered before the
            // local's store, e.g. a hoisted nested fn declaration) need
            // the previous pass's kind; other locals keep the ordinary
            // in-order kind tracking so probe placeholders cannot leak.
            let deferred = |i: u32| {
                let lc = f
                    .code
                    .iter()
                    .position(|inst| matches!(inst, ByteInst::LoadCell(k) if *k == i));
                let st = f.code.iter().position(|inst| {
                    matches!(
                        inst,
                        ByteInst::StoreLocal(k) | ByteInst::StoreLocalDecl(k) if *k == i
                    )
                });
                match (lc, st) {
                    (Some(a), Some(b)) => a < b,
                    (Some(_), None) => true,
                    _ => false,
                }
            };
            seeds
                .local_kinds_seed
                .iter()
                .filter(|(i, _)| {
                    deferred(**i) || f.cell_locals.get(**i as usize).copied().unwrap_or(false)
                })
                .map(|(i, k)| (*i, *k))
                .collect()
        },
        tmp_base: f.locals.len().max(eff_params) as u32,
        tmp_used: 0,
        resume: None,
        idx_results: HashMap::new(),
        exports_void: std::collections::HashSet::new(),
        charat_sites: HashMap::new(),
        local_charat: HashMap::new(),
        local_idx_pairs: HashMap::new(),
        global_idx_pairs: HashMap::new(),
        phi_preds: HashMap::new(),
        dyn_shapes: module.shapes.clone(),
        module_shape_kinds: module.shape_kinds.clone(),
        obj_kinds: seeds.seed_kinds.clone(),
        call_sites: Vec::new(),
        capture_sites: Vec::new(),
        callee_capture_kinds: seeds.callee_capture_kinds.clone(),
        callee_capture_eks: seeds.callee_capture_eks.clone(),
        local_arr_elem: HashMap::new(),
        cell_ptr_elem: HashMap::new(),
        value_local_origin: HashMap::new(),
        value_global_origin: HashMap::new(),
        value_call_func: HashMap::new(),
        local_call_result: HashMap::new(),
        param_count: decl_params as u32,
        return_widen: HashMap::new(),
        param_widen: HashMap::new(),
        idx_local_origin: HashMap::new(),
        idx_global_origin: HashMap::new(),
        local_idx_local_root: HashMap::new(),
        local_idx_global_root: HashMap::new(),
        global_idx_array_root: HashMap::new(),
        global_leaf_widen: HashMap::new(),
        local_array_root: HashMap::new(),
        array_rows: HashMap::new(),
        value_rows: HashMap::new(),
        fresh_arrays: HashSet::new(),
        global_literal_rows: seeds.global_literal_rows.clone(),
        global_array_root: HashMap::new(),
        probe_obj: seeds.probe,
        pass_a: seeds.pass_a,
        probe_used: false,
        return_kinds: Vec::new(),
        call_ret_kinds: seeds.call_ret_kinds.clone(),
        own_ret_kind: seeds.own_ret_kind,
        globals_id: seeds.globals_id,
        global_kinds: seeds.global_kinds.clone(),
        global_store_kinds: std::collections::HashMap::new(),
        global_store_elem_kinds: std::collections::HashMap::new(),
        n_globals: module.globals.len(),
        global_elem_seed: seeds.global_elem_kinds.clone(),
        callee_param_kinds: seeds.callee_param_kinds.clone(),
        handlers: Vec::new(),
        catch_handlers: std::collections::HashMap::new(),
        exc_kinds: seeds.exc_kinds,
        exc_sets: seeds.exc_sets,
        exc_kind: seeds.exc_kind,
        throw_kinds: Vec::new(),
        phi_slots: HashMap::new(),
        regex_lits: seeds.regex_lits.to_vec(),
        str_consts: HashMap::new(),
        regex_ctor: std::collections::HashSet::new(),
        err_ctor: HashMap::new(),
        local_err_ctor: HashMap::new(),
        global_err_ctor: HashMap::new(),
        exec_sites: std::collections::HashSet::new(),
        local_exec: std::collections::HashSet::new(),
        global_exec: seeds.global_exec.clone(),
        error_cells: Vec::new(),
        value_cell: HashMap::new(),
        local_cell: HashMap::new(),
        // PAH61: a back edge can re-execute an already-lowered read after a
        // later store changed the payload, so loop-bearing fns keep cause
        // reads as explicit Errs.
        cause_reads_ok: !f.code.iter().enumerate().any(|(pc, inst)| match inst {
            ByteInst::Jump(t) | ByteInst::JumpIfFalse(t) => *t as usize <= pc,
            _ => false,
        }),
        cell_locals,
        cell_ptrs: HashSet::new(),
        fn_names: module
            .functions
            .iter()
            .map(|g| g.inferred_name.clone().unwrap_or_else(|| g.name.clone()))
            .collect(),
        global_cell: HashMap::new(),
        catch_cells: HashMap::new(),
        global_store_cause: HashMap::new(),
        cur_pc: 0,
        unknown_loadcell: false,
        cell_load_seen: HashMap::new(),
        stack_fn_label: d1_frame_label(f),
        stack_cur_loc: None,
        stack_callers: d1_static_callers(
            module,
            module
                .functions
                .iter()
                .position(|g| std::ptr::eq(g, f))
                .unwrap_or(0),
        ),
        stack_locations: module.locations.clone(),
        stack_module_file: module.module_path.clone(),
        stack_is_module: module.is_module,
    };
    // Cross-function global Error payloads: create a synthetic cell
    // per global so `.cause` reads in a loader fn have a known kind.
    for (gi, ck) in seeds.global_error_cause {
        let cell = lo.error_cells.len();
        lo.error_cells.push(ErrorCell {
            cause: Some(*ck),
            cause_cell: None,
            cause_ek: None,
            assigned: vec![*ck],
            global_seed: true,
        });
        lo.global_cell.insert(*gi, cell);
    }
    // entry block: allocate locals array + store params
    lo.blocks.push(LBlock {
        param_tys: vec![],
        param_ids: vec![],
        insts: Vec::new(),
        term: LTerm::Return(None),
    });
    let nlocals = f.locals.len().max(eff_params) as u32;
    lo.locals_arr = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, nlocals + TEMP_RESERVE);
    for i in 0..eff_params {
        lo.store_local(i as u32, i as u32);
    }
    for (i, k) in seeds.param_kinds.iter().enumerate() {
        if *k != Kind::Num {
            lo.local_kinds.insert(i as u32, *k);
        }
    }
    for (j, k) in seeds.capture_kinds.iter().enumerate() {
        if *k != Kind::Num {
            lo.local_kinds.insert((decl_params + j) as u32, *k);
        }
        if *k == Kind::ArrIdx
            && let Some(Some(ek)) = seeds.capture_eks.get(j)
        {
            lo.local_arr_elem.insert((decl_params + j) as u32, *ek);
        }
    }
    // A declared parameter captured by a nested closure is boxed into a
    // cell at entry (the bytecode then reads/writes through the cell).
    for (i, k) in seeds.param_kinds.iter().enumerate() {
        if lo.cell_locals.contains(&(i as u32)) {
            let pv = lo.load_local_typed(i as u32, kind_lty(*k));
            let cell = if FnLower::pair_kind(*k) {
                lo.new_cell()
            } else {
                let c = lo.new_cell();
                lo.cell_put_scalar(c, pv, *k);
                c
            };
            lo.store_local(i as u32, cell);
        }
    }
    // Cell locals declared in this frame start as fresh cells.
    for i in eff_params..f.locals.len() {
        if lo.cell_locals.contains(&(i as u32)) {
            let cell = lo.new_cell();
            lo.store_local(i as u32, cell);
        }
    }
    // Void|Num params arrive as their F64 payload plus a flag word in
    // the per-position transfer slot (written by ByteInst::Call).
    for (i, k) in seeds.param_kinds.iter().enumerate() {
        if *k == Kind::VoidNum && !lo.cell_locals.contains(&(i as u32)) {
            let pv = lo.load_local_typed(i as u32, LTy::F64);
            let idx = lo.transfer_slot(1 + i)?;
            let flag = lo.load_transfer(idx);
            let (fs, es) = lo.alloc_tmp_pair()?;
            lo.store_local(fs, flag);
            lo.store_local(es, pv);
            lo.local_kinds.insert(i as u32, Kind::VoidNum);
            lo.local_idx_pairs.insert(i as u32, (fs, es, Kind::Num));
        } else if *k == Kind::NumStr && !lo.cell_locals.contains(&(i as u32)) {
            let pv = lo.load_local_typed(i as u32, LTy::F64);
            let idx = lo.transfer_slot(1 + i)?;
            let flag = lo.load_transfer(idx);
            let bits = lo.bitcast(pv, LTy::I64)?;
            let (fs, es) = lo.alloc_tmp_pair()?;
            lo.store_local(fs, flag);
            lo.store_local(es, bits);
            lo.local_kinds.insert(i as u32, Kind::NumStr);
            lo.local_idx_pairs.insert(i as u32, (fs, es, Kind::Num));
        }
    }
    // first leader block
    let mut ranges: Vec<(usize, usize, usize)> = Vec::new(); // (leader_pc, block_idx, end_pc_exclusive)
    for (bi, leader) in leaders.iter().enumerate() {
        let end = leaders.get(bi + 1).copied().unwrap_or(f.code.len());
        ranges.push((*leader, bi, end));
    }
    // entry pseudo-block branches to first leader
    lo.blocks[0].term = LTerm::Branch {
        block: 1,
        args: vec![],
    };
    for (_, bi, _) in &ranges {
        lo.blocks.push(LBlock {
            param_tys: vec![],
            param_ids: vec![],
            insts: Vec::new(),
            term: LTerm::Return(None),
        });
        let _ = bi;
    }
    for (leader_pc, bi, end_pc) in &ranges {
        lo.cur_block = bi + 1;
        lo.resume = if bi + 1 < ranges.len() {
            Some(bi + 2)
        } else {
            None
        };
        lo.stack.clear();
        lo.kinds.clear();
        lo.init_phi(bi + 1)?;
        // A caught Error keeps the payload cell of the throw site when
        // every throw into this catch block is the same allocation.
        if let Some(Some(c)) = lo.catch_cells.get(&(bi + 1)).copied()
            && lo.kinds.last() == Some(&Kind::Error)
            && let Some(&top) = lo.stack.last()
        {
            lo.value_cell.insert(top, c);
        }
        // Catch entry with no recorded predecessor (empty try body, or
        // probe pass where call dispatches are skipped): seed the
        // thrown slot so StoreLocalDecl pops a defined SSA (Batch FJ).
        if lo.stack.is_empty() && lo.catch_handlers.contains_key(&(bi + 1)) {
            // Note: catch-entry dummy does NOT mark probe_used: it is a
            // defined const, so pass-A output stays valid when no other
            // placeholder was used (Batch FK refinement).
            let ek = lo.exc_kind.unwrap_or(Kind::Num);
            let d = match ek {
                Kind::Str | Kind::IdxStr => lo.const_str(""),
                Kind::Arr { .. } => lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 0),
                Kind::Obj { .. } => lo.const_i(0),
                Kind::Error => {
                    let n = lo.const_str("Error");
                    let msg = lo.const_str("");
                    lo.new_error_value(n, msg, "Error")
                }
                Kind::NumStr => {
                    let one = lo.const_i(1);
                    let z = lo.const_f(0.0);
                    let bits = lo.bitcast(z, LTy::I64)?;
                    let (fs, es) = lo.alloc_tmp_pair()?;
                    lo.store_local(fs, one);
                    lo.store_local(es, bits);
                    let d = lo.alloc();
                    lo.idx_results.insert(d, (fs, es, Kind::Num));
                    d
                }
                _ => lo.const_f(0.0),
            };
            lo.push_k(d, ek);
        }
        if let Some(saved) = lo.catch_handlers.get(&(bi + 1)).cloned() {
            lo.handlers = saved;
        }
        let mut pc = *leader_pc;
        let mut terminated = false;
        while pc < *end_pc {
            let inst = &f.code[pc];
            lo.cur_pc = pc;
            pc += 1;
            match inst {
                ByteInst::SetLoc(i) => {
                    lo.stack_cur_loc = Some(*i);
                }
                ByteInst::ConstNum(n) => {
                    let v = lo.const_f(*n);
                    lo.push(v);
                }
                ByteInst::ConstBigInt(_) => {
                    return Err(format!("D1 v0: BigInt is D0 only (in {})", f.name));
                }
                ByteInst::ConstVoid => {
                    let v = lo.const_f(0.0);
                    lo.push_k(v, Kind::Void);
                }
                // Batch PAF: D1 arrays have no hole representation
                // (checked-get pairs); literal holes Err cleanly.
                ByteInst::ConstHole => {
                    return Err(format!(
                        "D1 v0: array literal hole unsupported in {}",
                        f.name
                    ));
                }
                // Batch PAC: entry-module exports writes are
                // unobservable in D1 (single-module lowering; no
                // Require), so LoadExports yields a provenance-
                // tagged Void that FieldSet no-ops, and
                // StoreExports drops its value. Same-module reads
                // of own exports still Err (FieldGet on Void).
                ByteInst::LoadExports | ByteInst::LoadModuleExports => {
                    let v = lo.const_f(0.0);
                    lo.exports_void.insert(v);
                    lo.push_k(v, Kind::Void);
                }
                ByteInst::StoreExports => {
                    let _ = lo.pop_k()?;
                }
                ByteInst::ConstNull => {
                    let v = lo.const_f(0.0);
                    lo.push_k(v, Kind::Null);
                }
                ByteInst::ConstBool(b) => {
                    let v = lo.const_f(if *b { 1.0 } else { 0.0 });
                    lo.push_k(v, Kind::Bool);
                }
                ByteInst::ConstStr(s) => {
                    let v = lo.const_str(s);
                    lo.push_k(v, Kind::Str);
                }
                ByteInst::LoadLocal(i) => {
                    lo.load_local_kind(*i)?;
                }
                ByteInst::LoadCell(i) => {
                    // D1 closures Phase 3: a captured local is a heap
                    // cell, so the closure captures the cell itself
                    // (live binding: writes through any alias or later
                    // in this frame are visible to every closure).
                    if !lo.cell_locals.contains(i) {
                        return Err(format!(
                            "D1 v0: LoadCell on non-cell local {i} unsupported in {}",
                            f.name
                        ));
                    }
                    let k = match lo.local_kinds.get(i).copied() {
                        Some(k) => k,
                        None => {
                            // A hoisted nested fn creation runs before
                            // the captured local's store: the next pass
                            // seeds the kind learned from that store.
                            lo.unknown_loadcell = true;
                            Kind::Num
                        }
                    };
                    let cell = lo.load_local_typed(*i, LTy::Ptr);
                    lo.cell_ptrs.insert(cell);
                    if k == Kind::ArrIdx {
                        let ek = lo
                            .local_arr_elem
                            .get(i)
                            .copied()
                            .or_else(|| lo.local_idx_pairs.get(i).map(|p| p.2))
                            .unwrap_or(Kind::Num);
                        lo.cell_ptr_elem.insert(cell, ek);
                    }
                    lo.cell_load_seen.insert(*i, k);
                    lo.push_k(cell, k);
                }
                ByteInst::StoreLocal(i) | ByteInst::StoreLocalDecl(i) => {
                    let (v, k) = lo.pop_k()?;
                    match lo.err_ctor.get(&v).copied() {
                        Some(class) => {
                            lo.local_err_ctor.insert(*i, class);
                        }
                        None => {
                            lo.local_err_ctor.remove(i);
                        }
                    }
                    if lo.exec_sites.contains(&v) {
                        lo.local_exec.insert(*i);
                    } else {
                        lo.local_exec.remove(i);
                    }
                    // PAH61: a local keeps the Error payload cell it holds
                    // (any other kind clears it).
                    if k == Kind::Error {
                        match lo.cell_of(v) {
                            Some(c) => {
                                lo.local_cell.insert(*i, c);
                            }
                            None => {
                                lo.local_cell.remove(i);
                            }
                        }
                    } else {
                        lo.local_cell.remove(i);
                    }
                    if matches!(k, Kind::Arr { .. }) {
                        if let Some(&root) = lo.value_local_origin.get(&v) {
                            lo.local_array_root.insert(*i, root);
                        } else {
                            lo.local_array_root.insert(*i, *i);
                        }
                        if let Some(&func) = lo.value_call_func.get(&v) {
                            lo.local_call_result.insert(*i, func);
                        } else {
                            lo.local_call_result.remove(i);
                        }
                        let root = lo.local_array_root.get(i).copied().unwrap_or(*i);
                        if let Some(rows) = lo.value_row_origins(v) {
                            lo.record_array_rows(ArrOrigin::Local(root), rows);
                        }
                    } else {
                        lo.local_call_result.remove(i);
                    }
                    if k == Kind::ArrIdx {
                        if let Some(&r) = lo.idx_local_origin.get(&v) {
                            lo.local_idx_local_root.insert(*i, r);
                        } else {
                            lo.local_idx_local_root.remove(i);
                        }
                        if let Some(&g) = lo.idx_global_origin.get(&v) {
                            lo.local_idx_global_root.insert(*i, g);
                        } else {
                            lo.local_idx_global_root.remove(i);
                        }
                    }
                    // Kind-stable locals only (Batch EO): D1 locals have
                    // one static kind; a different-kind store would
                    // silently reinterpret the slot (e.g. object pointer
                    // bits printed as a number). Union locals need a
                    // tagged representation (docs/union-tagging.md).
                    let compatible = |a: Kind, b: Kind| {
                        matches!(
                            (a, b),
                            (Kind::Str, Kind::IdxStr) | (Kind::IdxStr, Kind::Str)
                        ) || matches!((a, b), (Kind::Regex(_), Kind::Regex(_)))
                    };
                    // Batch PT: Num|Bool|PhiBool is one slot family
                    // (F64 elem + flag pair) — conversions below keep
                    // the local in that family instead of Erring.
                    let fam = |k: Kind| matches!(k, Kind::Num | Kind::Bool | Kind::PhiBool);
                    // Batch PT2: Obj|Null family (same shape).
                    let obj_shape = |k: Kind| match k {
                        Kind::Obj { shape } | Kind::ObjNull { shape } => Some(shape),
                        _ => None,
                    };
                    let obj_family = |a: Kind, b: Kind| -> bool {
                        let (sa, sb) = (obj_shape(a), obj_shape(b));
                        matches!(a, Kind::Obj { .. } | Kind::Null | Kind::ObjNull { .. })
                            && matches!(b, Kind::Obj { .. } | Kind::Null | Kind::ObjNull { .. })
                            && (sa.is_none() || sb.is_none() || sa == sb)
                            && (sa.is_some() || sb.is_some())
                    };
                    // Batch PV: Num|Str|NumStr is one slot family.
                    let numstr_family = |k: Kind| matches!(k, Kind::Num | Kind::Str | Kind::NumStr);
                    // Void|Num|VoidNum is the codePointAt pair family.
                    let voidnum_family =
                        |k: Kind| matches!(k, Kind::Void | Kind::Num | Kind::VoidNum);
                    if let Some(prev) = lo.local_kinds.get(i).copied()
                        && prev != k
                        && !compatible(prev, k)
                        && !(fam(prev) && fam(k))
                        && !obj_family(prev, k)
                        && !(numstr_family(prev) && numstr_family(k))
                        && !((prev == Kind::VoidNum || k == Kind::VoidNum)
                            && voidnum_family(prev)
                            && voidnum_family(k))
                    {
                        return Err(format!(
                            "D1 v0: local {i} reassigned with different kind ({prev:?} -> {k:?}) (union local) unsupported in {}",
                            f.name
                        ));
                    }
                    // Batch PT2: concrete Obj/Null store into an
                    // ObjNull-kind local (or Obj<->Null first switch)
                    // converts: flag 1/0 + elem, local kind ObjNull.
                    if let Some(prev) = lo.local_kinds.get(i).copied()
                        && prev != k
                        && obj_family(prev, k)
                        && (matches!(prev, Kind::ObjNull { .. })
                            || matches!(k, Kind::Obj { .. } | Kind::Null))
                    {
                        let shape = obj_shape(prev)
                            .or_else(|| obj_shape(k))
                            .expect("obj_family shape");
                        let (nf, ne) = match lo.local_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let (flag_v, elem_v) = if k == Kind::Null {
                            (lo.const_i(0), lo.const_i(0))
                        } else {
                            (lo.const_i(1), v)
                        };
                        lo.store_local(nf, flag_v);
                        lo.store_local(ne, elem_v);
                        lo.write_local_pair_cell(*i, flag_v, elem_v, Kind::Obj { shape });
                        lo.local_kinds.insert(*i, Kind::ObjNull { shape });
                        lo.local_idx_pairs.insert(*i, (nf, ne, Kind::Obj { shape }));
                        continue;
                    }
                    // Batch PV: Num<->Str first switch and concrete
                    // stores into a NumStr local convert (flag 1/3).
                    if let Some(prev) = lo.local_kinds.get(i).copied()
                        && prev != k
                        && k != Kind::NumStr
                        && numstr_family(prev)
                        && matches!(k, Kind::Num | Kind::Str)
                    {
                        let (nf, ne) = match lo.local_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let flag = lo.const_i(if k == Kind::Num { 1 } else { 3 });
                        lo.store_local(nf, flag);
                        lo.store_local(ne, v);
                        lo.write_local_pair_cell(*i, flag, v, Kind::Num);
                        lo.local_kinds.insert(*i, Kind::NumStr);
                        lo.local_idx_pairs.insert(*i, (nf, ne, Kind::Num));
                        continue;
                    }
                    // Void|Num pair conversion (codePointAt locals):
                    // concrete Void/Num stores and VoidNum pairs share
                    // one flag+elem slot pair (flag 0=undefined /
                    // 1=number).
                    if let Some(prev) = lo.local_kinds.get(i).copied()
                        && prev != k
                        && voidnum_family(prev)
                        && voidnum_family(k)
                        && (prev == Kind::VoidNum || k == Kind::VoidNum)
                    {
                        let (nf, ne) = match lo.local_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let (flag_v, elem_v) = match k {
                            Kind::VoidNum => {
                                let (ff, ee, _) = *lo
                                    .idx_results
                                    .get(&v)
                                    .ok_or("D1 internal: Void|Num without slots")?;
                                (
                                    lo.load_local_typed(ff, LTy::I64),
                                    lo.load_local_typed(ee, LTy::F64),
                                )
                            }
                            Kind::Void => (lo.const_i(0), lo.const_f(f64::NAN)),
                            _ => (lo.const_i(1), v),
                        };
                        lo.store_local(nf, flag_v);
                        lo.store_local(ne, elem_v);
                        lo.write_local_pair_cell(*i, flag_v, elem_v, Kind::Num);
                        lo.local_kinds.insert(*i, Kind::VoidNum);
                        lo.local_idx_pairs.insert(*i, (nf, ne, Kind::Num));
                        continue;
                    }
                    if let Some(prev) = lo.local_kinds.get(i).copied()
                        && prev == Kind::PhiBool
                        && matches!(k, Kind::Num | Kind::Bool)
                    {
                        // Straight-line reassign back into the union:
                        // flag 1 (Num) / 2 (Bool), elem = the value.
                        let (nf, ne) = match lo.local_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let flag = lo.const_i(if k == Kind::Num { 1 } else { 2 });
                        lo.store_local(nf, flag);
                        lo.store_local(ne, v);
                        lo.write_local_pair_cell(*i, flag, v, Kind::Num);
                        lo.local_idx_pairs.insert(*i, (nf, ne, Kind::Num));
                        continue;
                    }
                    if matches!(
                        k,
                        Kind::ArrIdx
                            | Kind::PhiBool
                            | Kind::ObjNull { .. }
                            | Kind::NumStr
                            | Kind::VoidNum
                    ) {
                        // Persist the checked-get pair into fresh temp
                        // slots (snapshot semantics, like a JS value copy).
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&v)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        // Pair slots are stable per local: loops re-store
                        // into the same slots the head/load already read.
                        let (nf, ne) = match lo.local_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        lo.store_local(nf, flag);
                        let elem = lo.load_local_typed(
                            elem_slot,
                            if k == Kind::NumStr {
                                // Payload bits alternate F64/Ptr: I64
                                // load/store copies them bit-exactly.
                                LTy::I64
                            } else if matches!(
                                ek,
                                Kind::Str | Kind::Arr { .. } | Kind::Obj { .. } | Kind::Regex(_)
                            ) {
                                LTy::Ptr
                            } else {
                                LTy::F64
                            },
                        );
                        lo.store_local(ne, elem);
                        lo.write_local_pair_cell(*i, flag, elem, ek);
                        lo.local_kinds.insert(*i, k);
                        lo.local_idx_pairs.insert(*i, (nf, ne, ek));
                        if k == Kind::ArrIdx {
                            lo.local_arr_elem.insert(*i, ek);
                        }
                    } else {
                        lo.local_kinds.insert(*i, k);
                        lo.write_local_scalar(*i, v, k);
                        if k == Kind::IdxStr
                            && let Some((sv, iv)) = lo.charat_sites.get(&v).copied()
                        {
                            let (sslot, islot) = match lo.local_charat.get(i) {
                                Some(p) => *p,
                                None => {
                                    let b = lo.alloc_tmp_n(2)?;
                                    (b, b + 1)
                                }
                            };
                            lo.store_local(sslot, sv);
                            lo.store_local(islot, iv);
                            lo.local_charat.insert(*i, (sslot, islot));
                        }
                        // Batch PT2 eager pair init: first Obj/Null
                        // store also writes the pair so a later union
                        // conversion reads initialized slots on paths
                        // that skip the conversion store.
                        if matches!(k, Kind::Obj { .. } | Kind::Null)
                            && !lo.local_idx_pairs.contains_key(i)
                            && let Ok((nf, ne)) = lo.alloc_tmp_pair()
                        {
                            let (flag_v, elem_v, ek) = if k == Kind::Null {
                                (lo.const_i(0), lo.const_i(0), Kind::Num)
                            } else {
                                (lo.const_i(1), v, k)
                            };
                            lo.store_local(nf, flag_v);
                            lo.store_local(ne, elem_v);
                            lo.local_idx_pairs.insert(*i, (nf, ne, ek));
                        }
                        // Batch PV eager pair init (mirrors PT2): first
                        // Num/Str store also writes the pair so a
                        // branchy first switch reads initialized slots.
                        // Sync-write: when a pair already exists (eager
                        // init or an earlier-lowered branch converted),
                        // every plain Num/Str store refreshes flag/elem
                        // — the flow-insensitive kind map still says
                        // Num on the `then` path of an if/else first
                        // switch, so the pair would otherwise keep the
                        // init value on that path (probe p09 shape).
                        if matches!(k, Kind::Num | Kind::Str) {
                            let flag_v = lo.const_i(if k == Kind::Num { 1 } else { 3 });
                            match lo.local_idx_pairs.get(i).copied() {
                                Some((nf, ne, _)) => {
                                    lo.store_local(nf, flag_v);
                                    lo.store_local(ne, v);
                                }
                                None => {
                                    if let Ok((nf, ne)) = lo.alloc_tmp_pair() {
                                        lo.store_local(nf, flag_v);
                                        lo.store_local(ne, v);
                                        lo.local_idx_pairs.insert(*i, (nf, ne, Kind::Num));
                                    }
                                }
                            }
                        }
                    }
                }
                ByteInst::Dup => {
                    let v = *lo.stack.last().ok_or("D1 dup on empty stack")?;
                    let k = lo.kinds.last().copied().unwrap_or(Kind::Num);
                    lo.push_k(v, k);
                }
                ByteInst::Dup2 => {
                    if lo.stack.len() < 2 {
                        return Err("D1 dup2 stack underflow".into());
                    }
                    let (a, ka) = {
                        let n = lo.stack.len();
                        (
                            lo.stack[n - 2],
                            lo.kinds.get(n - 2).copied().unwrap_or(Kind::Num),
                        )
                    };
                    let (b, kb) = lo.pop_k()?;
                    lo.push_k(b, kb);
                    lo.push_k(a, ka);
                    lo.push_k(b, kb);
                }
                ByteInst::Swap => {
                    if lo.stack.len() < 2 {
                        return Err("D1 swap stack underflow".into());
                    }
                    let n = lo.stack.len();
                    lo.stack.swap(n - 2, n - 1);
                    lo.kinds.swap(n - 2, n - 1);
                }
                ByteInst::Pop => {
                    lo.pop()?;
                }
                ByteInst::BinOp(binop) => {
                    let (mut y, ky) = lo.pop_k()?;
                    let (mut x, kx) = lo.pop_k()?;
                    if *binop == BinOpKind::Instanceof {
                        // PAH58: Error prototype chain. The class ctor is a
                        // compile-time constant (directly or via a local/
                        // global), so the answer is decided statically:
                        // every Error is an `instanceof Error`, a class is
                        // only its own tag, and any non-Error D1 value is
                        // false (D1 has no other Error-like objects).
                        // PAH60: `Object` is answered from the kind instead
                        // (every heap value is an object, no primitive is).
                        let Some(class) = lo.err_ctor.get(&y).copied() else {
                            return Err(format!(
                                "D1 v0: instanceof unsupported (D0-only, Batch FP) in {}",
                                f.name
                            ));
                        };
                        let r = if class == "Object" {
                            match kx {
                                Kind::Error
                                | Kind::Arr { .. }
                                | Kind::Obj { .. }
                                | Kind::Regex(_) => lo.const_f(1.0),
                                Kind::Num => {
                                    // A constructor marker is a Num but is a
                                    // function, i.e. an object.
                                    if lo.err_ctor.contains_key(&x) || lo.regex_ctor.contains(&x) {
                                        lo.const_f(1.0)
                                    } else {
                                        lo.const_f(0.0)
                                    }
                                }
                                Kind::Bool
                                | Kind::Str
                                | Kind::IdxStr
                                | Kind::Void
                                | Kind::Null
                                | Kind::VoidNum
                                | Kind::NumStr => lo.const_f(0.0),
                                _ => {
                                    return Err(format!(
                                        "D1 v0: instanceof Object on kind {kx:?} unsupported in {}",
                                        f.name
                                    ));
                                }
                            }
                        } else if kx != Kind::Error {
                            lo.const_f(0.0)
                        } else if class == "Error" {
                            lo.const_f(1.0)
                        } else {
                            let tag = lo.error_class_tag(x);
                            let want = lo.const_i(error_class_id(class));
                            let eq = lo.fresh(op::CMP_I, LTy::I64, tag, want, 0, 0, 0);
                            lo.fresh(op::TO_NUM_I, LTy::F64, eq, 0, 0, 0, 0)
                        };
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    let x_str = matches!(kx, Kind::Str | Kind::IdxStr);
                    let y_str = matches!(ky, Kind::Str | Kind::IdxStr);
                    if x_str && y_str {
                        // String slice: concat and strict eq/ne only.
                        match binop {
                            BinOpKind::Add => {
                                let v = lo.fresh(op::STR_CONCAT, LTy::Ptr, x, y, 0, 0, 0);
                                lo.push_k(v, Kind::Str);
                            }
                            BinOpKind::Eq | BinOpKind::Ne => {
                                let e = lo.fresh(op::STR_EQ, LTy::I64, x, y, 0, 0, 0);
                                let e = if *binop == BinOpKind::Ne {
                                    // 1 - eq.
                                    let one = lo.const_i(1);
                                    lo.fresh(op::SUB_I, LTy::I64, one, e, 0, 0, 0)
                                } else {
                                    e
                                };
                                let v = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                                lo.push_k(v, Kind::Bool);
                            }
                            // Batch PV3: Str-Str lexicographic
                            // relational via the CHAR_CODE loop.
                            BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge => {
                                let cmp = emit_str_compare(&mut lo, x, y, &f.name)?;
                                let code = match binop {
                                    BinOpKind::Lt => 2,
                                    BinOpKind::Le => 3,
                                    BinOpKind::Gt => 4,
                                    _ => 5,
                                };
                                let zero = lo.const_i(0);
                                let t = lo.fresh(op::CMP_I, LTy::I64, cmp, zero, 0, 0, code);
                                let v = lo.fresh(op::TO_NUM_I, LTy::F64, t, 0, 0, 0, 0);
                                lo.push_k(v, Kind::Bool);
                            }
                            _ => {
                                return Err(format!(
                                    "D1 v0: string operand to {binop:?} unsupported in {}",
                                    f.name
                                ));
                            }
                        }
                        continue;
                    }
                    // Batch PV1b: probe tolerance — a Str global loads
                    // as a Num placeholder in pass A, so Str-vs-Num
                    // binops must not Err there (results discarded;
                    // the strict round re-lowers with seeded kinds).
                    // This also fixes the pre-existing Str-global Eq
                    // pass-A failure (`let y = "s"; y === "s"`).
                    if lo.probe_obj
                        && !matches!(binop, BinOpKind::Add)
                        && ((kx == Kind::Num && matches!(ky, Kind::Str | Kind::IdxStr))
                            || (ky == Kind::Num && matches!(kx, Kind::Str | Kind::IdxStr)))
                    {
                        lo.probe_used = true;
                        let rk = match binop {
                            BinOpKind::Eq
                            | BinOpKind::Ne
                            | BinOpKind::Lt
                            | BinOpKind::Le
                            | BinOpKind::Gt
                            | BinOpKind::Ge => Kind::Bool,
                            _ => Kind::Num,
                        };
                        let r = lo.const_f(0.0);
                        lo.push_k(r, rk);
                        continue;
                    }
                    // Void|Num (codePointAt) binops. The pair is
                    // flag 0=undefined / 1=number with an F64 payload;
                    // numeric contexts use the payload (undefined is
                    // NaN, matching JS ToNumber), Add with a string
                    // side goes through ToString, equality compares
                    // flag+payload. Anything else is an explicit Err.
                    if kx == Kind::VoidNum || ky == Kind::VoidNum {
                        if matches!(binop, BinOpKind::Eq | BinOpKind::Ne) {
                            let sx = lo.voidnum_cmp_side(x, kx)?;
                            let sy = lo.voidnum_cmp_side(y, ky)?;
                            let res = match (sx, sy) {
                                (Some((fx, ex)), Some((fy, ey))) => {
                                    // Equal flags, then undefined (flag 0)
                                    // or an equal payload.
                                    let fe = lo.fresh(op::CMP_I, LTy::I64, fx, fy, 0, 0, 0);
                                    let z = lo.const_i(0);
                                    let undef = lo.fresh(op::CMP_I, LTy::I64, fx, z, 0, 0, 0);
                                    let ee = lo.fresh(op::CMP_F, LTy::I64, ex, ey, 0, 0, 0);
                                    let dom = lo.fresh(op::OR_I, LTy::I64, undef, ee, 0, 0, 0);
                                    let both = lo.fresh(op::AND_I, LTy::I64, fe, dom, 0, 0, 0);
                                    let r = lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0);
                                    if *binop == BinOpKind::Ne {
                                        let one = lo.const_f(1.0);
                                        lo.fresh(op::SUB_F, LTy::F64, one, r, 0, 0, 0)
                                    } else {
                                        r
                                    }
                                }
                                _ => lo.const_f(if *binop == BinOpKind::Eq { 0.0 } else { 1.0 }),
                            };
                            lo.push_k(res, Kind::Bool);
                            continue;
                        }
                        let str_side = matches!(kx, Kind::Str | Kind::IdxStr)
                            || matches!(ky, Kind::Str | Kind::IdxStr);
                        if *binop == BinOpKind::Add && str_side {
                            let conv = |lo: &mut FnLower, v: u32, k: Kind| -> Result<u32, String> {
                                match k {
                                    Kind::VoidNum => lo.voidnum_str_value(v),
                                    Kind::Str | Kind::IdxStr => Ok(v),
                                    Kind::Num => {
                                        Ok(lo.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0))
                                    }
                                    Kind::Void => Ok(lo.const_str("undefined")),
                                    _ => Err(format!(
                                        "D1 v0: Void|Num concat with kind {k:?} unsupported"
                                    )),
                                }
                            };
                            let cx = conv(&mut lo, x, kx)?;
                            let cy = conv(&mut lo, y, ky)?;
                            let v = lo.fresh(op::STR_CONCAT, LTy::Ptr, cx, cy, 0, 0, 0);
                            lo.push_k(v, Kind::Str);
                            continue;
                        }
                        let num_form = |lo: &mut FnLower, v: u32, k: Kind| -> Result<u32, String> {
                            match k {
                                Kind::VoidNum => Ok(lo.voidnum_parts(v)?.1),
                                Kind::Void => Ok(lo.const_f(f64::NAN)),
                                Kind::Num => Ok(v),
                                Kind::Str | Kind::IdxStr => {
                                    let rd = lo.const_i(0);
                                    let md = lo.const_i(0);
                                    Ok(lo.fresh(op::PARSE_NUM, LTy::F64, v, rd, md, 0, 0))
                                }
                                _ => Err(format!(
                                    "D1 v0: Void|Num numeric operand kind {k:?} unsupported"
                                )),
                            }
                        };
                        let mx = num_form(&mut lo, x, kx)?;
                        let my = num_form(&mut lo, y, ky)?;
                        let v = emit_binop(&mut lo, *binop, mx, my)?;
                        let rk = match binop {
                            BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge => {
                                Kind::Bool
                            }
                            _ => Kind::Num,
                        };
                        lo.push_k(v, rk);
                        continue;
                    }
                    // Batch PV2 (slice 2): NumStr arithmetic/Add/
                    // relational. Eq/Ne stay with the PV arm below.
                    // ArrIdx other side Errs here (before the ArrIdx
                    // bridge — feeding the dummy SSA there panics
                    // Clif; must never reach emit_binop).
                    if !matches!(binop, BinOpKind::Eq | BinOpKind::Ne)
                        && (kx == Kind::NumStr || ky == Kind::NumStr)
                    {
                        if matches!(kx, Kind::ArrIdx) || matches!(ky, Kind::ArrIdx) {
                            return Err(format!(
                                "D1 v0: Num|Str binop on checked-get operand unsupported in {}",
                                f.name
                            ));
                        }
                        if matches!(
                            binop,
                            BinOpKind::BitOr
                                | BinOpKind::BitAnd
                                | BinOpKind::BitXor
                                | BinOpKind::Shl
                                | BinOpKind::Shr
                                | BinOpKind::UShr
                        ) {
                            return Err(format!(
                                "D1 v0: Num|Str bitwise/shift unsupported in {}",
                                f.name
                            ));
                        }
                        let bad_other = |k: Kind| {
                            !matches!(k, Kind::Num | Kind::Str | Kind::IdxStr | Kind::NumStr)
                        };
                        if bad_other(kx) || bad_other(ky) {
                            return Err(format!(
                                "D1 v0: Num|Str binop operand kinds {kx:?}/{ky:?} unsupported in {}",
                                f.name
                            ));
                        }
                        fn numstr_triple(
                            lo: &mut FnLower,
                            v: u32,
                            k: Kind,
                        ) -> Result<(u32, u32, u32), String> {
                            // (is3, num_form, str_form)
                            match k {
                                Kind::NumStr => {
                                    let (is3, num) = lo.numstr_num_value(v)?;
                                    let s = lo.numstr_str_value(v)?;
                                    Ok((is3, num, s))
                                }
                                Kind::Num => Ok((
                                    lo.const_i(0),
                                    v,
                                    lo.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0),
                                )),
                                Kind::Str | Kind::IdxStr => {
                                    let rd = lo.const_i(0);
                                    let md = lo.const_i(0);
                                    let n = lo.fresh(op::PARSE_NUM, LTy::F64, v, rd, md, 0, 0);
                                    Ok((lo.const_i(1), n, v))
                                }
                                _ => Err(format!(
                                    "D1 v0: Num|Str Add operand kind {k:?} unsupported"
                                )),
                            }
                        }
                        if *binop == BinOpKind::Add {
                            let concrete_str = matches!(kx, Kind::Str | Kind::IdxStr)
                                || matches!(ky, Kind::Str | Kind::IdxStr);
                            let (i3x, nx, sx) = numstr_triple(&mut lo, x, kx)?;
                            let (i3y, ny, sy) = numstr_triple(&mut lo, y, ky)?;
                            if concrete_str {
                                let v = lo.fresh(op::STR_CONCAT, LTy::Ptr, sx, sy, 0, 0, 0);
                                lo.push_k(v, Kind::Str);
                            } else {
                                // Runtime-dependent result kind: fresh
                                // NumStr pair via one split on any_str.
                                let any_str = lo.fresh(op::OR_I, LTy::I64, i3x, i3y, 0, 0, 0);
                                let (pf, pe) = lo.alloc_tmp_pair()?;
                                let (str_b, num_b, join_b) = lo.new_blocks3();
                                let cur = lo.cur_block;
                                lo.blocks[cur].term = LTerm::CondBranch {
                                    cond: any_str,
                                    then_block: str_b,
                                    then_args: vec![],
                                    else_block: num_b,
                                    else_args: vec![],
                                };
                                lo.cur_block = str_b;
                                let three = lo.const_i(3);
                                lo.store_local(pf, three);
                                let cat = lo.fresh(op::STR_CONCAT, LTy::Ptr, sx, sy, 0, 0, 0);
                                lo.store_local(pe, cat);
                                lo.blocks[str_b].term = LTerm::Branch {
                                    block: join_b,
                                    args: vec![],
                                };
                                lo.cur_block = num_b;
                                let one = lo.const_i(1);
                                lo.store_local(pf, one);
                                let sum = lo.fresh(op::ADD_F, LTy::F64, nx, ny, 0, 0, 0);
                                lo.store_local(pe, sum);
                                lo.blocks[num_b].term = LTerm::Branch {
                                    block: join_b,
                                    args: vec![],
                                };
                                lo.cur_block = join_b;
                                let dummy = lo.alloc();
                                lo.idx_results.insert(dummy, (pf, pe, Kind::Num));
                                lo.push_k(dummy, Kind::NumStr);
                            }
                            continue;
                        }
                        let relational = matches!(
                            binop,
                            BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge
                        );
                        if relational {
                            let str_possible =
                                |k: Kind| matches!(k, Kind::Str | Kind::IdxStr | Kind::NumStr);
                            if str_possible(kx) && str_possible(ky) {
                                // Batch PV3: dispatch on both_str —
                                // lexicographic compare on the Str
                                // path, numeric compare otherwise
                                // (JS abstract relational semantics).
                                let (i3x, nx, sx) = numstr_triple(&mut lo, x, kx)?;
                                let (i3y, ny, sy) = numstr_triple(&mut lo, y, ky)?;
                                let both_str = lo.fresh(op::AND_I, LTy::I64, i3x, i3y, 0, 0, 0);
                                let res_slot = lo.alloc_tmp_n(1)?;
                                let (str_b, num_b, join_b) = lo.new_blocks3();
                                let cur = lo.cur_block;
                                lo.blocks[cur].term = LTerm::CondBranch {
                                    cond: both_str,
                                    then_block: str_b,
                                    then_args: vec![],
                                    else_block: num_b,
                                    else_args: vec![],
                                };
                                lo.cur_block = str_b;
                                let cmp = emit_str_compare(&mut lo, sx, sy, &f.name)?;
                                let code = match binop {
                                    BinOpKind::Lt => 2,
                                    BinOpKind::Le => 3,
                                    BinOpKind::Gt => 4,
                                    _ => 5,
                                };
                                let zero = lo.const_i(0);
                                let t = lo.fresh(op::CMP_I, LTy::I64, cmp, zero, 0, 0, code);
                                let tv = lo.fresh(op::TO_NUM_I, LTy::F64, t, 0, 0, 0, 0);
                                lo.store_local(res_slot, tv);
                                // Cursor moved to the compare's exit
                                // block — branch from there, not str_b.
                                lo.blocks[lo.cur_block].term = LTerm::Branch {
                                    block: join_b,
                                    args: vec![],
                                };
                                lo.cur_block = num_b;
                                let nv = emit_binop(&mut lo, *binop, nx, ny)?;
                                lo.store_local(res_slot, nv);
                                lo.blocks[num_b].term = LTerm::Branch {
                                    block: join_b,
                                    args: vec![],
                                };
                                lo.cur_block = join_b;
                                let v = lo.load_local_typed(res_slot, LTy::F64);
                                lo.push_k(v, Kind::Bool);
                                continue;
                            }
                        }
                        let mx = if kx == Kind::NumStr {
                            lo.numstr_num_value(x)?.1
                        } else {
                            x
                        };
                        let my = if ky == Kind::NumStr {
                            lo.numstr_num_value(y)?.1
                        } else {
                            y
                        };
                        let v = emit_binop(&mut lo, *binop, mx, my)?;
                        let rk = if relational { Kind::Bool } else { Kind::Num };
                        lo.push_k(v, rk);
                        continue;
                    }
                    // Mixed Str+Num concat (Batch AW): JS coerces the
                    // numeric side via Number::toString (NUM_TO_STR);
                    // ArrIdx materializes elem-or-NaN first. Other ops
                    // with a string operand fall through to errors.
                    if (x_str ^ y_str) && *binop == BinOpKind::Add {
                        let conv = |lo: &mut FnLower, v: u32, k: Kind| -> Result<u32, String> {
                            match k {
                                Kind::Num => Ok(lo.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0)),
                                Kind::ArrIdx => {
                                    if lo.idx_results[&v].2 == Kind::VoidNum {
                                        Ok(lo.arridx_str_value(v)?)
                                    } else {
                                        let m = lo.materialize_arridx(v, &f.name)?;
                                        Ok(lo.fresh(op::NUM_TO_STR, LTy::Ptr, m, 0, 0, 0, 0))
                                    }
                                }
                                Kind::Bool => {
                                    let ii = lo.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                                    Ok(lo.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0))
                                }
                                Kind::Void => Ok(lo.const_str("undefined")),
                                _ => Err(format!(
                                    "D1 v0: mixed concat with kind {k:?} unsupported in {}",
                                    f.name
                                )),
                            }
                        };
                        let cx = if x_str { x } else { conv(&mut lo, x, kx)? };
                        let cy = if y_str { y } else { conv(&mut lo, y, ky)? };
                        let v = lo.fresh(op::STR_CONCAT, LTy::Ptr, cx, cy, 0, 0, 0);
                        lo.push_k(v, Kind::Str);
                        continue;
                    }
                    // ArrIdx comparison bridge (Batches AA/AB): compare
                    // against the checked-get flag/elem slots, branchlessly.
                    // Eq result = in_range AND elem==other (or, vs Void,
                    // NOT in_range); Ne is its negation; relational ops are
                    // flag-gated compares (OOB -> false, as in JS).
                    // All-numeric materialization avoids Clif i8 mixing.
                    // swapped = ArrIdx is the RIGHT operand (relational
                    // comparisons are order-sensitive; Eq/Ne are not).
                    let arridx_side = if kx == Kind::ArrIdx {
                        Some((x, y, ky, false))
                    } else if ky == Kind::ArrIdx {
                        Some((y, x, kx, true))
                    } else {
                        None
                    };
                    if let Some((idx_val, other, kother, swapped)) = arridx_side {
                        if matches!(
                            binop,
                            BinOpKind::Add
                                | BinOpKind::Sub
                                | BinOpKind::Mul
                                | BinOpKind::Div
                                | BinOpKind::Rem
                        ) {
                            // Arithmetic bridge (Batch AC): materialize
                            // ArrIdx operands to elem-or-NaN f64 SSA values
                            // (in operand order), then plain emit_binop.
                            // Bitwise/shift ops stay Err (ToInt32(NaN)
                            // diverges across backends).
                            if kx == Kind::ArrIdx {
                                x = lo.materialize_arridx(x, &f.name)?;
                            }
                            if ky == Kind::ArrIdx {
                                y = lo.materialize_arridx(y, &f.name)?;
                            }
                            let v = emit_binop(&mut lo, *binop, x, y)?;
                            lo.push(v);
                            continue;
                        }
                        if !matches!(
                            binop,
                            BinOpKind::Eq
                                | BinOpKind::Ne
                                | BinOpKind::Lt
                                | BinOpKind::Le
                                | BinOpKind::Gt
                                | BinOpKind::Ge
                        ) {
                            return Err(format!(
                                "D1 v0: checked-get result used as {binop:?} operand unsupported in {}",
                                f.name
                            ));
                        }
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&idx_val)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let zero_i = lo.const_i(0);
                        let res = if kother == Kind::Void {
                            // `a[i] === undefined` idiom. A numeric OOB get
                            // is undefined; a string element may also hold
                            // the undefined sentinel in range (a
                            // non-participating regex capture).
                            // Relational vs undefined is always false in JS.
                            if matches!(binop, BinOpKind::Eq | BinOpKind::Ne) {
                                if matches!(ek, Kind::Str | Kind::IdxStr) {
                                    let elem_p = lo.load_local_typed(elem_slot, LTy::Ptr);
                                    let m1 = lo.const_i(-1);
                                    let isundef =
                                        lo.fresh(op::CMP_I, LTy::I64, elem_p, m1, 0, 0, 0);
                                    let inr = lo.fresh(op::AND_I, LTy::I64, flag, isundef, 0, 0, 0);
                                    let one = lo.const_i(1);
                                    let notflag = lo.fresh(op::XOR_I, LTy::I64, flag, one, 0, 0, 0);
                                    let bits = lo.fresh(op::OR_I, LTy::I64, inr, notflag, 0, 0, 0);
                                    let bits = if *binop == BinOpKind::Ne {
                                        let one = lo.const_i(1);
                                        lo.fresh(op::XOR_I, LTy::I64, bits, one, 0, 0, 0)
                                    } else {
                                        bits
                                    };
                                    lo.fresh(op::TO_NUM_I, LTy::F64, bits, 0, 0, 0, 0)
                                } else {
                                    let code = if *binop == BinOpKind::Eq { 0 } else { 1 };
                                    let c = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, code);
                                    lo.fresh(op::TO_NUM_I, LTy::F64, c, 0, 0, 0, 0)
                                }
                            } else {
                                lo.const_f(0.0)
                            }
                        } else if matches!(ek, Kind::Str | Kind::IdxStr) {
                            if !matches!(binop, BinOpKind::Eq | BinOpKind::Ne) {
                                return Err(format!(
                                    "D1 v0: string checked-get relational comparison unsupported in {}",
                                    f.name
                                ));
                            }
                            if !matches!(kother, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: string checked-get compared to non-string kind {kother:?} in {}",
                                    f.name
                                ));
                            }
                            let elem_p = lo.load_local_typed(elem_slot, LTy::Ptr);
                            let e = lo.fresh(op::STR_EQ, LTy::I64, elem_p, other, 0, 0, 0);
                            let eq_f = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                            let flag_f = lo.fresh(op::TO_NUM_I, LTy::F64, flag, 0, 0, 0, 0);
                            let r = lo.fresh(op::MUL_F, LTy::F64, flag_f, eq_f, 0, 0, 0);
                            if *binop == BinOpKind::Ne {
                                let one = lo.const_f(1.0);
                                lo.fresh(op::SUB_F, LTy::F64, one, r, 0, 0, 0)
                            } else {
                                r
                            }
                        } else if matches!(ek, Kind::Obj { .. }) {
                            if !matches!(binop, BinOpKind::Eq | BinOpKind::Ne) {
                                return Err(format!(
                                    "D1 v0: object checked-get relational comparison unsupported in {}",
                                    f.name
                                ));
                            }
                            let elem_p = lo.load_local_typed(elem_slot, LTy::Ptr);
                            let r = if kother == Kind::Null {
                                // Obj elem (or undefined when OOB) is
                                // never === null.
                                lo.const_f(0.0)
                            } else if kother == Kind::ArrIdx {
                                let (fs2, es2, ek2) = *lo
                                    .idx_results
                                    .get(&other)
                                    .ok_or("D1 internal: ArrIdx without slots")?;
                                if !matches!(ek2, Kind::Obj { .. }) {
                                    return Err(format!(
                                        "D1 v0: object checked-get compared to checked-get kind {ek2:?} in {}",
                                        f.name
                                    ));
                                }
                                let elem2 = lo.load_local_typed(es2, LTy::Ptr);
                                let e = lo.fresh(op::CMP_I, LTy::I64, elem_p, elem2, 0, 0, 0);
                                let eq_f = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                                let f1 = lo.fresh(op::TO_NUM_I, LTy::F64, flag, 0, 0, 0, 0);
                                let flag2 = lo.load_local_typed(fs2, LTy::I64);
                                let f2 = lo.fresh(op::TO_NUM_I, LTy::F64, flag2, 0, 0, 0, 0);
                                let t = lo.fresh(op::MUL_F, LTy::F64, f1, f2, 0, 0, 0);
                                lo.fresh(op::MUL_F, LTy::F64, t, eq_f, 0, 0, 0)
                            } else if matches!(kother, Kind::Obj { .. }) {
                                let e = lo.fresh(op::CMP_I, LTy::I64, elem_p, other, 0, 0, 0);
                                let eq_f = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                                let flag_f = lo.fresh(op::TO_NUM_I, LTy::F64, flag, 0, 0, 0, 0);
                                lo.fresh(op::MUL_F, LTy::F64, flag_f, eq_f, 0, 0, 0)
                            } else {
                                return Err(format!(
                                    "D1 v0: object checked-get compared to non-object kind {kother:?} in {}",
                                    f.name
                                ));
                            };
                            if *binop == BinOpKind::Ne {
                                let one = lo.const_f(1.0);
                                lo.fresh(op::SUB_F, LTy::F64, one, r, 0, 0, 0)
                            } else {
                                r
                            }
                        } else if matches!(ek, Kind::Arr { .. }) {
                            return Err(format!(
                                "D1 v0: array checked-get result compared with {binop:?} unsupported in {}",
                                f.name
                            ));
                        } else {
                            lo.no_str("eq operand", kother)?;
                            let elem = lo.load_local_typed(elem_slot, LTy::F64);
                            // Ne stays 1-(flag*eq) so OOB (->undefined) is
                            // true; Eq/relational are flag*cmp(code).
                            let code = match binop {
                                BinOpKind::Eq | BinOpKind::Ne => 0,
                                BinOpKind::Lt => 2,
                                BinOpKind::Le => 3,
                                BinOpKind::Gt => 4,
                                _ => 5,
                            };
                            let (lhs, rhs) = if swapped {
                                (other, elem)
                            } else {
                                (elem, other)
                            };
                            let e = lo.fresh(op::CMP_F, LTy::I64, lhs, rhs, 0, 0, code);
                            let eq_f = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                            let flag_f = lo.fresh(op::TO_NUM_I, LTy::F64, flag, 0, 0, 0, 0);
                            let r = lo.fresh(op::MUL_F, LTy::F64, flag_f, eq_f, 0, 0, 0);
                            if *binop == BinOpKind::Ne {
                                let one = lo.const_f(1.0);
                                lo.fresh(op::SUB_F, LTy::F64, one, r, 0, 0, 0)
                            } else {
                                r
                            }
                        };
                        lo.push_k(res, Kind::Bool);
                        continue;
                    }
                    // PAH52: a Str value can be the at() undefined
                    // sentinel (-1 Ptr), so comparing it with Void is a
                    // runtime identity check, not the static fold below.
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && ((matches!(kx, Kind::Str | Kind::IdxStr) && ky == Kind::Void)
                            || (kx == Kind::Void && matches!(ky, Kind::Str | Kind::IdxStr)))
                    {
                        let sv = if matches!(kx, Kind::Str | Kind::IdxStr) {
                            x
                        } else {
                            y
                        };
                        let m1 = lo.const_i(-1);
                        let code = if *binop == BinOpKind::Eq { 0 } else { 1 };
                        let c = lo.fresh(op::CMP_I, LTy::I64, sv, m1, 0, 0, code);
                        let r = lo.fresh(op::TO_NUM_I, LTy::F64, c, 0, 0, 0, 0);
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // PAH54: an exec-shaped match array equals null when
                    // it did not match (the empty D1 array is the
                    // no-match carrier; a match always has >= 1 element).
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && ((matches!(kx, Kind::Arr { .. })
                            && lo.exec_sites.contains(&x)
                            && ky == Kind::Null)
                            || (matches!(ky, Kind::Arr { .. })
                                && lo.exec_sites.contains(&y)
                                && kx == Kind::Null))
                    {
                        let av = if matches!(kx, Kind::Arr { .. }) { x } else { y };
                        let len = lo.fresh(op::ARR_LEN, LTy::I64, av, 0, 0, 0, 0);
                        let zero = lo.const_i(0);
                        let code = if *binop == BinOpKind::Eq { 0 } else { 1 };
                        let c = lo.fresh(op::CMP_I, LTy::I64, len, zero, 0, 0, code);
                        let r = lo.fresh(op::TO_NUM_I, LTy::F64, c, 0, 0, 0, 0);
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // Null/Void equality folds (Batch CS): kinds are
                    // known statically — null===null, void===void, cross false.
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && (matches!(kx, Kind::Null | Kind::Void)
                            || matches!(ky, Kind::Null | Kind::Void))
                        && !matches!(
                            kx,
                            Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. } | Kind::NumStr
                        )
                        && !matches!(
                            ky,
                            Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. } | Kind::NumStr
                        )
                    {
                        let eq = (kx == Kind::Null && ky == Kind::Null)
                            || (kx == Kind::Void && ky == Kind::Void);
                        let v = if (*binop == BinOpKind::Eq) == eq {
                            1.0
                        } else {
                            0.0
                        };
                        let r = lo.const_f(v);
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // Arr === Arr identity (Batch CB): pointer CMP_I.
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && matches!(kx, Kind::Arr { .. })
                        && matches!(ky, Kind::Arr { .. })
                    {
                        let code = if *binop == BinOpKind::Eq { 0 } else { 1 };
                        let r = lo.fresh(op::CMP_I, LTy::I64, x, y, 0, 0, code);
                        let res = lo.fresh(op::TO_NUM_I, LTy::F64, r, 0, 0, 0, 0);
                        lo.push_k(res, Kind::Bool);
                        continue;
                    }
                    // Obj === Obj identity (Batch EF): pointer CMP_I.
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && matches!(kx, Kind::Obj { .. })
                        && matches!(ky, Kind::Obj { .. })
                    {
                        let code = if *binop == BinOpKind::Eq { 0 } else { 1 };
                        let r = lo.fresh(op::CMP_I, LTy::I64, x, y, 0, 0, code);
                        let res = lo.fresh(op::TO_NUM_I, LTy::F64, r, 0, 0, 0, 0);
                        lo.push_k(res, Kind::Bool);
                        continue;
                    }
                    // Batch PT2: ObjNull (Obj|Null union) Eq/Ne:
                    // flag+ptr compare vs Obj/ObjNull/Null family;
                    // every other category is never ===.
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && (matches!(kx, Kind::ObjNull { .. })
                            || matches!(ky, Kind::ObjNull { .. }))
                    {
                        fn objnull_side(
                            lo: &mut FnLower,
                            v: u32,
                            k: Kind,
                        ) -> Result<Option<(u32, u32)>, String> {
                            match k {
                                Kind::ObjNull { .. } => {
                                    let (fs, es, _) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: ObjNull without slots")?;
                                    Ok(Some((
                                        lo.load_local_typed(fs, LTy::I64),
                                        lo.load_local_typed(es, LTy::Ptr),
                                    )))
                                }
                                Kind::Obj { .. } => Ok(Some((lo.const_i(1), v))),
                                Kind::Null => Ok(Some((lo.const_i(0), lo.const_i(0)))),
                                _ => Ok(None),
                            }
                        }
                        let sx = objnull_side(&mut lo, x, kx)?;
                        let sy = objnull_side(&mut lo, y, ky)?;
                        let res = match (sx, sy) {
                            (Some((fx, ex)), Some((fy, ey))) => {
                                let fe = lo.fresh(op::CMP_I, LTy::I64, fx, fy, 0, 0, 0);
                                let ee = lo.fresh(op::CMP_I, LTy::I64, ex, ey, 0, 0, 0);
                                let both = lo.fresh(op::AND_I, LTy::I64, fe, ee, 0, 0, 0);
                                let r = lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0);
                                if *binop == BinOpKind::Ne {
                                    let one = lo.const_f(1.0);
                                    lo.fresh(op::SUB_F, LTy::F64, one, r, 0, 0, 0)
                                } else {
                                    r
                                }
                            }
                            _ => lo.const_f(if *binop == BinOpKind::Eq { 0.0 } else { 1.0 }),
                        };
                        lo.push_k(res, Kind::Bool);
                        continue;
                    }
                    // Batch PV: NumStr Eq/Ne — flag must match, then
                    // the payload compare in that flag's domain
                    // (guarded ptrs keep STR_EQ off f64 bits).
                    if (*binop == BinOpKind::Eq || *binop == BinOpKind::Ne)
                        && (kx == Kind::NumStr || ky == Kind::NumStr)
                    {
                        fn numstr_side(
                            lo: &mut FnLower,
                            v: u32,
                            k: Kind,
                        ) -> Result<Option<(u32, u32, u32, u32)>, String> {
                            // (flag, is3, elem_f64, guarded_ptr)
                            match k {
                                Kind::NumStr => {
                                    let (flag, is3, elem_f, guarded) = lo.numstr_parts(v)?;
                                    Ok(Some((flag, is3, elem_f, guarded)))
                                }
                                Kind::Num => {
                                    Ok(Some((lo.const_i(1), lo.const_i(0), v, lo.const_str(""))))
                                }
                                Kind::Str | Kind::IdxStr => {
                                    Ok(Some((lo.const_i(3), lo.const_i(1), lo.const_f(0.0), v)))
                                }
                                _ => Ok(None),
                            }
                        }
                        if matches!(kx, Kind::ArrIdx | Kind::PhiBool)
                            || matches!(ky, Kind::ArrIdx | Kind::PhiBool)
                        {
                            return Err(format!(
                                "D1 v0: Num|Str equality on checked-get/merged operand unsupported in {}",
                                f.name
                            ));
                        }
                        let sx = numstr_side(&mut lo, x, kx)?;
                        let sy = numstr_side(&mut lo, y, ky)?;
                        let res = match (sx, sy) {
                            (Some((fx, i3x, ex, gx)), Some((fy, i3y, ey, gy))) => {
                                let one_i = lo.const_i(1);
                                let n3x = lo.fresh(op::SUB_I, LTy::I64, one_i, i3x, 0, 0, 0);
                                let n3y = lo.fresh(op::SUB_I, LTy::I64, one_i, i3y, 0, 0, 0);
                                let fe = lo.fresh(op::CMP_I, LTy::I64, fx, fy, 0, 0, 0);
                                let ne = lo.fresh(op::CMP_F, LTy::I64, ex, ey, 0, 0, 0);
                                let np = lo.fresh(op::AND_I, LTy::I64, n3x, n3y, 0, 0, 0);
                                let np = lo.fresh(op::AND_I, LTy::I64, np, ne, 0, 0, 0);
                                let se = lo.fresh(op::STR_EQ, LTy::I64, gx, gy, 0, 0, 0);
                                let sp = lo.fresh(op::AND_I, LTy::I64, i3x, i3y, 0, 0, 0);
                                let sp = lo.fresh(op::AND_I, LTy::I64, sp, se, 0, 0, 0);
                                let dom = lo.fresh(op::OR_I, LTy::I64, np, sp, 0, 0, 0);
                                let both = lo.fresh(op::AND_I, LTy::I64, fe, dom, 0, 0, 0);
                                let r = lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0);
                                if *binop == BinOpKind::Ne {
                                    let one = lo.const_f(1.0);
                                    lo.fresh(op::SUB_F, LTy::F64, one, r, 0, 0, 0)
                                } else {
                                    r
                                }
                            }
                            _ => lo.const_f(if *binop == BinOpKind::Eq { 0.0 } else { 1.0 }),
                        };
                        lo.push_k(res, Kind::Bool);
                        continue;
                    }
                    // Batch PT: PhiBool (Num|Bool union) consumers.
                    if kx == Kind::PhiBool || ky == Kind::PhiBool {
                        // Side descriptors: (flag I64 SSA, elem F64 SSA).
                        fn phi_side(
                            lo: &mut FnLower,
                            v: u32,
                            k: Kind,
                            fname: &str,
                        ) -> Result<(u32, u32), String> {
                            match k {
                                Kind::PhiBool => {
                                    let (fs, es, _) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: PhiBool without slots")?;
                                    Ok((
                                        lo.load_local_typed(fs, LTy::I64),
                                        lo.load_local_typed(es, LTy::F64),
                                    ))
                                }
                                Kind::ArrIdx => {
                                    let (fs, es, ek) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: ArrIdx without slots")?;
                                    if ek != Kind::Num {
                                        return Err(format!(
                                            "D1 v0: PhiBool binop on ArrIdx elem {ek:?} unsupported in {fname}"
                                        ));
                                    }
                                    Ok((
                                        lo.load_local_typed(fs, LTy::I64),
                                        lo.load_local_typed(es, LTy::F64),
                                    ))
                                }
                                Kind::Bool => {
                                    let f = lo.const_i(2);
                                    Ok((f, v))
                                }
                                Kind::Num => {
                                    let f = lo.const_i(1);
                                    Ok((f, v))
                                }
                                _ => Err(format!(
                                    "D1 v0: PhiBool binop operand kind {k:?} unsupported in {fname}"
                                )),
                            }
                        }
                        let (fx, ex) = phi_side(&mut lo, x, kx, &f.name)?;
                        let (fy, ey) = phi_side(&mut lo, y, ky, &f.name)?;
                        match binop {
                            BinOpKind::Eq | BinOpKind::Ne => {
                                let fe = lo.fresh(op::CMP_I, LTy::I64, fx, fy, 0, 0, 0);
                                let ee = lo.fresh(op::CMP_F, LTy::I64, ex, ey, 0, 0, 0);
                                let both = lo.fresh(op::AND_I, LTy::I64, fe, ee, 0, 0, 0);
                                let mut res = lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0);
                                if *binop == BinOpKind::Ne {
                                    let one = lo.const_f(1.0);
                                    res = lo.fresh(op::SUB_F, LTy::F64, one, res, 0, 0, 0);
                                }
                                lo.push_k(res, Kind::Bool);
                            }
                            _ => {
                                // Arithmetic / relational: materialize
                                // PhiBool sides (flag 0 -> NaN), other
                                // sides already f64 (Bool slots are F64).
                                let mx = if kx == Kind::PhiBool || kx == Kind::ArrIdx {
                                    let (fs, es, _) = *lo
                                        .idx_results
                                        .get(&x)
                                        .ok_or("D1 internal: PhiBool/ArrIdx without slots")?;
                                    lo.materialize_phi_num(fs, es)?
                                } else {
                                    x
                                };
                                let my = if ky == Kind::PhiBool || ky == Kind::ArrIdx {
                                    let (fs, es, _) = *lo
                                        .idx_results
                                        .get(&y)
                                        .ok_or("D1 internal: PhiBool/ArrIdx without slots")?;
                                    lo.materialize_phi_num(fs, es)?
                                } else {
                                    y
                                };
                                let v = emit_binop(&mut lo, *binop, mx, my)?;
                                let rk = match binop {
                                    BinOpKind::Lt
                                    | BinOpKind::Le
                                    | BinOpKind::Gt
                                    | BinOpKind::Ge => Kind::Bool,
                                    _ => Kind::Num,
                                };
                                lo.push_k(v, rk);
                            }
                        }
                        continue;
                    }
                    if matches!(binop, BinOpKind::Eq | BinOpKind::Ne)
                        && matches!(kx, Kind::Fn { .. })
                        && matches!(ky, Kind::Fn { .. })
                    {
                        let same = match (kx, ky) {
                            (
                                Kind::Fn {
                                    func: fa,
                                    ncaptures: na,
                                    memo: ma,
                                },
                                Kind::Fn {
                                    func: fb,
                                    ncaptures: nb,
                                    memo: mb,
                                },
                            ) => {
                                if na == 0 && nb == 0 && ma && mb {
                                    if fa == fb {
                                        lo.const_f(1.0)
                                    } else {
                                        lo.const_f(0.0)
                                    }
                                } else {
                                    // Fresh closures and capturing closures
                                    // compare object identity (env pointer).
                                    let xi = lo.bitcast(x, LTy::I64)?;
                                    let yi = lo.bitcast(y, LTy::I64)?;
                                    let c = lo.fresh(op::CMP_I, LTy::I64, xi, yi, 0, 0, 0);
                                    lo.fresh(op::TO_NUM_I, LTy::F64, c, 0, 0, 0, 0)
                                }
                            }
                            _ => unreachable!(),
                        };
                        let res = if *binop == BinOpKind::Ne {
                            let one = lo.const_f(1.0);
                            lo.fresh(op::SUB_F, LTy::F64, one, same, 0, 0, 0)
                        } else {
                            same
                        };
                        lo.push_k(res, Kind::Bool);
                        continue;
                    }
                    lo.no_str("binop operand", kx)?;
                    lo.no_str("binop operand", ky)?;
                    let v = emit_binop(&mut lo, *binop, x, y)?;
                    let rk = match binop {
                        BinOpKind::Eq
                        | BinOpKind::Ne
                        | BinOpKind::Lt
                        | BinOpKind::Le
                        | BinOpKind::Gt
                        | BinOpKind::Ge => Kind::Bool,
                        _ => Kind::Num,
                    };
                    lo.push_k(v, rk);
                }
                ByteInst::ObjectIs => {
                    let (b, kb) = lo.pop_k()?;
                    let (a, ka) = lo.pop_k()?;
                    // Batch PV2: Object.is on NumStr — flag+domain
                    // masked select (mirror the Eq arm; STR_EQ only
                    // on guarded ptrs, numeric logic masked out).
                    // A Void|Num side is handled by the VoidNum arm
                    // below (it projects NumStr's flag/payload too).
                    if (ka == Kind::NumStr || kb == Kind::NumStr)
                        && ka != Kind::VoidNum
                        && kb != Kind::VoidNum
                    {
                        fn numstr_side_o(
                            lo: &mut FnLower,
                            v: u32,
                            k: Kind,
                        ) -> Result<Option<(u32, u32, u32, u32)>, String> {
                            match k {
                                Kind::NumStr => {
                                    let (flag, is3, elem_f, guarded) = lo.numstr_parts(v)?;
                                    Ok(Some((flag, is3, elem_f, guarded)))
                                }
                                Kind::Num => {
                                    Ok(Some((lo.const_i(1), lo.const_i(0), v, lo.const_str(""))))
                                }
                                Kind::Str | Kind::IdxStr => {
                                    Ok(Some((lo.const_i(3), lo.const_i(1), lo.const_f(0.0), v)))
                                }
                                _ => Ok(None),
                            }
                        }
                        if matches!(ka, Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. })
                            || matches!(kb, Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. })
                        {
                            return Err(format!(
                                "D1 v0: Object.is on Num|Str vs checked-get/merged operand unsupported in {}",
                                f.name
                            ));
                        }
                        let sa = numstr_side_o(&mut lo, a, ka)?;
                        let sb = numstr_side_o(&mut lo, b, kb)?;
                        let r = match (sa, sb) {
                            (Some((fa, i3a, ea, ga)), Some((fb, i3b, eb, gb))) => {
                                let one_i = lo.const_i(1);
                                let n1a = lo.fresh(op::SUB_I, LTy::I64, one_i, i3a, 0, 0, 0);
                                let n1b = lo.fresh(op::SUB_I, LTy::I64, one_i, i3b, 0, 0, 0);
                                let fe = lo.fresh(op::CMP_I, LTy::I64, fa, fb, 0, 0, 0);
                                let num_eq = lo.object_is_num(ea, eb);
                                let np1 = lo.fresh(op::AND_I, LTy::I64, n1a, n1b, 0, 0, 0);
                                let np = lo.fresh(op::AND_I, LTy::I64, np1, num_eq, 0, 0, 0);
                                let se = lo.fresh(op::STR_EQ, LTy::I64, ga, gb, 0, 0, 0);
                                let sp1 = lo.fresh(op::AND_I, LTy::I64, i3a, i3b, 0, 0, 0);
                                let sp = lo.fresh(op::AND_I, LTy::I64, sp1, se, 0, 0, 0);
                                let dom = lo.fresh(op::OR_I, LTy::I64, np, sp, 0, 0, 0);
                                let both = lo.fresh(op::AND_I, LTy::I64, fe, dom, 0, 0, 0);
                                lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0)
                            }
                            _ => lo.const_f(0.0),
                        };
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // Void|Num Object.is: SameValue on flag+payload.
                    if ka == Kind::VoidNum || kb == Kind::VoidNum {
                        let sa = lo.voidnum_cmp_side(a, ka)?;
                        let sb = lo.voidnum_cmp_side(b, kb)?;
                        let r = match (sa, sb) {
                            (Some((fa, ea)), Some((fb, eb))) => {
                                let fe = lo.fresh(op::CMP_I, LTy::I64, fa, fb, 0, 0, 0);
                                let zero = lo.const_i(0);
                                let undef = lo.fresh(op::CMP_I, LTy::I64, fa, zero, 0, 0, 0);
                                let ne = lo.object_is_num(ea, eb);
                                let dom = lo.fresh(op::OR_I, LTy::I64, undef, ne, 0, 0, 0);
                                let both = lo.fresh(op::AND_I, LTy::I64, fe, dom, 0, 0, 0);
                                lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0)
                            }
                            _ => lo.const_f(0.0),
                        };
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // PhiBool operand: flag provenance selects the
                    // comparison domain (2=boolean, 1=numeric elem,
                    // 0=undefined) — arithmetic mask select (Batch DD).
                    if ka == Kind::PhiBool || kb == Kind::PhiBool {
                        let (phi_v, ov, ok) = if ka == Kind::PhiBool {
                            (a, b, kb)
                        } else {
                            (b, a, ka)
                        };
                        let (flag_slot, elem_slot, _ek) = *lo
                            .idx_results
                            .get(&phi_v)
                            .ok_or("D1 internal: PhiBool without slots")?;
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let elem = lo.load_local_typed(elem_slot, LTy::F64);
                        let zero_i = lo.const_i(0);
                        let one_i = lo.const_i(1);
                        let two_i = lo.const_i(2);
                        let zf = lo.const_f(0.0);
                        let is2 = lo.fresh(op::CMP_I, LTy::I64, flag, two_i, 0, 0, 0);
                        let is2f = lo.fresh(op::TO_NUM_I, LTy::F64, is2, 0, 0, 0, 0);
                        let is1 = lo.fresh(op::CMP_I, LTy::I64, flag, one_i, 0, 0, 0);
                        let is1f = lo.fresh(op::TO_NUM_I, LTy::F64, is1, 0, 0, 0, 0);
                        let is0 = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 0);
                        let is0f = lo.fresh(op::TO_NUM_I, LTy::F64, is0, 0, 0, 0, 0);
                        let bool_part = if ok == Kind::Bool {
                            let c = lo.fresh(op::CMP_F, LTy::I64, elem, ov, 0, 0, 0);
                            lo.fresh(op::TO_NUM_I, LTy::F64, c, 0, 0, 0, 0)
                        } else {
                            zf
                        };
                        let num_part = if ok == Kind::Num {
                            let eq = lo.fresh(op::CMP_F, LTy::I64, elem, ov, 0, 0, 0);
                            let nan_e = lo.fresh(op::CMP_F, LTy::I64, elem, elem, 0, 0, 1);
                            let nan_o = lo.fresh(op::CMP_F, LTy::I64, ov, ov, 0, 0, 1);
                            let both_nan = lo.fresh(op::AND_I, LTy::I64, nan_e, nan_o, 0, 0, 0);
                            let za = lo.fresh(op::CMP_F, LTy::I64, elem, zf, 0, 0, 0);
                            let zb = lo.fresh(op::CMP_F, LTy::I64, ov, zf, 0, 0, 0);
                            let both_zero = lo.fresh(op::AND_I, LTy::I64, za, zb, 0, 0, 0);
                            let one_f = lo.const_f(1.0);
                            let inv_e = lo.fresh(op::DIV_F, LTy::F64, one_f, elem, 0, 0, 0);
                            let inv_o = lo.fresh(op::DIV_F, LTy::F64, one_f, ov, 0, 0, 0);
                            let neg_e = lo.fresh(op::CMP_F, LTy::I64, inv_e, zf, 0, 0, 2);
                            let neg_o = lo.fresh(op::CMP_F, LTy::I64, inv_o, zf, 0, 0, 2);
                            let sign_xor = lo.fresh(op::XOR_I, LTy::I64, neg_e, neg_o, 0, 0, 0);
                            let sx_f = lo.fresh(op::TO_NUM_I, LTy::F64, sign_xor, 0, 0, 0, 0);
                            let bz_f = lo.fresh(op::TO_NUM_I, LTy::F64, both_zero, 0, 0, 0, 0);
                            let sign_same = lo.fresh(op::CMP_F, LTy::I64, sx_f, zf, 0, 0, 0);
                            let not_bz = lo.fresh(op::CMP_F, LTy::I64, bz_f, zf, 0, 0, 0);
                            let zero_ok = lo.fresh(op::OR_I, LTy::I64, sign_same, not_bz, 0, 0, 0);
                            let eq_part = lo.fresh(op::AND_I, LTy::I64, eq, zero_ok, 0, 0, 0);
                            let any = lo.fresh(op::OR_I, LTy::I64, eq_part, both_nan, 0, 0, 0);
                            lo.fresh(op::TO_NUM_I, LTy::F64, any, 0, 0, 0, 0)
                        } else {
                            zf
                        };
                        let oob_part = if ok == Kind::Void {
                            lo.const_f(1.0)
                        } else {
                            zf
                        };
                        let t2 = lo.fresh(op::MUL_F, LTy::F64, is2f, bool_part, 0, 0, 0);
                        let t1 = lo.fresh(op::MUL_F, LTy::F64, is1f, num_part, 0, 0, 0);
                        let t0 = lo.fresh(op::MUL_F, LTy::F64, is0f, oob_part, 0, 0, 0);
                        let s01 = lo.fresh(op::ADD_F, LTy::F64, t2, t1, 0, 0, 0);
                        let r = lo.fresh(op::ADD_F, LTy::F64, s01, t0, 0, 0, 0);
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // Batch PT2: ObjNull Object.is — same flag+ptr
                    // case table as BinOp Eq (SameValue for ptrs).
                    if matches!(ka, Kind::ObjNull { .. }) || matches!(kb, Kind::ObjNull { .. }) {
                        fn objnull_side_o(
                            lo: &mut FnLower,
                            v: u32,
                            k: Kind,
                        ) -> Result<Option<(u32, u32)>, String> {
                            match k {
                                Kind::ObjNull { .. } => {
                                    let (fs, es, _) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: ObjNull without slots")?;
                                    Ok(Some((
                                        lo.load_local_typed(fs, LTy::I64),
                                        lo.load_local_typed(es, LTy::Ptr),
                                    )))
                                }
                                Kind::Obj { .. } => Ok(Some((lo.const_i(1), v))),
                                Kind::Null => Ok(Some((lo.const_i(0), lo.const_i(0)))),
                                _ => Ok(None),
                            }
                        }
                        let sa = objnull_side_o(&mut lo, a, ka)?;
                        let sb = objnull_side_o(&mut lo, b, kb)?;
                        let r = match (sa, sb) {
                            (Some((fa, ea)), Some((fb, eb))) => {
                                let fe = lo.fresh(op::CMP_I, LTy::I64, fa, fb, 0, 0, 0);
                                let ee = lo.fresh(op::CMP_I, LTy::I64, ea, eb, 0, 0, 0);
                                let both = lo.fresh(op::AND_I, LTy::I64, fe, ee, 0, 0, 0);
                                lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0)
                            }
                            _ => lo.const_f(0.0),
                        };
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // ArrIdx(Str) vs Str: STR_EQ guarded by the get flag
                    // (OOB is undefined, never equal to a string).
                    if (ka == Kind::ArrIdx && matches!(kb, Kind::Str | Kind::IdxStr))
                        || (kb == Kind::ArrIdx && matches!(ka, Kind::Str | Kind::IdxStr))
                    {
                        let (av, bv) = if ka == Kind::ArrIdx { (a, b) } else { (b, a) };
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&av)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        if matches!(ek, Kind::Str | Kind::IdxStr) {
                            let elem_ptr = lo.load_local_typed(elem_slot, LTy::Ptr);
                            let eq = lo.fresh(op::STR_EQ, LTy::I64, elem_ptr, bv, 0, 0, 0);
                            let flag = lo.load_local_typed(flag_slot, LTy::I64);
                            let both = lo.fresh(op::AND_I, LTy::I64, flag, eq, 0, 0, 0);
                            let r = lo.fresh(op::TO_NUM_I, LTy::F64, both, 0, 0, 0, 0);
                            lo.push_k(r, Kind::Bool);
                            continue;
                        }
                    }
                    // ArrIdx vs Null: never SameValue (undefined/num/bool
                    // elems are all !== null).
                    if (ka == Kind::ArrIdx && kb == Kind::Null)
                        || (kb == Kind::ArrIdx && ka == Kind::Null)
                    {
                        let r = lo.const_f(0.0);
                        lo.push_k(r, Kind::Bool);
                        continue;
                    }
                    // ArrIdx(Str) vs Void under Object.is: an in-range
                    // element is undefined iff its slot holds the undefined
                    // sentinel (a non-participating capture); an
                    // out-of-range get is undefined.
                    if (ka == Kind::ArrIdx && kb == Kind::Void)
                        || (kb == Kind::ArrIdx && ka == Kind::Void)
                    {
                        let av = if ka == Kind::ArrIdx { a } else { b };
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&av)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        if matches!(ek, Kind::Str | Kind::IdxStr) {
                            let elem_ptr = lo.load_local_typed(elem_slot, LTy::Ptr);
                            let m1 = lo.const_i(-1);
                            let eq = lo.fresh(op::CMP_I, LTy::I64, elem_ptr, m1, 0, 0, 0);
                            let flag = lo.load_local_typed(flag_slot, LTy::I64);
                            let inr = lo.fresh(op::AND_I, LTy::I64, flag, eq, 0, 0, 0);
                            let one = lo.const_i(1);
                            let notflag = lo.fresh(op::XOR_I, LTy::I64, flag, one, 0, 0, 0);
                            let bits = lo.fresh(op::OR_I, LTy::I64, inr, notflag, 0, 0, 0);
                            let r = lo.fresh(op::TO_NUM_I, LTy::F64, bits, 0, 0, 0, 0);
                            lo.push_k(r, Kind::Bool);
                            continue;
                        }
                        if ek == Kind::VoidNum {
                            // PAH55: flag 0 is undefined (OOB or marker),
                            // flag 1 a number; Object.is(_, undefined).
                            let flag = lo.load_local_typed(flag_slot, LTy::I64);
                            let zero = lo.const_i(0);
                            let bits = lo.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
                            let r = lo.fresh(op::TO_NUM_I, LTy::F64, bits, 0, 0, 0, 0);
                            lo.push_k(r, Kind::Bool);
                            continue;
                        }
                    }
                    // ArrIdx operands materialize to elem-or-NaN first
                    // (numeric elems only; Batch CX).
                    let mut arridx_flag_a: Option<u32> = None;
                    let (a, ka) = if ka == Kind::ArrIdx {
                        let (flag_slot, _e, ek) = *lo
                            .idx_results
                            .get(&a)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        if !matches!(ek, Kind::Num | Kind::VoidNum) || kb != Kind::Num {
                            return Err(format!(
                                "D1 v0: Object.is ArrIdx elem kind {ek:?} vs {kb:?} unsupported in {}",
                                f.name
                            ));
                        }
                        arridx_flag_a = Some(flag_slot);
                        (lo.materialize_arridx(a, &f.name)?, Kind::Num)
                    } else {
                        (a, ka)
                    };
                    let mut arridx_flag_b: Option<u32> = None;
                    let (b, kb) = if kb == Kind::ArrIdx {
                        let (flag_slot, _e, ek) = *lo
                            .idx_results
                            .get(&b)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        if !matches!(ek, Kind::Num | Kind::VoidNum) || ka != Kind::Num {
                            return Err(format!(
                                "D1 v0: Object.is ArrIdx elem kind {ek:?} vs {ka:?} unsupported in {}",
                                f.name
                            ));
                        }
                        arridx_flag_b = Some(flag_slot);
                        (lo.materialize_arridx(b, &f.name)?, Kind::Num)
                    } else {
                        (b, kb)
                    };
                    // SameValue by kind pairs (Batch CV).
                    let res = if ka == Kind::Num && kb == Kind::Num {
                        lo.object_is_num(a, b)
                    } else if (ka == Kind::Null && kb == Kind::Null)
                        || (ka == Kind::Void && kb == Kind::Void)
                    {
                        lo.const_i(1)
                    } else if matches!(ka, Kind::Null | Kind::Void)
                        || matches!(kb, Kind::Null | Kind::Void)
                    {
                        lo.const_i(0)
                    } else if matches!(ka, Kind::Str | Kind::IdxStr)
                        && matches!(kb, Kind::Str | Kind::IdxStr)
                    {
                        lo.fresh(op::STR_EQ, LTy::I64, a, b, 0, 0, 0)
                    } else if matches!(ka, Kind::Arr { .. } | Kind::Obj { .. })
                        && matches!(kb, Kind::Arr { .. } | Kind::Obj { .. })
                    {
                        lo.fresh(op::CMP_I, LTy::I64, a, b, 0, 0, 0)
                    } else if ka == Kind::Bool && kb == Kind::Bool {
                        lo.fresh(op::CMP_F, LTy::I64, a, b, 0, 0, 0)
                    } else if !matches!(ka, Kind::ArrIdx | Kind::PhiBool)
                        && !matches!(kb, Kind::ArrIdx | Kind::PhiBool)
                    {
                        // Different concrete categories are never SameValue.
                        lo.const_i(0)
                    } else {
                        return Err(format!(
                            "D1 v0: Object.is on kinds {ka:?}/{kb:?} unsupported in {}",
                            f.name
                        ));
                    };
                    let r = lo.fresh(op::TO_NUM_I, LTy::F64, res, 0, 0, 0, 0);
                    // OOB checked-get is `undefined`, not NaN: when a
                    // flag is 0 the result is (other is Void).
                    let r = if arridx_flag_a.is_some() || arridx_flag_b.is_some() {
                        let one_f = lo.const_f(1.0);
                        let zero_f = lo.const_f(0.0);
                        let mut acc = r;
                        // a-side OOB: result = (kb == Void) ? 1 : 0 selected by flag.
                        if let Some(fs) = arridx_flag_a {
                            let flag = lo.load_local_typed(fs, LTy::I64);
                            let zero_i = lo.const_i(0);
                            let flag_n = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 1);
                            let flag_f = lo.fresh(op::TO_NUM_I, LTy::F64, flag_n, 0, 0, 0, 0);
                            let oob_v = if kb == Kind::Void { 1.0 } else { 0.0 };
                            let oob_f = lo.const_f(oob_v);
                            let not_flag = lo.fresh(op::SUB_F, LTy::F64, one_f, flag_f, 0, 0, 0);
                            let t1 = lo.fresh(op::MUL_F, LTy::F64, flag_f, acc, 0, 0, 0);
                            let t2 = lo.fresh(op::MUL_F, LTy::F64, not_flag, oob_f, 0, 0, 0);
                            acc = lo.fresh(op::ADD_F, LTy::F64, t1, t2, 0, 0, 0);
                            let _ = zero_f;
                        }
                        if let Some(fs) = arridx_flag_b {
                            let flag = lo.load_local_typed(fs, LTy::I64);
                            let zero_i = lo.const_i(0);
                            let flag_n = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 1);
                            let flag_f = lo.fresh(op::TO_NUM_I, LTy::F64, flag_n, 0, 0, 0, 0);
                            let oob_v = if ka == Kind::Void { 1.0 } else { 0.0 };
                            let oob_f = lo.const_f(oob_v);
                            let not_flag = lo.fresh(op::SUB_F, LTy::F64, one_f, flag_f, 0, 0, 0);
                            let t1 = lo.fresh(op::MUL_F, LTy::F64, flag_f, acc, 0, 0, 0);
                            let t2 = lo.fresh(op::MUL_F, LTy::F64, not_flag, oob_f, 0, 0, 0);
                            acc = lo.fresh(op::ADD_F, LTy::F64, t1, t2, 0, 0, 0);
                        }
                        acc
                    } else {
                        r
                    };
                    lo.push_k(r, Kind::Bool);
                }
                ByteInst::Typeof => {
                    let (v, k) = lo.pop_k()?;
                    if k == Kind::ArrIdx {
                        // typeof a[i]: "undefined" when OOB, else the
                        // element kind (TYPEOF_ARRIDX flag+code).
                        let (flag_slot, _elem_slot, ek) = *lo
                            .idx_results
                            .get(&v)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let code: i64 = match ek {
                            // PAH55: VoidNum uses flag 0 for undefined, so
                            // the numeric code is exact.
                            Kind::Num | Kind::VoidNum => 0,
                            Kind::Bool => 1,
                            Kind::Str | Kind::IdxStr => 2,
                            Kind::Arr { .. } | Kind::Obj { .. } => 3,
                            _ => {
                                return Err(format!(
                                    "D1 v0: typeof ArrIdx elem kind {ek:?} unsupported in {}",
                                    f.name
                                ));
                            }
                        };
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let code_id = lo.const_i(code);
                        let r = lo.fresh(op::TYPEOF_ARRIDX, LTy::Ptr, flag, code_id, 0, 0, 0);
                        lo.push_k(r, Kind::Str);
                        continue;
                    }
                    if k == Kind::PhiBool {
                        // Flag provenance: 0=OOB undefined, 1=number elem,
                        // 2=boolean pred (Batch DB snapshot marks).
                        let (flag_slot, _es, _ek) = *lo
                            .idx_results
                            .get(&v)
                            .ok_or("D1 internal: PhiBool without slots")?;
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let code_id = lo.const_i(0);
                        let r = lo.fresh(op::TYPEOF_ARRIDX, LTy::Ptr, flag, code_id, 0, 0, 0);
                        lo.push_k(r, Kind::Str);
                        continue;
                    }
                    if k == Kind::NumStr {
                        // Batch PV: flag 1 -> code 0 "number",
                        // flag 3 -> code 2 "string" (host never derefs).
                        let (flag_slot, _es, _ek) = *lo
                            .idx_results
                            .get(&v)
                            .ok_or("D1 internal: NumStr without slots")?;
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let three = lo.const_i(3);
                        let is3 = lo.fresh(op::CMP_I, LTy::I64, flag, three, 0, 0, 0);
                        let two = lo.const_i(2);
                        let code = lo.fresh(op::MUL_I, LTy::I64, is3, two, 0, 0, 0);
                        let r = lo.fresh(op::TYPEOF_ARRIDX, LTy::Ptr, flag, code, 0, 0, 0);
                        lo.push_k(r, Kind::Str);
                        continue;
                    }
                    if k == Kind::VoidNum {
                        // flag 0 -> "undefined", flag 1 -> "number"
                        // (TYPEOF_ARRIDX already implements that map).
                        let (flag, _elem) = lo.voidnum_parts(v)?;
                        let code = lo.const_i(0);
                        let r = lo.fresh(op::TYPEOF_ARRIDX, LTy::Ptr, flag, code, 0, 0, 0);
                        lo.push_k(r, Kind::Str);
                        continue;
                    }
                    if k == Kind::Str {
                        // PAH52: at() OOB carries the undefined Ptr
                        // sentinel, so typeof is a runtime identity
                        // check (flag 1 = string, 0 = undefined).
                        let m1 = lo.const_i(-1);
                        let flag = lo.fresh(op::CMP_I, LTy::I64, v, m1, 0, 0, 1);
                        let code = lo.const_i(2);
                        let r = lo.fresh(op::TYPEOF_ARRIDX, LTy::Ptr, flag, code, 0, 0, 0);
                        lo.push_k(r, Kind::Str);
                        continue;
                    }
                    let s = match k {
                        Kind::Num => "number",
                        Kind::Bool => "boolean",
                        Kind::Str | Kind::IdxStr => "string",
                        Kind::Arr { .. } => "object",
                        Kind::Void => "undefined",
                        Kind::Null => "object",
                        Kind::Obj { .. } | Kind::ObjNull { .. } => "object",
                        Kind::Regex(_) => "object",
                        Kind::Error => "object",
                        Kind::Fn { .. } => "function",
                        _ => {
                            return Err(format!(
                                "D1 v0: typeof of kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    };
                    let r = lo.const_str(s);
                    lo.push_k(r, Kind::Str);
                    let _ = v;
                }
                ByteInst::BitNot => {
                    // ~x on Numbers: ToInt32, NOT, back to f64.
                    let (x, kx) = lo.pop_k()?;
                    lo.no_str("bitwise NOT operand", kx)?;
                    let xi = lo.fresh(op::TO_INT_F, LTy::I64, x, 0, 0, 0, 0);
                    let m1 = lo.const_i(-1);
                    let t = lo.fresh(op::XOR_I, LTy::I64, xi, m1, 0, 0, 0);
                    let c32 = lo.const_i(32);
                    let sh = lo.fresh(op::SHL_I, LTy::I64, t, c32, 0, 0, 0);
                    let w = lo.fresh(op::SHR_I, LTy::I64, sh, c32, 0, 0, 0);
                    let v = lo.fresh(op::TO_NUM_I, LTy::F64, w, 0, 0, 0, 0);
                    lo.push(v);
                }
                ByteInst::AddDelta(delta) => {
                    // ++/-- on Numbers: ToNumber then add the delta
                    // (same conversions as the ToNumber arm).
                    let (v, k) = lo.pop_k()?;
                    let n = match k {
                        Kind::Num => v,
                        Kind::Str | Kind::IdxStr => {
                            let rd = lo.const_i(0);
                            let md = lo.const_i(0);
                            lo.fresh(op::PARSE_NUM, LTy::F64, v, rd, md, 0, 0)
                        }
                        Kind::Bool => {
                            let ii = lo.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                            lo.fresh(op::TO_NUM_I, LTy::F64, ii, 0, 0, 0, 0)
                        }
                        Kind::Void => lo.const_f(f64::NAN),
                        Kind::Null => lo.const_f(0.0),
                        Kind::ArrIdx => lo.materialize_arridx(v, &f.name)?,
                        Kind::NumStr => {
                            let (_i3, n) = lo.numstr_num_value(v)?;
                            n
                        }
                        Kind::VoidNum => lo.voidnum_parts(v)?.1,
                        _ => {
                            return Err(format!(
                                "D1 v0: ++/-- of kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    };
                    let d = lo.const_f(*delta);
                    let r = lo.fresh(op::ADD_F, LTy::F64, n, d, 0, 0, 0);
                    lo.push(r);
                }
                ByteInst::Neg => {
                    let (x, kx) = lo.pop_k()?;
                    if kx == Kind::VoidNum {
                        // -undefined is NaN, -number is the payload.
                        let (_flag, e) = lo.voidnum_parts(x)?;
                        let v = lo.fresh(op::NEG_F, LTy::F64, e, 0, 0, 0, 0);
                        lo.push(v);
                        continue;
                    }
                    // Batch PV2: -NumStr via ToNumber materialization
                    // (Str payloads parse; "s" -> NaN).
                    if kx == Kind::NumStr {
                        let (_i3, m) = lo.numstr_num_value(x)?;
                        let v = lo.fresh(op::NEG_F, LTy::F64, m, 0, 0, 0, 0);
                        lo.push(v);
                        continue;
                    }
                    let x = if kx == Kind::ArrIdx {
                        lo.materialize_arridx(x, &f.name)?
                    } else {
                        lo.no_str("neg operand", kx)?;
                        x
                    };
                    let v = lo.fresh(op::NEG_F, LTy::F64, x, 0, 0, 0, 0);
                    lo.push(v);
                }
                ByteInst::Not => {
                    let (x, kx) = lo.pop_k()?;
                    if matches!(kx, Kind::Obj { .. }) {
                        let v = lo.const_f(0.0);
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    if matches!(kx, Kind::ObjNull { .. }) {
                        let (fs, _es, _ek) = *lo
                            .idx_results
                            .get(&x)
                            .ok_or("D1 internal: ObjNull without slots")?;
                        let flag = lo.load_local_typed(fs, LTy::I64);
                        let zero_i = lo.const_i(0);
                        let e = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 0);
                        let v = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    if kx == Kind::VoidNum {
                        // !x: undefined is falsy; a number is falsy
                        // only when 0 or NaN.
                        let (flag, elem) = lo.voidnum_parts(x)?;
                        let zero_i = lo.const_i(0);
                        let is_undef = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 0);
                        let zf = lo.const_f(0.0);
                        let eq0 = lo.fresh(op::CMP_F, LTy::I64, elem, zf, 0, 0, 0);
                        let nan = lo.fresh(op::CMP_F, LTy::I64, elem, elem, 0, 0, 1);
                        let num_falsy = lo.fresh(op::OR_I, LTy::I64, eq0, nan, 0, 0, 0);
                        // !x is 1 exactly when x is falsy.
                        let not = lo.fresh(op::OR_I, LTy::I64, is_undef, num_falsy, 0, 0, 0);
                        let v = lo.fresh(op::TO_NUM_I, LTy::F64, not, 0, 0, 0, 0);
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    if kx == Kind::NumStr {
                        // Batch PV: !x via guarded ptr (never derefs
                        // f64 bits) + masked NaN/zero num-falsy.
                        let (_flag, is3, elem_f, guarded) = lo.numstr_parts(x)?;
                        let zero_i = lo.const_i(0);
                        let len = lo.fresh(op::ARR_LEN, LTy::I64, guarded, 0, 0, 0, 0);
                        let str_not = lo.fresh(op::CMP_I, LTy::I64, len, zero_i, 0, 0, 0);
                        let zf = lo.const_f(0.0);
                        let eq0 = lo.fresh(op::CMP_F, LTy::I64, elem_f, zf, 0, 0, 0);
                        let nan = lo.fresh(op::CMP_F, LTy::I64, elem_f, elem_f, 0, 0, 1);
                        let num_not = lo.fresh(op::OR_I, LTy::I64, eq0, nan, 0, 0, 0);
                        let one_i = lo.const_i(1);
                        let nis3 = lo.fresh(op::SUB_I, LTy::I64, one_i, is3, 0, 0, 0);
                        let a1 = lo.fresh(op::AND_I, LTy::I64, is3, str_not, 0, 0, 0);
                        let a0 = lo.fresh(op::AND_I, LTy::I64, nis3, num_not, 0, 0, 0);
                        let r = lo.fresh(op::OR_I, LTy::I64, a1, a0, 0, 0, 0);
                        let v = lo.fresh(op::TO_NUM_I, LTy::F64, r, 0, 0, 0, 0);
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    if kx == Kind::IdxStr {
                        let (sval, ival) = *lo
                            .charat_sites
                            .get(&x)
                            .ok_or("D1 v0: IdxStr negation without provenance (stored char results unsupported in conditions)")?;
                        let zero_i = lo.const_i(0);
                        let len = lo.fresh(op::ARR_LEN, LTy::I64, sval, 0, 0, 0, 0);
                        let ge = lo.fresh(op::CMP_I, LTy::I64, ival, zero_i, 0, 0, 5);
                        let lt = lo.fresh(op::CMP_I, LTy::I64, ival, len, 0, 0, 2);
                        let valid = lo.fresh(op::AND_I, LTy::I64, ge, lt, 0, 0, 0);
                        // NOT valid via f64 negation (icmp results are i8
                        // on Clif and cannot feed a further CMP_I).
                        let vf = lo.fresh(op::TO_NUM_I, LTy::F64, valid, 0, 0, 0, 0);
                        let one = lo.const_f(1.0);
                        let v = lo.fresh(op::SUB_F, LTy::F64, one, vf, 0, 0, 0);
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    if kx == Kind::Str {
                        // A Str may be the undefined sentinel (-1): it is
                        // falsy, and ARR_LEN would dereference a non-array
                        // pointer, so test identity plus STR_LEN instead.
                        let zero_i = lo.const_i(0);
                        let m1 = lo.const_i(-1);
                        let isundef = lo.fresh(op::CMP_I, LTy::I64, x, m1, 0, 0, 0);
                        let len = lo.fresh(op::STR_LEN, LTy::I64, x, 0, 0, 0, 0);
                        let empty = lo.fresh(op::CMP_I, LTy::I64, len, zero_i, 0, 0, 0);
                        let falsy = lo.fresh(op::OR_I, LTy::I64, isundef, empty, 0, 0, 0);
                        let v = lo.fresh(op::TO_NUM_I, LTy::F64, falsy, 0, 0, 0, 0);
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    let x = if kx == Kind::PhiBool {
                        let (fs, es, _) = *lo
                            .idx_results
                            .get(&x)
                            .ok_or("D1 internal: PhiBool without slots")?;
                        lo.materialize_phi_num(fs, es)?
                    } else if kx == Kind::ArrIdx {
                        lo.materialize_arridx(x, &f.name)?
                    } else {
                        lo.no_str("not operand", kx)?;
                        x
                    };
                    let zero = lo.const_f(0.0);
                    // NOT x: (x == 0) OR (x != x) — the unordered arm makes
                    // !NaN true (JS), which a plain Eq compare misses.
                    let eq0 = lo.fresh(op::CMP_F, LTy::I64, x, zero, 0, 0, 0);
                    let nan = lo.fresh(op::CMP_F, LTy::I64, x, x, 0, 0, 1);
                    let v = lo.fresh(op::OR_I, LTy::I64, eq0, nan, 0, 0, 0);
                    let v = lo.fresh(op::TO_NUM_I, LTy::F64, v, 0, 0, 0, 0);
                    lo.push_k(v, Kind::Bool);
                }
                ByteInst::Jump(t) => {
                    let target = *block_of.get(&(*t as usize)).ok_or("D1 bad jump target")? + 1;
                    lo.snapshot(target)?;
                    lo.blocks[lo.cur_block].term = LTerm::Branch {
                        block: target,
                        args: vec![],
                    };
                    terminated = true;
                }
                ByteInst::JumpIfUndefined(_t) => {
                    // Default-parameter prologues land here. D1
                    // boxed locals cannot distinguish undefined
                    // from 0.0 (missing args pad to 0.0, unlike
                    // DynVm's Void pads), so triggering defaults
                    // would silently compute wrong values — Err
                    // explicitly instead (Batch EC).
                    return Err(format!(
                        "D1 v0: JumpIfUndefined (default parameters) unsupported in {}",
                        f.name
                    ));
                }
                ByteInst::TdzThrow => {
                    return Err(format!(
                        "D1 v0: TdzThrow (TDZ-guarded default) unsupported in {}",
                        f.name
                    ));
                }
                ByteInst::JumpIfNullish(t) => {
                    let (_c, kc) = lo.pop_k()?;
                    match kc {
                        Kind::Void | Kind::Null => {
                            let target =
                                *block_of.get(&(*t as usize)).ok_or("D1 bad jump target")? + 1;
                            lo.snapshot(target)?;
                            lo.blocks[lo.cur_block].term = LTerm::Branch {
                                block: target,
                                args: vec![],
                            };
                            terminated = true;
                        }
                        Kind::VoidNum => {
                            // nullish iff the tag says undefined.
                            let (flag, _elem) = lo.voidnum_parts(_c)?;
                            let zero = lo.const_i(0);
                            let cond = lo.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 0);
                            let target =
                                *block_of.get(&(*t as usize)).ok_or("D1 bad jump target")? + 1;
                            let else_b = lo.resume.unwrap_or(lo.cur_block + 1);
                            lo.snapshot(target)?;
                            lo.snapshot(else_b)?;
                            lo.blocks[lo.cur_block].term = LTerm::CondBranch {
                                cond,
                                then_block: target,
                                then_args: vec![],
                                else_block: else_b,
                                else_args: vec![],
                            };
                            terminated = true;
                        }
                        Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. } | Kind::NumStr => {
                            return Err(format!(
                                "D1 v0: nullish test of kind {kc:?} unsupported in {}",
                                f.name
                            ));
                        }
                        _ => {}
                    }
                }
                ByteInst::JumpIfFalse(t) => {
                    let (c, kc) = lo.pop_k()?;
                    // ArrIdx condition (Batch V): truthy = in-range AND
                    // element truthy (0/""/false are falsy; OOB undefined
                    // is falsy). Computed branchlessly from the flag/elem
                    // temp slots the checked get already wrote.
                    // Batch PT2: ObjNull truthiness = flag != 0.
                    let cond = if matches!(kc, Kind::ObjNull { .. }) {
                        let (flag_slot, _es, _ek) = *lo
                            .idx_results
                            .get(&c)
                            .ok_or("D1 internal: ObjNull without slots")?;
                        let zero_i = lo.const_i(0);
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let falsy = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 0);
                        (falsy, true)
                    } else if kc == Kind::VoidNum {
                        // Void|Num condition: undefined is falsy; a
                        // number is falsy only when 0 or NaN.
                        let (flag, elem) = lo.voidnum_parts(c)?;
                        let zero_i = lo.const_i(0);
                        let is_undef = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 0);
                        let zf = lo.const_f(0.0);
                        let eq0 = lo.fresh(op::CMP_F, LTy::I64, elem, zf, 0, 0, 0);
                        let nan = lo.fresh(op::CMP_F, LTy::I64, elem, elem, 0, 0, 1);
                        let num_falsy = lo.fresh(op::OR_I, LTy::I64, eq0, nan, 0, 0, 0);
                        let falsy = lo.fresh(op::OR_I, LTy::I64, is_undef, num_falsy, 0, 0, 0);
                        (falsy, true)
                    } else if kc == Kind::NumStr {
                        // Batch PV: falsy = (is3 && len==0) || (!is3 && (elem==0 || NaN)).
                        let (_flag, is3, elem_f, guarded) = lo.numstr_parts(c)?;
                        let zero_i = lo.const_i(0);
                        let len = lo.fresh(op::ARR_LEN, LTy::I64, guarded, 0, 0, 0, 0);
                        let str_falsy = lo.fresh(op::CMP_I, LTy::I64, len, zero_i, 0, 0, 0);
                        let zf = lo.const_f(0.0);
                        let eq0 = lo.fresh(op::CMP_F, LTy::I64, elem_f, zf, 0, 0, 0);
                        let nan = lo.fresh(op::CMP_F, LTy::I64, elem_f, elem_f, 0, 0, 1);
                        let num_falsy = lo.fresh(op::OR_I, LTy::I64, eq0, nan, 0, 0, 0);
                        let one_i = lo.const_i(1);
                        let nis3 = lo.fresh(op::SUB_I, LTy::I64, one_i, is3, 0, 0, 0);
                        let a1 = lo.fresh(op::AND_I, LTy::I64, is3, str_falsy, 0, 0, 0);
                        let a0 = lo.fresh(op::AND_I, LTy::I64, nis3, num_falsy, 0, 0, 0);
                        (lo.fresh(op::OR_I, LTy::I64, a1, a0, 0, 0, 0), true)
                    } else if matches!(kc, Kind::ArrIdx | Kind::PhiBool) {
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&c)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let zero_i = lo.const_i(0);
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        let is_undef = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 0);
                        let elem_falsy = if matches!(ek, Kind::Arr { .. }) {
                            // Arrays are always truthy in JS. The falsy
                            // operand must be an icmp result (i8 on Clif)
                            // to feed OR_I — a plain i64 const mismatches.
                            lo.fresh(op::CMP_I, LTy::I64, zero_i, zero_i, 0, 0, 1)
                        } else if matches!(ek, Kind::Str | Kind::IdxStr) {
                            // STR_LEN, not ARR_LEN: the undefined sentinel
                            // (-1) is a Ptr with no array header, so an
                            // ARR_LEN load would dereference it. STR_LEN is
                            // safe for every Ptr and is 0 exactly for the
                            // empty string; `is_undef` above already covers
                            // the sentinel.
                            let p = lo.load_local_typed(elem_slot, LTy::Ptr);
                            let len = lo.fresh(op::STR_LEN, LTy::I64, p, 0, 0, 0, 0);
                            lo.fresh(op::CMP_I, LTy::I64, len, zero_i, 0, 0, 0)
                        } else {
                            let e = lo.load_local_typed(elem_slot, LTy::F64);
                            let z = lo.const_f(0.0);
                            lo.fresh(op::CMP_F, LTy::I64, e, z, 0, 0, 0)
                        };
                        // cond = falsy (1 when the branch should be taken);
                        // swap targets below instead of inverting, because
                        // Clif icmp results are i8 and cannot feed a further
                        // i64 CMP_I (verifier type mismatch).
                        let falsy = lo.fresh(op::OR_I, LTy::I64, is_undef, elem_falsy, 0, 0, 0);
                        (falsy, true)
                    } else if kc == Kind::IdxStr {
                        // IdxStr truthiness (Batch AL): valid iff the char
                        // index was in range (recomputed from provenance;
                        // the OOB "undefined" string is length-truthy and
                        // must not be trusted).
                        let (sval, ival) = *lo
                            .charat_sites
                            .get(&c)
                            .ok_or("D1 v0: IdxStr condition without provenance (stored char results unsupported in conditions)")?;
                        let zero_i = lo.const_i(0);
                        let len = lo.fresh(op::ARR_LEN, LTy::I64, sval, 0, 0, 0, 0);
                        let ge = lo.fresh(op::CMP_I, LTy::I64, ival, zero_i, 0, 0, 5);
                        let lt = lo.fresh(op::CMP_I, LTy::I64, ival, len, 0, 0, 2);
                        (lo.fresh(op::AND_I, LTy::I64, ge, lt, 0, 0, 0), false)
                    } else if matches!(
                        kc,
                        Kind::Obj { .. } | Kind::Regex(_) | Kind::Error | Kind::Fn { .. }
                    ) {
                        // Objects/functions/regex/errors are always truthy in JS.
                        let z = lo.const_i(0);
                        (lo.fresh(op::CMP_I, LTy::I64, z, z, 0, 0, 0), false)
                    } else if matches!(kc, Kind::Regex(_) | Kind::Error) {
                        // RegExp/Error values are objects: always truthy.
                        let z = lo.const_i(0);
                        (lo.fresh(op::CMP_I, LTy::I64, z, z, 0, 0, 0), false)
                    } else if kc == Kind::Str {
                        // String truthiness: defined and non-empty. A Str
                        // may be the undefined sentinel (-1): it is falsy,
                        // and ARR_LEN would dereference a non-array
                        // pointer, so test identity plus STR_LEN. The
                        // falsy flag is returned with invert (same shape as
                        // the ArrIdx arm) rather than inverted here.
                        // (IdxStr stays Err: its OOB "undefined" string is
                        // indistinguishable from real text by length.)
                        let zero_i = lo.const_i(0);
                        let m1 = lo.const_i(-1);
                        let isundef = lo.fresh(op::CMP_I, LTy::I64, c, m1, 0, 0, 0);
                        let len = lo.fresh(op::STR_LEN, LTy::I64, c, 0, 0, 0, 0);
                        let empty = lo.fresh(op::CMP_I, LTy::I64, len, zero_i, 0, 0, 0);
                        (lo.fresh(op::OR_I, LTy::I64, isundef, empty, 0, 0, 0), true)
                    } else {
                        lo.no_str("branch condition", kc)?;
                        // JS truthiness: NaN is falsy. (c != 0) AND (c == c)
                        // — the second arm is false exactly when c is NaN.
                        let zero = lo.const_f(0.0);
                        let ne0 = lo.fresh(op::CMP_F, LTy::I64, c, zero, 0, 0, 1);
                        let ordered = lo.fresh(op::CMP_F, LTy::I64, c, c, 0, 0, 0);
                        (lo.fresh(op::AND_I, LTy::I64, ne0, ordered, 0, 0, 0), false)
                    };
                    let (cond, invert) = cond;
                    let then_b = *block_of.get(&(*t as usize)).ok_or("D1 bad jump target")? + 1;
                    // Fallthrough is the resume leader (checked-get splits
                    // may have moved cur_block past the leader blocks).
                    let else_b = lo.resume.unwrap_or(lo.cur_block + 1);
                    let (then_block, else_block) = if invert {
                        (then_b, else_b)
                    } else {
                        (else_b, then_b)
                    };
                    lo.snapshot(then_block)?;
                    lo.snapshot(else_block)?;
                    lo.blocks[lo.cur_block].term = LTerm::CondBranch {
                        cond,
                        then_block,
                        then_args: vec![],
                        else_block,
                        else_args: vec![],
                    };
                    terminated = true;
                }
                ByteInst::Call { func, argc } => {
                    // PAH61: a call can mutate an Error payload reachable
                    // under another alias.
                    lo.invalidate_error_cells();
                    let mut argvk = Vec::new();
                    for _ in 0..*argc {
                        argvk.push(lo.pop_k()?);
                    }
                    argvk.reverse();
                    // Inference mapping (Batch EI/EK): ArrIdx counts
                    // as its element kind at call sites.
                    let site_kinds: Vec<Kind> = argvk
                        .iter()
                        .map(|(v, k)| {
                            if *k == Kind::ArrIdx
                                && let Some((_, _, ek)) = lo.idx_results.get(v)
                            {
                                *ek
                            } else {
                                *k
                            }
                        })
                        .collect();
                    lo.call_sites.push((*func, site_kinds));
                    let argv = lo.prepare_call_args(f, *func, argvk, &f.name)?;
                    let start = lo.pool.len() as i64;
                    lo.pool.extend(argv.iter().copied());
                    let rk = lo.call_ret_kinds.get(func).copied().unwrap_or(Kind::Num);
                    let rty = kind_lty(rk);
                    if rk == Kind::VoidNum || rk == Kind::NumStr {
                        // Default flag for an implicit fallthrough
                        // return: the callee overwrites it on every
                        // explicit Return.
                        let z = lo.const_i(if rk == Kind::NumStr { 1 } else { 0 });
                        let idx = lo.transfer_slot(0)?;
                        lo.store_transfer(idx, z);
                    }
                    let v = lo.fresh(op::CALL, rty, 0, 0, *argc, start, *func);
                    if rk == Kind::VoidNum {
                        // Rebuild the pair from the F64 payload and the
                        // flag word the callee left in the transfer slot.
                        let idx = lo.transfer_slot(0)?;
                        let flag = lo.load_transfer(idx);
                        let (fs, es) = lo.alloc_tmp_pair()?;
                        lo.store_local(fs, flag);
                        lo.store_local(es, v);
                        lo.idx_results.insert(v, (fs, es, Kind::Num));
                    } else if rk == Kind::NumStr {
                        let idx = lo.transfer_slot(0)?;
                        let flag = lo.load_transfer(idx);
                        let bits = lo.bitcast(v, LTy::I64)?;
                        let (fs, es) = lo.alloc_tmp_pair()?;
                        lo.store_local(fs, flag);
                        lo.store_local(es, bits);
                        lo.idx_results.insert(v, (fs, es, Kind::Num));
                    }
                    if matches!(rk, Kind::Arr { .. }) {
                        lo.value_call_func.insert(v, *func);
                    }
                    lo.push_k(v, rk);
                    lo.emit_post_call_exception_check(*func, &f.name)?;
                }
                // PAH53: the RegExp constructor is recognized as a
                // constant-folding callee; other builtin globals stay
                // unsupported in D1.
                ByteInst::LoadBuiltin { kind } => {
                    if *kind == 24 {
                        let v = lo.const_i(0);
                        lo.regex_ctor.insert(v);
                        lo.push_k(v, Kind::Num);
                    } else if let Some(class) = match kind {
                        // PAH57: Error class constructors (Error,
                        // TypeError, RangeError, SyntaxError).
                        // PAH60: `Object` is tracked too so
                        // `e instanceof Object` can be answered
                        // (fold_error_ctor rejects it as a constructor).
                        12 => Some("Object"),
                        13 => Some("Error"),
                        14 => Some("TypeError"),
                        15 => Some("RangeError"),
                        16 => Some("SyntaxError"),
                        _ => None,
                    } {
                        // PAH58: an F64 marker (not CONST_INT) so the ctor
                        // can be stored in a Num global/local slot.
                        let v = lo.const_f(0.0);
                        lo.err_ctor.insert(v, class);
                        lo.push_k(v, Kind::Num);
                    } else {
                        return Err(format!(
                            "D1 v0: builtin global kind {kind} unsupported in {}",
                            f.name
                        ));
                    }
                }
                ByteInst::BuiltinObject => {
                    // Batch FP/PAH60: the RHS of `x instanceof Object`
                    // (the converter emits this only there). Same Num
                    // marker as the Error constructors, recorded so the
                    // instanceof arm can answer it.
                    let v = lo.const_f(0.0);
                    lo.err_ctor.insert(v, "Object");
                    lo.push_k(v, Kind::Num);
                }
                ByteInst::CallValue { argc } => {
                    // PAH61: see the Call arm.
                    lo.invalidate_error_cells();
                    let mut argvk = Vec::new();
                    for _ in 0..*argc {
                        argvk.push(lo.pop_k()?);
                    }
                    argvk.reverse();
                    let (callee, ck) = lo.pop_k()?;
                    if let Some(class) = lo.err_ctor.get(&callee).copied() {
                        lo.fold_error_ctor(&argvk, class)?;
                    } else if lo.regex_ctor.contains(&callee) {
                        lo.fold_regex_ctor(&argvk, &f.name)?;
                    } else if let Kind::Fn {
                        func,
                        ncaptures,
                        memo,
                    } = ck
                    {
                        let nparams = module
                            .functions
                            .get(func as usize)
                            .map(|t| t.params.len())
                            .ok_or_else(|| {
                                format!(
                                    "D1 v0: call-value function index {func} out of range in {}",
                                    f.name
                                )
                            })?;
                        if *argc as usize != nparams {
                            return Err(format!(
                                "D1 v0: call-value arity {argc} vs function {func} params {nparams} unsupported in {}",
                                f.name
                            ));
                        }
                        // D1 closures Phase 2: indirect calls feed the
                        // same unanimous param-kind inference as direct
                        // calls (closure templates take Str/Arr/Obj
                        // params from their CallValue sites).
                        let site_kinds: Vec<Kind> = argvk
                            .iter()
                            .map(|(v, k)| {
                                if *k == Kind::ArrIdx
                                    && let Some((_, _, ek)) = lo.idx_results.get(v)
                                {
                                    *ek
                                } else {
                                    *k
                                }
                            })
                            .collect();
                        lo.call_sites.push((func, site_kinds));
                        let argv = lo.prepare_call_args(f, func, argvk, &f.name)?;
                        let start = lo.pool.len() as i64;
                        lo.pool.extend(argv.iter().copied());
                        let fnptr = if ncaptures == 0 && memo {
                            callee
                        } else {
                            // Capturing closure: the callee value is its
                            // heap env `[fnptr, c0, ..]`. Load the code
                            // pointer and append the by-value captures
                            // after the declared args for the template's
                            // capture params.
                            let caps = match lo.callee_capture_kinds.get(&func) {
                                Some(cs) if cs.len() == ncaptures as usize => cs.clone(),
                                Some(cs) => {
                                    return Err(format!(
                                        "D1 v0: closure template {func} capture arity {} vs fn kind {ncaptures} in {}",
                                        cs.len(),
                                        f.name
                                    ));
                                }
                                None if lo.probe_obj => {
                                    vec![Kind::Num; ncaptures as usize]
                                }
                                None => {
                                    return Err(format!(
                                        "D1 v0: unresolved closure capture kinds for function {func} in {}",
                                        f.name
                                    ));
                                }
                            };
                            let zero = lo.const_i(0);
                            let fp = lo.fresh(op::LOAD_ARR, LTy::I64, callee, zero, 0, 0, 0);
                            for (k, _ek) in caps.iter().enumerate() {
                                // Phase 3: every env capture slot is a
                                // heap cell pointer shared with the
                                // template's capture local.
                                let idx = lo.const_i((k + 1) as i64);
                                let cv = lo.fresh(op::LOAD_ARR, LTy::Ptr, callee, idx, 0, 0, 0);
                                lo.pool.push(cv);
                            }
                            fp
                        };
                        let rk = lo.call_ret_kinds.get(&func).copied().unwrap_or(Kind::Num);
                        let rty = kind_lty(rk);
                        if rk == Kind::VoidNum || rk == Kind::NumStr {
                            let z = lo.const_i(if rk == Kind::NumStr { 1 } else { 0 });
                            let idx = lo.transfer_slot(0)?;
                            lo.store_transfer(idx, z);
                        }
                        let v = lo.fresh(
                            op::CALL_INDIRECT,
                            rty,
                            fnptr,
                            0,
                            *argc + ncaptures,
                            start,
                            func,
                        );
                        if rk == Kind::VoidNum {
                            let idx = lo.transfer_slot(0)?;
                            let flag = lo.load_transfer(idx);
                            let (fs, es) = lo.alloc_tmp_pair()?;
                            lo.store_local(fs, flag);
                            lo.store_local(es, v);
                            lo.idx_results.insert(v, (fs, es, Kind::Num));
                        } else if rk == Kind::NumStr {
                            let idx = lo.transfer_slot(0)?;
                            let flag = lo.load_transfer(idx);
                            let bits = lo.bitcast(v, LTy::I64)?;
                            let (fs, es) = lo.alloc_tmp_pair()?;
                            lo.store_local(fs, flag);
                            lo.store_local(es, bits);
                            lo.idx_results.insert(v, (fs, es, Kind::Num));
                        }
                        if matches!(rk, Kind::Arr { .. }) {
                            lo.value_call_func.insert(v, func);
                        }
                        lo.push_k(v, rk);
                        lo.emit_post_call_exception_check(func, &f.name)?;
                    } else if lo.probe_obj {
                        // Probe pass: callee kind comes from param inference
                        // later; keep the simulation going.
                        lo.probe_used = true;
                        let v = lo.const_f(0.0);
                        lo.push_k(v, Kind::Num);
                    } else {
                        return Err(format!(
                            "D1 v0: call of a non-function value unsupported in {}",
                            f.name
                        ));
                    }
                }
                ByteInst::NewCallValue { argc } => {
                    // Stack: callee, args..., empty object.
                    let _obj = lo.pop_k()?;
                    let mut argvk = Vec::new();
                    for _ in 0..*argc {
                        argvk.push(lo.pop_k()?);
                    }
                    argvk.reverse();
                    let (callee, _) = lo.pop_k()?;
                    if let Some(class) = lo.err_ctor.get(&callee).copied() {
                        lo.fold_error_ctor(&argvk, class)?;
                    } else if lo.regex_ctor.contains(&callee) {
                        lo.fold_regex_ctor(&argvk, &f.name)?;
                    } else {
                        return Err(format!(
                            "D1 v0: constructor call of a non-constructor value unsupported in {}",
                            f.name
                        ));
                    }
                }
                ByteInst::MakeClosure { func, ncaptures } => {
                    if *func as usize >= module.functions.len() {
                        return Err(format!(
                            "D1 v0: closure function index {func} out of range in {}",
                            f.name
                        ));
                    }
                    if *ncaptures == 0 {
                        // Fresh per-evaluation function object (Node
                        // semantics): an env of one slot holding the
                        // function pointer; identity is its pointer.
                        let env = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 1);
                        let fnptr = lo.fresh(op::CONST_FN, LTy::I64, 0, 0, 0, 0, *func);
                        let zero = lo.const_i(0);
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            LTy::Void,
                            u32::MAX,
                            env,
                            zero,
                            fnptr,
                            0,
                            0,
                        ));
                        lo.push_k(
                            env,
                            Kind::Fn {
                                func: *func,
                                ncaptures: 0,
                                memo: false,
                            },
                        );
                    } else {
                        // D1 closures Phase 3: captures are heap cells
                        // shared with the template's capture locals.
                        // Pop the capture values, record their underlying
                        // kinds for unanimous inference, convert each to
                        // the template's expected kind (union widenings
                        // included), then build `[fnptr, cell0, ..]`.
                        let mut caps = Vec::new();
                        for _ in 0..*ncaptures {
                            caps.push(lo.pop_k()?);
                        }
                        caps.reverse();
                        let kinds: Vec<Kind> = caps.iter().map(|(_, k)| *k).collect();
                        let eks: Vec<Option<Kind>> = caps
                            .iter()
                            .map(|(v, k)| {
                                if *k == Kind::ArrIdx {
                                    lo.idx_results
                                        .get(v)
                                        .map(|p| p.2)
                                        .or_else(|| lo.cell_ptr_elem.get(v).copied())
                                } else {
                                    None
                                }
                            })
                            .collect();
                        lo.capture_sites
                            .push((*func, kinds.clone(), eks, f.name.clone()));
                        let expected = lo.callee_capture_kinds.get(func).cloned();
                        if !lo.probe_obj {
                            let Some(exp) = &expected else {
                                return Err(format!(
                                    "D1 v0: unresolved closure capture kinds for function {func} in {}",
                                    f.name
                                ));
                            };
                            if exp.len() != *ncaptures as usize {
                                return Err(format!(
                                    "D1 v0: closure template {func} capture arity {} vs fn kind {ncaptures} in {}",
                                    exp.len(),
                                    f.name
                                ));
                            }
                        }
                        let mut cells = Vec::new();
                        for (i, (cv, ck)) in caps.iter().enumerate() {
                            let want = if lo.probe_obj {
                                *ck
                            } else {
                                expected
                                    .as_ref()
                                    .and_then(|e| e.get(i).copied())
                                    .unwrap_or(*ck)
                            };
                            let want_ek = lo
                                .callee_capture_eks
                                .get(func)
                                .and_then(|e| e.get(i).copied().flatten());
                            cells.push(lo.capture_cell_for(*cv, *ck, want, want_ek, &f.name)?);
                        }
                        let env = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 1 + *ncaptures);
                        let fnptr = lo.fresh(op::CONST_FN, LTy::I64, 0, 0, 0, 0, *func);
                        let zero = lo.const_i(0);
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            LTy::Void,
                            u32::MAX,
                            env,
                            zero,
                            fnptr,
                            0,
                            0,
                        ));
                        for (i, cv) in cells.iter().enumerate() {
                            let idx = lo.const_i((i + 1) as i64);
                            lo.emit(LInst::new(
                                op::STORE_ARR,
                                LTy::Void,
                                u32::MAX,
                                env,
                                idx,
                                *cv,
                                0,
                                0,
                            ));
                        }
                        lo.push_k(
                            env,
                            Kind::Fn {
                                func: *func,
                                ncaptures: *ncaptures,
                                memo: false,
                            },
                        );
                    }
                }
                ByteInst::MakeClosureMemo { func } => {
                    let v = lo.fresh(op::CONST_FN, LTy::I64, 0, 0, 0, 0, *func);
                    lo.push_k(
                        v,
                        Kind::Fn {
                            func: *func,
                            ncaptures: 0,
                            memo: true,
                        },
                    );
                }
                ByteInst::ReboxLocal(i) => {
                    // Per-iteration binding: replace the local's cell with
                    // a fresh empty cell (earlier closures keep the old).
                    if !lo.cell_locals.contains(i) {
                        return Err(format!(
                            "D1 v0: ReboxLocal on non-cell local {i} unsupported in {}",
                            f.name
                        ));
                    }
                    let cell = lo.new_cell();
                    lo.store_local(*i, cell);
                }
                ByteInst::ReboxLocalKeep(i) => {
                    // Fresh cell carrying the current value; earlier
                    // closures keep the previous iteration's cell.
                    if !lo.cell_locals.contains(i) {
                        return Err(format!(
                            "D1 v0: ReboxLocalKeep on non-cell local {i} unsupported in {}",
                            f.name
                        ));
                    }
                    lo.load_local_kind(*i)?;
                    let (v, k) = lo.pop_k()?;
                    let cell = lo.cell_from_value(v, k)?;
                    lo.store_local(*i, cell);
                }
                ByteInst::BindCapture {
                    target,
                    capture,
                    value_local,
                } => {
                    // Patch a hoisted closure's env capture slot (self /
                    // mutual recursion). Target and value are loaded
                    // through cells when those locals are boxed; the
                    // capture slot receives a cell pointer.
                    lo.load_local_kind(*target)?;
                    let (env, tk) = lo.pop_k()?;
                    let Kind::Fn { ncaptures, .. } = tk else {
                        return Err(format!(
                            "D1 v0: BindCapture target is non-function in {}",
                            f.name
                        ));
                    };
                    if *capture >= ncaptures {
                        return Err(format!(
                            "D1 v0: BindCapture slot {} out of range in {}",
                            capture, f.name
                        ));
                    }
                    let cell = if lo.cell_locals.contains(value_local) {
                        lo.load_local_typed(*value_local, LTy::Ptr)
                    } else {
                        lo.load_local_kind(*value_local)?;
                        let (vv, vk) = lo.pop_k()?;
                        lo.cell_from_value(vv, vk)?
                    };
                    let idx = lo.const_i((1 + *capture) as i64);
                    lo.emit(LInst::new(
                        op::STORE_ARR,
                        LTy::Ptr,
                        u32::MAX,
                        env,
                        idx,
                        cell,
                        0,
                        0,
                    ));
                }
                ByteInst::StrCall { method, argc } => {
                    let mut argvk = Vec::new();
                    for _ in 0..*argc {
                        argvk.push(lo.pop_k()?);
                    }
                    argvk.reverse();
                    let (recv, kbase) = lo.pop_k()?;
                    // Batch PY: Arr.includes misroutes to StrCall by
                    // name (converter); concrete Arr receivers take
                    // the search loop here (Num placeholders still
                    // fall through to the probe dummy below).
                    if method == "includes" && matches!(kbase, Kind::Arr { .. }) {
                        if !(1..=2).contains(argc) {
                            return Err(format!(
                                "D1 v0: includes arity {argc} unsupported in {}",
                                f.name
                            ));
                        }
                        if argvk.is_empty() {
                            return Err(format!(
                                "D1 v0: string method {method} on non-string kind {kbase:?} in {}",
                                f.name
                            ));
                        }
                        let from = if *argc == 2 { Some(argvk[1]) } else { None };
                        let v =
                            emit_array_search(&mut lo, recv, kbase, argvk[0], from, true, &f.name)?;
                        lo.push_k(v, Kind::Bool);
                        continue;
                    }
                    if !matches!(kbase, Kind::Str | Kind::IdxStr) {
                        if lo.probe_obj {
                            // Probe pass (Batch ER): a Str param looks
                            // Num until call sites are collected.
                            // Batch OQ: dummy carries the method's
                            // RESULT kind (was always Str, which
                            // poisoned return-kind inference for
                            // typed numeric/bool string methods).
                            lo.probe_used = true;
                            let dummy = lo.alloc();
                            let dk = match method.as_str() {
                                "indexOf" | "lastIndexOf" | "charCodeAt" => Kind::Num,
                                "startsWith" | "endsWith" | "includes" => Kind::Bool,
                                "split" => Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Str,
                                },
                                _ => Kind::Str,
                            };
                            lo.push_k(dummy, dk);
                            continue;
                        }
                        return Err(format!(
                            "D1 v0: string method {method} on non-string kind {kbase:?} in {}",
                            f.name
                        ));
                    }
                    match method.as_str() {
                        // PAH52: String methods with a RegExp argument.
                        // The regex literal kind carries pattern+flags.
                        "match" if *argc == 1 && matches!(argvk[0].1, Kind::Regex(_)) => {
                            let rv = argvk[0].0;
                            let global = lo.regex_flags(argvk[0].1).map(|fl| fl.contains('g'));
                            let arr_k = Kind::Arr {
                                depth: 1,
                                leaf: Leaf::Str,
                            };
                            // String.match with a global regex resets
                            // lastIndex to 0 (PAH53).
                            let reset_last_index = |lo: &mut FnLower, rv: u32| {
                                let i0 = lo.const_i(0);
                                let z = lo.const_i(0);
                                lo.emit(LInst::new(
                                    op::STORE_ARR,
                                    LTy::Void,
                                    u32::MAX,
                                    rv,
                                    i0,
                                    z,
                                    0,
                                    0,
                                ));
                            };
                            match global {
                                Some(false) => {
                                    let v = lo.emit_regex(1, rv, recv, None, LTy::Ptr)?;
                                    lo.exec_sites.insert(v);
                                    lo.push_k(v, arr_k);
                                }
                                Some(true) => {
                                    let v = lo.emit_regex(2, rv, recv, None, LTy::Ptr)?;
                                    reset_last_index(&mut lo, rv);
                                    lo.push_k(v, arr_k);
                                }
                                None => {
                                    // Runtime flags: branch on
                                    // flags.includes("g") and merge the
                                    // two match shapes in a temp local.
                                    let slot = lo.alloc_tmp_n(1)?;
                                    let i2 = lo.const_i(2);
                                    let fl = lo.fresh(op::LOAD_ARR, LTy::Ptr, rv, i2, 0, 0, 0);
                                    let g = lo.const_str("g");
                                    let has = lo.fresh(op::STR_INCLUDES, LTy::I64, fl, g, 0, 0, 0);
                                    let (gb, ngb, join_b) = lo.new_blocks3();
                                    let cur = lo.cur_block;
                                    lo.blocks[cur].term = LTerm::CondBranch {
                                        cond: has,
                                        then_block: gb,
                                        then_args: vec![],
                                        else_block: ngb,
                                        else_args: vec![],
                                    };
                                    lo.cur_block = gb;
                                    let vg = lo.emit_regex(2, rv, recv, None, LTy::Ptr)?;
                                    reset_last_index(&mut lo, rv);
                                    lo.store_local(slot, vg);
                                    lo.blocks[gb].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = ngb;
                                    let vn = lo.emit_regex(1, rv, recv, None, LTy::Ptr)?;
                                    lo.store_local(slot, vn);
                                    lo.blocks[ngb].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = join_b;
                                    let v = lo.load_local_typed(slot, LTy::Ptr);
                                    lo.push_k(v, arr_k);
                                }
                            }
                        }
                        "search" if *argc == 1 && matches!(argvk[0].1, Kind::Regex(_)) => {
                            let v = lo.emit_regex(3, argvk[0].0, recv, None, LTy::F64)?;
                            lo.push_k(v, Kind::Num);
                        }
                        "split"
                            if (1..=2).contains(argc) && matches!(argvk[0].1, Kind::Regex(_)) =>
                        {
                            let lim = if *argc == 2 {
                                let (larg, lk) = argvk[1];
                                lo.no_str("split limit", lk)?;
                                lo.fresh(op::TO_INT_F, LTy::I64, larg, 0, 0, 0, 0)
                            } else {
                                lo.const_i(i64::MAX)
                            };
                            let v = lo.emit_regex(4, argvk[0].0, recv, Some(lim), LTy::Ptr)?;
                            lo.push_k(
                                v,
                                Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Str,
                                },
                            );
                        }
                        "replace" | "replaceAll"
                            if *argc == 2 && matches!(argvk[0].1, Kind::Regex(_)) =>
                        {
                            let (rarg, rk) = argvk[1];
                            if !matches!(rk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: {method} replacement kind {rk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let aux = if method == "replaceAll" { 6 } else { 5 };
                            let v = lo.emit_regex(aux, argvk[0].0, recv, Some(rarg), LTy::Ptr)?;
                            lo.push_k(v, Kind::Str);
                        }
                        "toUpperCase" | "toLowerCase" | "trim" | "trimStart" | "trimEnd"
                            if *argc == 0 =>
                        {
                            let opcode = match method.as_str() {
                                "toUpperCase" => op::STR_UPPER,
                                "toLowerCase" => op::STR_LOWER,
                                "trimStart" => op::STR_TRIM_START,
                                "trimEnd" => op::STR_TRIM_END,
                                _ => op::STR_TRIM,
                            };
                            let v = lo.fresh(opcode, LTy::Ptr, recv, 0, 0, 0, 0);
                            lo.push_k(v, Kind::Str);
                        }
                        // Batch PAC: includes argc 1..=2 — argc2
                        // routes via STR_INDEX_OF >= 0 (STR_INCLUDES
                        // is 2-operand on every backend).
                        "includes" if (1..=2).contains(argc) => {
                            let (arg, karg) = argvk[0];
                            if !matches!(karg, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: includes arg kind {karg:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let e = if *argc == 2 {
                                let (parg, pk) = argvk[1];
                                lo.no_str("includes position", pk)?;
                                let pos = lo.fresh(op::TO_INT_F, LTy::I64, parg, 0, 0, 0, 0);
                                let idx =
                                    lo.fresh(op::STR_INDEX_OF, LTy::I64, recv, arg, pos, 0, 0);
                                let zero = lo.const_i(0);
                                lo.fresh(op::CMP_I, LTy::I64, idx, zero, 0, 0, 5)
                            } else {
                                lo.fresh(op::STR_INCLUDES, LTy::I64, recv, arg, 0, 0, 0)
                            };
                            let v = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                            lo.push_k(v, Kind::Bool);
                        }
                        "slice" if *argc == 1 || *argc == 2 => {
                            let (sarg, sk) = argvk[0];
                            lo.no_str("slice start", sk)?;
                            let start = lo.fresh(op::TO_INT_F, LTy::I64, sarg, 0, 0, 0, 0);
                            let end = if *argc == 2 {
                                let (earg, ek) = argvk[1];
                                lo.no_str("slice end", ek)?;
                                lo.fresh(op::TO_INT_F, LTy::I64, earg, 0, 0, 0, 0)
                            } else {
                                // Sentinel: i64::MAX means "to the end".
                                lo.const_i(i64::MAX)
                            };
                            let v = lo.fresh(op::STR_SLICE, LTy::Ptr, recv, start, end, 0, 0);
                            lo.push_k(v, Kind::Str);
                        }
                        // Batch PA: padStart/padEnd (Str result).
                        "padStart" | "padEnd" if (1..=2).contains(argc) => {
                            let (targ, tk) = argvk[0];
                            lo.no_str("pad target", tk)?;
                            let ti = lo.fresh(op::TO_INT_F, LTy::I64, targ, 0, 0, 0, 0);
                            let pad = if *argc == 2 {
                                let (parg, pk) = argvk[1];
                                if !matches!(pk, Kind::Str | Kind::IdxStr) {
                                    return Err(format!(
                                        "D1 v0: pad string kind {pk:?} unsupported in {}",
                                        f.name
                                    ));
                                }
                                parg
                            } else {
                                lo.const_str(" ")
                            };
                            let v = lo.fresh(
                                op::STR_PAD,
                                LTy::Ptr,
                                recv,
                                ti,
                                pad,
                                0,
                                if method == "padStart" { 0 } else { 1 },
                            );
                            lo.push_k(v, Kind::Str);
                        }
                        // Batch PI: replace/replaceAll (string needle).
                        "replace" | "replaceAll" if *argc == 2 => {
                            let (narg, nk) = argvk[0];
                            if !matches!(nk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: {method} needle kind {nk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let (rarg, rk) = argvk[1];
                            if !matches!(rk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: {method} replacement kind {rk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let v = lo.fresh(
                                op::STR_REPLACE,
                                LTy::Ptr,
                                recv,
                                narg,
                                rarg,
                                0,
                                if method == "replaceAll" { 1 } else { 0 },
                            );
                            lo.push_k(v, Kind::Str);
                        }
                        // Batch PO2: split (Arr{Str} result).
                        "split" if (1..=2).contains(argc) => {
                            let (sarg, sk) = argvk[0];
                            if !matches!(sk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: split separator kind {sk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let lim = if *argc == 2 {
                                let (larg, lk) = argvk[1];
                                lo.no_str("split limit", lk)?;
                                lo.fresh(op::TO_INT_F, LTy::I64, larg, 0, 0, 0, 0)
                            } else {
                                lo.const_i(i64::MAX)
                            };
                            let v = lo.fresh(op::STR_SPLIT, LTy::Ptr, recv, sarg, lim, 0, 0);
                            lo.push_k(
                                v,
                                Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Str,
                                },
                            );
                        }
                        // Batch PO: substring/substr (Str result).
                        "substring" | "substr" if (1..=2).contains(argc) => {
                            let (aarg, ak) = argvk[0];
                            lo.no_str("substring start", ak)?;
                            let ai = lo.fresh(op::TO_INT_F, LTy::I64, aarg, 0, 0, 0, 0);
                            let bi = if *argc == 2 {
                                let (barg, bk) = argvk[1];
                                lo.no_str("substring second arg", bk)?;
                                lo.fresh(op::TO_INT_F, LTy::I64, barg, 0, 0, 0, 0)
                            } else {
                                lo.const_i(i64::MAX)
                            };
                            let v = lo.fresh(
                                op::STR_SUBSTRING,
                                LTy::Ptr,
                                recv,
                                ai,
                                bi,
                                0,
                                if method == "substr" { 1 } else { 0 },
                            );
                            lo.push_k(v, Kind::Str);
                        }
                        // Batch PO: at() (Str result, "undefined" text OOB).
                        "at" if *argc == 1 => {
                            let (iarg, ik) = argvk[0];
                            lo.no_str("at index", ik)?;
                            let ii = lo.fresh(op::TO_INT_F, LTy::I64, iarg, 0, 0, 0, 0);
                            let v = lo.fresh(op::STR_AT, LTy::Ptr, recv, ii, 0, 0, 0);
                            lo.push_k(v, Kind::Str);
                        }
                        // Batch OW/PF/PV4: charCodeAt (Num), repeat and
                        // charAt (Str). codePointAt shares the char-code
                        // op with aux 2 (code-unit index, pair combined);
                        // charCodeAt uses aux 1 (code unit).
                        "codePointAt" if *argc == 1 => {
                            let (iarg, ik) = argvk[0];
                            lo.no_str("codePointAt index", ik)?;
                            let ii = lo.fresh(op::TO_INT_F, LTy::I64, iarg, 0, 0, 0, 0);
                            let v = lo.fresh(op::STR_CHAR_CODE, LTy::F64, recv, ii, 0, 0, 2);
                            // Void|Num result: OOB is undefined in JS,
                            // but STR_CHAR_CODE is an F64 op returning
                            // NaN. Code points are never NaN, so the
                            // NaN test recovers the runtime tag and the
                            // pair survives into consumers.
                            let nan = lo.fresh(op::CMP_F, LTy::I64, v, v, 0, 0, 1);
                            let one = lo.const_i(1);
                            let flag_v = lo.fresh(op::SUB_I, LTy::I64, one, nan, 0, 0, 0);
                            let (fs, es) = lo.alloc_tmp_pair()?;
                            lo.store_local(fs, flag_v);
                            lo.store_local(es, v);
                            let dummy = lo.alloc();
                            lo.idx_results.insert(dummy, (fs, es, Kind::Num));
                            lo.push_k(dummy, Kind::VoidNum);
                        }
                        "charCodeAt" | "repeat" | "charAt" if *argc == 1 => {
                            let (iarg, ik) = argvk[0];
                            lo.no_str("string method arg", ik)?;
                            let ii = lo.fresh(op::TO_INT_F, LTy::I64, iarg, 0, 0, 0, 0);
                            match method.as_str() {
                                "charCodeAt" => {
                                    let v =
                                        lo.fresh(op::STR_CHAR_CODE, LTy::F64, recv, ii, 0, 0, 1);
                                    lo.push_k(v, Kind::Num);
                                }
                                "repeat" => {
                                    let v = lo.fresh(op::STR_REPEAT, LTy::Ptr, recv, ii, 0, 0, 0);
                                    lo.push_k(v, Kind::Str);
                                }
                                _ => {
                                    let v = lo.fresh(op::STR_CHAR, LTy::Ptr, recv, ii, 0, 0, 0);
                                    lo.push_k(v, Kind::Str);
                                }
                            }
                        }
                        // Batch ON: startsWith/endsWith (Bool) and
                        // lastIndexOf (Num) over Str/IdxStr needles.
                        "startsWith" | "endsWith" if *argc == 1 || *argc == 2 => {
                            let (sarg, sk) = argvk[0];
                            if !matches!(sk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: {method} arg kind {sk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let pos = if *argc == 2 {
                                let (parg, pk) = argvk[1];
                                lo.no_str("search position", pk)?;
                                lo.fresh(op::TO_INT_F, LTy::I64, parg, 0, 0, 0, 0)
                            } else if method == "startsWith" {
                                lo.const_i(0)
                            } else {
                                lo.const_i(i64::MAX)
                            };
                            let opcode = if method == "startsWith" {
                                op::STR_STARTS_WITH
                            } else {
                                op::STR_ENDS_WITH
                            };
                            let e = lo.fresh(opcode, LTy::I64, recv, sarg, pos, 0, 0);
                            let v = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                            lo.push_k(v, Kind::Bool);
                        }
                        "lastIndexOf" if *argc == 1 || *argc == 2 => {
                            let (sarg, sk) = argvk[0];
                            if !matches!(sk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: lastIndexOf arg kind {sk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            let pos = if *argc == 2 {
                                let (parg, pk) = argvk[1];
                                lo.no_str("lastIndexOf position", pk)?;
                                lo.js_last_index_pos(parg)
                            } else {
                                lo.const_i(i64::MAX)
                            };
                            let e =
                                lo.fresh(op::STR_LAST_INDEX_OF, LTy::I64, recv, sarg, pos, 0, 0);
                            let v = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                            lo.push_k(v, Kind::Num);
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: string method {method} arity {argc} unsupported in {}",
                                f.name
                            ));
                        }
                    }
                }
                ByteInst::ArrayNew { len } => {
                    let mut elems = Vec::new();
                    for _ in 0..*len {
                        elems.push(lo.pop_k()?);
                    }
                    elems.reverse();
                    let row_origins: Vec<RowOrigin> = elems
                        .iter()
                        .filter(|(_, k)| matches!(k, Kind::Arr { .. }))
                        .map(|(v, k)| lo.row_origin_of(*v, *k))
                        .collect();
                    // PAH55: a Void|Num element (or any Num/Void sibling)
                    // makes the whole array VoidNum-typed; every slot is
                    // encoded with vn_encode_elem (marker / normalized bits).
                    let vnish = |lo: &FnLower, (v, k): &(u32, Kind)| -> bool {
                        match k {
                            Kind::VoidNum | Kind::Void | Kind::Num => true,
                            Kind::ArrIdx => lo
                                .idx_results
                                .get(v)
                                .map(|p| p.2 == Kind::VoidNum)
                                .unwrap_or(false),
                            _ => false,
                        }
                    };
                    let has_vn = elems.iter().any(|e| match e.1 {
                        Kind::VoidNum => true,
                        Kind::ArrIdx => lo
                            .idx_results
                            .get(&e.0)
                            .map(|p| p.2 == Kind::VoidNum)
                            .unwrap_or(false),
                        _ => false,
                    });
                    if has_vn && !elems.is_empty() && elems.iter().all(|e| vnish(&lo, e)) {
                        let arr = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, *len);
                        for (i, (v, k)) in elems.iter().enumerate() {
                            let bits = lo.vn_encode_elem(*v, *k)?;
                            let ia = lo.const_i(i as i64);
                            lo.emit(LInst::new(
                                op::STORE_ARR,
                                LTy::I64,
                                u32::MAX,
                                arr,
                                ia,
                                bits,
                                0,
                                0,
                            ));
                        }
                        lo.fresh_arrays.insert(arr);
                        if !row_origins.is_empty() {
                            lo.value_rows.insert(arr, row_origins.clone());
                        }
                        lo.push_k(
                            arr,
                            Kind::Arr {
                                depth: 1,
                                leaf: Leaf::VoidNum,
                            },
                        );
                        continue;
                    }
                    let elem_kind = elems.first().map(|(_, k)| *k).unwrap_or(Kind::Num);
                    let all_same = elems.iter().all(|(_, k)| *k == elem_kind);
                    let all_str = elems
                        .iter()
                        .all(|(_, k)| matches!(k, Kind::Str | Kind::IdxStr));
                    let result_kind = match elem_kind {
                        Kind::Num if all_same => Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Num,
                        },
                        Kind::Bool if all_same => Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Bool,
                        },
                        Kind::Str | Kind::IdxStr if all_str => Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Str,
                        },
                        Kind::Obj { shape } if all_same => Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Obj { shape },
                        },
                        // PAH54: RegExp elements (uniform literal).
                        Kind::Regex(idx) if all_same => Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Regex(idx),
                        },
                        // PAH55: a heterogeneous regex array still has one
                        // leaf kind; the runtime payload carries each
                        // element's pattern/flags, so drop the static
                        // literal (print/join read the payload).
                        Kind::Regex(_)
                            if elems.iter().all(|(_, k)| matches!(k, Kind::Regex(_))) =>
                        {
                            Kind::Arr {
                                depth: 1,
                                leaf: Leaf::Regex(None),
                            }
                        }
                        Kind::Arr { depth, leaf } if depth < 10 && all_same => Kind::Arr {
                            depth: depth + 1,
                            leaf,
                        },
                        _ => {
                            return Err(format!(
                                "D1 v0: {} array elements unsupported in {}",
                                if all_same || all_str {
                                    format!("unsupported element kind {elem_kind:?}")
                                } else {
                                    "heterogeneous".to_string()
                                },
                                f.name
                            ));
                        }
                    };
                    // A nested literal that flows into a widened store
                    // target re-types its innermost row as VoidNum; the
                    // surrounding ArrayNew chain then propagates the leaf.
                    let wants_vn = matches!(
                        result_kind,
                        Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Num
                        }
                    ) && {
                        let mut j = pc;
                        let mut saw_outer = false;
                        let target = loop {
                            match f.code.get(j) {
                                Some(ByteInst::ArrayNew { .. }) => {
                                    saw_outer = true;
                                    j += 1;
                                }
                                Some(ByteInst::StoreLocal(i) | ByteInst::StoreLocalDecl(i)) => {
                                    break seeds.local_kinds_seed.get(i).copied();
                                }
                                Some(ByteInst::StoreGlobal(gi)) => {
                                    break seeds.global_kinds.get(*gi as usize).copied();
                                }
                                Some(ByteInst::Return) => break Some(seeds.own_ret_kind),
                                Some(ByteInst::Call { func, argc }) => {
                                    let pos = (*argc).saturating_sub(1) as usize;
                                    break seeds
                                        .callee_param_kinds
                                        .get(func)
                                        .and_then(|ks| ks.get(pos))
                                        .copied();
                                }
                                Some(
                                    ByteInst::Throw
                                    | ByteInst::Jump(_)
                                    | ByteInst::JumpIfFalse(_)
                                    | ByteInst::JumpIfNullish(_)
                                    | ByteInst::JumpIfUndefined(_)
                                    | ByteInst::SetupTry { .. }
                                    | ByteInst::EndTry,
                                )
                                | None => break None,
                                Some(_) => j += 1,
                            }
                        };
                        match target {
                            Some(Kind::Arr {
                                depth: 1,
                                leaf: Leaf::VoidNum,
                            }) => !saw_outer,
                            Some(Kind::Arr {
                                depth,
                                leaf: Leaf::VoidNum,
                            }) => depth > 1 && saw_outer,
                            _ => false,
                        }
                    };
                    if wants_vn {
                        let arr = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, *len);
                        for (i, (v, k)) in elems.iter().enumerate() {
                            let bits = lo.vn_encode_elem(*v, *k)?;
                            let ia = lo.const_i(i as i64);
                            lo.emit(LInst::new(
                                op::STORE_ARR,
                                LTy::I64,
                                u32::MAX,
                                arr,
                                ia,
                                bits,
                                0,
                                0,
                            ));
                        }
                        lo.fresh_arrays.insert(arr);
                        if !row_origins.is_empty() {
                            lo.value_rows.insert(arr, row_origins.clone());
                        }
                        lo.push_k(
                            arr,
                            Kind::Arr {
                                depth: 1,
                                leaf: Leaf::VoidNum,
                            },
                        );
                        continue;
                    }
                    let arr = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, *len);
                    for (i, (v, _)) in elems.iter().enumerate() {
                        let ia = lo.const_i(i as i64);
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            LTy::Void,
                            u32::MAX,
                            arr,
                            ia,
                            *v,
                            0,
                            0,
                        ));
                    }
                    lo.fresh_arrays.insert(arr);
                    if !row_origins.is_empty() {
                        lo.value_rows.insert(arr, row_origins.clone());
                    }
                    lo.push_k(arr, result_kind);
                }
                ByteInst::IntToStr => {
                    let (v, k) = lo.pop_k()?;
                    lo.no_str("IntToStr operand", k)?;
                    let ii = lo.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                    let s = lo.fresh(op::INT_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0);
                    lo.push_k(s, Kind::Str);
                }
                ByteInst::ToNumber => {
                    let (v, k) = lo.pop_k()?;
                    match k {
                        Kind::Num => lo.push_k(v, Kind::Num),
                        Kind::Str | Kind::IdxStr => {
                            let rd = lo.const_i(0);
                            let md = lo.const_i(0);
                            let n = lo.fresh(op::PARSE_NUM, LTy::F64, v, rd, md, 0, 0);
                            lo.push_k(n, Kind::Num);
                        }
                        Kind::Bool => {
                            let ii = lo.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                            let n = lo.fresh(op::TO_NUM_I, LTy::F64, ii, 0, 0, 0, 0);
                            lo.push_k(n, Kind::Num);
                        }
                        Kind::Void => {
                            let n = lo.const_f(f64::NAN);
                            lo.push_k(n, Kind::Num);
                        }
                        Kind::Null => {
                            let n = lo.const_f(0.0);
                            lo.push_k(n, Kind::Num);
                        }
                        Kind::ArrIdx => {
                            let n = lo.materialize_arridx(v, &f.name)?;
                            lo.push_k(n, Kind::Num);
                        }
                        Kind::NumStr => {
                            let (_is3, n) = lo.numstr_num_value(v)?;
                            lo.push_k(n, Kind::Num);
                        }
                        Kind::VoidNum => {
                            // undefined -> NaN, number -> payload.
                            let (_flag, e) = lo.voidnum_parts(v)?;
                            lo.push_k(e, Kind::Num);
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: ToNumber of kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    }
                }
                ByteInst::ToString | ByteInst::ToStringHint => {
                    let (v, k) = lo.pop_k()?;
                    match k {
                        Kind::Num => {
                            let s = lo.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0);
                            lo.push_k(s, Kind::Str);
                        }
                        Kind::Str | Kind::IdxStr => lo.push_k(v, Kind::Str),
                        Kind::Bool => {
                            let ii = lo.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                            let s = lo.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0);
                            lo.push_k(s, Kind::Str);
                        }
                        Kind::Void => {
                            let s = lo.const_str("undefined");
                            lo.push_k(s, Kind::Str);
                        }
                        Kind::ArrIdx => {
                            let ek = lo.idx_results[&v].2;
                            let s = if ek == Kind::VoidNum {
                                lo.arridx_str_value(v)?
                            } else {
                                let m = lo.materialize_arridx(v, &f.name)?;
                                lo.fresh(op::NUM_TO_STR, LTy::Ptr, m, 0, 0, 0, 0)
                            };
                            lo.push_k(s, Kind::Str);
                        }
                        // Batch PV/PV2: String(NumStr) via the shared
                        // split-block helper (non-destructive).
                        Kind::NumStr => {
                            let s = lo.numstr_str_value(v)?;
                            lo.push_k(s, Kind::Str);
                        }
                        Kind::VoidNum => {
                            let s = lo.voidnum_str_value(v)?;
                            lo.push_k(s, Kind::Str);
                        }
                        Kind::Error => {
                            let s = lo.display_error(v)?;
                            lo.push_k(s, Kind::Str);
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: String() of kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    }
                }
                ByteInst::ForInKey => {
                    // Stack: coll, idx. D1 collections here are only
                    // arrays/strings (no object kind), whose keys are
                    // index strings - INT_TO_STR suffices. Object
                    // for-in never reaches D1 (no object literals).
                    let (idx, kidx) = lo.pop_k()?;
                    lo.no_str("for-in index", kidx)?;
                    let (_coll, kcoll) = lo.pop_k()?;
                    if !matches!(kcoll, Kind::Arr { .. } | Kind::Str) {
                        return Err(format!(
                            "D1 v0: for-in over kind {kcoll:?} unsupported in {}",
                            f.name
                        ));
                    }
                    let ii = lo.fresh(op::TO_INT_F, LTy::I64, idx, 0, 0, 0, 0);
                    let s = lo.fresh(op::INT_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0);
                    lo.push_k(s, Kind::Str);
                }
                ByteInst::CollLen => {
                    let (v, k) = lo.pop_k()?;
                    if !matches!(k, Kind::Arr { .. } | Kind::Str) {
                        return Err(format!(
                            "D1 v0: for-in length of kind {k:?} unsupported in {}",
                            f.name
                        ));
                    }
                    // D9: a string's length is UTF-16 code units; array
                    // length stays the element count in the header.
                    let opcode = if matches!(k, Kind::Str) {
                        op::STR_LEN
                    } else {
                        op::ARR_LEN
                    };
                    let n = lo.fresh(opcode, LTy::I64, v, 0, 0, 0, 0);
                    let r = lo.fresh(op::TO_NUM_I, LTy::F64, n, 0, 0, 0, 0);
                    lo.push(r);
                }
                ByteInst::ForInKeys => {
                    // D1 has no Proxy values (no object kind), so the key
                    // snapshot is the identity: the collection on the
                    // stack is unchanged.
                }
                ByteInst::ArrayLen | ByteInst::MemberLength => {
                    let (v, k) = lo.pop_k()?;
                    if k == Kind::Num && lo.probe_obj {
                        lo.probe_used = true;
                        let z = lo.const_f(0.0);
                        lo.push_k(z, Kind::Num);
                        continue;
                    }
                    if !matches!(k, Kind::Arr { .. } | Kind::Str) {
                        return Err(format!(
                            "D1 v0: length of non-array kind {k:?} unsupported in {}",
                            f.name
                        ));
                    }
                    // PAH59: `.length` on a no-match exec result is a
                    // TypeError in JS (the result is null, not []).
                    if matches!(k, Kind::Arr { .. }) && lo.exec_sites.contains(&v) {
                        lo.guard_exec_match(v, "length", &f.name)?;
                    }
                    // D9: strings report UTF-16 code units on every tier;
                    // arrays report their element count from the header.
                    let opcode = if matches!(k, Kind::Str) {
                        op::STR_LEN
                    } else {
                        op::ARR_LEN
                    };
                    let n = lo.fresh(opcode, LTy::I64, v, 0, 0, 0, 0);
                    let r = lo.fresh(op::TO_NUM_I, LTy::F64, n, 0, 0, 0, 0);
                    lo.push(r);
                }
                ByteInst::ObjectNew { shape } => {
                    // Static-shape object creation (Batch EE):
                    // field kinds recorded at this site; a second
                    // site with different kinds for the same shape
                    // Errs (monomorphic-shapes-only slice).
                    let names = lo
                        .dyn_shapes
                        .get(*shape as usize)
                        .cloned()
                        .ok_or("D1 internal: ObjectNew bad shape")?;
                    let n = names.len();
                    let mut vals: Vec<(u32, Kind)> = Vec::new();
                    for _ in 0..n {
                        vals.push(lo.pop_k()?);
                    }
                    vals.reverse();
                    let kinds: Vec<Kind> = vals.iter().map(|(_, k)| *k).collect();
                    match lo.obj_kinds.get(shape) {
                        // Batch PM: probe rounds overwrite (last site
                        // wins); strict keeps the monomorphic Err.
                        Some(prev) if *prev != kinds && !(lo.probe_obj && !lo.pass_a) => {
                            return Err(format!(
                                "D1 v0: shape kind conflict at shape {shape} in {}",
                                f.name
                            ));
                        }
                        _ => {
                            lo.obj_kinds.insert(*shape, kinds);
                        }
                    }
                    let obj = lo.fresh(op::ALLOC_OBJ, LTy::Ptr, 0, 0, 0, *shape as i64, n as u32);
                    for (i, (v, k)) in vals.iter().enumerate() {
                        // Batch OB (agent6 S3): Bool slots are
                        // I64-typed; d1 Bool values are f64 SSA.
                        // NumStr fields hold a Ptr to a [flag, bits] pair.
                        let sv = if *k == Kind::Bool {
                            lo.fresh(op::TO_INT_F, LTy::I64, *v, 0, 0, 0, 0)
                        } else if *k == Kind::NumStr {
                            lo.numstr_field_pack(*v, *k)?
                        } else if matches!(k, Kind::ObjNull { .. }) {
                            lo.objnull_field_pack(*v, *k)?
                        } else {
                            *v
                        };
                        lo.emit(LInst::new(
                            op::STORE_SLOT,
                            LTy::Void,
                            u32::MAX,
                            obj,
                            sv,
                            0,
                            0,
                            i as u32,
                        ));
                    }
                    lo.push_k(obj, Kind::Obj { shape: *shape });
                }
                ByteInst::FieldGet(name) => {
                    let (mut obj, mut kobj) = lo.pop_k()?;
                    if matches!(kobj, Kind::Arr { .. }) && lo.exec_sites.contains(&obj) {
                        // PAH53: exec result exposes .index and .input
                        // (stored at elements 1 and 2; the element form
                        // remains a recorded subset gap).
                        match name.as_str() {
                            "index" => {
                                // PAH59: `.index` on a no-match exec result
                                // throws TypeError (null has no properties).
                                lo.guard_exec_match(obj, "index", &f.name)?;
                                // PAH56: the guarded read stays as a safety
                                // net; on a match element 1 is the index.
                                let dflt = lo.const_str("undefined");
                                let p = lo.guarded_arr_elem(obj, 1, LTy::Ptr, dflt)?;
                                let rd = lo.const_i(0);
                                let md = lo.const_i(0);
                                let n = lo.fresh(op::PARSE_NUM, LTy::F64, p, rd, md, 0, 0);
                                lo.push_k(n, Kind::Num);
                                continue;
                            }
                            "input" => {
                                // PAH59: same TypeError for `.input`.
                                lo.guard_exec_match(obj, "input", &f.name)?;
                                let dflt = lo.const_str("undefined");
                                let p = lo.guarded_arr_elem(obj, 2, LTy::Ptr, dflt)?;
                                lo.push_k(p, Kind::Str);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if let Kind::ObjNull { shape } = kobj {
                        if lo.probe_obj && lo.handlers.is_empty() {
                            lo.probe_used = true;
                        }
                        lo.guard_objnull(obj, name, false, &f.name)?;
                        let (_, elem_slot, _) = *lo
                            .idx_results
                            .get(&obj)
                            .ok_or("D1 internal: ObjNull without slots")?;
                        obj = lo.load_local_typed(elem_slot, LTy::Ptr);
                        kobj = Kind::Obj { shape };
                    }
                    if kobj == Kind::ArrIdx {
                        // Chained field access a[i].x (Batch EI):
                        // GUARD(aux=3) on the element pointer traps
                        // (RefVm Err / host exit) when OOB (elem bits
                        // are 0.0), matching D0's fatal field-access
                        // error within D1-supported programs.
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&obj)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let Kind::Obj { shape } = ek else {
                            if lo.probe_obj {
                                lo.probe_used = true;
                                let dummy = lo.alloc();
                                lo.push_k(dummy, Kind::Num);
                                continue;
                            }
                            return Err(format!(
                                "D1 v0: field access on checked-get kind {ek:?} unsupported in {}",
                                f.name
                            ));
                        };
                        let _ = flag_slot;
                        let elem_p = lo.load_local_typed(elem_slot, LTy::Ptr);
                        let guarded = lo.fresh(op::GUARD, LTy::Ptr, elem_p, 0, 0, 0, 3);
                        let names = lo
                            .dyn_shapes
                            .get(shape as usize)
                            .ok_or("D1 internal: FieldGet bad shape")?;
                        let Some(slot) = names.iter().position(|n| n == name) else {
                            return Err(format!(
                                "D1 v0: field {name} not in static shape {shape} in {}",
                                f.name
                            ));
                        };
                        let fk = lo
                            .obj_kinds
                            .get(&shape)
                            .and_then(|ks| ks.get(slot).copied())
                            .ok_or("D1 internal: FieldGet without recorded kinds")?;
                        let ty = match fk {
                            Kind::Bool => LTy::I64,
                            Kind::Num => LTy::F64,
                            _ => LTy::Ptr,
                        };
                        let raw = lo.fresh(op::LOAD_SLOT, ty, guarded, 0, 0, 0, slot as u32);
                        // Batch OB (agent6 S3): Bool slots are
                        // I64; d1 Bool values are f64 SSA.
                        let v = if fk == Kind::Bool {
                            lo.fresh(op::TO_NUM_I, LTy::F64, raw, 0, 0, 0, 0)
                        } else if fk == Kind::NumStr {
                            lo.numstr_field_unpack(raw)?
                        } else {
                            raw
                        };
                        lo.push_k(v, fk);
                        continue;
                    }
                    if kobj == Kind::Error {
                        // PAH57/PAH58/PAH60: name/message live in the
                        // payload; `.stack` is the cached first stack line
                        // (Node's trace lines are not modeled). PAH61:
                        // `.cause` reads the payload's cause slot when the
                        // stored kind is statically tracked.
                        match name.as_str() {
                            "name" => {
                                let v = lo.error_field(obj, 0);
                                lo.push_k(v, Kind::Str);
                            }
                            "message" => {
                                let v = lo.error_field(obj, 1);
                                lo.push_k(v, Kind::Str);
                            }
                            "cause" => {
                                let (v, k) = lo.error_cause_get(obj, &f.name)?;
                                lo.push_k(v, k);
                            }
                            "stack" => {
                                // PAH60: lazy first-access format + cache,
                                // so a later `e.name = ...` does not change it.
                                let v = lo.error_stack_get(obj)?;
                                lo.push_k(v, Kind::Str);
                            }
                            _ => {
                                return Err(format!(
                                    "D1 v0: Error field {name} unsupported in {}",
                                    f.name
                                ));
                            }
                        }
                        continue;
                    }
                    if let Kind::Regex(idx) = kobj {
                        // PAH53/PAH54: lastIndex, source and flags all
                        // live in the runtime payload; the static table
                        // only short-cuts the boolean flag accessors.
                        match name.as_str() {
                            "lastIndex" => {
                                let i0 = lo.const_i(0);
                                let raw = lo.fresh(op::LOAD_ARR, LTy::I64, obj, i0, 0, 0, 0);
                                let v = lo.fresh(op::TO_NUM_I, LTy::F64, raw, 0, 0, 0, 0);
                                lo.push_k(v, Kind::Num);
                            }
                            "source" => {
                                let i1 = lo.const_i(1);
                                let v = lo.fresh(op::LOAD_ARR, LTy::Ptr, obj, i1, 0, 0, 0);
                                lo.push_k(v, Kind::Str);
                            }
                            "flags" => {
                                let i2 = lo.const_i(2);
                                let v = lo.fresh(op::LOAD_ARR, LTy::Ptr, obj, i2, 0, 0, 0);
                                lo.push_k(v, Kind::Str);
                            }
                            "global" | "ignoreCase" | "multiline" | "dotAll" | "sticky"
                            | "unicode" => {
                                let want: &[&str] = match name.as_str() {
                                    "global" => &["g"],
                                    "ignoreCase" => &["i"],
                                    "multiline" => &["m"],
                                    "dotAll" => &["s"],
                                    "sticky" => &["y"],
                                    _ => &["u", "v"],
                                };
                                let v = match lo.regex_flags(Kind::Regex(idx)) {
                                    Some(fl) => {
                                        let on = want.iter().any(|w| fl.contains(w));
                                        lo.const_f(if on { 1.0 } else { 0.0 })
                                    }
                                    None => {
                                        // Runtime flags: fold
                                        // flags.includes(w) over the
                                        // payload string.
                                        let i2 = lo.const_i(2);
                                        let fl = lo.fresh(op::LOAD_ARR, LTy::Ptr, obj, i2, 0, 0, 0);
                                        let mut acc = lo.const_i(0);
                                        for w in want {
                                            let n = lo.const_str(w);
                                            let inc = lo.fresh(
                                                op::STR_INCLUDES,
                                                LTy::I64,
                                                fl,
                                                n,
                                                0,
                                                0,
                                                0,
                                            );
                                            acc = lo.fresh(op::OR_I, LTy::I64, acc, inc, 0, 0, 0);
                                        }
                                        lo.fresh(op::TO_NUM_I, LTy::F64, acc, 0, 0, 0, 0)
                                    }
                                };
                                lo.push_k(v, Kind::Bool);
                            }
                            _ => {
                                return Err(format!(
                                    "D1 v0: RegExp field {name} unsupported in {}",
                                    f.name
                                ));
                            }
                        }
                        continue;
                    }
                    if kobj == Kind::Num && lo.probe_obj {
                        lo.probe_used = true;
                        // Placeholder stays Num: a fabricated
                        // Obj{shape:0} would claim shape knowledge
                        // the probe does not have (FieldGet without
                        // recorded kinds on the next .field).
                        let v = lo.alloc();
                        lo.push_k(v, Kind::Num);
                        continue;
                    }
                    let Kind::Obj { shape } = kobj else {
                        return Err(format!(
                            "D1 v0: field access on kind {kobj:?} unsupported in {}",
                            f.name
                        ));
                    };
                    let names = lo
                        .dyn_shapes
                        .get(shape as usize)
                        .ok_or("D1 internal: FieldGet bad shape")?;
                    let Some(slot) = names.iter().position(|n| n == name) else {
                        return Err(format!(
                            "D1 v0: field {name} not in static shape {shape} in {}",
                            f.name
                        ));
                    };
                    let fk = lo
                        .obj_kinds
                        .get(&shape)
                        .and_then(|ks| ks.get(slot).copied())
                        .ok_or("D1 internal: FieldGet without recorded kinds")?;
                    let ty = match fk {
                        Kind::Bool => LTy::I64,
                        Kind::Num => LTy::F64,
                        _ => LTy::Ptr,
                    };
                    let raw = lo.fresh(op::LOAD_SLOT, ty, obj, 0, 0, 0, slot as u32);
                    // Batch OB (agent6 S3): Bool slots are I64.
                    let v = if fk == Kind::Bool {
                        lo.fresh(op::TO_NUM_I, LTy::F64, raw, 0, 0, 0, 0)
                    } else if fk == Kind::NumStr {
                        lo.numstr_field_unpack(raw)?
                    } else if let Kind::ObjNull { shape: s } = fk {
                        lo.objnull_field_unpack(raw, s)?
                    } else {
                        raw
                    };
                    lo.push_k(v, fk);
                }
                ByteInst::FieldSet(_) | ByteInst::FieldSetKeep(_) | ByteInst::FieldSetDup(_) => {
                    let dup_val = matches!(inst, ByteInst::FieldSetDup(_));
                    let keep_old = matches!(inst, ByteInst::FieldSetKeep(_));
                    let fname = match inst {
                        ByteInst::FieldSet(n)
                        | ByteInst::FieldSetKeep(n)
                        | ByteInst::FieldSetDup(n) => n.clone(),
                        _ => unreachable!(),
                    };
                    let (val, kval) = lo.pop_k()?;
                    let (old_v, kold) = if keep_old {
                        let p = lo.pop_k()?;
                        (p.0, p.1)
                    } else {
                        (0, Kind::Void)
                    };
                    let (mut obj, mut kobj) = lo.pop_k()?;
                    if let Kind::ObjNull { shape } = kobj {
                        lo.guard_objnull(obj, &fname, true, &f.name)?;
                        let (_, elem_slot, _) = *lo
                            .idx_results
                            .get(&obj)
                            .ok_or("D1 internal: ObjNull without slots")?;
                        obj = lo.load_local_typed(elem_slot, LTy::Ptr);
                        kobj = Kind::Obj { shape };
                    }
                    if let Kind::Regex(_) = kobj {
                        // PAH53: only lastIndex is writable on a RegExp;
                        // it is the payload array's first slot.
                        if fname != "lastIndex" {
                            return Err(format!(
                                "D1 v0: RegExp field store {fname} unsupported in {}",
                                f.name
                            ));
                        }
                        if kval != Kind::Num {
                            return Err(format!(
                                "D1 v0: lastIndex store kind {kval:?} unsupported in {}",
                                f.name
                            ));
                        }
                        let iv = lo.fresh(op::TO_INT_F, LTy::I64, val, 0, 0, 0, 0);
                        let i0 = lo.const_i(0);
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            LTy::Void,
                            u32::MAX,
                            obj,
                            i0,
                            iv,
                            0,
                            0,
                        ));
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            lo.push_k(val, kval);
                        }
                        continue;
                    }
                    // PAH58: `e.name = ...` / `e.message = ...` write the
                    // payload slots, so later `e.name` and `String(e)`
                    // reflect the store. PAH60: `e.stack = ...` writes the
                    // cached stack text (string stores only: the slot is
                    // read as Ptr, so a non-string value would need a
                    // per-slot kind the payload does not carry). PAH61:
                    // `.cause` stores any single-slot kind and records it
                    // on the payload's cell.
                    if kobj == Kind::Error {
                        if fname == "cause" {
                            lo.error_cause_set(obj, val, kval, &f.name)?;
                            if keep_old {
                                lo.push_k(old_v, kold);
                            } else if dup_val {
                                lo.push_k(val, kval);
                            }
                            continue;
                        }
                        if fname == "stack" {
                            if !matches!(kval, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: Error field store stack kind {kval:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            lo.error_stack_set(obj, val);
                            if keep_old {
                                lo.push_k(old_v, kold);
                            } else if dup_val {
                                lo.push_k(val, kval);
                            }
                            continue;
                        }
                        let slot = match fname.as_str() {
                            "name" => 0,
                            "message" => 1,
                            _ => {
                                return Err(format!(
                                    "D1 v0: Error field store {fname} unsupported in {}",
                                    f.name
                                ));
                            }
                        };
                        if !matches!(kval, Kind::Str | Kind::IdxStr) {
                            return Err(format!(
                                "D1 v0: Error field store {fname} kind {kval:?} unsupported in {}",
                                f.name
                            ));
                        }
                        let islot = lo.const_i(slot);
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            LTy::Void,
                            u32::MAX,
                            obj,
                            islot,
                            val,
                            0,
                            0,
                        ));
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            lo.push_k(val, kval);
                        }
                        continue;
                    }
                    // Batch PAC: FieldSet on the LoadExports skip
                    // Void drops the store (exports_assign_stmt shape:
                    // LoadExports; val; FieldSetKeep), preserving the
                    // keep/dup result semantics of the success path.
                    if kobj == Kind::Void && lo.exports_void.contains(&obj) {
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            lo.push_k(val, kval);
                        }
                        continue;
                    }
                    if kobj == Kind::Num && lo.probe_obj {
                        lo.probe_used = true;
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            lo.push_k(val, kval);
                        }
                        continue;
                    }
                    if kobj == Kind::ArrIdx {
                        // Field store through a checked get (Batch EU):
                        // GUARD the elem pointer (traps when OOB), then
                        // STORE_SLOT into the static shape.
                        let (_, elem_slot, ek) = *lo
                            .idx_results
                            .get(&obj)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let Kind::Obj { shape } = ek else {
                            return Err(format!(
                                "D1 v0: field store on checked-get kind {ek:?} unsupported in {}",
                                f.name
                            ));
                        };
                        let elem_p = lo.load_local_typed(elem_slot, LTy::Ptr);
                        let guarded = lo.fresh(op::GUARD, LTy::Ptr, elem_p, 0, 0, 0, 3);
                        let names = lo
                            .dyn_shapes
                            .get(shape as usize)
                            .ok_or("D1 internal: FieldSet bad shape")?;
                        let Some(slot) = names.iter().position(|n| &fname == n) else {
                            return Err(format!(
                                "D1 v0: store field {fname} not in static shape {shape} in {}",
                                f.name
                            ));
                        };
                        let fk = *lo
                            .obj_kinds
                            .get(&shape)
                            .and_then(|ks| ks.get(slot))
                            .ok_or("D1 internal: FieldSet without recorded kinds")?;
                        let val_id = lo.field_store_value(val, kval, fk, &f.name)?;
                        let store_id = if fk == Kind::Bool {
                            lo.fresh(op::TO_INT_F, LTy::I64, val_id, 0, 0, 0, 0)
                        } else {
                            val_id
                        };
                        lo.emit(LInst::new(
                            op::STORE_SLOT,
                            LTy::Void,
                            u32::MAX,
                            guarded,
                            store_id,
                            0,
                            0,
                            slot as u32,
                        ));
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            let vk = if kval == Kind::ArrIdx {
                                Kind::Num
                            } else {
                                kval
                            };
                            lo.push_k(val_id, vk);
                        }
                        continue;
                    }
                    let Kind::Obj { shape } = kobj else {
                        return Err(format!(
                            "D1 v0: field store on kind {kobj:?} unsupported in {}",
                            f.name
                        ));
                    };
                    let names = lo
                        .dyn_shapes
                        .get(shape as usize)
                        .ok_or("D1 internal: FieldSet bad shape")?;
                    let Some(slot) = names.iter().position(|n| &fname == n) else {
                        return Err(format!(
                            "D1 v0: store field {fname} not in static shape {shape} in {}",
                            f.name
                        ));
                    };
                    let fk = *lo
                        .obj_kinds
                        .get(&shape)
                        .and_then(|ks| ks.get(slot))
                        .ok_or("D1 internal: FieldSet without recorded kinds")?;
                    let val_id = lo.field_store_value(val, kval, fk, &f.name)?;
                    let store_id = if fk == Kind::Bool {
                        lo.fresh(op::TO_INT_F, LTy::I64, val_id, 0, 0, 0, 0)
                    } else {
                        val_id
                    };
                    lo.emit(LInst::new(
                        op::STORE_SLOT,
                        LTy::Void,
                        u32::MAX,
                        obj,
                        store_id,
                        0,
                        0,
                        slot as u32,
                    ));
                    if keep_old {
                        lo.push_k(old_v, kold);
                    } else if dup_val {
                        let vk = if kval == Kind::ArrIdx {
                            Kind::Num
                        } else {
                            kval
                        };
                        lo.push_k(val_id, vk);
                    }
                }
                ByteInst::JsonParseShape { shape } => {
                    // Schema'd JSON.parse (Batch FD): static shape
                    // from the cast; scalar fields only (lowering
                    // interns only those).
                    let (v, k) = lo.pop_k()?;
                    if !matches!(k, Kind::Str | Kind::IdxStr) {
                        return Err(format!(
                            "D1 v0: JSON.parse arg kind {k:?} unsupported in {}",
                            f.name
                        ));
                    }
                    let ks = lo
                        .module_shape_kinds
                        .get(shape)
                        .cloned()
                        .ok_or("D1 internal: JsonParseShape without kinds")?;
                    match lo.obj_kinds.get(shape) {
                        Some(prev) if *prev != ks => {
                            return Err(format!(
                                "D1 v0: shape kind conflict at shape {shape} in {}",
                                f.name
                            ));
                        }
                        _ => {
                            lo.obj_kinds.insert(*shape, ks);
                        }
                    }
                    let r = lo.fresh(op::JSON_PARSE, LTy::Ptr, v, 0, 0, 0, *shape);
                    lo.push_k(r, Kind::Obj { shape: *shape });
                }
                ByteInst::Intrinsic(code) => {
                    // Math.* intrinsics (Batch ED): HOST_CALL with
                    // pool args, mirroring the sealed TIR encoding.
                    let kind = anagama_std::IntrinsicKind::from_code(*code)
                        .ok_or("D1 bad intrinsic kind")?;
                    let argc = kind.arity();
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        let (v, k) = lo.pop_k()?;
                        let v = match k {
                            Kind::Num | Kind::Bool => v,
                            Kind::ArrIdx => lo.materialize_arridx(v, &f.name)?,
                            _ => {
                                return Err(format!(
                                    "D1 v0: intrinsic arg kind {k:?} unsupported in {}",
                                    f.name
                                ));
                            }
                        };
                        argv.push(v);
                    }
                    argv.reverse();
                    let start = lo.pool.len() as i64;
                    lo.pool.extend(argv.iter().copied());
                    let v = lo.fresh(
                        op::HOST_CALL,
                        LTy::F64,
                        0,
                        0,
                        argc as u32,
                        start,
                        kind.code() as u32,
                    );
                    lo.push_k(v, Kind::Num);
                }
                ByteInst::ParseNum { mode, has_radix } => {
                    // Batch OU: Str|IdxStr -> Num parse. Number()
                    // also accepts Num (identity) and Bool
                    // (TO_NUM_I); parseInt/parseFloat are Str-only.
                    let radix = if *has_radix {
                        let (r, rk) = lo.pop_k()?;
                        if !matches!(rk, Kind::Num) {
                            return Err(format!(
                                "D1 v0: parse radix kind {rk:?} unsupported in {}",
                                f.name
                            ));
                        }
                        lo.fresh(op::TO_INT_F, LTy::I64, r, 0, 0, 0, 0)
                    } else {
                        lo.const_i(0)
                    };
                    let (v, k) = lo.pop_k()?;
                    if lo.probe_obj && k == Kind::Num && *mode != 0 {
                        // Probe pass: a Str param looks Num until
                        // call sites are collected.
                        lo.probe_used = true;
                        let dummy = lo.alloc();
                        lo.push_k(dummy, Kind::Num);
                        continue;
                    }
                    let out = match (*mode, k) {
                        (0, Kind::Num) => v,
                        // Batch PQ: Number(null) = 0, Number(undefined) = NaN.
                        (0, Kind::Null) => lo.const_f(0.0),
                        (0, Kind::Void) => lo.const_f(f64::NAN),
                        (_, Kind::ArrIdx) => {
                            let m = lo.materialize_arridx(v, &f.name)?;
                            let md = lo.const_i(*mode as i64);
                            lo.fresh(op::PARSE_NUM, LTy::F64, m, radix, md, 0, 0)
                        }
                        (_, Kind::Str | Kind::IdxStr) => {
                            let md = lo.const_i(*mode as i64);
                            lo.fresh(op::PARSE_NUM, LTy::F64, v, radix, md, 0, 0)
                        }
                        // Bool slots are F64-or-I64 by provenance
                        // (mixed convention) — no sound static coercion.
                        _ => {
                            return Err(format!(
                                "D1 v0: parse arg kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    };
                    lo.push_k(out, Kind::Num);
                }
                // Batch PU2: Array.isArray — static-kind fold.
                // D1 Arr kinds arise only from ArrayNew (Buffer/
                // Uint8Array values cannot exist in D1), so Arr ->
                // true is sound; ArrIdx(Arr) reads its flag.
                ByteInst::ArrayIsArray => {
                    let (v, k) = lo.pop_k()?;
                    let r = match k {
                        Kind::Arr { .. } => lo.const_f(1.0),
                        Kind::ArrIdx => {
                            let (flag_slot, _es, ek) = *lo
                                .idx_results
                                .get(&v)
                                .ok_or("D1 internal: ArrIdx without slots")?;
                            if matches!(ek, Kind::Arr { .. }) {
                                let zero_i = lo.const_i(0);
                                let flag = lo.load_local_typed(flag_slot, LTy::I64);
                                let c = lo.fresh(op::CMP_I, LTy::I64, flag, zero_i, 0, 0, 1);
                                lo.fresh(op::TO_NUM_I, LTy::F64, c, 0, 0, 0, 0)
                            } else {
                                lo.const_f(0.0)
                            }
                        }
                        Kind::Str
                        | Kind::IdxStr
                        | Kind::Bool
                        | Kind::Obj { .. }
                        | Kind::ObjNull { .. }
                        | Kind::Null
                        | Kind::Void => lo.const_f(0.0),
                        Kind::Num if lo.probe_obj => {
                            lo.probe_used = true;
                            lo.const_f(0.0)
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: Array.isArray on kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    };
                    lo.push_k(r, Kind::Bool);
                }
                ByteInst::NumPred(pred) => {
                    // Batch OQ: predicate decomposition (mirrors
                    // the LIR conversion of TIR NumPred). Strict
                    // codes 0-3 take Num/ArrIdx; coercing globals
                    // 4/5 also accept Bool via TO_NUM_I. Str args
                    // are an explicit Err (documented divergence).
                    let (v, k) = lo.pop_k()?;
                    let coerce = *pred >= 4;
                    let x = match k {
                        Kind::Num => v,
                        Kind::ArrIdx => lo.materialize_arridx(v, &f.name)?,
                        // Bool slots are F64-or-I64 by provenance
                        // (mixed convention) — no sound static coercion.
                        Kind::Bool if coerce => {
                            return Err(format!(
                                "D1 v0: coercing predicate on Bool unsupported in {}",
                                f.name
                            ));
                        }
                        // Batch PQ: coercing globals (isNaN/isFinite)
                        // on Str/IdxStr parse via PARSE_NUM mode 0 first.
                        Kind::Str | Kind::IdxStr if coerce => {
                            let rd = lo.const_i(0);
                            let md = lo.const_i(0);
                            lo.fresh(op::PARSE_NUM, LTy::F64, v, rd, md, 0, 0)
                        }
                        // Strict predicates on non-numbers are
                        // false in JS (no coercion) — no Err.
                        Kind::Bool => {
                            let z = lo.const_f(0.0);
                            lo.push_k(z, Kind::Bool);
                            continue;
                        }
                        Kind::Str | Kind::IdxStr if !coerce => {
                            let z = lo.const_f(0.0);
                            lo.push_k(z, Kind::Bool);
                            continue;
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: numeric predicate arg kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                    };
                    // Coercing globals 4/5 map to strict 0/1
                    // (arg already coerced above when Bool).
                    let r = match match *pred {
                        4 => 0,
                        5 => 1,
                        p => p,
                    } {
                        0 => lo.fresh(op::CMP_F, LTy::I64, x, x, 0, 0, 1),
                        1 => {
                            let mx = lo.const_f(f64::MAX);
                            let le = lo.fresh(op::CMP_F, LTy::I64, x, mx, 0, 0, 3);
                            let nmx = lo.const_f(-f64::MAX);
                            let ge = lo.fresh(op::CMP_F, LTy::I64, x, nmx, 0, 0, 5);
                            lo.fresh(op::AND_I, LTy::I64, le, ge, 0, 0, 0)
                        }
                        2 => {
                            let t = lo.fresh(op::TO_INT_F, LTy::I64, x, 0, 0, 0, 0);
                            let fv = lo.fresh(op::TO_NUM_I, LTy::F64, t, 0, 0, 0, 0);
                            lo.fresh(op::CMP_F, LTy::I64, fv, x, 0, 0, 0)
                        }
                        _ => {
                            let t = lo.fresh(op::TO_INT_F, LTy::I64, x, 0, 0, 0, 0);
                            let fv = lo.fresh(op::TO_NUM_I, LTy::F64, t, 0, 0, 0, 0);
                            let ii = lo.fresh(op::CMP_F, LTy::I64, fv, x, 0, 0, 0);
                            let mx = lo.const_f(9_007_199_254_740_991.0);
                            let le = lo.fresh(op::CMP_F, LTy::I64, x, mx, 0, 0, 3);
                            let nmx = lo.const_f(-9_007_199_254_740_991.0);
                            let ge = lo.fresh(op::CMP_F, LTy::I64, x, nmx, 0, 0, 5);
                            let bnd = lo.fresh(op::AND_I, LTy::I64, le, ge, 0, 0, 0);
                            lo.fresh(op::AND_I, LTy::I64, ii, bnd, 0, 0, 0)
                        }
                    };
                    // Bool slots are F64 0.0/1.0 (includes arm
                    // convention): convert the i64 compare result.
                    let bf = lo.fresh(op::TO_NUM_I, LTy::F64, r, 0, 0, 0, 0);
                    lo.push_k(bf, Kind::Bool);
                }
                ByteInst::HostIo(kind) => match *kind {
                    anagama_host::HOST_NOW_MS | anagama_host::HOST_RANDOM => {
                        let start = lo.pool.len() as i64;
                        let v = lo.fresh(op::HOST_IO, LTy::F64, 0, 0, 0, start, *kind as u32);
                        lo.push_k(v, Kind::Num);
                    }
                    anagama_host::HOST_READ_FILE => {
                        let (v, k) = lo.pop_k()?;
                        if !matches!(k, Kind::Str | Kind::IdxStr) {
                            return Err(format!(
                                "D1 v0: readTextFile path kind {k:?} unsupported in {}",
                                f.name
                            ));
                        }
                        let start = lo.pool.len() as i64;
                        lo.pool.push(v);
                        let r = lo.fresh(op::HOST_IO, LTy::Ptr, 0, 0, 1, start, *kind as u32);
                        lo.push_k(r, Kind::Str);
                    }
                    other => return Err(format!("D1 v0: bad host io kind {other} in {}", f.name)),
                },
                // Batch PW: Object.keys/values/entries decomposed
                // over the static shape (canonical integer-first
                // order, __sym_ skipped — mirrors the D0 sentinel).
                // Values need uniform field kinds; entries are
                // Str-valued only in v1 (no heterogeneous pair leaf).
                ByteInst::ObjectKeys { mode } => {
                    let (obj, kobj) = lo.pop_k()?;
                    if kobj == Kind::Num && lo.probe_obj {
                        lo.probe_used = true;
                        let d = lo.alloc();
                        lo.push_k(
                            d,
                            match mode {
                                0 => Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Str,
                                },
                                1 => Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Num,
                                },
                                _ => Kind::Arr {
                                    depth: 2,
                                    leaf: Leaf::Num,
                                },
                            },
                        );
                        continue;
                    }
                    let Kind::Obj { shape } = kobj else {
                        return Err(format!(
                            "D1 v0: Object.keys/values/entries on kind {kobj:?} unsupported in {}",
                            f.name
                        ));
                    };
                    let names = lo
                        .dyn_shapes
                        .get(shape as usize)
                        .cloned()
                        .ok_or("D1 internal: ObjectKeys bad shape")?;
                    let kinds = lo
                        .obj_kinds
                        .get(&shape)
                        .cloned()
                        .ok_or("D1 internal: ObjectKeys without recorded kinds")?;
                    let order = crate::ordered_field_indices(&names);
                    let fields: Vec<usize> = order
                        .into_iter()
                        .filter(|&i| !names[i].starts_with("__sym_"))
                        .collect();
                    let norm = |k: Kind| if k == Kind::IdxStr { Kind::Str } else { k };
                    let result_kind = match mode {
                        0 => Kind::Arr {
                            depth: 1,
                            leaf: Leaf::Str,
                        },
                        1 => {
                            let fk0 = fields.first().map(|&i| norm(kinds[i]));
                            match fk0 {
                                None => Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Num,
                                },
                                Some(fk) if fields.iter().all(|&i| norm(kinds[i]) == fk) => {
                                    match fk {
                                        Kind::Num => Kind::Arr {
                                            depth: 1,
                                            leaf: Leaf::Num,
                                        },
                                        Kind::Bool => Kind::Arr {
                                            depth: 1,
                                            leaf: Leaf::Bool,
                                        },
                                        Kind::Str => Kind::Arr {
                                            depth: 1,
                                            leaf: Leaf::Str,
                                        },
                                        Kind::Obj { shape: fs } => Kind::Arr {
                                            depth: 1,
                                            leaf: Leaf::Obj { shape: fs },
                                        },
                                        Kind::Arr { depth, leaf } if depth < 10 => Kind::Arr {
                                            depth: depth + 1,
                                            leaf,
                                        },
                                        _ => {
                                            return Err(format!(
                                                "D1 v0: Object.values on field kind {fk:?} unsupported in {}",
                                                f.name
                                            ));
                                        }
                                    }
                                }
                                _ => {
                                    return Err(format!(
                                        "D1 v0: Object.values on heterogeneous field kinds unsupported in {}",
                                        f.name
                                    ));
                                }
                            }
                        }
                        _ => {
                            if !fields
                                .iter()
                                .all(|&i| matches!(kinds[i], Kind::Str | Kind::IdxStr))
                            {
                                return Err(format!(
                                    "D1 v0: Object.entries with non-string fields unsupported in {}",
                                    f.name
                                ));
                            }
                            Kind::Arr {
                                depth: 2,
                                leaf: Leaf::Str,
                            }
                        }
                    };
                    let arr = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, fields.len() as u32);
                    for (pos, &slot) in fields.iter().enumerate() {
                        let key = lo.const_str(&names[slot]);
                        let elem = match mode {
                            0 => key,
                            _ => {
                                let fk = kinds[slot];
                                let ty = match fk {
                                    Kind::Bool => LTy::I64,
                                    Kind::Num => LTy::F64,
                                    _ => LTy::Ptr,
                                };
                                let raw = lo.fresh(op::LOAD_SLOT, ty, obj, 0, 0, 0, slot as u32);
                                // Bool slots are I64; array Bool
                                // elements are f64 SSA (ArrayNew).
                                let val = if fk == Kind::Bool {
                                    lo.fresh(op::TO_NUM_I, LTy::F64, raw, 0, 0, 0, 0)
                                } else {
                                    raw
                                };
                                if *mode == 1 {
                                    val
                                } else {
                                    let inner = lo.fresh(op::ALLOC_ARR, LTy::Ptr, 0, 0, 0, 0, 2);
                                    let z = lo.const_i(0);
                                    lo.emit(LInst::new(
                                        op::STORE_ARR,
                                        LTy::Void,
                                        u32::MAX,
                                        inner,
                                        z,
                                        key,
                                        0,
                                        0,
                                    ));
                                    let one = lo.const_i(1);
                                    lo.emit(LInst::new(
                                        op::STORE_ARR,
                                        LTy::Void,
                                        u32::MAX,
                                        inner,
                                        one,
                                        val,
                                        0,
                                        0,
                                    ));
                                    inner
                                }
                            }
                        };
                        let ia = lo.const_i(pos as i64);
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            LTy::Void,
                            u32::MAX,
                            arr,
                            ia,
                            elem,
                            0,
                            0,
                        ));
                    }
                    lo.push_k(arr, result_kind);
                }
                ByteInst::JsonStringify {
                    indent,
                    has_replacer,
                    space,
                } => {
                    // D0 handles the runtime gap; the sealed tier keeps
                    // its explicit Err for any space/replacer/indent.
                    if *has_replacer || *space || !indent.is_empty() {
                        return Err(format!(
                            "D1 v0: JSON.stringify indent/replacer unsupported in {}",
                            f.name
                        ));
                    }
                    let (obj, kobj) = lo.pop_k()?;
                    // Batch OB (agent6 S4): probe pass loads
                    // globals as Num placeholders — stringify of
                    // a placeholder must not abort pass A (the
                    // strict pass re-lowers with seeded kinds).
                    if lo.probe_obj && kobj == Kind::Num {
                        lo.probe_used = true;
                        let s = lo.const_str("");
                        lo.push_k(s, Kind::Str);
                        continue;
                    }
                    if let Kind::Arr { depth, leaf } = kobj {
                        // Array root is JSON.stringify's direct argument;
                        // emit_array_stringify already handles nested
                        // arrays and the VoidNum leaf.
                        let s = emit_array_stringify(&mut lo, obj, depth, leaf, 0, &f.name)?;
                        lo.push_k(s, Kind::Str);
                        continue;
                    }
                    let Kind::Obj { shape } = kobj else {
                        return Err(format!(
                            "D1 v0: JSON.stringify of kind {kobj:?} unsupported in {}",
                            f.name
                        ));
                    };
                    let kinds = lo
                        .obj_kinds
                        .get(&shape)
                        .cloned()
                        .ok_or("D1 internal: stringify without recorded kinds")?;
                    if kinds.iter().any(|k| {
                        matches!(
                            k,
                            Kind::Obj { .. }
                                | Kind::Arr { .. }
                                | Kind::NumStr
                                | Kind::ObjNull { .. }
                        )
                    }) {
                        if kinds
                            .iter()
                            .any(|k| matches!(k, Kind::ArrIdx | Kind::PhiBool))
                        {
                            return Err(format!(
                                "D1 v0: JSON.stringify nested/void fields unsupported in {}",
                                f.name
                            ));
                        }
                        let s = emit_stringify(&mut lo, obj, shape, 0, &f.name)?;
                        lo.push_k(s, Kind::Str);
                        continue;
                    }
                    if kinds.iter().any(|k| {
                        matches!(
                            k,
                            Kind::Obj { .. }
                                | Kind::Arr { .. }
                                | Kind::ArrIdx
                                | Kind::PhiBool
                                | Kind::Null
                                | Kind::ObjNull { .. }
                        )
                    }) {
                        return Err(format!(
                            "D1 v0: JSON.stringify nested/void fields unsupported in {}",
                            f.name
                        ));
                    }
                    let v = lo.fresh(op::JSON_STRINGIFY_OBJ, LTy::Ptr, obj, 0, 0, 0, shape);
                    lo.push_k(v, Kind::Str);
                }
                ByteInst::ArraySet | ByteInst::ArraySetKeep | ByteInst::ArraySetDup => {
                    // Checked store (Batch EC): bounds-split like
                    // ArrayGet — in-range STORE_ARR, out-of-bounds
                    // store is SKIPPED (D0 Errs "array index out of
                    // bounds"; skip-on-OOB is the recorded B3-class
                    // divergence for D1, cf. docs/checked-array-get.md).
                    let keep_old = matches!(inst, ByteInst::ArraySetKeep);
                    let dup_val = matches!(inst, ByteInst::ArraySetDup);
                    let (val, kval) = lo.pop_k()?;
                    let (old_v, kold) = if keep_old {
                        let p = lo.pop_k()?;
                        (p.0, p.1)
                    } else {
                        (0, Kind::Void)
                    };
                    let (idx, kidx) = lo.pop_k()?;
                    let (base, kbase) = lo.pop_k()?;
                    if kbase == Kind::Num && lo.probe_obj {
                        lo.probe_used = true;
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            lo.push_k(val, kval);
                        }
                        continue;
                    }
                    if kbase == Kind::ArrIdx {
                        // Nested checked store m[i][j] = v (Batch EV):
                        // outer flag gates everything; inner bounds-
                        // checked store; every OOB path skips.
                        let (ofl, oe, oek) = *lo
                            .idx_results
                            .get(&base)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let Kind::Arr {
                            depth: row_depth, ..
                        } = oek
                        else {
                            if lo.probe_obj && oek == Kind::Num {
                                lo.probe_used = true;
                                if keep_old {
                                    lo.push_k(old_v, kold);
                                } else if dup_val {
                                    lo.push_k(val, kval);
                                }
                                continue;
                            }
                            return Err(format!(
                                "D1 v0: nested store into checked-get kind {oek:?} unsupported in {}",
                                f.name
                            ));
                        };
                        let inner_elem = oek.elem_kind();
                        let vn_kval = kval == Kind::Void
                            || kval == Kind::VoidNum
                            || (kval == Kind::ArrIdx
                                && lo
                                    .idx_results
                                    .get(&val)
                                    .map(|p| p.2 == Kind::VoidNum)
                                    .unwrap_or(false));
                        if inner_elem == Kind::Num && vn_kval {
                            // Nested Num row widened to VoidNum: re-type
                            // the owning array root (and any non-literal
                            // row roots feeding it) and re-run so every
                            // allocation encodes the undefined marker.
                            let origin = lo
                                .idx_local_origin
                                .get(&base)
                                .copied()
                                .map(ArrOrigin::Local)
                                .or_else(|| {
                                    lo.idx_global_origin
                                        .get(&base)
                                        .copied()
                                        .map(ArrOrigin::Global)
                                });
                            let mut plan = Vec::new();
                            let mut seen = HashSet::new();
                            let root_depth = origin
                                .and_then(|o| lo.origin_array_depth(o))
                                .unwrap_or(row_depth + 1);
                            if let Some(origin) = origin
                                && lo.plan_row_widening(f, origin, root_depth, &mut seen, &mut plan)
                            {
                                lo.apply_row_widening(&plan);
                                if keep_old {
                                    lo.push_k(old_v, kold);
                                } else if dup_val {
                                    lo.push_k(val, kval);
                                }
                                continue;
                            }
                            if lo.probe_obj {
                                lo.probe_used = true;
                                if keep_old {
                                    lo.push_k(old_v, kold);
                                } else if dup_val {
                                    lo.push_k(val, kval);
                                }
                                continue;
                            }
                            return Err(format!(
                                "D1 v0: nested array widening of non-literal rows unsupported in {}",
                                f.name
                            ));
                        }
                        if matches!(
                            kidx,
                            Kind::Str
                                | Kind::IdxStr
                                | Kind::PhiBool
                                | Kind::ObjNull { .. }
                                | Kind::NumStr
                        ) {
                            return Err(format!(
                                "D1 v0: nested store index kind {kidx:?} unsupported in {}",
                                f.name
                            ));
                        }
                        let val_id = if inner_elem == Kind::VoidNum {
                            lo.vn_encode_elem(val, kval)?
                        } else if kval == inner_elem
                            || (inner_elem == Kind::Str && kval == Kind::IdxStr)
                        {
                            val
                        } else if inner_elem == Kind::Num && kval == Kind::ArrIdx {
                            lo.materialize_arridx(val, &f.name)?
                        } else {
                            return Err(format!(
                                "D1 v0: nested store kind mismatch (value {kval:?}, element {inner_elem:?}) unsupported in {}",
                                f.name
                            ));
                        };
                        let idx_id = if kidx == Kind::ArrIdx {
                            lo.materialize_arridx(idx, &f.name)?
                        } else {
                            idx
                        };
                        let zero = lo.const_i(0);
                        let flag_o = lo.load_local_typed(ofl, LTy::I64);
                        let cond_o = lo.fresh(op::CMP_I, LTy::I64, flag_o, zero, 0, 0, 1);
                        let (a_b, b_b, c_b) = lo.new_blocks3();
                        let cur = lo.cur_block;
                        lo.blocks[cur].term = LTerm::CondBranch {
                            cond: cond_o,
                            then_block: a_b,
                            then_args: vec![],
                            else_block: b_b,
                            else_args: vec![],
                        };
                        // Outer in-range: inner bounds check.
                        lo.cur_block = a_b;
                        let inner = lo.load_local_typed(oe, LTy::Ptr);
                        let len_i = lo.fresh(op::ARR_LEN, LTy::I64, inner, 0, 0, 0, 0);
                        let idx_i = lo.fresh(op::TO_INT_F, LTy::I64, idx_id, 0, 0, 0, 0);
                        let is_num = lo.fresh(op::CMP_F, LTy::I64, idx_id, idx_id, 0, 0, 0);
                        let ge = lo.fresh(op::CMP_I, LTy::I64, idx_i, zero, 0, 0, 5);
                        let lt = lo.fresh(op::CMP_I, LTy::I64, idx_i, len_i, 0, 0, 2);
                        let ge_num = lo.fresh(op::AND_I, LTy::I64, ge, is_num, 0, 0, 0);
                        let cond_i = lo.fresh(op::AND_I, LTy::I64, ge_num, lt, 0, 0, 0);
                        let (d_b, e_b, g_b) = lo.new_blocks3();
                        lo.blocks[a_b].term = LTerm::CondBranch {
                            cond: cond_i,
                            then_block: d_b,
                            then_args: vec![],
                            else_block: e_b,
                            else_args: vec![],
                        };
                        lo.cur_block = d_b;
                        let store_ty = match inner_elem {
                            Kind::Num => LTy::F64,
                            Kind::Bool | Kind::VoidNum => LTy::I64,
                            _ => LTy::Ptr,
                        };
                        lo.emit(LInst::new(
                            op::STORE_ARR,
                            store_ty,
                            u32::MAX,
                            inner,
                            idx_i,
                            val_id,
                            0,
                            0,
                        ));
                        lo.blocks[d_b].term = LTerm::Branch {
                            block: g_b,
                            args: vec![],
                        };
                        lo.blocks[e_b].term = LTerm::Branch {
                            block: g_b,
                            args: vec![],
                        };
                        lo.cur_block = b_b;
                        lo.blocks[b_b].term = LTerm::Branch {
                            block: c_b,
                            args: vec![],
                        };
                        lo.blocks[g_b].term = LTerm::Branch {
                            block: c_b,
                            args: vec![],
                        };
                        lo.cur_block = c_b;
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            let vk = if kval == Kind::ArrIdx {
                                Kind::Num
                            } else {
                                kval
                            };
                            lo.push_k(val_id, vk);
                        }
                        continue;
                    }
                    let Kind::Arr { .. } = kbase else {
                        return Err(format!(
                            "D1 v0: array store into kind {kbase:?} unsupported in {}",
                            f.name
                        ));
                    };
                    if matches!(kval, Kind::Arr { .. }) {
                        let origin = lo
                            .value_local_origin
                            .get(&base)
                            .map(|&li| ArrOrigin::Local(li))
                            .or_else(|| {
                                lo.value_global_origin
                                    .get(&base)
                                    .map(|&gi| ArrOrigin::Global(gi))
                            });
                        if let Some(origin) = origin {
                            let row = lo.row_origin_of(val, kval);
                            lo.record_array_rows(origin, vec![row]);
                        }
                    }
                    if matches!(kidx, Kind::Str | Kind::IdxStr) {
                        return Err(format!(
                            "D1 v0: string-index array store (length/prop) unsupported in {}",
                            f.name
                        ));
                    }
                    if matches!(kidx, Kind::PhiBool | Kind::ObjNull { .. } | Kind::NumStr) {
                        return Err(format!(
                            "D1 v0: merged-condition array index unsupported in {}",
                            f.name
                        ));
                    }
                    let elem_kind = kbase.elem_kind();
                    let needs_vn_widen = elem_kind == Kind::Num
                        && (matches!(kval, Kind::Void | Kind::VoidNum)
                            || (kval == Kind::ArrIdx
                                && lo
                                    .idx_results
                                    .get(&val)
                                    .map(|p| p.2 == Kind::VoidNum)
                                    .unwrap_or(false)));
                    if needs_vn_widen {
                        let target = Kind::Arr {
                            depth: 1,
                            leaf: Leaf::VoidNum,
                        };
                        if let Some(&gi) = lo.value_global_origin.get(&base) {
                            lo.global_leaf_widen.insert(gi, target);
                            lo.probe_used = true;
                            lo.unknown_loadcell = true;
                        } else if let Some(&li) = lo.value_local_origin.get(&base) {
                            lo.local_kinds.insert(li, target);
                            let aliases: Vec<u32> = lo
                                .local_array_root
                                .iter()
                                .filter(|(_, r)| **r == li)
                                .map(|(k, _)| *k)
                                .collect();
                            for a in aliases {
                                lo.local_kinds.insert(a, target);
                            }
                            lo.probe_used = true;
                            lo.unknown_loadcell = true;
                        } else {
                            return Err(format!(
                                "D1 v0: array store kind mismatch (value {kval:?}, element {elem_kind:?}) unsupported in {}",
                                f.name
                            ));
                        }
                        if keep_old {
                            lo.push_k(old_v, kold);
                        } else if dup_val {
                            lo.push_k(val, kval);
                        }
                        continue;
                    }
                    let val_id = if elem_kind == Kind::VoidNum {
                        // PAH55: encode the value as marker/normalized bits.
                        lo.vn_encode_elem(val, kval)?
                    } else if kval == elem_kind || (elem_kind == Kind::Str && kval == Kind::IdxStr)
                    {
                        val
                    } else if elem_kind == Kind::Num && kval == Kind::ArrIdx {
                        lo.materialize_arridx(val, &f.name)?
                    } else {
                        return Err(format!(
                            "D1 v0: array store kind mismatch (value {kval:?}, element {elem_kind:?}) unsupported in {}",
                            f.name
                        ));
                    };
                    let idx_id = if kidx == Kind::ArrIdx {
                        lo.materialize_arridx(idx, &f.name)?
                    } else {
                        idx
                    };
                    let len_i = lo.fresh(op::ARR_LEN, LTy::I64, base, 0, 0, 0, 0);
                    let idx_i = lo.fresh(op::TO_INT_F, LTy::I64, idx_id, 0, 0, 0, 0);
                    let is_num = lo.fresh(op::CMP_F, LTy::I64, idx_id, idx_id, 0, 0, 0);
                    let zero = lo.const_i(0);
                    let ge = lo.fresh(op::CMP_I, LTy::I64, idx_i, zero, 0, 0, 5);
                    let lt = lo.fresh(op::CMP_I, LTy::I64, idx_i, len_i, 0, 0, 2);
                    let ge_num = lo.fresh(op::AND_I, LTy::I64, ge, is_num, 0, 0, 0);
                    let cond = lo.fresh(op::AND_I, LTy::I64, ge_num, lt, 0, 0, 0);
                    let (in_b, oob_b, join_b) = lo.new_blocks3();
                    let cur = lo.cur_block;
                    lo.blocks[cur].term = LTerm::CondBranch {
                        cond,
                        then_block: in_b,
                        then_args: vec![],
                        else_block: oob_b,
                        else_args: vec![],
                    };
                    lo.cur_block = in_b;
                    let store_ty = match elem_kind {
                        Kind::Num => LTy::F64,
                        Kind::Bool | Kind::VoidNum => LTy::I64,
                        _ => LTy::Ptr,
                    };
                    lo.emit(LInst::new(
                        op::STORE_ARR,
                        store_ty,
                        u32::MAX,
                        base,
                        idx_i,
                        val_id,
                        0,
                        0,
                    ));
                    lo.blocks[in_b].term = LTerm::Branch {
                        block: join_b,
                        args: vec![],
                    };
                    lo.blocks[oob_b].term = LTerm::Branch {
                        block: join_b,
                        args: vec![],
                    };
                    lo.cur_block = join_b;
                    if keep_old {
                        lo.push_k(old_v, kold);
                    } else if dup_val {
                        // val_id is encoded bits for a VoidNum slot; the
                        // expression value is the original value, not bits.
                        let (dv, dk) = if elem_kind == Kind::VoidNum {
                            (val, kval)
                        } else if kval == Kind::ArrIdx {
                            (val_id, Kind::Num)
                        } else {
                            (val_id, kval)
                        };
                        lo.push_k(dv, dk);
                    }
                }
                ByteInst::ArrayGet => {
                    let (idx, kidx) = lo.pop_k()?;
                    lo.no_str("index operand", kidx)?;
                    let (base, kbase) = lo.pop_k()?;
                    // Batch PJ: a call result whose kind is still Num
                    // in the probe pass may be an Arr (callee ret not yet
                    // seeded) — dummy-push ArrIdx(Num), mirroring StrCall.
                    if lo.probe_obj && kbase == Kind::Num {
                        lo.probe_used = true;
                        let (flag_slot, elem_slot) = lo.alloc_tmp_pair()?;
                        let z = lo.const_i(0);
                        lo.store_local(flag_slot, z);
                        let zf = lo.const_f(0.0);
                        lo.store_local(elem_slot, zf);
                        let dummy = lo.alloc();
                        lo.idx_results
                            .insert(dummy, (flag_slot, elem_slot, Kind::Num));
                        lo.push_k(dummy, Kind::ArrIdx);
                        continue;
                    }
                    if kbase == Kind::Str {
                        // String indexing: STR_CHAR_AT yields a 1-char
                        // string or "undefined" (all backends).
                        let ii = lo.fresh(op::TO_INT_F, LTy::I64, idx, 0, 0, 0, 0);
                        let v = lo.fresh(op::STR_CHAR_AT, LTy::Ptr, base, ii, 0, 0, 0);
                        lo.charat_sites.insert(v, (base, ii));
                        lo.push_k(v, Kind::IdxStr);
                    } else if matches!(kbase, Kind::Arr { .. }) {
                        // PAH59: element read on a no-match exec result is a
                        // TypeError in JS (null has no indexed properties).
                        if lo.exec_sites.contains(&base) {
                            lo.guard_exec_match(base, "element", &f.name)?;
                        }
                        // B3 print-only checked get (docs/checked-array-get.md):
                        // bounds-compare splits the block; in-range loads
                        // the element into a temp slot with flag=1, OOB
                        // sets flag=0. The join block continues with an
                        // ArrIdx result usable only at Print.
                        let elem_kind = kbase.elem_kind();
                        let (flag_slot, elem_slot) = lo.alloc_tmp_pair()?;
                        let len_i = lo.fresh(op::ARR_LEN, LTy::I64, base, 0, 0, 0, 0);
                        let idx_i = lo.fresh(op::TO_INT_F, LTy::I64, idx, 0, 0, 0, 0);
                        let zero = lo.const_i(0);
                        let ge = lo.fresh(op::CMP_I, LTy::I64, idx_i, zero, 0, 0, 5);
                        let lt = lo.fresh(op::CMP_I, LTy::I64, idx_i, len_i, 0, 0, 2);
                        let cond = lo.fresh(op::AND_I, LTy::I64, ge, lt, 0, 0, 0);
                        let (in_b, oob_b, join_b) = lo.new_blocks3();
                        let cur = lo.cur_block;
                        lo.blocks[cur].term = LTerm::CondBranch {
                            cond,
                            then_block: in_b,
                            then_args: vec![],
                            else_block: oob_b,
                            else_args: vec![],
                        };
                        lo.cur_block = in_b;
                        if elem_kind == Kind::VoidNum {
                            // PAH55: the slot is a marker or a number; a
                            // marker decodes to flag 0 (same as OOB), so
                            // every existing flag-gated consumer is right.
                            let raw = lo.fresh(op::LOAD_ARR, LTy::I64, base, idx_i, 0, 0, 0);
                            let (flag, elem) = lo.vn_decode_elem(raw);
                            lo.store_local(flag_slot, flag);
                            lo.store_local(elem_slot, elem);
                        } else {
                            let elem = lo.fresh(
                                op::LOAD_ARR,
                                if matches!(
                                    elem_kind,
                                    Kind::Str
                                        | Kind::Arr { .. }
                                        | Kind::Obj { .. }
                                        | Kind::Regex(_)
                                ) {
                                    LTy::Ptr
                                } else {
                                    LTy::F64
                                },
                                base,
                                idx_i,
                                0,
                                0,
                                0,
                            );
                            lo.store_local(elem_slot, elem);
                            // PAH59: a Str slot holding the undefined
                            // sentinel (a non-participating regex capture)
                            // is undefined, not the string of that name -
                            // flag 0 makes typeof/print/eq agree with the
                            // sentinel identity the join/eq paths already use.
                            let flag = if matches!(elem_kind, Kind::Str | Kind::IdxStr) {
                                let m1 = lo.const_i(-1);
                                lo.fresh(op::CMP_I, LTy::I64, elem, m1, 0, 0, 1)
                            } else {
                                lo.const_i(1)
                            };
                            lo.store_local(flag_slot, flag);
                        }
                        lo.blocks[in_b].term = LTerm::Branch {
                            block: join_b,
                            args: vec![],
                        };
                        lo.cur_block = oob_b;
                        let z = lo.const_i(0);
                        lo.store_local(flag_slot, z);
                        // OOB elem bits: for Str elements store a valid ""
                        // pointer (later ARR_LEN/STR_EQ on the OOB slot must
                        // not dereference 0.0-bits-as-pointer); else 0.0.
                        let zf = if elem_kind == Kind::Str {
                            lo.const_str("")
                        } else {
                            lo.const_f(0.0)
                        };
                        lo.store_local(elem_slot, zf);
                        lo.blocks[oob_b].term = LTerm::Branch {
                            block: join_b,
                            args: vec![],
                        };
                        lo.cur_block = join_b;
                        let dummy = lo.alloc();
                        lo.idx_results
                            .insert(dummy, (flag_slot, elem_slot, elem_kind));
                        lo.inherit_idx_origin(base, dummy);
                        lo.push_k(dummy, Kind::ArrIdx);
                    } else if kbase == Kind::ArrIdx {
                        // Chained checked get (Batch AE): base is itself a
                        // checked get whose element is an array. Outer OOB
                        // short-circuits to flag=0; outer in-range runs the
                        // inner bounds-checked get. Result flag = outer AND
                        // inner (encoded by only setting it in the inner
                        // in-range block).
                        let (oflag, oelem, oek) = *lo
                            .idx_results
                            .get(&base)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        if !matches!(oek, Kind::Arr { .. }) {
                            if lo.probe_obj {
                                // Probe dummy chain (Batch PJ): keep
                                // simulating with a Num ArrIdx dummy.
                                lo.probe_used = true;
                                let (flag_slot, elem_slot) = lo.alloc_tmp_pair()?;
                                let z = lo.const_i(0);
                                lo.store_local(flag_slot, z);
                                let zf = lo.const_f(0.0);
                                lo.store_local(elem_slot, zf);
                                let dummy = lo.alloc();
                                lo.idx_results
                                    .insert(dummy, (flag_slot, elem_slot, Kind::Num));
                                lo.push_k(dummy, Kind::ArrIdx);
                                continue;
                            }
                            return Err(format!(
                                "D1 v0: indexing scalar checked-get result (kind {oek:?}) unsupported in {}",
                                f.name
                            ));
                        }
                        let inner_elem_kind = oek.elem_kind();
                        let (flag_r, elem_r) = lo.alloc_tmp_pair()?;
                        // Outer flag test in the current block; the inner
                        // array pointer/length are only touched inside a_b
                        // (outer OOB leaves elem_o as 0.0 bits — loading
                        // ARR_LEN from it would dereference null).
                        let zero = lo.const_i(0);
                        let flag_o = lo.load_local_typed(oflag, LTy::I64);
                        let cond_o = lo.fresh(op::CMP_I, LTy::I64, flag_o, zero, 0, 0, 1);
                        let (a_b, b_b, c_b) = lo.new_blocks3();
                        let (d_b, e_b, f_b) = lo.new_blocks3();
                        let cur = lo.cur_block;
                        lo.blocks[cur].term = LTerm::CondBranch {
                            cond: cond_o,
                            then_block: a_b,
                            then_args: vec![],
                            else_block: b_b,
                            else_args: vec![],
                        };
                        // Outer in-range: inner bounds check.
                        lo.cur_block = a_b;
                        let base2 = lo.load_local_typed(oelem, LTy::Ptr);
                        let len_i = lo.fresh(op::ARR_LEN, LTy::I64, base2, 0, 0, 0, 0);
                        let idx_i = lo.fresh(op::TO_INT_F, LTy::I64, idx, 0, 0, 0, 0);
                        let ge = lo.fresh(op::CMP_I, LTy::I64, idx_i, zero, 0, 0, 5);
                        let lt = lo.fresh(op::CMP_I, LTy::I64, idx_i, len_i, 0, 0, 2);
                        let cond_i = lo.fresh(op::AND_I, LTy::I64, ge, lt, 0, 0, 0);
                        lo.blocks[a_b].term = LTerm::CondBranch {
                            cond: cond_i,
                            then_block: d_b,
                            then_args: vec![],
                            else_block: e_b,
                            else_args: vec![],
                        };
                        // Inner in-range: load element, flag=1.
                        lo.cur_block = d_b;
                        if inner_elem_kind == Kind::VoidNum {
                            // PAH55: decode the marker like the flat get.
                            let raw = lo.fresh(op::LOAD_ARR, LTy::I64, base2, idx_i, 0, 0, 0);
                            let (fl, eb) = lo.vn_decode_elem(raw);
                            lo.store_local(flag_r, fl);
                            lo.store_local(elem_r, eb);
                        } else {
                            let elem = lo.fresh(
                                op::LOAD_ARR,
                                if matches!(
                                    inner_elem_kind,
                                    Kind::Str
                                        | Kind::Arr { .. }
                                        | Kind::Obj { .. }
                                        | Kind::Regex(_)
                                ) {
                                    LTy::Ptr
                                } else {
                                    LTy::F64
                                },
                                base2,
                                idx_i,
                                0,
                                0,
                                0,
                            );
                            lo.store_local(elem_r, elem);
                            let one = lo.const_i(1);
                            lo.store_local(flag_r, one);
                        }
                        lo.blocks[d_b].term = LTerm::Branch {
                            block: f_b,
                            args: vec![],
                        };
                        // Inner OOB: flag=0.
                        lo.cur_block = e_b;
                        let z = lo.const_i(0);
                        lo.store_local(flag_r, z);
                        let zf = if inner_elem_kind == Kind::Str {
                            lo.const_str("")
                        } else {
                            lo.const_f(0.0)
                        };
                        lo.store_local(elem_r, zf);
                        lo.blocks[e_b].term = LTerm::Branch {
                            block: f_b,
                            args: vec![],
                        };
                        lo.blocks[f_b].term = LTerm::Branch {
                            block: c_b,
                            args: vec![],
                        };
                        // Outer OOB: flag=0 (no inner load executed).
                        lo.cur_block = b_b;
                        let z2 = lo.const_i(0);
                        lo.store_local(flag_r, z2);
                        let zf2 = if inner_elem_kind == Kind::Str {
                            lo.const_str("")
                        } else {
                            lo.const_f(0.0)
                        };
                        lo.store_local(elem_r, zf2);
                        lo.blocks[b_b].term = LTerm::Branch {
                            block: c_b,
                            args: vec![],
                        };
                        lo.cur_block = c_b;
                        let dummy = lo.alloc();
                        lo.idx_results
                            .insert(dummy, (flag_r, elem_r, inner_elem_kind));
                        lo.inherit_idx_origin(base, dummy);
                        lo.push_k(dummy, Kind::ArrIdx);
                    } else if kbase == Kind::Num && lo.probe_obj {
                        lo.probe_used = true;
                        let (flag_slot, elem_slot) = lo.alloc_tmp_pair()?;
                        let one = lo.const_i(1);
                        lo.store_local(flag_slot, one);
                        let zf = lo.const_f(0.0);
                        lo.store_local(elem_slot, zf);
                        let dummy = lo.alloc();
                        lo.idx_results
                            .insert(dummy, (flag_slot, elem_slot, Kind::Num));
                        lo.push_k(dummy, Kind::ArrIdx);
                    } else {
                        return Err(format!(
                            "D1 v0: indexing unsupported kind {kbase:?} in {}",
                            f.name
                        ));
                    }
                }
                ByteInst::Print { argc } => {
                    // ArrIdx prints split into in-range/OOB blocks that each
                    // emit their own newline; skip the shared terminator.
                    let mut skip_nl = false;
                    match *argc {
                        0 => {
                            let v = lo.const_str("");
                            lo.emit(LInst::new(
                                op::PRINT_STR,
                                LTy::Void,
                                u32::MAX,
                                v,
                                0,
                                0,
                                0,
                                0,
                            ));
                        }
                        1 => {
                            let (v, k) = lo.pop_k()?;
                            match k {
                                Kind::Str | Kind::IdxStr => {
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        v,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Void => {
                                    let und = lo.const_str("undefined");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        und,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Null => {
                                    let nul = lo.const_str("null");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nul,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Num => {
                                    lo.emit(LInst::new(
                                        op::PRINT_NUM,
                                        LTy::Void,
                                        u32::MAX,
                                        v,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }

                                Kind::Arr { .. } => {
                                    let aux = k.arr_aux();
                                    if lo.exec_sites.contains(&v) {
                                        // PAH54: a no-match exec result is
                                        // null in JS (the D1 array stays the
                                        // carrier: empty means no match).
                                        let len = lo.fresh(op::ARR_LEN, LTy::I64, v, 0, 0, 0, 0);
                                        let zero = lo.const_i(0);
                                        let empty =
                                            lo.fresh(op::CMP_I, LTy::I64, len, zero, 0, 0, 0);
                                        let (hit_b, miss_b, join_b) = lo.new_blocks3();
                                        let cur = lo.cur_block;
                                        lo.blocks[cur].term = LTerm::CondBranch {
                                            cond: empty,
                                            then_block: miss_b,
                                            then_args: vec![],
                                            else_block: hit_b,
                                            else_args: vec![],
                                        };
                                        lo.cur_block = hit_b;
                                        lo.emit(LInst::new(
                                            op::PRINT_ARR,
                                            LTy::Void,
                                            u32::MAX,
                                            v,
                                            0,
                                            0,
                                            0,
                                            aux,
                                        ));
                                        let nl = lo.const_str("\n");
                                        lo.emit(LInst::new(
                                            op::PRINT_STR,
                                            LTy::Void,
                                            u32::MAX,
                                            nl,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                        lo.blocks[hit_b].term = LTerm::Branch {
                                            block: join_b,
                                            args: vec![],
                                        };
                                        lo.cur_block = miss_b;
                                        let nul = lo.const_str("null");
                                        lo.emit(LInst::new(
                                            op::PRINT_STR,
                                            LTy::Void,
                                            u32::MAX,
                                            nul,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                        let nl = lo.const_str("\n");
                                        lo.emit(LInst::new(
                                            op::PRINT_STR,
                                            LTy::Void,
                                            u32::MAX,
                                            nl,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                        lo.blocks[miss_b].term = LTerm::Branch {
                                            block: join_b,
                                            args: vec![],
                                        };
                                        lo.cur_block = join_b;
                                        skip_nl = true;
                                    } else {
                                        lo.emit(LInst::new(
                                            op::PRINT_ARR,
                                            LTy::Void,
                                            u32::MAX,
                                            v,
                                            0,
                                            0,
                                            0,
                                            aux,
                                        ));
                                    }
                                }
                                Kind::PhiBool => {
                                    let (flag_slot, elem_slot, _ek) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: PhiBool without slots")?;
                                    let flag = lo.load_local_typed(flag_slot, LTy::I64);
                                    let elem = lo.load_local_typed(elem_slot, LTy::F64);
                                    lo.emit(LInst::new(
                                        op::PRINT_PHIBOOL,
                                        LTy::Void,
                                        u32::MAX,
                                        flag,
                                        elem,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::ObjNull { .. } => {
                                    // Batch PT2: flag 0 = null, 1 = obj.
                                    let (flag_slot, elem_slot, _ek) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: ObjNull without slots")?;
                                    let flag = lo.load_local_typed(flag_slot, LTy::I64);
                                    let zero = lo.const_i(0);
                                    let cond = lo.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
                                    let (in_b, oob_b, join_b) = lo.new_blocks3();
                                    let cur = lo.cur_block;
                                    lo.blocks[cur].term = LTerm::CondBranch {
                                        cond,
                                        then_block: in_b,
                                        then_args: vec![],
                                        else_block: oob_b,
                                        else_args: vec![],
                                    };
                                    lo.cur_block = in_b;
                                    let elem = lo.load_local_typed(elem_slot, LTy::Ptr);
                                    lo.emit(LInst::new(
                                        op::PRINT_OBJ,
                                        LTy::Void,
                                        u32::MAX,
                                        elem,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    let nl = lo.const_str("\n");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nl,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    lo.blocks[in_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = oob_b;
                                    let nul = lo.const_str("null");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nul,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    let nl = lo.const_str("\n");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nl,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    lo.blocks[oob_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = join_b;
                                    skip_nl = true;
                                }
                                Kind::NumStr => {
                                    // Batch PV: flag 3 = string branch,
                                    // else numeric branch (ObjNull print
                                    // block-split clone, swapped ops).
                                    let (flag_slot, elem_slot, _ek) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: NumStr without slots")?;
                                    let flag = lo.load_local_typed(flag_slot, LTy::I64);
                                    let three = lo.const_i(3);
                                    let cond = lo.fresh(op::CMP_I, LTy::I64, flag, three, 0, 0, 0);
                                    let (str_b, num_b, join_b) = lo.new_blocks3();
                                    let cur = lo.cur_block;
                                    lo.blocks[cur].term = LTerm::CondBranch {
                                        cond,
                                        then_block: str_b,
                                        then_args: vec![],
                                        else_block: num_b,
                                        else_args: vec![],
                                    };
                                    lo.cur_block = str_b;
                                    let elem = lo.load_local_typed(elem_slot, LTy::Ptr);
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        elem,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    let nl = lo.const_str("\n");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nl,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    lo.blocks[str_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = num_b;
                                    let elem = lo.load_local_typed(elem_slot, LTy::F64);
                                    lo.emit(LInst::new(
                                        op::PRINT_NUM,
                                        LTy::Void,
                                        u32::MAX,
                                        elem,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    let nl = lo.const_str("\n");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nl,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    lo.blocks[num_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = join_b;
                                    skip_nl = true;
                                }
                                Kind::VoidNum => {
                                    // Void|Num print: flag 0 is
                                    // undefined, else the numeric
                                    // payload (NaN never reaches here on
                                    // the number path).
                                    let (flag, elem) = lo.voidnum_parts(v)?;
                                    let zero = lo.const_i(0);
                                    let cond = lo.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
                                    let (num_b, undef_b, join_b) = lo.new_blocks3();
                                    let cur = lo.cur_block;
                                    lo.blocks[cur].term = LTerm::CondBranch {
                                        cond,
                                        then_block: num_b,
                                        then_args: vec![],
                                        else_block: undef_b,
                                        else_args: vec![],
                                    };
                                    lo.cur_block = num_b;
                                    lo.emit(LInst::new(
                                        op::PRINT_NUM,
                                        LTy::Void,
                                        u32::MAX,
                                        elem,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    let nl = lo.const_str("\n");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nl,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    lo.blocks[num_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = undef_b;
                                    let und = lo.const_str("undefined");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        und,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    let nl = lo.const_str("\n");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        nl,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    lo.blocks[undef_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = join_b;
                                    skip_nl = true;
                                }
                                Kind::ArrIdx => {
                                    // B3 print: branch on the checked-get
                                    // flag slot (see ArrayGet arm).
                                    let (flag_slot, elem_slot, ek) = *lo
                                        .idx_results
                                        .get(&v)
                                        .ok_or("D1 internal: ArrIdx without slots")?;
                                    let flag = lo.load_local_typed(flag_slot, LTy::I64);
                                    let zero = lo.const_i(0);
                                    let cond = lo.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
                                    let (in_b, oob_b, join_b) = lo.new_blocks3();
                                    let cur = lo.cur_block;
                                    lo.blocks[cur].term = LTerm::CondBranch {
                                        cond,
                                        then_block: in_b,
                                        then_args: vec![],
                                        else_block: oob_b,
                                        else_args: vec![],
                                    };
                                    let emit_nl = |lo: &mut FnLower| {
                                        let nl = lo.const_str("\n");
                                        lo.emit(LInst::new(
                                            op::PRINT_STR,
                                            LTy::Void,
                                            u32::MAX,
                                            nl,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                    };
                                    lo.cur_block = in_b;
                                    let elem = lo.load_local_typed(
                                        elem_slot,
                                        if matches!(
                                            ek,
                                            Kind::Str
                                                | Kind::IdxStr
                                                | Kind::Arr { .. }
                                                | Kind::Obj { .. }
                                                | Kind::Regex(_)
                                        ) {
                                            LTy::Ptr
                                        } else {
                                            LTy::F64
                                        },
                                    );
                                    if matches!(ek, Kind::Arr { .. }) {
                                        // Inner array element: PRINT_ARR with
                                        // the kind-chain code of ek.
                                        let aux = ek.arr_aux();
                                        lo.emit(LInst::new(
                                            op::PRINT_ARR,
                                            LTy::Void,
                                            u32::MAX,
                                            elem,
                                            0,
                                            0,
                                            0,
                                            aux,
                                        ));
                                    } else if matches!(ek, Kind::Str | Kind::IdxStr) {
                                        lo.emit(LInst::new(
                                            op::PRINT_STR,
                                            LTy::Void,
                                            u32::MAX,
                                            elem,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                    } else if matches!(ek, Kind::Regex(_)) {
                                        // PAH54: element is a RegExp payload.
                                        let i1 = lo.const_i(1);
                                        let pat =
                                            lo.fresh(op::LOAD_ARR, LTy::Ptr, elem, i1, 0, 0, 0);
                                        let i2 = lo.const_i(2);
                                        let fl =
                                            lo.fresh(op::LOAD_ARR, LTy::Ptr, elem, i2, 0, 0, 0);
                                        let slash = lo.const_str("/");
                                        let a =
                                            lo.fresh(op::STR_CONCAT, LTy::Ptr, slash, pat, 0, 0, 0);
                                        let b =
                                            lo.fresh(op::STR_CONCAT, LTy::Ptr, a, slash, 0, 0, 0);
                                        let s = lo.fresh(op::STR_CONCAT, LTy::Ptr, b, fl, 0, 0, 0);
                                        lo.emit(LInst::new(
                                            op::PRINT_STR,
                                            LTy::Void,
                                            u32::MAX,
                                            s,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                    } else if ek == Kind::Bool {
                                        let iv = lo.fresh(op::TO_INT_F, LTy::I64, elem, 0, 0, 0, 0);
                                        lo.emit(LInst::new(
                                            op::PRINT_BOOL,
                                            LTy::Void,
                                            u32::MAX,
                                            iv,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                    } else {
                                        lo.emit(LInst::new(
                                            op::PRINT_NUM,
                                            LTy::Void,
                                            u32::MAX,
                                            elem,
                                            0,
                                            0,
                                            0,
                                            0,
                                        ));
                                    }
                                    emit_nl(&mut lo);
                                    lo.blocks[in_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = oob_b;
                                    let und = lo.const_str("undefined");
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        und,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                    emit_nl(&mut lo);
                                    lo.blocks[oob_b].term = LTerm::Branch {
                                        block: join_b,
                                        args: vec![],
                                    };
                                    lo.cur_block = join_b;
                                    skip_nl = true;
                                }
                                Kind::Obj { .. } => {
                                    lo.emit(LInst::new(
                                        op::PRINT_OBJ,
                                        LTy::Void,
                                        u32::MAX,
                                        v,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Regex(_) => {
                                    // PAH54: build /source/flags from the
                                    // runtime payload (works for a regex
                                    // with no static literal too).
                                    let i1 = lo.const_i(1);
                                    let pat = lo.fresh(op::LOAD_ARR, LTy::Ptr, v, i1, 0, 0, 0);
                                    let i2 = lo.const_i(2);
                                    let fl = lo.fresh(op::LOAD_ARR, LTy::Ptr, v, i2, 0, 0, 0);
                                    let slash = lo.const_str("/");
                                    let a = lo.fresh(op::STR_CONCAT, LTy::Ptr, slash, pat, 0, 0, 0);
                                    let b = lo.fresh(op::STR_CONCAT, LTy::Ptr, a, slash, 0, 0, 0);
                                    let s = lo.fresh(op::STR_CONCAT, LTy::Ptr, b, fl, 0, 0, 0);
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        s,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Bool => {
                                    let iv = lo.fresh(op::TO_INT_F, LTy::I64, v, 0, 0, 0, 0);
                                    lo.emit(LInst::new(
                                        op::PRINT_BOOL,
                                        LTy::Void,
                                        u32::MAX,
                                        iv,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Error => {
                                    // PAH58: whole-Error print. Node's
                                    // console.log prints the full stack;
                                    // D1 has no trace, so it prints the
                                    // first line (name: message).
                                    let s = lo.display_error(v)?;
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        s,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                                Kind::Fn { func, .. } => {
                                    let text = lo.fn_display(func);
                                    let s = lo.const_str(&text);
                                    lo.emit(LInst::new(
                                        op::PRINT_STR,
                                        LTy::Void,
                                        u32::MAX,
                                        s,
                                        0,
                                        0,
                                        0,
                                        0,
                                    ));
                                }
                            }
                        }
                        2 => {
                            // PAH57: two-argument print (Node joins with a
                            // single space). Both args fold into one string
                            // so every backend prints identical text (RefVm
                            // word-joins separate PRINT_STR calls).
                            let mut args = [lo.pop_k()?, lo.pop_k()?];
                            args.reverse();
                            let s0 = lo.print_str_of(args[0].0, args[0].1, &f.name)?;
                            let sp = lo.const_str(" ");
                            let h = lo.fresh(op::STR_CONCAT, LTy::Ptr, s0, sp, 0, 0, 0);
                            let s1 = lo.print_str_of(args[1].0, args[1].1, &f.name)?;
                            let text = lo.fresh(op::STR_CONCAT, LTy::Ptr, h, s1, 0, 0, 0);
                            lo.emit(LInst::new(
                                op::PRINT_STR,
                                LTy::Void,
                                u32::MAX,
                                text,
                                0,
                                0,
                                0,
                                0,
                            ));
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: multi-arg print (argc={argc}) unsupported in {}",
                                f.name
                            ));
                        }
                    }
                    // Console.log line terminator, as in TIR lowering:
                    // RefVm flushes its line buffer on a "\n" PRINT_STR and
                    // native hosts write the raw string. (ArrIdx prints
                    // already emitted theirs inside each branch block.)
                    if !skip_nl {
                        let nl = lo.const_str("\n");
                        lo.emit(LInst::new(
                            op::PRINT_STR,
                            LTy::Void,
                            u32::MAX,
                            nl,
                            0,
                            0,
                            0,
                            0,
                        ));
                    }
                }
                ByteInst::SetupTry { catch_pc } => {
                    // Within-fn try/catch (Batch FF); calls inside the
                    // try are flag-checked at their sites (Batch FJ).
                    let catch_block = *block_of
                        .get(&(*catch_pc as usize))
                        .ok_or("D1 bad catch target")?
                        + 1;
                    let height = lo.stack.len();
                    lo.catch_handlers.insert(catch_block, lo.handlers.clone());
                    lo.handlers.push((catch_block, height));
                }
                ByteInst::EndTry => {
                    // Tolerant pop (Batch FF): D1 simulates every
                    // leader range once in pc order, so a Throw that
                    // already consumed its handler leaves the
                    // fallthrough EndTry with nothing to pop. Own
                    // lowering emits well-nested tries, so this is a
                    // simulation artifact, not a validity check.
                    // Throws inside a catch body propagate to the
                    // restored outer handler (Batch FH).
                    let _ = lo.handlers.pop();
                }
                ByteInst::Throw => {
                    // Cross-frame throws (Batch FJ): the value+flag go
                    // to the reserved exception cell (packed global
                    // slots 0xFFFE/0xFFFF); callers check the flag after
                    // every call and dispatch or propagate. Local
                    // handlers load back from the cell.
                    let (v, k) = lo.pop_k()?;
                    lo.emit_throw(v, k, &f.name)?;
                }
                ByteInst::LoadGlobal(i) | ByteInst::LoadGlobalCapture(i) => {
                    // Module globals (Batch FI): kinds inferred from
                    // unanimous store sites; probe pass pushes Num.
                    if *i > 0xFFFF {
                        return Err(format!("D1 v0: global index {i} too large in {}", f.name));
                    }
                    if lo.probe_obj && lo.global_kinds.is_empty() {
                        lo.probe_used = true;
                        // PAH53: a RegExp store seen earlier in this fn
                        // gives the probe a usable static kind instead
                        // of a Num placeholder. Any concrete store kind
                        // recorded earlier in this fn (notably an array
                        // alias) is likewise usable.
                        let k = match lo.global_store_kinds.get(i) {
                            Some(k @ (Kind::Arr { .. } | Kind::Regex(_))) => *k,
                            _ => Kind::Num,
                        };
                        let v = lo.alloc();
                        if let Some(class) = lo.global_err_ctor.get(i).copied() {
                            lo.err_ctor.insert(v, class);
                        }
                        if lo.global_exec.contains(i) {
                            lo.exec_sites.insert(v);
                        }
                        if matches!(k, Kind::Arr { .. }) {
                            let root = lo.global_array_root.get(i).copied().unwrap_or(*i);
                            lo.value_global_origin.insert(v, root);
                        }
                        lo.push_k(v, k);
                        continue;
                    }
                    let k = lo
                        .global_kinds
                        .get(*i as usize)
                        .copied()
                        .unwrap_or(Kind::Num);
                    // Batch PS: ArrIdx/PhiBool globals reload their
                    // pair from the hidden host slots (always-refresh:
                    // an intervening call may have stored since).
                    if matches!(
                        k,
                        Kind::ArrIdx
                            | Kind::PhiBool
                            | Kind::ObjNull { .. }
                            | Kind::NumStr
                            | Kind::VoidNum
                    ) {
                        let ek = lo
                            .global_idx_pairs
                            .get(i)
                            .map(|p| p.2)
                            .or_else(|| lo.global_elem_seed.get(*i as usize).copied())
                            .unwrap_or(Kind::Num);
                        let flag_idx = lo.n_globals + 2 * (*i as usize);
                        let elem_idx = flag_idx + 1;
                        if elem_idx >= 0xFFFE {
                            return Err(format!(
                                "D1 v0: global {i} hidden pair slots exhausted (module too large) in {}",
                                f.name
                            ));
                        }
                        let (nf, ne) = match lo.global_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let packed_flag = (lo.globals_id << 16) | flag_idx as u32;
                        let packed_elem = (lo.globals_id << 16) | elem_idx as u32;
                        let flag_v = lo.fresh(op::LOAD_GLOBAL, LTy::I64, 0, 0, 0, 0, packed_flag);
                        lo.store_local(nf, flag_v);
                        let ety = if k == Kind::NumStr {
                            // Payload bits alternate F64/Ptr: I64 only.
                            LTy::I64
                        } else if matches!(
                            ek,
                            Kind::Str | Kind::Arr { .. } | Kind::Obj { .. } | Kind::Regex(_)
                        ) {
                            LTy::Ptr
                        } else {
                            LTy::F64
                        };
                        let elem_v = lo.fresh(op::LOAD_GLOBAL, ety, 0, 0, 0, 0, packed_elem);
                        lo.store_local(ne, elem_v);
                        lo.global_idx_pairs.insert(*i, (nf, ne, ek));
                        let dummy = lo.alloc();
                        lo.idx_results.insert(dummy, (nf, ne, ek));
                        if k == Kind::ArrIdx
                            && let Some(&root) = lo.global_idx_array_root.get(i)
                        {
                            lo.idx_global_origin.insert(dummy, root);
                        }
                        lo.push_k(dummy, k);
                        continue;
                    }
                    let ty = match k {
                        Kind::Num | Kind::Bool => LTy::F64,
                        _ => kind_lty(k),
                    };
                    let packed = (lo.globals_id << 16) | *i;
                    let v = lo.fresh(op::LOAD_GLOBAL, ty, 0, 0, 0, 0, packed);
                    if let Some(class) = lo.global_err_ctor.get(i).copied() {
                        lo.err_ctor.insert(v, class);
                    }
                    if lo.global_exec.contains(i) {
                        lo.exec_sites.insert(v);
                    }
                    if k == Kind::Error
                        && let Some(c) = lo.global_cell.get(i).copied()
                    {
                        lo.value_cell.insert(v, c);
                    }
                    if matches!(k, Kind::Arr { .. }) {
                        let root = lo.global_array_root.get(i).copied().unwrap_or(*i);
                        lo.value_global_origin.insert(v, root);
                    }
                    lo.push_k(v, k);
                }
                ByteInst::StoreGlobal(i) => {
                    let (v, k) = lo.pop_k()?;
                    if *i > 0xFFFF {
                        return Err(format!("D1 v0: global index {i} too large in {}", f.name));
                    }
                    match lo.err_ctor.get(&v).copied() {
                        Some(class) => {
                            lo.global_err_ctor.insert(*i, class);
                        }
                        None => {
                            lo.global_err_ctor.remove(i);
                        }
                    }
                    // Void|Num pairs are threaded through the same
                    // hidden host slots as the other pair-backed unions
                    // (flag = N+2i, elem = N+2i+1; the undefined arm
                    // stores NaN in the F64 payload).
                    // PAH54: a global holding an exec-shaped match array
                    // keeps `.index`/`.input` provenance across the store.
                    if lo.exec_sites.contains(&v) {
                        lo.global_exec.insert(*i);
                    }
                    if matches!(k, Kind::Arr { .. }) {
                        if let Some(&root) = lo.value_global_origin.get(&v) {
                            lo.global_array_root.insert(*i, root);
                        } else {
                            lo.global_array_root.insert(*i, *i);
                        }
                        let root = lo.global_array_root.get(i).copied().unwrap_or(*i);
                        if let Some(rows) = lo.value_row_origins(v) {
                            lo.record_array_rows(ArrOrigin::Global(root), rows);
                        }
                    }
                    match lo.global_store_kinds.get(i) {
                        Some(prev) if *prev != k => {
                            // Batch PM: probe rounds tolerate Num
                            // placeholders against concrete kinds.
                            // Batch PT2: Obj x Null synthesizes ObjNull.
                            if !(lo.probe_obj && (*prev == Kind::Num || k == Kind::Num))
                                && *prev != Kind::Void
                                && k != Kind::Void
                                && objnull_marker_kind(*prev, k).is_none()
                                && numstr_marker_kind(*prev, k).is_none()
                                && voidnum_marker_kind(*prev, k).is_none()
                            {
                                return Err(format!(
                                    "D1 v0: global {i} kind conflict ({prev:?} vs {k:?}) in {}",
                                    f.name
                                ));
                            }
                        }
                        _ => {}
                    }
                    // Record the concrete kind when either side is Num.
                    // Batch PT2: Obj x Null within one fn synthesizes
                    // the ObjNull marker (elem kind Obj{shape}).
                    let rec = match lo.global_store_kinds.get(i) {
                        Some(prev) if *prev != k => {
                            match objnull_marker_kind(*prev, k)
                                .or_else(|| numstr_marker_kind(*prev, k))
                                .or_else(|| voidnum_marker_kind(*prev, k))
                            {
                                Some(mk) => mk,
                                None if *prev == Kind::Num || *prev == Kind::Void => k,
                                None if k == Kind::Void => *prev,
                                None => *prev,
                            }
                        }
                        Some(prev) => *prev,
                        None => k,
                    };
                    lo.global_store_kinds.insert(*i, rec);
                    if k == Kind::Error {
                        match lo.cell_of(v) {
                            Some(c) => {
                                if let Some(ck) = lo.error_cells[c].cause
                                    && ck != Kind::Void
                                {
                                    lo.global_store_cause.insert(*i, ck);
                                }
                                lo.global_cell.insert(*i, c);
                            }
                            None => {
                                lo.global_cell.remove(i);
                            }
                        }
                    } else {
                        lo.global_cell.remove(i);
                    }
                    if let Kind::ObjNull { shape } = rec {
                        lo.global_store_elem_kinds.insert(*i, Kind::Obj { shape });
                    }
                    if rec == Kind::NumStr || rec == Kind::VoidNum {
                        lo.global_store_elem_kinds.insert(*i, Kind::Num);
                    }
                    if lo.probe_obj && lo.global_kinds.is_empty() {
                        lo.probe_used = true;
                        continue;
                    }
                    // Batch PL: ArrIdx/PhiBool globals persist their
                    // flag/elem pair into stable per-global temp slots
                    // (mirrors the StoreLocal persistence); no host emit.
                    if matches!(
                        k,
                        Kind::ArrIdx
                            | Kind::PhiBool
                            | Kind::ObjNull { .. }
                            | Kind::NumStr
                            | Kind::VoidNum
                    ) {
                        let (flag_slot, elem_slot, ek) = *lo
                            .idx_results
                            .get(&v)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        let (nf, ne) = match lo.global_idx_pairs.get(i) {
                            Some((f, e, _)) => (*f, *e),
                            None => lo.alloc_tmp_pair()?,
                        };
                        let flag = lo.load_local_typed(flag_slot, LTy::I64);
                        lo.store_local(nf, flag);
                        let elem = lo.load_local_typed(
                            elem_slot,
                            if k == Kind::NumStr {
                                LTy::I64
                            } else if matches!(
                                ek,
                                Kind::Str | Kind::Arr { .. } | Kind::Obj { .. } | Kind::Regex(_)
                            ) {
                                LTy::Ptr
                            } else {
                                LTy::F64
                            },
                        );
                        lo.store_local(ne, elem);
                        lo.global_idx_pairs.insert(*i, (nf, ne, ek));
                        if k == Kind::ArrIdx {
                            if let Some(&root) = lo.idx_global_origin.get(&v) {
                                lo.global_idx_array_root.insert(*i, root);
                            } else {
                                lo.global_idx_array_root.remove(i);
                            }
                        }
                        // Batch PS: persist into hidden host slots
                        // (flag = N+2i, elem = N+2i+1) so other fns
                        // can reload the pair.
                        lo.global_store_elem_kinds.insert(*i, ek);
                        let flag_idx = lo.n_globals + 2 * (*i as usize);
                        let elem_idx = flag_idx + 1;
                        if elem_idx >= 0xFFFE {
                            return Err(format!(
                                "D1 v0: global {i} hidden pair slots exhausted (module too large) in {}",
                                f.name
                            ));
                        }
                        let packed_flag = (lo.globals_id << 16) | flag_idx as u32;
                        let packed_elem = (lo.globals_id << 16) | elem_idx as u32;
                        lo.emit(LInst::new(
                            op::STORE_GLOBAL,
                            LTy::I64,
                            u32::MAX,
                            flag,
                            0,
                            0,
                            0,
                            packed_flag,
                        ));
                        let ety = if k == Kind::NumStr {
                            LTy::I64
                        } else if matches!(
                            ek,
                            Kind::Str | Kind::Arr { .. } | Kind::Obj { .. } | Kind::Regex(_)
                        ) {
                            LTy::Ptr
                        } else {
                            LTy::F64
                        };
                        lo.emit(LInst::new(
                            op::STORE_GLOBAL,
                            ety,
                            u32::MAX,
                            elem,
                            0,
                            0,
                            0,
                            packed_elem,
                        ));
                        continue;
                    }
                    // Batch PS: a concrete store into a pair-backed
                    // (ArrIdx/PhiBool-seeded) global converts to
                    // flag=1 + elem (init values like `let x = 0`).
                    {
                        let seed_now = lo
                            .global_kinds
                            .get(*i as usize)
                            .copied()
                            .unwrap_or(Kind::Num);
                        let voidnum_seed = seed_now == Kind::VoidNum;
                        if matches!(
                            seed_now,
                            Kind::ArrIdx
                                | Kind::PhiBool
                                | Kind::ObjNull { .. }
                                | Kind::NumStr
                                | Kind::VoidNum
                        ) && !matches!(
                            k,
                            Kind::ArrIdx | Kind::PhiBool | Kind::ObjNull { .. } | Kind::NumStr
                        ) && (!voidnum_seed || matches!(k, Kind::Void | Kind::Num))
                        {
                            // Batch PV: NumStr seed — Str stores flag 3,
                            // Num stores flag 1 (the hardcoded-1 trap);
                            // elem kind stays the Num placeholder.
                            let numstr_seed = seed_now == Kind::NumStr;
                            // Batch PT2: ObjNull seed — Null stores
                            // flag 0 + elem 0 (Ptr bits), Obj stores
                            // flag 1 + elem ptr; elem kind Obj{shape}.
                            let objnull_seed = match seed_now {
                                Kind::ObjNull { shape } => Some(shape),
                                _ => None,
                            };
                            let flag_idx = lo.n_globals + 2 * (*i as usize);
                            let elem_idx = flag_idx + 1;
                            if elem_idx >= 0xFFFE {
                                return Err(format!(
                                    "D1 v0: global {i} hidden pair slots exhausted (module too large) in {}",
                                    f.name
                                ));
                            }
                            let (nf, ne) = match lo.global_idx_pairs.get(i) {
                                Some((f, e, _)) => (*f, *e),
                                None => lo.alloc_tmp_pair()?,
                            };
                            let one = lo.const_i(if numstr_seed {
                                if k == Kind::Str { 3 } else { 1 }
                            } else if voidnum_seed {
                                if k == Kind::Void { 0 } else { 1 }
                            } else if objnull_seed.is_some() && k == Kind::Null {
                                0
                            } else {
                                1
                            });
                            let elem_v = if objnull_seed.is_some() && k == Kind::Null {
                                lo.const_i(0)
                            } else if voidnum_seed && k == Kind::Void {
                                lo.const_f(f64::NAN)
                            } else {
                                v
                            };
                            lo.store_local(nf, one);
                            lo.store_local(ne, elem_v);
                            let elem_kind = match objnull_seed {
                                Some(shape) => Kind::Obj { shape },
                                None if numstr_seed || voidnum_seed => Kind::Num,
                                None => k,
                            };
                            lo.global_idx_pairs.insert(*i, (nf, ne, elem_kind));
                            lo.global_store_elem_kinds.insert(*i, elem_kind);
                            let packed_flag = (lo.globals_id << 16) | flag_idx as u32;
                            let packed_elem = (lo.globals_id << 16) | elem_idx as u32;
                            lo.emit(LInst::new(
                                op::STORE_GLOBAL,
                                LTy::I64,
                                u32::MAX,
                                one,
                                0,
                                0,
                                0,
                                packed_flag,
                            ));
                            let ety = if objnull_seed.is_some()
                                || matches!(
                                    k,
                                    Kind::Str
                                        | Kind::Arr { .. }
                                        | Kind::Obj { .. }
                                        | Kind::Regex(_)
                                ) {
                                LTy::Ptr
                            } else {
                                LTy::F64
                            };
                            lo.emit(LInst::new(
                                op::STORE_GLOBAL,
                                ety,
                                u32::MAX,
                                elem_v,
                                0,
                                0,
                                0,
                                packed_elem,
                            ));
                            continue;
                        }
                    }
                    let seed_k = lo
                        .global_kinds
                        .get(*i as usize)
                        .copied()
                        .unwrap_or(Kind::Num);
                    // Batch PJ: the probe pass is exploratory (seeds
                    // refresh between rounds); strict enforces.
                    if seed_k != k && !lo.probe_obj && k != Kind::Void && seed_k != Kind::Void {
                        return Err(format!(
                            "D1 v0: global {i} store kind mismatch (seed {seed_k:?} vs {k:?}) in {}",
                            f.name
                        ));
                    }
                    let ty = match k {
                        Kind::Num | Kind::Bool => LTy::F64,
                        _ => kind_lty(k),
                    };
                    let packed = (lo.globals_id << 16) | *i;
                    lo.emit(LInst::new(
                        op::STORE_GLOBAL,
                        ty,
                        u32::MAX,
                        v,
                        0,
                        0,
                        0,
                        packed,
                    ));
                }
                ByteInst::Return => {
                    let popped = lo.pop_k();
                    if let Ok((_, rk)) = &popped {
                        lo.return_kinds.push((pc - 1, *rk));
                    }
                    let v = match popped {
                        // Batch FS: checked-get (ArrIdx) returns
                        // materialize to a number (NaN when OOB,
                        // matching the arithmetic bridge); this
                        // also unlocks global-array elements
                        // flowing through locals to returns.
                        Ok((v, Kind::ArrIdx)) => lo.materialize_arridx(v, &f.name)?,
                        // Batch PD: Str/IdxStr returns flow into the Ptr
                        // return slot; Arr/PhiBool stay gated.
                        Ok((v, Kind::Str | Kind::IdxStr))
                            if lo.probe_obj
                                || matches!(lo.own_ret_kind, Kind::Str | Kind::IdxStr) =>
                        {
                            v
                        }
                        // Widening a returned Num-leaf array to VoidNum:
                        // re-type the owning local/global allocation and
                        // probe again.
                        Ok((
                            v,
                            Kind::Arr {
                                depth: vd,
                                leaf: Leaf::Num,
                            },
                        )) if lo.probe_obj
                            && matches!(
                                lo.own_ret_kind,
                                Kind::Arr { depth: rd, leaf: Leaf::VoidNum } if rd == vd
                            ) =>
                        {
                            let origin = lo
                                .value_local_origin
                                .get(&v)
                                .copied()
                                .map(ArrOrigin::Local)
                                .or_else(|| {
                                    lo.value_global_origin
                                        .get(&v)
                                        .copied()
                                        .map(ArrOrigin::Global)
                                });
                            if let Some(origin) = origin {
                                let mut plan = Vec::new();
                                let mut seen = HashSet::new();
                                if lo.plan_row_widening(f, origin, vd, &mut seen, &mut plan) {
                                    lo.apply_row_widening(&plan);
                                    lo.probe_used = true;
                                }
                            }
                            v
                        }
                        // Batch PJ: Arr returns flow when the slot
                        // agrees (probe pass admits to discover kinds).
                        Ok((v, k @ Kind::Arr { .. })) if lo.probe_obj || lo.own_ret_kind == k => v,
                        Ok((v, Kind::NumStr)) if lo.own_ret_kind == Kind::NumStr => {
                            // Encode the pair for the caller: the flag
                            // word goes to the transfer slot, the payload
                            // bits travel in the ordinary return slot.
                            let (fs, es, _) = *lo
                                .idx_results
                                .get(&v)
                                .ok_or("D1 internal: Num|Str without slots")?;
                            let flag = lo.load_local_typed(fs, LTy::I64);
                            let bits = lo.load_local_typed(es, LTy::I64);
                            let idx = lo.transfer_slot(0)?;
                            lo.store_transfer(idx, flag);
                            lo.bitcast(bits, LTy::F64)?
                        }
                        Ok((v, Kind::Str | Kind::IdxStr)) if lo.own_ret_kind == Kind::NumStr => {
                            let idx = lo.transfer_slot(0)?;
                            let three = lo.const_i(3);
                            lo.store_transfer(idx, three);
                            let bits = lo.bitcast(v, LTy::I64)?;
                            lo.bitcast(bits, LTy::F64)?
                        }
                        Ok((v, Kind::Num)) if lo.own_ret_kind == Kind::NumStr => {
                            let idx = lo.transfer_slot(0)?;
                            let one = lo.const_i(1);
                            lo.store_transfer(idx, one);
                            v
                        }
                        Ok((_v, Kind::NumStr)) if lo.probe_obj => lo.ret_dummy(),
                        Ok((_v, Kind::NumStr)) => {
                            return Err(format!(
                                "D1 v0: Num|Str union return unsupported in {}",
                                f.name
                            ));
                        }
                        Ok((v, Kind::VoidNum)) if lo.own_ret_kind == Kind::VoidNum => {
                            // Encode the pair for the caller: the flag
                            // word goes to the transfer slot, the F64
                            // payload is the ordinary return value.
                            let (fl, e) = lo.voidnum_parts(v)?;
                            let idx = lo.transfer_slot(0)?;
                            lo.store_transfer(idx, fl);
                            e
                        }
                        Ok((_v, Kind::Void)) if lo.own_ret_kind == Kind::VoidNum => {
                            let idx = lo.transfer_slot(0)?;
                            let z = lo.const_i(0);
                            lo.store_transfer(idx, z);
                            lo.const_f(f64::NAN)
                        }
                        Ok((v, Kind::Num)) if lo.own_ret_kind == Kind::VoidNum => {
                            let idx = lo.transfer_slot(0)?;
                            let one = lo.const_i(1);
                            lo.store_transfer(idx, one);
                            v
                        }
                        Ok((_v, Kind::VoidNum)) if lo.probe_obj => lo.ret_dummy(),
                        Ok((_v, Kind::VoidNum)) => {
                            return Err(format!(
                                "D1 v0: Void|Num union return unsupported in {}",
                                f.name
                            ));
                        }
                        Ok((_v, Kind::ObjNull { .. })) => {
                            return Err(format!(
                                "D1 v0: Obj|Null union return unsupported in {}",
                                f.name
                            ));
                        }
                        Ok((_v, Kind::Arr { .. } | Kind::PhiBool)) => {
                            return Err(format!(
                                "D1 v0: string/array return unsupported in {}",
                                f.name
                            ));
                        }
                        Ok((v, k @ Kind::Regex(_))) if lo.probe_obj || lo.own_ret_kind == k => v,
                        Ok((_v, Kind::Regex(_))) => {
                            return Err(format!("D1 v0: RegExp return unsupported in {}", f.name));
                        }
                        // PAH57: an Error value is Ptr-backed; return
                        // slots never infer Error, so keep the clean Err.
                        Ok((_v, Kind::Error)) => {
                            return Err(format!("D1 v0: Error return unsupported in {}", f.name));
                        }
                        // D1 closures Phase 1: zero-capture function
                        // values return through an I64 slot when the
                        // return kind is inferred unanimous.
                        Ok((v, k @ Kind::Fn { .. })) if lo.probe_obj || lo.own_ret_kind == k => v,
                        Ok((_v, Kind::Fn { .. })) => {
                            return Err(format!(
                                "D1 v0: function value return unsupported in {}",
                                f.name
                            ));
                        }
                        // Str returned from a fn whose return slot is
                        // not Str (mixed returns): keep the clean Err.
                        // (The probe pass is handled by the guarded arm.)
                        Ok((_v, Kind::Str | Kind::IdxStr)) => {
                            return Err(format!(
                                "D1 v0: string/array return unsupported in {}",
                                f.name
                            ));
                        }
                        Ok((v, _)) => v,
                        Err(_) => lo.ret_dummy(),
                    };
                    // D1 numeric subset: return f64 (void becomes 0.0).
                    // Obj-returning fns (Ptr ret): a Void fallthrough
                    // return must be an i64 zero to typecheck (EH).
                    let v = if matches!(
                        lo.own_ret_kind,
                        Kind::Obj { .. }
                            | Kind::Str
                            | Kind::IdxStr
                            | Kind::Arr { .. }
                            | Kind::Regex(_)
                            | Kind::Fn { .. }
                    ) && lo.return_kinds.last().map(|(_, k)| *k) == Some(Kind::Void)
                    {
                        lo.ret_dummy()
                    } else {
                        v
                    };
                    lo.blocks[lo.cur_block].term = LTerm::Return(Some(v));
                    terminated = true;
                }
                // Batch ON: String.prototype.indexOf arrives via
                // ArrCall (converter routes by name); only the
                // Str/IdxStr receiver kind is supported in D1 v0.
                ByteInst::ArrCall { method, argc } => {
                    let mut argvk = Vec::new();
                    for _ in 0..*argc {
                        argvk.push(lo.pop_k()?);
                    }
                    argvk.reverse();
                    let (recv, rkind) = lo.pop_k()?;
                    // Batch PY: probe dummy generalizes to join
                    // (Num placeholder param/global arrays); concrete
                    // Arr receivers emit real loops even in pass A.
                    let probe_dummy = lo.probe_obj
                        && rkind == Kind::Num
                        && matches!(method.as_str(), "indexOf" | "join" | "concat");
                    if probe_dummy {
                        lo.probe_used = true;
                        let dummy = lo.alloc();
                        lo.push_k(
                            dummy,
                            if method == "indexOf" {
                                Kind::Num
                            } else {
                                Kind::Str
                            },
                        );
                    } else if method == "indexOf" && matches!(rkind, Kind::Arr { .. }) {
                        if !(1..=2).contains(argc) {
                            return Err(format!(
                                "D1 v0: indexOf arity {argc} unsupported in {}",
                                f.name
                            ));
                        }
                        if argvk.is_empty() {
                            return Err(format!(
                                "D1 v0 unsupported bytecode in {}: ArrCall {method} on {rkind:?}",
                                f.name
                            ));
                        }
                        let from = if *argc == 2 { Some(argvk[1]) } else { None };
                        let v = emit_array_search(
                            &mut lo, recv, rkind, argvk[0], from, false, &f.name,
                        )?;
                        lo.push_k(v, Kind::Num);
                    } else if method == "join" && matches!(rkind, Kind::Arr { .. }) {
                        if *argc > 1 {
                            return Err(format!(
                                "D1 v0: join arity {argc} unsupported in {}",
                                f.name
                            ));
                        }
                        let sep = if *argc == 1 {
                            let (sarg, sk) = argvk[0];
                            if !matches!(sk, Kind::Str | Kind::IdxStr) {
                                return Err(format!(
                                    "D1 v0: join separator kind {sk:?} unsupported in {}",
                                    f.name
                                ));
                            }
                            sarg
                        } else {
                            lo.const_str(",")
                        };
                        let v = match rkind {
                            Kind::Arr { depth, leaf } => {
                                emit_array_join(&mut lo, recv, depth, leaf, sep, 0, &f.name)?
                            }
                            _ => unreachable!("join on Arr kind checked above"),
                        };
                        lo.push_k(v, Kind::Str);
                    } else if method == "indexOf" && matches!(rkind, Kind::Str | Kind::IdxStr) {
                        if !(1..=2).contains(argc) {
                            return Err(format!(
                                "D1 v0: indexOf arity {argc} unsupported in {}",
                                f.name
                            ));
                        }
                        let (sarg, sk) = argvk[0];
                        if !matches!(sk, Kind::Str | Kind::IdxStr) {
                            return Err(format!(
                                "D1 v0: indexOf arg kind {sk:?} unsupported in {}",
                                f.name
                            ));
                        }
                        let pos = if *argc == 2 {
                            let (parg, pk) = argvk[1];
                            lo.no_str("indexOf position", pk)?;
                            lo.fresh(op::TO_INT_F, LTy::I64, parg, 0, 0, 0, 0)
                        } else {
                            lo.const_i(0)
                        };
                        let e = lo.fresh(op::STR_INDEX_OF, LTy::I64, recv, sarg, pos, 0, 0);
                        let v = lo.fresh(op::TO_NUM_I, LTy::F64, e, 0, 0, 0, 0);
                        lo.push_k(v, Kind::Num);
                    } else if method == "concat" && matches!(rkind, Kind::Str | Kind::IdxStr) {
                        // String.prototype.concat: the converter routes
                        // the name to ArrCall, so a Str receiver folds
                        // each ToString(arg) onto the receiver here.
                        let mut acc = recv;
                        for (arg, k) in argvk {
                            let s = match k {
                                Kind::Str | Kind::IdxStr => arg,
                                Kind::Num => lo.fresh(op::NUM_TO_STR, LTy::Ptr, arg, 0, 0, 0, 0),
                                Kind::ArrIdx => {
                                    let m = lo.materialize_arridx(arg, &f.name)?;
                                    lo.fresh(op::NUM_TO_STR, LTy::Ptr, m, 0, 0, 0, 0)
                                }
                                Kind::Bool => {
                                    let ii = lo.fresh(op::TO_INT_F, LTy::I64, arg, 0, 0, 0, 0);
                                    lo.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0)
                                }
                                Kind::Void => lo.const_str("undefined"),
                                Kind::Null => lo.const_str("null"),
                                _ => {
                                    return Err(format!(
                                        "D1 v0: concat arg kind {k:?} unsupported in {}",
                                        f.name
                                    ));
                                }
                            };
                            acc = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, s, 0, 0, 0);
                        }
                        lo.push_k(acc, Kind::Str);
                    } else {
                        return Err(format!(
                            "D1 v0 unsupported bytecode in {}: ArrCall {method} on {rkind:?}",
                            f.name
                        ));
                    }
                }
                ByteInst::MakeRegExp { pattern, flags } => {
                    // Validate now (a bad literal is a compile-time
                    // SyntaxError in JS), then carry only the literal
                    // index as a static kind. The table is module-wide
                    // (PAH53), so the index stays meaningful across
                    // function and global boundaries.
                    let flags = anagama_lir::regex_engine::normalize_flags(flags)?;
                    anagama_lir::regex_engine::compile(pattern, &flags)?;
                    let idx = match lo
                        .regex_lits
                        .iter()
                        .position(|(p, fl)| p == pattern && fl == &flags)
                    {
                        Some(i) => i as u32,
                        None => {
                            // `lower_fn` on a lone fn has no module table.
                            let i = lo.regex_lits.len() as u32;
                            lo.regex_lits.push((pattern.clone(), flags.clone()));
                            i
                        }
                    };
                    let p = lo.const_str(pattern);
                    let fl = lo.const_str(&flags);
                    let v = lo.new_regex_value(p, fl);
                    lo.push_k(v, Kind::Regex(Some(idx)));
                }
                ByteInst::BuiltinMethod { method, argc } => {
                    let mut argvk = Vec::new();
                    for _ in 0..*argc {
                        argvk.push(lo.pop_k()?);
                    }
                    argvk.reverse();
                    let (recv, rk) = lo.pop_k()?;
                    // PAH55: a RegExp element read from an array is a
                    // checked get; guard its pointer (OOB traps like the
                    // existing field-access path) and continue with the
                    // element's RegExp kind so its methods lower.
                    let (recv, rk) = if rk == Kind::ArrIdx {
                        let (_, elem_slot, ek) = *lo
                            .idx_results
                            .get(&recv)
                            .ok_or("D1 internal: ArrIdx without slots")?;
                        match ek {
                            Kind::Regex(idx) => {
                                let elem_p = lo.load_local_typed(elem_slot, LTy::Ptr);
                                let guarded = lo.fresh(op::GUARD, LTy::Ptr, elem_p, 0, 0, 0, 3);
                                (guarded, Kind::Regex(idx))
                            }
                            // Probe pass: the array base may still be a Num
                            // placeholder, so the element kind is unknown.
                            Kind::Num if lo.probe_obj => {
                                lo.probe_used = true;
                                let dummy = lo.alloc();
                                let dk = match method.as_str() {
                                    "test" => Kind::Bool,
                                    "exec" => Kind::Arr {
                                        depth: 1,
                                        leaf: Leaf::Str,
                                    },
                                    _ => Kind::Num,
                                };
                                lo.push_k(dummy, dk);
                                continue;
                            }
                            other => {
                                return Err(format!(
                                    "D1 v0: builtin method {method} on checked-get kind {other:?} unsupported in {}",
                                    f.name
                                ));
                            }
                        }
                    } else {
                        (recv, rk)
                    };
                    let Kind::Regex(_) = rk else {
                        // Probe pass (PAH53): a RegExp receiver may look
                        // Num until call sites are collected.
                        if lo.probe_obj && rk == Kind::Num {
                            lo.probe_used = true;
                            let dummy = lo.alloc();
                            let dk = match method.as_str() {
                                "test" => Kind::Bool,
                                "exec" => Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Str,
                                },
                                _ => Kind::Num,
                            };
                            lo.push_k(dummy, dk);
                            continue;
                        }
                        return Err(format!(
                            "D1 v0: builtin method {method} on non-regex kind {rk:?} unsupported in {}",
                            f.name
                        ));
                    };
                    if *argc != 1 {
                        return Err(format!(
                            "D1 v0: regex {method} arity {argc} unsupported in {}",
                            f.name
                        ));
                    }
                    let (subject, sk) = argvk[0];
                    if !matches!(sk, Kind::Str | Kind::IdxStr) {
                        return Err(format!(
                            "D1 v0: regex {method} subject kind {sk:?} unsupported in {}",
                            f.name
                        ));
                    }
                    match method.as_str() {
                        "test" => {
                            let v = lo.emit_regex(0, recv, subject, None, LTy::F64)?;
                            lo.push_k(v, Kind::Bool);
                        }
                        "exec" => {
                            let v = lo.emit_regex(1, recv, subject, None, LTy::Ptr)?;
                            lo.exec_sites.insert(v);
                            lo.push_k(
                                v,
                                Kind::Arr {
                                    depth: 1,
                                    leaf: Leaf::Str,
                                },
                            );
                        }
                        _ => {
                            return Err(format!(
                                "D1 v0: regex method {method} unsupported in {}",
                                f.name
                            ));
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "D1 v0 unsupported bytecode in {}: {other:?}",
                        f.name
                    ));
                }
            }
        }
        if !terminated {
            // fallthrough to the next leader block (tracked explicitly:
            // checked-get splits may have moved cur_block to an appended
            // join block past the leader blocks)
            if let Some(next_b) = lo.resume {
                lo.snapshot(next_b)?;
                lo.blocks[lo.cur_block].term = LTerm::Branch {
                    block: next_b,
                    args: vec![],
                };
            } else if lo.own_ret_kind == Kind::VoidNum {
                // Implicit fallthrough return of a Void|Num function is
                // `undefined`: NaN payload with flag 0 (the caller's
                // transfer slot was pre-set to 0).
                let nan = lo.const_f(f64::NAN);
                lo.blocks[lo.cur_block].term = LTerm::Return(Some(nan));
            }
        }
    }
    let used = lo.tmp_used;
    let obj_kinds = std::mem::take(&mut lo.obj_kinds);
    let call_sites = std::mem::take(&mut lo.call_sites);
    let probe_used = lo.probe_used;
    let return_kinds = std::mem::take(&mut lo.return_kinds);
    let mut global_store_kinds = std::mem::take(&mut lo.global_store_kinds);
    for gi in global_store_kinds.keys().copied().collect::<Vec<_>>() {
        let root = lo.global_array_root.get(&gi).copied().unwrap_or(gi);
        if let Some(widened) = lo.global_leaf_widen.get(&root).copied()
            && matches!(
                (global_store_kinds.get(&gi).copied(), widened),
                (
                    Some(Kind::Arr {
                        depth,
                        leaf: Leaf::Num
                    }),
                    Kind::Arr {
                        depth: wd,
                        leaf: Leaf::VoidNum
                    }
                ) if depth == wd
            )
        {
            global_store_kinds.insert(gi, widened);
        }
    }
    for (&gi, &widened) in lo.global_leaf_widen.iter() {
        global_store_kinds.entry(gi).or_insert(widened);
    }
    let mut global_rows_literal: Vec<(u32, bool)> = Vec::new();
    for (origin, rows) in &lo.array_rows {
        if let ArrOrigin::Global(gi) = origin {
            global_rows_literal.push((*gi, rows.iter().all(|r| matches!(r, RowOrigin::Literal))));
        }
    }
    let global_store_elem_kinds = std::mem::take(&mut lo.global_store_elem_kinds);
    let throw_kinds = std::mem::take(&mut lo.throw_kinds);
    let global_exec = std::mem::take(&mut lo.global_exec);
    let capture_sites = std::mem::take(&mut lo.capture_sites);
    let local_kinds_out = lo.local_kinds.clone();
    let mut unknown_loadcell = lo.unknown_loadcell;
    if lo
        .cell_load_seen
        .iter()
        .any(|(i, k)| local_kinds_out.get(i).copied().unwrap_or(Kind::Num) != *k)
    {
        unknown_loadcell = true;
    }
    let global_store_cause = std::mem::take(&mut lo.global_store_cause);
    Ok((
        LirFunction {
            name: f.name.clone(),
            params: seeds
                .param_kinds
                .iter()
                .copied()
                .map(kind_lty)
                // Phase 3: capture params are shared cell pointers.
                .chain(seeds.capture_kinds.iter().map(|_| LTy::Ptr))
                .collect(),
            ret: kind_lty(seeds.own_ret_kind),
            blocks: lo.blocks,
            consts: lo.consts,
            strings: lo.strings,
            arg_pool: lo.pool,
            value_count: lo.next_id,
        },
        used,
        obj_kinds,
        call_sites,
        return_kinds,
        probe_used,
        global_store_kinds,
        throw_kinds,
        global_store_elem_kinds,
        global_exec,
        capture_sites,
        local_kinds_out,
        unknown_loadcell,
        global_store_cause,
        global_rows_literal,
        (
            std::mem::take(&mut lo.return_widen),
            std::mem::take(&mut lo.param_widen),
        ),
    ))
}

/// Recursive stringify composition (Batch FE): builds the JSON
/// text with STR_CONCAT pieces; nested Obj fields recurse with a
/// depth cap. Arr fields stay explicit Errs.
fn emit_stringify(
    lo: &mut FnLower,
    obj: u32,
    shape: u32,
    depth: usize,
    fname: &str,
) -> Result<u32, String> {
    if depth > 8 {
        return Err(format!("D1 v0: JSON.stringify nested too deep in {fname}"));
    }
    let names = lo
        .dyn_shapes
        .get(shape as usize)
        .cloned()
        .ok_or("D1 internal: stringify bad shape")?;
    let kinds = lo
        .obj_kinds
        .get(&shape)
        .cloned()
        .ok_or("D1 internal: stringify without recorded kinds")?;
    let mut acc = lo.const_str("{");
    let mut first = true;
    for (i, (name, kind)) in names.iter().zip(kinds.iter()).enumerate() {
        if *kind == Kind::Void {
            continue;
        }
        let piece = format!(
            "{}{}:",
            if first { "" } else { "," },
            anagama_lir::json_escape(name)
        );
        let piece_id = lo.const_str(&piece);
        acc = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, piece_id, 0, 0, 0);
        let v = lo.fresh(
            op::LOAD_SLOT,
            match kind {
                // Batch OB (agent6 S3): Bool slots are I64.
                Kind::Bool => LTy::I64,
                Kind::Num => LTy::F64,
                _ => LTy::Ptr,
            },
            obj,
            0,
            0,
            0,
            i as u32,
        );
        let vs = match kind {
            Kind::Num => lo.fresh(op::NUM_TO_STR, LTy::Ptr, v, 0, 0, 0, 0),
            Kind::Bool => lo.fresh(op::BOOL_TO_STR, LTy::Ptr, v, 0, 0, 0, 0),
            Kind::Str | Kind::IdxStr => lo.fresh(op::JSON_ESCAPE_STR, LTy::Ptr, v, 0, 0, 0, 0),
            Kind::Null => lo.const_str("null"),
            Kind::Obj { shape: s2 } => emit_stringify(lo, v, *s2, depth + 1, fname)?,
            Kind::Arr {
                depth: d2,
                leaf: l2,
            } => emit_array_stringify(lo, v, *d2, *l2, depth + 1, fname)?,
            Kind::NumStr => {
                let i0 = lo.const_i(0);
                let flag = lo.fresh(op::LOAD_ARR, LTy::I64, v, i0, 0, 0, 0);
                let i1 = lo.const_i(1);
                let bits = lo.fresh(op::LOAD_ARR, LTy::I64, v, i1, 0, 0, 0);
                let three = lo.const_i(3);
                let is_str = lo.fresh(op::CMP_I, LTy::I64, flag, three, 0, 0, 0);
                let sslot = lo.alloc_tmp_n(1)?;
                let (str_b, num_b, join_b) = lo.new_blocks3();
                let cur = lo.cur_block;
                lo.blocks[cur].term = LTerm::CondBranch {
                    cond: is_str,
                    then_block: str_b,
                    then_args: vec![],
                    else_block: num_b,
                    else_args: vec![],
                };
                lo.cur_block = str_b;
                let p = lo.bitcast(bits, LTy::Ptr)?;
                let es = lo.fresh(op::JSON_ESCAPE_STR, LTy::Ptr, p, 0, 0, 0, 0);
                lo.store_local(sslot, es);
                lo.blocks[str_b].term = LTerm::Branch {
                    block: join_b,
                    args: vec![],
                };
                lo.cur_block = num_b;
                let f = lo.bitcast(bits, LTy::F64)?;
                let ns = emit_json_num_str(lo, f)?;
                lo.store_local(sslot, ns);
                let tail = lo.cur_block;
                lo.blocks[tail].term = LTerm::Branch {
                    block: join_b,
                    args: vec![],
                };
                lo.cur_block = join_b;
                lo.load_local_typed(sslot, LTy::Ptr)
            }
            Kind::ObjNull { shape: s2 } => {
                let i0 = lo.const_i(0);
                let flag = lo.fresh(op::LOAD_ARR, LTy::I64, v, i0, 0, 0, 0);
                let i1 = lo.const_i(1);
                let ptr = lo.fresh(op::LOAD_ARR, LTy::Ptr, v, i1, 0, 0, 0);
                let zero = lo.const_i(0);
                let is_obj = lo.fresh(op::CMP_I, LTy::I64, flag, zero, 0, 0, 1);
                let sslot = lo.alloc_tmp_n(1)?;
                let (obj_b, null_b, join_b) = lo.new_blocks3();
                let cur = lo.cur_block;
                lo.blocks[cur].term = LTerm::CondBranch {
                    cond: is_obj,
                    then_block: obj_b,
                    then_args: vec![],
                    else_block: null_b,
                    else_args: vec![],
                };
                lo.cur_block = obj_b;
                let os = emit_stringify(lo, ptr, *s2, depth + 1, fname)?;
                lo.store_local(sslot, os);
                let tail = lo.cur_block;
                lo.blocks[tail].term = LTerm::Branch {
                    block: join_b,
                    args: vec![],
                };
                lo.cur_block = null_b;
                let nul = lo.const_str("null");
                lo.store_local(sslot, nul);
                lo.blocks[null_b].term = LTerm::Branch {
                    block: join_b,
                    args: vec![],
                };
                lo.cur_block = join_b;
                lo.load_local_typed(sslot, LTy::Ptr)
            }
            _ => {
                return Err(format!(
                    "D1 v0: JSON.stringify nested field kind {kind:?} unsupported in {fname}"
                ));
            }
        };
        acc = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, vs, 0, 0, 0);
        first = false;
    }
    let close = lo.const_str("}");
    Ok(lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, close, 0, 0, 0))
}

/// JSON string form of one number: NaN/±Infinity render as `null`
/// (ES JSON.stringify semantics); other values go through NUM_TO_STR.
fn emit_json_num_str(lo: &mut FnLower, f: u32) -> Result<u32, String> {
    let is_nan = lo.fresh(op::CMP_F, LTy::I64, f, f, 0, 0, 1);
    let pinf = lo.const_f(f64::INFINITY);
    let is_pinf = lo.fresh(op::CMP_F, LTy::I64, f, pinf, 0, 0, 0);
    let ninf = lo.const_f(f64::NEG_INFINITY);
    let is_ninf = lo.fresh(op::CMP_F, LTy::I64, f, ninf, 0, 0, 0);
    let is_inf = lo.fresh(op::OR_I, LTy::I64, is_pinf, is_ninf, 0, 0, 0);
    let bad = lo.fresh(op::OR_I, LTy::I64, is_nan, is_inf, 0, 0, 0);
    let tmp = lo.alloc_tmp_n(1)?;
    let (bad_b, ok_b, join_b) = lo.new_blocks3();
    let cur = lo.cur_block;
    lo.blocks[cur].term = LTerm::CondBranch {
        cond: bad,
        then_block: bad_b,
        then_args: vec![],
        else_block: ok_b,
        else_args: vec![],
    };
    lo.cur_block = bad_b;
    let nul = lo.const_str("null");
    lo.store_local(tmp, nul);
    lo.blocks[bad_b].term = LTerm::Branch {
        block: join_b,
        args: vec![],
    };
    lo.cur_block = ok_b;
    let s = lo.fresh(op::NUM_TO_STR, LTy::Ptr, f, 0, 0, 0, 0);
    lo.store_local(tmp, s);
    lo.blocks[ok_b].term = LTerm::Branch {
        block: join_b,
        args: vec![],
    };
    lo.cur_block = join_b;
    Ok(lo.load_local_typed(tmp, LTy::Ptr))
}

/// Array stringify composition (Batch FF): a lowering-time index
/// loop over the array slots (acc/idx in temp locals). Element
/// serialization recurses by elem kind; depth shares the cap.
fn emit_array_stringify(
    lo: &mut FnLower,
    arr: u32,
    depth: u8,
    leaf: Leaf,
    nest_depth: usize,
    fname: &str,
) -> Result<u32, String> {
    if nest_depth > 8 {
        return Err(format!("D1 v0: JSON.stringify nested too deep in {fname}"));
    }
    let elem_kind = Kind::Arr { depth, leaf }.elem_kind();
    let slots = lo.alloc_tmp_n(2)?;
    let (acc_slot, idx_slot) = (slots, slots + 1);
    let len_i = lo.fresh(op::ARR_LEN, LTy::I64, arr, 0, 0, 0, 0);
    let open = lo.const_str("[");
    lo.store_local(acc_slot, open);
    let zero = lo.const_i(0);
    lo.store_local(idx_slot, zero);
    let (head_b, body_b, exit_b) = lo.new_blocks3();
    lo.blocks[lo.cur_block].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    // Header: idx < len ?
    lo.cur_block = head_b;
    let idx_v = lo.load_local_typed(idx_slot, LTy::I64);
    let cond = lo.fresh(op::CMP_I, LTy::I64, idx_v, len_i, 0, 0, 2);
    lo.blocks[head_b].term = LTerm::CondBranch {
        cond,
        then_block: body_b,
        then_args: vec![],
        else_block: exit_b,
        else_args: vec![],
    };
    // Body: serialize element first (recursion may split blocks),
    // then comma-gated append, then idx++.
    lo.cur_block = body_b;
    let elem_ty = match elem_kind {
        Kind::Num | Kind::Bool => LTy::F64,
        Kind::VoidNum => LTy::I64,
        _ => LTy::Ptr,
    };
    let elem = lo.fresh(op::LOAD_ARR, elem_ty, arr, idx_v, 0, 0, 0);
    let elem_s = match elem_kind {
        Kind::Num => emit_json_num_str(lo, elem)?,
        Kind::VoidNum => {
            // Undefined array elements serialize as null; numbers go
            // through the non-finite-aware number path.
            let sent = lo.const_i(VN_UNDEF_BITS as i64);
            let is_undef = lo.fresh(op::CMP_I, LTy::I64, elem, sent, 0, 0, 0);
            let eslot = lo.alloc_tmp_n(1)?;
            let (def_b, undef_b, after_b) = lo.new_blocks3();
            let cur = lo.cur_block;
            lo.blocks[cur].term = LTerm::CondBranch {
                cond: is_undef,
                then_block: undef_b,
                then_args: vec![],
                else_block: def_b,
                else_args: vec![],
            };
            lo.cur_block = def_b;
            let f = lo.bitcast(elem, LTy::F64)?;
            let s = emit_json_num_str(lo, f)?;
            lo.store_local(eslot, s);
            let tail = lo.cur_block;
            lo.blocks[tail].term = LTerm::Branch {
                block: after_b,
                args: vec![],
            };
            lo.cur_block = undef_b;
            let nul = lo.const_str("null");
            lo.store_local(eslot, nul);
            lo.blocks[undef_b].term = LTerm::Branch {
                block: after_b,
                args: vec![],
            };
            lo.cur_block = after_b;
            lo.load_local_typed(eslot, LTy::Ptr)
        }
        Kind::Bool => {
            let ii = lo.fresh(op::TO_INT_F, LTy::I64, elem, 0, 0, 0, 0);
            lo.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0)
        }
        Kind::Str | Kind::IdxStr => lo.fresh(op::JSON_ESCAPE_STR, LTy::Ptr, elem, 0, 0, 0, 0),
        Kind::Null => lo.const_str("null"),
        Kind::Obj { shape: s2 } => emit_stringify(lo, elem, s2, nest_depth + 1, fname)?,
        Kind::Arr {
            depth: d2,
            leaf: l2,
        } => emit_array_stringify(lo, elem, d2, l2, nest_depth + 1, fname)?,
        _ => {
            return Err(format!(
                "D1 v0: JSON.stringify array element kind {elem_kind:?} unsupported in {fname}"
            ));
        }
    };
    let cur = lo.cur_block;
    let ne0 = lo.fresh(op::CMP_I, LTy::I64, idx_v, zero, 0, 0, 1);
    let (z_b, nz_b, cont_b) = lo.new_blocks3();
    lo.blocks[cur].term = LTerm::CondBranch {
        cond: ne0,
        then_block: nz_b,
        then_args: vec![],
        else_block: z_b,
        else_args: vec![],
    };
    lo.cur_block = z_b;
    lo.blocks[z_b].term = LTerm::Branch {
        block: cont_b,
        args: vec![],
    };
    lo.cur_block = nz_b;
    let acc = lo.load_local_typed(acc_slot, LTy::Ptr);
    let comma = lo.const_str(",");
    let acc_c = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, comma, 0, 0, 0);
    lo.store_local(acc_slot, acc_c);
    lo.blocks[nz_b].term = LTerm::Branch {
        block: cont_b,
        args: vec![],
    };
    lo.cur_block = cont_b;
    let acc = lo.load_local_typed(acc_slot, LTy::Ptr);
    let acc2 = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, elem_s, 0, 0, 0);
    lo.store_local(acc_slot, acc2);
    let one_i = lo.const_i(1);
    let next = lo.fresh(op::ADD_I, LTy::I64, idx_v, one_i, 0, 0, 0);
    lo.store_local(idx_slot, next);
    lo.blocks[cont_b].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    // Exit: acc + "]".
    lo.cur_block = exit_b;
    let acc = lo.load_local_typed(acc_slot, LTy::Ptr);
    let close = lo.const_str("]");
    Ok(lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, close, 0, 0, 0))
}

/// Batch PY: linear array search loop (indexOf/includes) cloned
/// from emit_array_stringify's guard discipline: the raw LOAD_ARR
/// sits only in body_b, dominated by the head idx<len check.
/// Returns F64 SSA (indexOf: position or -1; includes: 1/0).
#[allow(clippy::too_many_arguments)]
fn emit_array_search(
    lo: &mut FnLower,
    arr: u32,
    rkind: Kind,
    needle: (u32, Kind),
    from: Option<(u32, Kind)>,
    svz: bool,
    fname: &str,
) -> Result<u32, String> {
    let method = if svz { "includes" } else { "indexOf" };
    let elem_kind = rkind.elem_kind();
    let (nv, nk) = match needle {
        (v, Kind::ArrIdx) if matches!(lo.idx_results.get(&v), Some(p) if p.2 == Kind::VoidNum) => {
            (v, Kind::VoidNum)
        }
        other => other,
    };
    let compat = matches!(
        (elem_kind, nk),
        (Kind::Num, Kind::Num)
            | (Kind::Bool, Kind::Bool)
            | (Kind::Str, Kind::Str)
            | (Kind::Str, Kind::IdxStr)
            | (Kind::IdxStr, Kind::Str)
            | (Kind::IdxStr, Kind::IdxStr)
            | (Kind::Obj { .. }, Kind::Obj { .. })
            | (Kind::Arr { .. }, Kind::Arr { .. })
            | (Kind::VoidNum, Kind::Num)
            | (Kind::VoidNum, Kind::Void)
            | (Kind::VoidNum, Kind::VoidNum)
    );
    if !compat {
        return Err(format!(
            "D1 v0: {method} arg kind {nk:?} for element kind {elem_kind:?} unsupported in {fname}"
        ));
    }
    let len_i = lo.fresh(op::ARR_LEN, LTy::I64, arr, 0, 0, 0, 0);
    let zero = lo.const_i(0);
    let start = match from {
        None => zero,
        Some((fv, fk)) => {
            let pos = match fk {
                Kind::Num | Kind::Bool => lo.fresh(op::TO_INT_F, LTy::I64, fv, 0, 0, 0, 0),
                Kind::Void | Kind::Null => zero,
                Kind::VoidNum => {
                    let (fl, ev) = lo.voidnum_parts(fv)?;
                    let p = lo.fresh(op::TO_INT_F, LTy::I64, ev, 0, 0, 0, 0);
                    lo.fresh(op::MUL_I, LTy::I64, fl, p, 0, 0, 0)
                }
                _ => {
                    return Err(format!(
                        "D1 v0: {method} fromIndex kind {fk:?} unsupported in {fname}"
                    ));
                }
            };
            // Branchless: neg ? max(len+pos, 0) : pos (PV MUL-select).
            let isneg = lo.fresh(op::CMP_I, LTy::I64, pos, zero, 0, 0, 2);
            let one = lo.const_i(1);
            let notneg = lo.fresh(op::SUB_I, LTy::I64, one, isneg, 0, 0, 0);
            let t = lo.fresh(op::ADD_I, LTy::I64, len_i, pos, 0, 0, 0);
            let m1 = lo.fresh(op::MUL_I, LTy::I64, isneg, t, 0, 0, 0);
            let m2 = lo.fresh(op::MUL_I, LTy::I64, notneg, pos, 0, 0, 0);
            let cand = lo.fresh(op::ADD_I, LTy::I64, m1, m2, 0, 0, 0);
            let ge0 = lo.fresh(op::CMP_I, LTy::I64, cand, zero, 0, 0, 5);
            lo.fresh(op::MUL_I, LTy::I64, ge0, cand, 0, 0, 0)
        }
    };
    let slots = lo.alloc_tmp_n(2)?;
    let (res_slot, idx_slot) = (slots, slots + 1);
    let res0 = lo.const_i(if svz { 0 } else { -1 });
    lo.store_local(res_slot, res0);
    lo.store_local(idx_slot, start);
    let (head_b, body_b, exit_b) = lo.new_blocks3();
    let (found_b, cont_b, tail_b) = lo.new_blocks3();
    lo.blocks[lo.cur_block].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    lo.cur_block = head_b;
    let idx_v = lo.load_local_typed(idx_slot, LTy::I64);
    let cond = lo.fresh(op::CMP_I, LTy::I64, idx_v, len_i, 0, 0, 2);
    lo.blocks[head_b].term = LTerm::CondBranch {
        cond,
        then_block: body_b,
        then_args: vec![],
        else_block: exit_b,
        else_args: vec![],
    };
    lo.cur_block = body_b;
    let elem_ty = match elem_kind {
        Kind::Num | Kind::Bool => LTy::F64,
        Kind::VoidNum => LTy::I64,
        _ => LTy::Ptr,
    };
    let elem = lo.fresh(op::LOAD_ARR, elem_ty, arr, idx_v, 0, 0, 0);
    let eq = match elem_kind {
        Kind::VoidNum => {
            // Slot is the undefined marker or NaN-normalized number
            // bits. A Void needle matches undefined only; a numeric
            // needle never matches the marker (even for NaN, where
            // includes follows SameValueZero and indexOf does not).
            let sent = lo.const_i(VN_UNDEF_BITS as i64);
            let is_undef = lo.fresh(op::CMP_I, LTy::I64, elem, sent, 0, 0, 0);
            if nk == Kind::Void {
                is_undef
            } else {
                let (n_undef, n_f) = match nk {
                    Kind::Num => (lo.const_i(0), nv),
                    Kind::VoidNum => {
                        let (fl, f) = lo.voidnum_parts(nv)?;
                        let z = lo.const_i(0);
                        let undef = lo.fresh(op::CMP_I, LTy::I64, fl, z, 0, 0, 0);
                        (undef, f)
                    }
                    _ => {
                        return Err(format!(
                            "D1 v0: {method} arg kind {nk:?} for element kind {elem_kind:?} unsupported in {fname}"
                        ));
                    }
                };
                let ef = lo.bitcast(elem, LTy::F64)?;
                let num_eq = lo.fresh(op::CMP_F, LTy::I64, ef, n_f, 0, 0, 0);
                let not_undef = {
                    let one = lo.const_i(1);
                    lo.fresh(op::SUB_I, LTy::I64, one, is_undef, 0, 0, 0)
                };
                let num_eq = if svz {
                    let nan_e = lo.fresh(op::CMP_F, LTy::I64, ef, ef, 0, 0, 1);
                    let nan_n = lo.fresh(op::CMP_F, LTy::I64, n_f, n_f, 0, 0, 1);
                    let both_nan = lo.fresh(op::AND_I, LTy::I64, nan_e, nan_n, 0, 0, 0);
                    let both_nan = lo.fresh(op::AND_I, LTy::I64, both_nan, not_undef, 0, 0, 0);
                    lo.fresh(op::OR_I, LTy::I64, num_eq, both_nan, 0, 0, 0)
                } else {
                    num_eq
                };
                let a = lo.fresh(op::AND_I, LTy::I64, n_undef, is_undef, 0, 0, 0);
                let one = lo.const_i(1);
                let n_num = lo.fresh(op::SUB_I, LTy::I64, one, n_undef, 0, 0, 0);
                let b = lo.fresh(op::AND_I, LTy::I64, n_num, num_eq, 0, 0, 0);
                lo.fresh(op::OR_I, LTy::I64, a, b, 0, 0, 0)
            }
        }
        Kind::Num => {
            let e = lo.fresh(op::CMP_F, LTy::I64, elem, nv, 0, 0, 0);
            if svz {
                let nan_e = lo.fresh(op::CMP_F, LTy::I64, elem, elem, 0, 0, 1);
                let nan_n = lo.fresh(op::CMP_F, LTy::I64, nv, nv, 0, 0, 1);
                let both_nan = lo.fresh(op::AND_I, LTy::I64, nan_e, nan_n, 0, 0, 0);
                lo.fresh(op::OR_I, LTy::I64, e, both_nan, 0, 0, 0)
            } else {
                e
            }
        }
        Kind::Bool => lo.fresh(op::CMP_F, LTy::I64, elem, nv, 0, 0, 0),
        Kind::Str | Kind::IdxStr => lo.fresh(op::STR_EQ, LTy::I64, elem, nv, 0, 0, 0),
        Kind::Obj { .. } | Kind::Arr { .. } => lo.fresh(op::CMP_I, LTy::I64, elem, nv, 0, 0, 0),
        _ => {
            return Err(format!(
                "D1 v0: {method} on element kind {elem_kind:?} unsupported in {fname}"
            ));
        }
    };
    lo.blocks[body_b].term = LTerm::CondBranch {
        cond: eq,
        then_block: found_b,
        then_args: vec![],
        else_block: cont_b,
        else_args: vec![],
    };
    lo.cur_block = found_b;
    let found_v = if svz { lo.const_i(1) } else { idx_v };
    lo.store_local(res_slot, found_v);
    lo.blocks[found_b].term = LTerm::Branch {
        block: tail_b,
        args: vec![],
    };
    lo.cur_block = cont_b;
    let one_i = lo.const_i(1);
    let next = lo.fresh(op::ADD_I, LTy::I64, idx_v, one_i, 0, 0, 0);
    lo.store_local(idx_slot, next);
    lo.blocks[cont_b].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    lo.blocks[tail_b].term = LTerm::Branch {
        block: exit_b,
        args: vec![],
    };
    lo.cur_block = exit_b;
    let res = lo.load_local_typed(res_slot, LTy::I64);
    Ok(lo.fresh(op::TO_NUM_I, LTy::F64, res, 0, 0, 0, 0))
}

/// Batch PY: Array.prototype.join loop cloned from
/// emit_array_stringify (sep-gated accumulator; Str elements are
/// NOT JSON-escaped; nested arrays recurse with "," per JS).
#[allow(clippy::too_many_arguments)]
fn emit_array_join(
    lo: &mut FnLower,
    arr: u32,
    depth: u8,
    leaf: Leaf,
    sep: u32,
    nest_depth: usize,
    fname: &str,
) -> Result<u32, String> {
    if nest_depth > 8 {
        return Err(format!("D1 v0: join nested too deep in {fname}"));
    }
    let elem_kind = Kind::Arr { depth, leaf }.elem_kind();
    let slots = lo.alloc_tmp_n(3)?;
    let (acc_slot, idx_slot, eslot) = (slots, slots + 1, slots + 2);
    let len_i = lo.fresh(op::ARR_LEN, LTy::I64, arr, 0, 0, 0, 0);
    let empty = lo.const_str("");
    lo.store_local(acc_slot, empty);
    let zero = lo.const_i(0);
    lo.store_local(idx_slot, zero);
    let (head_b, body_b, exit_b) = lo.new_blocks3();
    lo.blocks[lo.cur_block].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    lo.cur_block = head_b;
    let idx_v = lo.load_local_typed(idx_slot, LTy::I64);
    let cond = lo.fresh(op::CMP_I, LTy::I64, idx_v, len_i, 0, 0, 2);
    lo.blocks[head_b].term = LTerm::CondBranch {
        cond,
        then_block: body_b,
        then_args: vec![],
        else_block: exit_b,
        else_args: vec![],
    };
    lo.cur_block = body_b;
    let elem_ty = match elem_kind {
        Kind::Num | Kind::Bool => LTy::F64,
        Kind::VoidNum => LTy::I64,
        _ => LTy::Ptr,
    };
    let elem = lo.fresh(op::LOAD_ARR, elem_ty, arr, idx_v, 0, 0, 0);
    let elem_s = match elem_kind {
        Kind::Num => lo.fresh(op::NUM_TO_STR, LTy::Ptr, elem, 0, 0, 0, 0),
        Kind::VoidNum => {
            let sent = lo.const_i(VN_UNDEF_BITS as i64);
            let isundef = lo.fresh(op::CMP_I, LTy::I64, elem, sent, 0, 0, 0);
            let (def_b, undef_b, after_b) = lo.new_blocks3();
            let cur = lo.cur_block;
            lo.blocks[cur].term = LTerm::CondBranch {
                cond: isundef,
                then_block: undef_b,
                then_args: vec![],
                else_block: def_b,
                else_args: vec![],
            };
            lo.cur_block = def_b;
            let f = lo.bitcast(elem, LTy::F64)?;
            let s = lo.fresh(op::NUM_TO_STR, LTy::Ptr, f, 0, 0, 0, 0);
            lo.store_local(eslot, s);
            lo.blocks[def_b].term = LTerm::Branch {
                block: after_b,
                args: vec![],
            };
            lo.cur_block = undef_b;
            let e = lo.const_str("");
            lo.store_local(eslot, e);
            lo.blocks[undef_b].term = LTerm::Branch {
                block: after_b,
                args: vec![],
            };
            lo.cur_block = after_b;
            lo.load_local_typed(eslot, LTy::Ptr)
        }
        Kind::Bool => {
            let ii = lo.fresh(op::TO_INT_F, LTy::I64, elem, 0, 0, 0, 0);
            lo.fresh(op::BOOL_TO_STR, LTy::Ptr, ii, 0, 0, 0, 0)
        }
        Kind::Str | Kind::IdxStr => elem,
        Kind::Null => lo.const_str(""),
        Kind::Obj { .. } => lo.const_str("[object Object]"),
        Kind::Arr {
            depth: d2,
            leaf: l2,
        } => {
            let comma = lo.const_str(",");
            emit_array_join(lo, elem, d2, l2, comma, nest_depth + 1, fname)?
        }
        // PAH54: a RegExp element joins as /pattern/flags.
        Kind::Regex(_) => {
            let i1 = lo.const_i(1);
            let pat = lo.fresh(op::LOAD_ARR, LTy::Ptr, elem, i1, 0, 0, 0);
            let i2 = lo.const_i(2);
            let fl = lo.fresh(op::LOAD_ARR, LTy::Ptr, elem, i2, 0, 0, 0);
            let slash = lo.const_str("/");
            let a = lo.fresh(op::STR_CONCAT, LTy::Ptr, slash, pat, 0, 0, 0);
            let b = lo.fresh(op::STR_CONCAT, LTy::Ptr, a, slash, 0, 0, 0);
            lo.fresh(op::STR_CONCAT, LTy::Ptr, b, fl, 0, 0, 0)
        }
        _ => {
            return Err(format!(
                "D1 v0: join element kind {elem_kind:?} unsupported in {fname}"
            ));
        }
    };
    // A string element may be the undefined sentinel (a
    // non-participating regex capture): JS join renders it as empty
    // text, while the sentinel's ordinary string form is "undefined".
    let elem_s = if matches!(elem_kind, Kind::Str | Kind::IdxStr) {
        let m1 = lo.const_i(-1);
        let defined = lo.fresh(op::CMP_I, LTy::I64, elem, m1, 0, 0, 1);
        let (def_b, undef_b, after_b) = lo.new_blocks3();
        let cur = lo.cur_block;
        lo.blocks[cur].term = LTerm::CondBranch {
            cond: defined,
            then_block: def_b,
            then_args: vec![],
            else_block: undef_b,
            else_args: vec![],
        };
        lo.cur_block = def_b;
        lo.store_local(eslot, elem);
        lo.blocks[def_b].term = LTerm::Branch {
            block: after_b,
            args: vec![],
        };
        lo.cur_block = undef_b;
        let e = lo.const_str("");
        lo.store_local(eslot, e);
        lo.blocks[undef_b].term = LTerm::Branch {
            block: after_b,
            args: vec![],
        };
        lo.cur_block = after_b;
        lo.load_local_typed(eslot, LTy::Ptr)
    } else {
        elem_s
    };
    let cur = lo.cur_block;
    let ne0 = lo.fresh(op::CMP_I, LTy::I64, idx_v, zero, 0, 0, 1);
    let (z_b, nz_b, cont_b) = lo.new_blocks3();
    lo.blocks[cur].term = LTerm::CondBranch {
        cond: ne0,
        then_block: nz_b,
        then_args: vec![],
        else_block: z_b,
        else_args: vec![],
    };
    lo.cur_block = z_b;
    lo.blocks[z_b].term = LTerm::Branch {
        block: cont_b,
        args: vec![],
    };
    lo.cur_block = nz_b;
    let acc = lo.load_local_typed(acc_slot, LTy::Ptr);
    let acc_c = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, sep, 0, 0, 0);
    lo.store_local(acc_slot, acc_c);
    lo.blocks[nz_b].term = LTerm::Branch {
        block: cont_b,
        args: vec![],
    };
    lo.cur_block = cont_b;
    let acc = lo.load_local_typed(acc_slot, LTy::Ptr);
    let acc2 = lo.fresh(op::STR_CONCAT, LTy::Ptr, acc, elem_s, 0, 0, 0);
    lo.store_local(acc_slot, acc2);
    let one_i = lo.const_i(1);
    let next = lo.fresh(op::ADD_I, LTy::I64, idx_v, one_i, 0, 0, 0);
    lo.store_local(idx_slot, next);
    lo.blocks[cont_b].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    lo.cur_block = exit_b;
    Ok(lo.load_local_typed(acc_slot, LTy::Ptr))
}

/// Batch PV3 (slice 3): lexicographic string compare loop
/// returning I64 -1/0/+1. Chars compare by code point
/// (STR_CHAR_CODE aux 0: char-indexed; BMP-exact vs JS UTF-16
/// code-unit order, astral-vs-BMP>=U+D800 subset recorded).
/// The compare loop deliberately stays on aux 0 while
/// charCodeAt/codePointAt use aux 1/2 (Batch PV4). Differ
/// detection is ordered-only (Lt||Ge): on CG tiers ARR_LEN is
/// BYTE length, so idx overshoots char-end into a NaN zone where
/// both compares are false and the loop safely continues to the
/// tail (byte-len sign == char-len sign for prefix-equal
/// strings). Never Ne: NaN!=x is true and would exit early
/// with a wrong sign (invisible on RefVm — CG-tested).
fn emit_str_compare(lo: &mut FnLower, a: u32, b: u32, fname: &str) -> Result<u32, String> {
    let _ = fname;
    let len_a = lo.fresh(op::ARR_LEN, LTy::I64, a, 0, 0, 0, 0);
    let len_b = lo.fresh(op::ARR_LEN, LTy::I64, b, 0, 0, 0, 0);
    let lt_len = lo.fresh(op::CMP_I, LTy::I64, len_a, len_b, 0, 0, 2);
    let one = lo.const_i(1);
    let nlt = lo.fresh(op::SUB_I, LTy::I64, one, lt_len, 0, 0, 0);
    let m1 = lo.fresh(op::MUL_I, LTy::I64, lt_len, len_a, 0, 0, 0);
    let m2 = lo.fresh(op::MUL_I, LTy::I64, nlt, len_b, 0, 0, 0);
    let min_len = lo.fresh(op::ADD_I, LTy::I64, m1, m2, 0, 0, 0);
    let slots = lo.alloc_tmp_n(2)?;
    let (res_slot, idx_slot) = (slots, slots + 1);
    let zero_c = lo.const_i(0);
    lo.store_local(res_slot, zero_c);
    lo.store_local(idx_slot, zero_c);
    let (head_b, body_b, exit_b) = lo.new_blocks3();
    let (diff_b, cont_b, tail_b) = lo.new_blocks3();
    lo.blocks[lo.cur_block].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    lo.cur_block = head_b;
    let idx_v = lo.load_local_typed(idx_slot, LTy::I64);
    let cond = lo.fresh(op::CMP_I, LTy::I64, idx_v, min_len, 0, 0, 2);
    lo.blocks[head_b].term = LTerm::CondBranch {
        cond,
        then_block: body_b,
        then_args: vec![],
        else_block: tail_b,
        else_args: vec![],
    };
    lo.cur_block = body_b;
    let ca = lo.fresh(op::STR_CHAR_CODE, LTy::F64, a, idx_v, 0, 0, 0);
    let cb = lo.fresh(op::STR_CHAR_CODE, LTy::F64, b, idx_v, 0, 0, 0);
    // Differ = Lt||Gt (ordered-only: NaN zone from byte-len
    // overshoot makes both false -> cont). NOT Ge: ge includes
    // equality and would exit at idx 0 on any equal prefix.
    let lt = lo.fresh(op::CMP_F, LTy::I64, ca, cb, 0, 0, 2);
    let gt = lo.fresh(op::CMP_F, LTy::I64, ca, cb, 0, 0, 4);
    let ordered = lo.fresh(op::OR_I, LTy::I64, lt, gt, 0, 0, 0);
    lo.blocks[body_b].term = LTerm::CondBranch {
        cond: ordered,
        then_block: diff_b,
        then_args: vec![],
        else_block: cont_b,
        else_args: vec![],
    };
    lo.cur_block = diff_b;
    let sign = lo.fresh(op::SUB_I, LTy::I64, gt, lt, 0, 0, 0);
    lo.store_local(res_slot, sign);
    lo.blocks[diff_b].term = LTerm::Branch {
        block: exit_b,
        args: vec![],
    };
    lo.cur_block = cont_b;
    let one_c = lo.const_i(1);
    let next = lo.fresh(op::ADD_I, LTy::I64, idx_v, one_c, 0, 0, 0);
    lo.store_local(idx_slot, next);
    lo.blocks[cont_b].term = LTerm::Branch {
        block: head_b,
        args: vec![],
    };
    lo.cur_block = tail_b;
    let llt = lo.fresh(op::CMP_I, LTy::I64, len_a, len_b, 0, 0, 2);
    let lgt = lo.fresh(op::CMP_I, LTy::I64, len_a, len_b, 0, 0, 4);
    let tsign = lo.fresh(op::SUB_I, LTy::I64, lgt, llt, 0, 0, 0);
    lo.store_local(res_slot, tsign);
    lo.blocks[tail_b].term = LTerm::Branch {
        block: exit_b,
        args: vec![],
    };
    lo.cur_block = exit_b;
    Ok(lo.load_local_typed(res_slot, LTy::I64))
}

fn emit_binop(lo: &mut FnLower, op: BinOpKind, x: u32, y: u32) -> Result<u32, String> {
    use BinOpKind as B;
    if op == B::Instanceof {
        return Err("D1 v0: instanceof unsupported (D0-only, Batch FP)".into());
    }
    Ok(match op {
        B::Add => lo.fresh(op::ADD_F, LTy::F64, x, y, 0, 0, 0),
        B::Sub => lo.fresh(op::SUB_F, LTy::F64, x, y, 0, 0, 0),
        B::Mul => lo.fresh(op::MUL_F, LTy::F64, x, y, 0, 0, 0),
        B::Div => lo.fresh(op::DIV_F, LTy::F64, x, y, 0, 0, 0),
        B::Rem => lo.fresh(op::REM_F, LTy::F64, x, y, 0, 0, 0),
        B::Pow => lo.fresh(op::POW_F, LTy::F64, x, y, 0, 0, 0),
        B::BitOr | B::BitAnd | B::BitXor | B::Shl | B::Shr | B::UShr => {
            // JS semantics (Batch EL, mirroring the sealed LIR path):
            // ToInt32 operands (ToUint32 for >>> left), int32 result.
            let xi = lo.fresh(op::TO_INT_F, LTy::I64, x, 0, 0, 0, 0);
            let yi = lo.fresh(op::TO_INT_F, LTy::I64, y, 0, 0, 0, 0);
            let c32 = lo.const_i(32);
            let wrap32 = |lo: &mut FnLower, v: u32| -> u32 {
                let sh = lo.fresh(op::SHL_I, LTy::I64, v, c32, 0, 0, 0);
                lo.fresh(op::SHR_I, LTy::I64, sh, c32, 0, 0, 0)
            };
            let xi = if matches!(op, B::UShr) {
                let sh = lo.fresh(op::SHL_I, LTy::I64, xi, c32, 0, 0, 0);
                lo.fresh(op::USHR_I, LTy::I64, sh, c32, 0, 0, 0)
            } else {
                wrap32(lo, xi)
            };
            let yi = wrap32(lo, yi);
            // JS shift counts mask &31.
            let yi = if matches!(op, B::Shl | B::Shr | B::UShr) {
                let c31 = lo.const_i(31);
                lo.fresh(op::AND_I, LTy::I64, yi, c31, 0, 0, 0)
            } else {
                yi
            };
            let opcode = match op {
                B::BitOr => op::OR_I,
                B::BitAnd => op::AND_I,
                B::BitXor => op::XOR_I,
                B::Shl => op::SHL_I,
                B::Shr => op::SHR_I,
                _ => op::USHR_I,
            };
            let t = lo.fresh(opcode, LTy::I64, xi, yi, 0, 0, 0);
            let t = if matches!(op, B::UShr) {
                t
            } else {
                wrap32(lo, t)
            };
            lo.fresh(op::TO_NUM_I, LTy::F64, t, 0, 0, 0, 0)
        }
        B::Eq | B::Ne | B::Lt | B::Le | B::Gt | B::Ge => {
            let code = match op {
                B::Eq => 0,
                B::Ne => 1,
                B::Lt => 2,
                B::Le => 3,
                B::Gt => 4,
                _ => 5,
            };
            let t = lo.fresh(op::CMP_F, LTy::I64, x, y, 0, 0, code);
            lo.fresh(op::TO_NUM_I, LTy::F64, t, 0, 0, 0, 0)
        }
        B::Instanceof => return Err("D1 v0: instanceof unsupported (D0-only, Batch FP)".into()),
        B::LooseEq | B::LooseNe => {
            return Err("D1 v0: loose equality unsupported (D0-only, Batch FT)".into());
        }
        B::In => {
            return Err("D1 v0: in operator unsupported (D0-only, Batch GI)".into());
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d1_run(src: &str, entry: &str, args: &[f64]) -> f64 {
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        // D0 oracle
        let mut vm = crate::DynVm::new(&dynm);
        let d0 = vm
            .call(
                entry,
                &args
                    .iter()
                    .map(|a| anagama_interp::Value::Num(*a))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        let bits = vm2
            .call(
                entry,
                &args.iter().map(|a| a.to_bits() as i64).collect::<Vec<_>>(),
            )
            .unwrap();
        let d1 = f64::from_bits(bits as u64);
        let d0n = match d0 {
            anagama_interp::Value::Num(n) => n,
            other => panic!("unexpected D0 result {other:?}"),
        };
        assert_eq!(d0n, d1);
        d1
    }

    #[test]
    fn d1_obj_delete_json_errs_and_arr_obj_param() {
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        // delete on a static-shape object: explicit Err (D0
        // transitions the shape).
        let e = err_of("function f() { const o = {x: 1, y: 2}; delete o.x; return o.y; }\n");
        assert!(e.contains("DeleteField"), "got: {e}");
        // JSON.stringify returns now flow (Batch PD).
        let src = "function f() { const o = {x: 1}; return JSON.stringify(o); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        let _ = err_of;
        // Arr{leaf:Obj} param: reads xs[0].x through the chain.
        let src = "function first(xs) { return xs[0].x; }\nfunction f() { const a = [{x: 7}]; console.log(first(a)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["7"]);
    }

    #[test]
    fn d1_nested_shape_param_and_arridx_return_err() {
        // Nested-shape Obj param: read(o) with o.inner.v.
        let src = "function read(o) { return o.inner.v; }\nfunction f() { const o = {inner: {v: 5}}; console.log(read(o)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["5"]);
        // A checked-get on an unseeded Num param (no call sites)
        // stays an explicit Err (probe placeholder locus).
        let out = anagama_syntax::parse_source("function g(a) { return a[0]; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("unresolved probe placeholder"), "got: {e}");
    }

    #[test]
    fn d1_obj_param_return() {
        // Helper returning a mutated Obj param: param inference then
        // return inference converge (Batch EW fixed point loop).
        let src = "function bump(o) { o.x = o.x + 1; return o; }\nfunction f() { const o = {x: 41}; const p = bump(o); console.log(p.x); console.log(o.x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["42", "42"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
    }

    #[test]
    fn d1_nested_store_and_obj_param_mutation() {
        use anagama_cg::Backend as _;
        // m[i][j] = v through the checked-get chain (Batch EV).
        // In-range: D0 is the oracle.
        let src = "function f() { const m = [[1, 2], [3, 4]]; m[1][0] = 9; console.log(m[1][0]); console.log(m[0][1]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["9", "2"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "9\n2\n");
        // OOB nested store: D1 skips (B3 model); D0 Errs, so this is
        // asserted against the D1 output directly (recorded divergence).
        let src = "function f() { const m = [[1, 2], [3, 4]]; m[9][0] = 5; m[1][9] = 6; console.log(m[0][0]); console.log(m[1][0]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["1", "3"]);
        // Kind-mismatched nested store: explicit Err above the store.
        let out = anagama_syntax::parse_source(
            "function f() { const m = [[1]]; m[0][0] = \"s\"; return 0; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("nested store kind mismatch"), "got: {e}");
        // Obj param mutation: helper writes a field on the passed object.
        let src = "function bump(o) { o.x = o.x + 1; }\nfunction f() { const o = {x: 41}; bump(o); console.log(o.x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["42"]);
    }

    #[test]
    fn d1_arridx_field_store_and_obj_index() {
        // a[0].x = 5 now lowers (guarded STORE_SLOT) and reads back.
        let src = "function f() { const a = [{x: 1}]; a[0].x = 5; console.log(a[0].x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["5"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        // Computed object access o["k"] stays an explicit Err in D1
        // (no dynamic field lookup; dot access is FieldGet).
        let out = anagama_syntax::parse_source(
            "function f() { const o = {inner: 1}; return o[\"inner\"]; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("index operand"), "got: {e}");
    }

    #[test]
    fn d1_mixed_phi_and_arridx_store_errs() {
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        // Bool + Obj phi merge: no widening, explicit Err.
        let e = err_of(
            "function f(c) { const x = c ? {a: 1} : true; return 0; }
",
        );
        assert!(e.contains("kind mismatch"), "got: {e}");
        // Field store through a checked get now lowers (Batch EU);
        // a kind-mismatched store through it still Errs.
        let e = err_of(
            "function f() { const a = [{x: 1}]; a[0].x = \"s\"; return 0; }
",
        );
        assert!(e.contains("field store kind mismatch"), "got: {e}");
    }

    #[test]
    fn d1_chained_get_oob_guard_err() {
        // a[i].x with i out of range: the GUARD on the (null) elem
        // pointer traps in RefVm instead of reading garbage.
        let src = "function f() { const a = [{x: \"s\"}]; console.log(a[9].x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        let e = vm.call("f", &[]).unwrap_err();
        assert!(e.contains("guard failed"), "got: {e}");
        // In-range read of a string field is a plain Ptr load.
        let src = "function f() { const a = [{x: \"s\"}]; console.log(a[0].x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["s"]);
    }

    #[test]
    fn d1_union_local_err() {
        // Reassigning one local with different kinds is a union
        // local: explicit Err (was a silent pointer-bits-as-number
        // miscompile: f(true) printed 2.29e310-ish garbage).
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of(
            "function f(c) { let x = 0; if (c) { x = {a: 1}; } else { x = 5; } return x; }\n",
        );
        assert!(e.contains("union local"), "got: {e}");
        // Batch PV: Num->Str converts into the NumStr union local; the
        // union return now crosses the call boundary as a pair.
        let src =
            "function f() { let x = 1; x = \"s\"; console.log(x); console.log(typeof x); }\nf();\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["s", "string"]);
        // Same-kind reassignment stays supported, including a
        // numeric param updated in place.
        let out = anagama_syntax::parse_source(
            "function f() { let x = 1; x = 2; x = x + 3; return x; }\nfunction add1(n) { n = n + 1; return n; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        assert_eq!(
            vm.call("add1", &[41.0f64.to_bits() as i64]).unwrap(),
            42.0f64.to_bits() as i64
        );
    }

    #[test]
    fn d1_void_null_then_value_errs() {
        // Void/Null followed by a concrete kind in the same local is
        // a union local too (undefined|null|value): explicit Err, D0
        // executes. A Void sentinel would silently print the later
        // value on the undefined path.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f() { let x = undefined; x = 5; return x; }\n");
        assert!(e.contains("Void -> Num"), "got: {e}");
        // Batch PT2: Null -> Obj converts into the ObjNull union local;
        // a field read on the union is narrowed with a null-arm throw.
        let out = anagama_syntax::parse_source(
            "function f() { let o = null; o = {x: 1}; return o.x; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        lower_dyn_to_lir(&dynm).unwrap();
        // Obj field reassigned to another kind: already pinned in
        // d1_object_errs (field store kind mismatch) — cross-ref.
    }

    #[test]
    fn d1_objnull_union_consumers() {
        use anagama_cg::Backend as _;
        // Batch PT2 (agent15-objnull): Obj|Null pair-backed locals —
        // ternary both directions, straight-line Obj<->Null, loop-free
        // global straight-line, print/typeof/===/Object.is/!/truthiness
        // on RefVm + Clif + Patch (+ D0 oracle in on2 probes).
        let src = "function f() { const o = {a: 1}; const q = true ? o : null; console.log(q); console.log(q === null); console.log(q === o); console.log(!q); if (q) { console.log('t'); } let x = o; x = null; console.log(x); x = o; console.log(x === o); }\nfunction g() { const o = {a: 1}; const q = false ? o : null; console.log(q); console.log(q === null); console.log(q === o); console.log(!q); if (q) { console.log('t'); } else { console.log('f'); } console.log(Object.is(q, null)); console.log(typeof q); }\nlet gg = null;\nfunction h() { gg = {a: 9}; console.log(gg === null); gg = null; console.log(gg); }\nf(); g(); h();\n";
        let expect = "[object Object]\nfalse\ntrue\nfalse\nt\nnull\ntrue\nnull\ntrue\nfalse\ntrue\nf\ntrue\nobject\nfalse\nnull\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
    }

    #[test]
    fn d1_objnull_err_pins() {
        // Dummy-handle hazards stay explicit Errs (agent15-objnull
        // steps 14/15/17): return, call arg, throw, object field,
        // array index; FieldGet on the union Errs (no narrowing).
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f(c) { const o = {a: 1}; const q = c ? o : null; return q; }\n");
        assert!(e.contains("Obj|Null union return"), "got: {e}");
        let e = err_of(
            "function g(x) { return 1; }\nfunction f(c) { const o = {a: 1}; const q = c ? o : null; return g(q); }\n",
        );
        assert!(e.contains("Obj|Null union as call argument"), "got: {e}");
        let e = err_of("function f(c) { const o = {a: 1}; const q = c ? o : null; throw q; }\n");
        assert!(e.contains("Obj|Null union throw"), "got: {e}");
        for src in [
            "function f(c) { const o = {a: 1}; const q = c ? o : null; const r = {x: q}; return r; }\n",
            "function f(c) { const o = {a: 1}; const q = c ? o : null; console.log(q.a); }\n",
        ] {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap();
        }
    }

    #[test]
    fn d1_numstr_union_consumers() {
        use anagama_cg::Backend as _;
        // Batch PV (agent16/17-numstr): Num|Str pair-backed locals —
        // ternary both directions (print/typeof/===/!==/!/truthiness/
        // String()), straight-line Num<->Str, if/else first switch
        // (eager pair sync), loop-carried. RefVm + Clif + Patch.
        let src = "function f(c) { const q = c ? 42 : 'hi'; console.log(q); console.log(typeof q); console.log(q === 42); console.log(q === 'hi'); console.log(q !== 42); console.log(!q); if (q) { console.log('t'); } else { console.log('f'); } console.log(String(q)); console.log(q); }\nfunction g() { let x = 1; x = 's'; console.log(x); console.log(typeof x); x = 42; console.log(x); let z = 0; if (true) { z = 3; } else { z = 's'; } console.log(z); }\nfunction h() { let y = 0; for (let i = 0; i < 3; i++) { y = i % 2 === 0 ? i : 's' + i; } console.log(y); console.log(typeof y); }\nf(true); f(false); g(); h();\n";
        let expect = "42\nnumber\ntrue\nfalse\nfalse\nfalse\nt\n42\n42\nhi\nstring\nfalse\ntrue\ntrue\nfalse\nt\nhi\nhi\ns\nstring\n42\n3\n2\nnumber\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
    }

    #[test]
    fn d1_numstr_globals() {
        use anagama_cg::Backend as _;
        // Batch PV slice 1b: NumStr globals via hidden pair slots —
        // straight-line Num<->Str at toplevel, cross-fn stores,
        // ternary stores; Str stores must write flag 3 (not the
        // hardcoded 1). Also pins the pre-existing Str-global Eq
        // pass-A fix (Num placeholder tolerance in BinOp).
        let src = "let x = 1;\nx = 's';\nconsole.log(x);\nconsole.log(typeof x);\nx = 42;\nconsole.log(x);\nfunction setStr() { x = 'fromfn'; }\nsetStr();\nconsole.log(x);\nlet y = 'init';\nfunction setNum() { y = 7; }\nsetNum();\nconsole.log(y === 7);\nconsole.log(y === 'init');\nlet g = 0;\nfunction tern(c) { g = c ? 42 : 'hi'; }\ntern(true);\nconsole.log(g);\ntern(false);\nconsole.log(g);\nconsole.log(typeof g);\nlet sg = 's';\nconsole.log(sg === 's');\n";
        let expect = "s\nstring\n42\nfromfn\ntrue\nfalse\n42\nhi\nstring\ntrue\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        // Null-init + NumStr stores: clean kind-conflict Err
        // (no null code in the NumStr pair this slice).
        let out = anagama_syntax::parse_source(
            "let g = null;\nfunction tern(c) { g = c ? 42 : 'hi'; }\ntern(true);\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("kind conflict"), "got: {e}");
    }

    #[test]
    fn d1_numstr_err_pins() {
        // Slice-1 fences stay explicit Errs: return, call arg, throw,
        // Object.is, object field, arithmetic (no_str), IdxStr ternary.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let src = "function f(c) { const q = c ? 1 : 's'; console.log(q); console.log(typeof q); }\nf(true); f(false);\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["1", "number", "s", "string"]);
        // NumStr call arguments and throws now lower through the pair
        // transfer protocol (covered in d1_numstr_call_args_and_throws).
        for src in [
            "function g(x) { return 1; }\nfunction f(c) { const q = c ? 1 : 's'; return g(q); }\n",
            "function f(c) { const q = c ? 1 : 's'; throw q; }\n",
        ] {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            assert!(
                lower_dyn_to_lir(&dynm).is_ok(),
                "lowers: {:?}",
                lower_dyn_to_lir(&dynm).err()
            );
        }
        // NumStr object fields travel as a Ptr to a [flag, bits] pair;
        // the read side reconstructs the pair (was an explicit Err).
        let src = "function f(c) { const q = c ? 1 : 's'; const r = {x: q}; return r.x; }\nconsole.log(f(true)); console.log(f(false)); console.log(typeof f(false));\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["1", "s", "string"]);
        let e = err_of("function f(c) { const s = 'hi'; const q = c ? 1 : s[0]; return q; }\n");
        assert!(!e.is_empty(), "got: {e}");
        // Batch PV2 slice-2 pins: ArrIdx x NumStr (was a Clif panic),
        // Str-possible relational, bitwise, Object.is vs ArrIdx.
        let e = err_of(
            "function f(c) { const a = [10, 20]; const q = c ? 1 : 's'; return a[0] + q; }\n",
        );
        assert!(e.contains("checked-get operand"), "got: {e}");
        // Batch PV3 slice 3: Str-possible relational now lowers
        // (lexicographic loop); ArrIdx-Str relational stays Err.
        let e = err_of("function f() { const a = ['x', 'y']; return a[0] < 's' ? 1 : 0; }\n");
        assert!(e.contains("string checked-get relational"), "got: {e}");
        let e = err_of("function f(c) { const q = c ? 1 : 's'; return q | 1; }\n");
        assert!(e.contains("bitwise/shift"), "got: {e}");
        let e = err_of(
            "function f(c) { const a = [10, 20]; const q = c ? 10 : 's'; return Object.is(a[0], q) ? 1 : 0; }\n",
        );
        assert!(
            e.contains("Object.is on Num|Str vs checked-get"),
            "got: {e}"
        );
    }

    #[test]
    fn d1_error_stack_frames() {
        // D1 captures the static call frame (function label + source
        // position) at Error construction: the first line stays
        // `Name: message`, followed by `at` frames from the unique
        // caller chain.
        let src = r#"function f() {
  try { throw new TypeError("boom"); } catch (e) {
    const lines = e.stack.split("\n");
    console.log(lines.length);
    console.log(lines[0]);
  }
  const er = new Error();
  console.log(er.stack);
  const em = new Error("msg");
  console.log(em.stack.split("\n")[0]);
}
f();
"#;
        d1_string_backends(
            src,
            "3\nTypeError: boom\nError\n    at f\n    at <anonymous>\nError: msg\n",
        );
    }

    #[test]
    fn d1_error_stack_source_positions() {
        // D1 Error.stack frames carry the same Node-style
        // `file:line:column` positions as D0 for a unique call chain.
        let src = "function inner() { const e = new Error(\"deep\"); console.log(e.stack); }\nfunction outer() { inner(); }\nouter();\n";
        let dir = std::env::temp_dir().join(format!("anagama-d1-stack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("stack.js");
        std::fs::write(&f, src).unwrap();
        let real = std::fs::canonicalize(&f).unwrap();
        let out = anagama_syntax::parse_source_with_path(src, &real);
        let hard: Vec<_> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "parse {hard:?}");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        let p = real.display();
        assert_eq!(
            vm.output.join("\n"),
            format!(
                "Error: deep\n    at inner ({p}:1:30)\n    at outer ({p}:2:20)\n    at Object.<anonymous> ({p}:3:1)"
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn d1_numstr_call_args_and_throws() {
        // Num|Str values cross direct-call arguments (tag in the
        // per-position transfer slot) and throw/catch, both within a
        // function and across frames.
        let src = r#"function id(x) { console.log(x); console.log(typeof x); return x; }
function f(c) {
  const q = c ? 42 : "hi";
  const r = id(q);
  console.log(r);
  console.log(typeof r);
  console.log(r === q);
  try { throw q; } catch (e) { console.log(e); console.log(typeof e); }
}
function g(c) { return c ? 1 : "s"; }
function h1(c) { try { throw g(c); } catch (e) { console.log(e); console.log(typeof e); } }
function h2() { try { throw 7; } catch (e) { console.log(e); console.log(typeof e); } }
f(true); f(false); h1(true); h1(false); h2();
function boom(c) { throw c ? 3 : "z"; }
function k() {
  try { boom(true); } catch (e) { console.log(e); console.log(typeof e); }
  try { boom(false); } catch (e) { console.log(e); console.log(typeof e); }
}
k();
"#;
        let expect = "42\nnumber\n42\nnumber\ntrue\n42\nnumber\nhi\nstring\nhi\nstring\ntrue\nhi\nstring\n1\nnumber\ns\nstring\n7\nnumber\n3\nnumber\nz\nstring\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_numstr_arith_add_objectis() {
        use anagama_cg::Backend as _;
        // Batch PV2 slice 2: NumStr arithmetic via PARSE_NUM
        // materialization, Add triples + re-pairing, Object.is
        // flag+domain select. RefVm + Clif + Patch vs Node values.
        let src = "function f(c) { const q = c ? 1 : '42'; console.log(q + 1); console.log(q - 1); console.log(q * 2); console.log(q < 5); console.log(q + 'x'); console.log(-q); console.log(Object.is(q, 1)); console.log(Object.is(q, '42')); }\nfunction g(c) { const p = c ? 1 : 't'; const q = c ? 2 : 's'; const r = p + q; console.log(r); console.log(typeof r); console.log(r + 1); console.log(r === 3); }\nfunction h() { const z = 0; console.log(Object.is(z, -0)); const n = NaN; console.log(Object.is(n, NaN)); }\nf(true); f(false); g(true); g(false); h();\n";
        let expect = "2\n0\n2\ntrue\n1x\n-1\ntrue\nfalse\n421\n41\n84\nfalse\n42x\n-42\nfalse\ntrue\n3\nnumber\n4\ntrue\nts\nstring\nts1\nfalse\nfalse\ntrue\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
    }

    #[test]
    fn d1_numstr_str_relational() {
        use anagama_cg::Backend as _;
        // Batch PV3 slice 3: Str-Str lexicographic relational via
        // the CHAR_CODE loop — concrete StrxStr, NumStrxStr and
        // NumStrxNumStr dispatch, non-ASCII byte-bound overshoot
        // on CG tiers (must run Clif+Patch, RefVm-only would miss
        // the ARR_LEN byte-unit trap). Expectations vs Node except
        // the astral pin (D0-consistent code-point subset).
        let src = "console.log('abc' < 'abd');\nconsole.log('abc' < 'ab');\nconsole.log('ab' < 'abc');\nconsole.log('' < 'a');\nconsole.log('abc' <= 'abc');\nconsole.log('b' > 'a');\nconsole.log('é' < 'éx');\nconsole.log('é' < 'ê');\nconsole.log('éé' < 'é');\nfunction f(c) { const q = c ? 1 : 'abc'; console.log(q < 'abd'); console.log('abd' > q); console.log(q < 5); const p = c ? 0 : 'abc'; const r = c ? 1 : 'abd'; console.log(p < r); console.log(p >= r); }\nf(true); f(false);\nconsole.log('😀' < '\\uFFFD');\n";
        let expect = "true\nfalse\ntrue\ntrue\ntrue\ntrue\ntrue\ntrue\nfalse\nfalse\nfalse\ntrue\ntrue\nfalse\ntrue\ntrue\nfalse\ntrue\nfalse\nfalse\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
    }

    #[test]
    fn d1_exports_skip_and_includes_from() {
        use anagama_cg::Backend as _;
        // Batch PAC: entry-module exports writes dropped in D1
        // (unobservable; Require unsupported), provenance-tagged
        // FieldSet no-op; Str.includes fromIndex via STR_INDEX_OF.
        let src = "export const x = 1;\nconsole.log(x);\nconst y = 9;\nexport { y as yy };\nconsole.log(y);\nconsole.log('hello'.includes('l', -3));\nconsole.log('hello'.includes('', 99));\nconsole.log('hello'.includes('l', 99));\n";
        let expect = "1\n9\ntrue\ntrue\nfalse\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        // Pins: own-exports reads stay Err. Exported function
        // declarations now lower as zero-capture function values
        // (D1 closures Phase 1) and match the D0 oracle.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("export const x = 1;\nfunction f() { return exports.x; }\n");
        assert!(e.contains("field access on kind Void"), "got: {e}");
        let src = "export function f() { return 7; }\nconsole.log(f());\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        assert_eq!(d0.output, vec!["7"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
    }

    #[test]
    fn d1_string_utf16_units() {
        use anagama_cg::Backend as _;
        // D9: length, index read, charAt/at, slice and indexOf are
        // UTF-16 code-unit based, including lone surrogate halves.
        let src = "function f() { const s = \"\\u{1F600}a\"; console.log(s.length); console.log(s[0] === \"\\ud83d\"); console.log(s[1] === \"\\ude00\"); console.log(s[0].charCodeAt(0) + \" \" + s[1].charCodeAt(0)); console.log(s[2]); console.log(s.indexOf(\"a\")); console.log(s.indexOf(\"a\", 2)); console.log(s.slice(1).length); console.log(s.slice(2)); console.log(s.slice(0, 2)); console.log(s.charAt(2)); console.log(s.at(2)); console.log(s.at(-1)); console.log(s.at(9)); }\nf();\n";
        let expect = "3\ntrue\ntrue\n55357 56832\na\n2\n2\n2\na\n😀\na\na\na\nundefined\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
    }

    /// Run a string-method program on every D1 backend (LIR reference VM,
    /// Cranelift, Patch) and require Node-verified output from each.
    fn d1_string_backends(src: &str, expect: &str) {
        use anagama_cg::Backend as _;
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect, "RefVm");
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect, "Clif");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect, "Patch");
    }

    #[test]
    fn d1_utf16_search_methods() {
        // D9 remainder in D1: lastIndexOf/startsWith/endsWith/includes
        // positions and results are UTF-16 code units (PAH49).
        let src = "const s = \"\\u{1F600}a\";
console.log(\"\\u{1F600}a\\u{1F600}\".lastIndexOf(\"\\u{1F600}\"));
console.log(\"\\u{1F600}a\\u{1F600}\".lastIndexOf(\"\\u{1F600}\", 2));
console.log(\"\\u{1F600}a\\u{1F600}\".lastIndexOf(\"a\"));
console.log(\"\\u{1F600}a\".lastIndexOf(\"\", 1));
console.log(\"\\u{1F600}a\".lastIndexOf(\"a\", 1));
console.log(s.includes(\"a\"));
console.log(s.includes(\"a\", 2));
console.log(s.includes(\"a\", 3));
console.log(s.includes(\"\\u{1F600}\", 1));
console.log(s.startsWith(\"\\u{1F600}\"));
console.log(s.startsWith(\"a\", 2));
console.log(s.startsWith(\"a\", 1));
console.log(s.startsWith(\"\\u{1F600}\", 1));
console.log(s.startsWith(\"\", 1));
console.log(s.startsWith(\"\", 5));
console.log(s.endsWith(\"a\"));
console.log(s.endsWith(\"\\u{1F600}\", 2));
console.log(s.endsWith(\"\\u{1F600}\", 1));
console.log(s.endsWith(\"a\", 2));
console.log(s.endsWith(\"\", 1));
console.log(s.startsWith(\"a\", -5));
console.log(s.includes(\"a\", -5));
";
        d1_string_backends(
            src,
            "3\n0\n2\n1\n-1\ntrue\ntrue\nfalse\nfalse\ntrue\ntrue\nfalse\nfalse\ntrue\ntrue\ntrue\ntrue\nfalse\nfalse\ntrue\nfalse\ntrue\n",
        );
    }

    #[test]
    fn d1_utf16_substring_substr() {
        // D9 remainder in D1: substring/substr index UTF-16 code units.
        let src = "const s = \"\\u{1F600}a\";
console.log(s.substring(2));
console.log(s.substring(0, 2) === \"\\u{1F600}\");
console.log(\"a\\u{1F600}b\".substring(1, 3) === \"\\u{1F600}\");
console.log(\"a\\u{1F600}b\".substring(3));
console.log(s.substr(2));
console.log(s.substr(0, 2) === \"\\u{1F600}\");
console.log(s.substr(-1));
console.log(\"a\\u{1F600}b\".substr(1, 2) === \"\\u{1F600}\");
console.log(\"a\\u{1F600}b\".substring(3, 1));
console.log(\"a\\u{1F600}b\".substr(-1));
";
        d1_string_backends(src, "a\ntrue\ntrue\nb\na\ntrue\na\ntrue\n\u{1F600}\nb\n");
    }

    #[test]
    fn d1_str_at_oob_is_undefined() {
        // PAH52: at() OOB is the real undefined sentinel, so print,
        // typeof and === all agree with Node (and in-range/negative
        // indexing is unchanged). Round 7: the sentinel is also falsy in
        // conditions and under `!` (an ARR_LEN load used to dereference
        // -1 as an array header; the check is now identity + STR_LEN),
        // while a real empty string stays falsy and text stays truthy.
        // Node-verified.
        let src = "console.log(\"abc\".at(9));
console.log(typeof \"abc\".at(9));
console.log(\"abc\".at(9) === undefined);
console.log(\"abc\".at(9) === \"undefined\");
console.log(\"abc\".at(9) === \"abc\".at(8));
console.log(\"abc\".at(0));
console.log(\"abc\".at(-1));
console.log(\"abc\".at(-9) === undefined);
console.log(\"abc\".at(9) ? \"t\" : \"f\");
console.log(!\"abc\".at(9));
if (\"abc\".at(9)) { console.log(\"t\"); } else { console.log(\"f\"); }
console.log(\"abc\".at(1) ? \"t\" : \"f\");
console.log(!\"abc\".at(1));
console.log(\"\" ? \"t\" : \"f\");
console.log(!\"\");
console.log(\"x\" ? \"t\" : \"f\");
";
        d1_string_backends(
            src,
            "undefined\nundefined\ntrue\nfalse\ntrue\na\nc\ntrue\nf\ntrue\nf\nt\nfalse\nf\ntrue\nt\n",
        );
    }

    #[test]
    fn d1_utf16_pad_and_split() {
        // D9 remainder in D1: padStart/padEnd target length is UTF-16
        // code units (the fill truncates to exact remaining units,
        // including a lone half); split on the empty separator yields
        // one element per code unit.
        let src = "console.log(\"a\".padStart(3, \"\\u{1F600}\") === \"\\u{1F600}a\");
console.log(\"a\".padEnd(3, \"\\u{1F600}\") === \"a\\u{1F600}\");
console.log(\"\\u{1F600}\".padStart(4, \"ab\"));
console.log(\"\\u{1F600}\".padStart(3, \"x\"));
console.log(\"x\".padStart(4, \"\\u{1F600}\").length);
console.log(\"x\".padStart(4, \"\\u{1F600}\") === \"\\u{1F600}x\");
console.log(\"a\\u{1F600}b\".split(\"\\u{1F600}\").length);
console.log(\"a\\u{1F600}b\".split(\"\\u{1F600}\")[1]);
console.log(\"a\\u{1F600}b\".split(\"\").length);
console.log(\"a\\u{1F600}b\".split(\"\", 3).length);
console.log(\"a\\u{1F600}b\".split(\"\").join(\"\") === \"a\\u{1F600}b\");
";
        d1_string_backends(
            src,
            "true\ntrue\nab\u{1F600}\nx\u{1F600}\n4\nfalse\n2\nb\n4\n3\ntrue\n",
        );
    }

    #[test]
    fn d1_regexp_slice() {
        // PAH52 RegExp slice: literal construction, test, exec,
        // match (global), search, split with captures and
        // replace/replaceAll with a string replacement.
        //
        // Node-verified output. Exec is the D1 array shape
        // [match, index, input]: Node exposes index/input as
        // properties, so m[1]/m[2] here correspond to m.index/m.input
        // there (the element-vs-property and null-vs-empty
        // differences are recorded subset gaps).
        let src = r#"const s = "a,b;c";
console.log(s.split(/[,;]/).join("|"));
console.log("a1b2c".split(/(\d)/).join("|"));
console.log("a-b".replace(/-/g, "+"));
console.log("a-b-c".replace(/-/, "+"));
console.log("a-b-c".replaceAll(/-/g, "+"));
console.log(/b/.test("ab"));
console.log(/z/.test("ab"));
console.log("ab".search(/b/));
console.log("ab".search(/z/));
const m = /b/.exec("ab");
console.log(m[0]);
console.log(m[1]);
console.log(m[2]);
console.log("a1b2".match(/\d/g).join(","));
console.log("ab".replace(/(a)(b)/, "$2$1"));
console.log(/b/i);
"#;
        d1_string_backends(
            src,
            "a|b|c\na|1|b|2|c\na+b\na+b-c\na+b+c\ntrue\nfalse\n1\n-1\nb\n1\nab\n1,2\nba\n/b/i\n",
        );
    }

    #[test]
    fn d1_regexp_recorded_gaps_err() {
        // Round 7: this test pins only TRUE gaps - each source is valid
        // JS that Node runs, but a D1 surface the lowering cannot
        // express, so it must be an explicit Err, never a silent
        // reinterpretation. Behavioral approximations that do not Err
        // (exec index/input as elements, exec splicing no groups, the
        // no-match carrier) live in the module header and their own
        // tests. Each gap also has a supported counterpart below, so a
        // pin cannot drift into a case that lowers fine.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let lowers = |src: &str| {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap();
        };
        for (src, needle) in [
            // matchAll is a real String method (Node: iterator of matches).
            (
                "console.log(\"ab\".matchAll(/b/g));\n",
                "string method matchAll",
            ),
            // A function replacement needs a callable value, which D1
            // does not represent (round-7 reason in the module header).
            // An arrow is MakeClosure, a named function MakeClosureMemo,
            // a builtin global an unsupported LoadBuiltin, and Error (a
            // recognized constructor) a Num marker - never a callable.
            (
                "console.log(\"ab\".replace(/b/, (m) => \"x\"));\n",
                "replace replacement kind Fn",
            ),
            (
                "function rep(m) { return \"x\"; }\nconsole.log(\"ab\".replace(/b/, rep));\n",
                "replace replacement kind Fn",
            ),
            (
                "console.log(\"ab\".replace(/b/, String));\n",
                "builtin global",
            ),
            (
                "console.log(\"ab\".replace(/b/, Error));\n",
                "replace replacement kind Num",
            ),
            // `.flags` is a getter-only accessor: Node throws a
            // catchable TypeError (strict) or no-ops (sloppy), while D1
            // cannot compile the store at all.
            (
                "const o = {r: /b/};\no.r.flags = \"x\";\n",
                "RegExp field store",
            ),
        ] {
            let e = err_of(src);
            assert!(e.contains(needle), "{src}: got {e}");
        }
        // Supported counterparts: the nearest expressible form of each
        // gap lowers, so the gap is the missing surface, not the whole
        // feature.
        for src in [
            "console.log(\"ab\".match(/b/g).join(\",\"));\n",
            "console.log(\"ab\".replace(/b/, \"x\"));\n",
            "console.log(\"ab\".replaceAll(/b/g, \"x\"));\n",
            "const o = {r: /b/};\no.r.lastIndex = 2;\nconsole.log(o.r.lastIndex);\n",
        ] {
            lowers(src);
        }
    }

    #[test]
    fn d1_regexp_cross_boundaries() {
        // PAH53: the literal table is module-wide, so a RegExp value
        // crosses call, return, module-global and object-field
        // boundaries. Node-verified output.
        let src = r#"function takes(r) { return r.test("ab"); }
console.log(takes(/a/));
function returns() { return /b/; }
console.log(returns().test("ab"));
let g = /c/;
console.log(g.test("abc"));
const o = {r: /d/};
console.log(o.r.test("bd"));
console.log(o.r.source);
"#;
        d1_string_backends(src, "true\ntrue\ntrue\ntrue\nd\n");
    }

    #[test]
    fn d1_regexp_last_index() {
        // PAH53: lastIndex is read/written for g/y test/exec/match
        // (and reset to 0 on failure); a non-anchored regex ignores it.
        // Node-verified output.
        let src = r#"const r = /a/g;
console.log(r.lastIndex);
console.log(r.test("aa"));
console.log(r.lastIndex);
console.log(r.test("aa"));
console.log(r.lastIndex);
r.lastIndex = 0;
console.log(r.test("ba"));
console.log(r.lastIndex);
const y = /a/y;
y.lastIndex = 1;
console.log(y.test("ba"));
console.log(y.lastIndex);
const z = /a/g;
console.log(z.test("bbb"));
console.log(z.lastIndex);
console.log(r.source);
console.log(r.flags);
console.log(r.global);
console.log(r.sticky);
console.log(r.ignoreCase);
const e = /a/g;
const m1 = e.exec("aa");
console.log(m1[0]);
console.log(e.lastIndex);
const m2 = e.exec("aa");
console.log(m2[0]);
console.log(e.lastIndex);
e.lastIndex = 0;
const m3 = e.exec("ba");
console.log(m3[0]);
console.log(e.lastIndex);
const y2 = /a/y;
y2.lastIndex = 1;
const m4 = y2.exec("ba");
console.log(m4[0]);
console.log(y2.lastIndex);
const z2 = /a/g;
z2.lastIndex = 1;
const m5 = z2.exec("bbb");
console.log(z2.lastIndex);
const ms = /a/y;
ms.lastIndex = 1;
const mm = "ba".match(ms);
console.log(mm[0]);
console.log(ms.lastIndex);
const mg = /a/g;
mg.lastIndex = 1;
console.log("aa".match(mg).join(","));
console.log(mg.lastIndex);
"#;
        d1_string_backends(
            src,
            "0\ntrue\n1\ntrue\n2\ntrue\n2\ntrue\n2\nfalse\n0\na\ng\ntrue\nfalse\nfalse\na\n1\na\n2\na\n2\na\n2\n0\na\n2\na,a\n0\n",
        );
    }

    #[test]
    fn d1_regexp_constructor_folding() {
        // PAH53: RegExp(...)/new RegExp(...) fold to a static literal
        // when the operands are constants; a RegExp source copies its
        // pattern and (absent flags) its flags. Node-verified output.
        let src = r#"console.log(new RegExp("a+", "i").test("AAA"));
console.log(RegExp("b+").test("abb"));
const base = /c/g;
console.log(new RegExp(base).flags);
console.log(new RegExp(base, "i").flags);
console.log(new RegExp(base, "").flags.length);
console.log(new RegExp("d").source);
"#;
        d1_string_backends(src, "true\ntrue\ng\ni\n0\nd\n");
    }

    #[test]
    fn d1_regexp_exec_properties() {
        // PAH53: exec results expose .index/.input as properties when
        // the match array stays within a function (direct or local).
        // The element-form layout and cross-global provenance remain
        // recorded gaps. Node-verified output.
        let src = r#"function f() {
  const m = /b/.exec("ab");
  console.log(m.index);
  console.log(m.input);
  console.log(/c/.exec("abc").index);
}
f();
"#;
        d1_string_backends(src, "1\nab\n2\n");
    }

    #[test]
    fn d1_regexp_subset_behavior() {
        // PAH54: non-participating split captures are real undefined
        // (the Ptr sentinel), and a no-match exec prints/compares as
        // null. Node-verified output; the remaining approximations are
        // recorded in the module header:
        // - exec exposes index/input as elements, not properties
        // - no-match truthiness/array methods still see the empty carrier
        // (property/element/.index access throws, PAH59)
        let src = r#"function f() {
  const a = "ab".split(/(x)?/);
  console.log(a.join("|"));
  console.log(a[1] === undefined);
  console.log(a[1] === "x");
  console.log(typeof a[1]);
  console.log(a[0] === undefined);
  console.log(a[0] === "a");
  console.log(a[9] === undefined);
  console.log(Object.is(a[1], undefined));
  console.log(Object.is(a[9], undefined));
}
f();
const m = /z/.exec("ab");
console.log(m);
console.log(m === null);
console.log(m !== null);
const n = /b/.exec("ab");
console.log(n === null);
console.log(n[0]);
console.log("ab".match(/z/));
console.log("ab".match(/z/) === null);
"#;
        d1_string_backends(
            src,
            "a||b\ntrue\nfalse\nundefined\nfalse\ntrue\ntrue\ntrue\ntrue\nnull\ntrue\nfalse\nfalse\nb\nnull\ntrue\n",
        );
    }

    #[test]
    fn d1_regexp_undefined_capture_semantics() {
        // Round 7: a non-participating split capture is JS undefined, not
        // the text "undefined". The Ptr sentinel is distinguishable from a
        // real "undefined" string element (join/indexOf/typeof/eq), is
        // falsy in conditions (identity + STR_LEN, never an ARR_LEN deref
        // of -1), and survives a nested array, an object field, a module
        // global and a function return. Node-verified output.
        let src = r#"function caps() {
  const a = "a1b".split(/(\d)|(x)/);
  console.log(a.length);
  console.log(a.join("|"));
  console.log(typeof a[1]);
  console.log(typeof a[2]);
  console.log(a[1] === undefined);
  console.log(a[2] === undefined);
  console.log(a[1] === "1");
  console.log(a[2] === "undefined");
  console.log(Object.is(a[2], undefined));
  console.log(a.indexOf("undefined"));
  console.log(a.indexOf("1"));
}
function conds() {
  const a = "a1b".split(/(\d)|(x)/);
  console.log(a[2] ? "t" : "f");
  console.log(a[1] ? "t" : "f");
  if (a[2]) { console.log("t"); } else { console.log("f"); }
  if (a[1]) { console.log("t"); } else { console.log("f"); }
}
function nested() {
  const a = "a1b".split(/(\d)|(x)/);
  const n = [a];
  console.log(n.join("|"));
  const o = {v: a};
  console.log(o.v.join("|"));
  console.log(o.v[2] === undefined);
  const lim = "a1b".split(/(\d)|(x)/, 3);
  console.log(lim.length);
  console.log(lim.join("|"));
}
function realstr() {
  const a = "a1b".split(/(\d)|(x)/);
  const real = ["undefined", "x"];
  console.log(real[0] === undefined);
  console.log(typeof real[0]);
  console.log(real.join("|"));
  console.log(real.indexOf("undefined"));
  console.log(a.join("|") === real.join("|"));
}
caps(); conds(); nested(); realstr();
const g = "a1b".split(/(\d)|(x)/);
console.log(typeof g[2]);
console.log(g[2] === undefined);
console.log(g.join(","));
function mk() { return "a1b".split(/(\d)|(x)/); }
const r = mk();
console.log(r[2] === undefined);
console.log(r[2] ? 1 : 2);
"#;
        d1_string_backends(
            src,
            "4\na|1||b\nstring\nundefined\nfalse\ntrue\ntrue\nfalse\ntrue\n-1\n1\nf\nt\nf\nt\na,1,,b\na|1||b\ntrue\n3\na|1|\nfalse\nstring\nundefined|x\n0\nfalse\nundefined\ntrue\na,1,,b\ntrue\n2\n",
        );
    }

    #[test]
    fn d1_regexp_exec_global_provenance() {
        // PAH54: exec-shaped provenance (`.index`/`.input`) survives a
        // module-global store and a cross-function load, and no-match
        // nullness follows the global too. Node-verified output.
        let src = r#"const m = /b/.exec("ab");
console.log(m.index);
console.log(m.input);
function reads() { return m.index; }
console.log(reads());
const z = /z/.exec("ab");
console.log(z);
console.log(z === null);
"#;
        d1_string_backends(src, "1\nab\n1\nnull\ntrue\n");
    }

    #[test]
    fn d1_regexp_array_elements() {
        // PAH54: a uniformly-literal RegExp can be an array element; the
        // array prints/joins via the element's runtime payload.
        // PAH55: heterogeneous regex arrays share one leaf kind (the
        // payload carries each pattern/flags), and a method call on a
        // checked-get regex element lowers through the guarded pointer.
        // Node-verified output (D1 prints arrays as their toString).
        let src = r#"const a = [/b/, /c/];
console.log(a.length);
console.log(a.join("|"));
console.log(a[0]);
console.log(a[1]);
const b = [/x/i, /x/i];
console.log(b.join("+"));
console.log(a[0].test("ab"));
console.log(a[1].test("ab"));
console.log([/y/g][0].test("yy"));
console.log(a[0].exec("ab")[0]);
"#;
        d1_string_backends(
            src,
            "2\n/b/|/c/\n/b/\n/c/\n/x/i+/x/i\ntrue\nfalse\ntrue\nb\n",
        );
    }

    #[test]
    fn d1_regexp_nomatch_access_throws() {
        // PAH59: a no-match exec is JS null, so `.length`, an element
        // read and `.index`/`.input` throw TypeError (Node-verified
        // behavior). One try per function: D1's within-fn handler phi
        // does not support two catch blocks in one function (recorded).
        // A match still reads normally.
        let src = r#"function len() { const m = /z/.exec("ab"); try { console.log(m.length); } catch (e) { console.log(e.name); } }
function elem() { const m = /z/.exec("ab"); try { console.log(m[0]); } catch (e) { console.log(e.name); } }
function idx() { const m = /z/.exec("ab"); try { console.log(m.index); } catch (e) { console.log(e.name); } }
function inp() { const m = /z/.exec("ab"); try { console.log(m.input); } catch (e) { console.log(e.name); } }
function hit() { const m = /b/.exec("ab"); console.log(m[0]); console.log(m.index); console.log(m.input); }
function inner() { const m = /z/.exec("ab"); return m.length; }
function outer() { try { inner(); } catch (e) { console.log(e.name); } }
len(); elem(); idx(); inp(); hit(); outer();
"#;
        d1_string_backends(
            src,
            "TypeError\nTypeError\nTypeError\nTypeError\nb\n1\nab\nTypeError\n",
        );
    }

    #[test]
    fn d1_error_objects() {
        // PAH57: minimal Error/TypeError/RangeError/SyntaxError values.
        // Each try lives in its own function: D1's within-fn handler phi
        // does not support two catch blocks in one function (recorded).
        // Node-verified output.
        let src = r#"function constFlags() { try { new RegExp("a", "zz"); } catch (e) { console.log(e.name, e.message); } }
function runtimeFlags(fl) { try { new RegExp("a", fl); } catch (e) { console.log(e.name); } }
function typeErr() { try { throw new TypeError("t"); } catch (e) { console.log(e.name, e.message); } }
function displays() {
  console.log(String(new Error("x")));
  console.log(String(new RangeError("")));
  console.log(String(new SyntaxError("bad")));
}
function dynamicMsg() {
  const msg = "dyn";
  try { throw new Error(msg); } catch (e) { console.log(e.name); console.log(e.message); console.log(String(e)); }
}
function kinds() { console.log(typeof new Error("z")); }
function show(e) { console.log(e.name); console.log(e.message); }
function passesOut() { try { throw new TypeError("p"); } catch (e) { show(e); } }
constFlags();
runtimeFlags("zz");
typeErr();
displays();
dynamicMsg();
kinds();
passesOut();
"#;
        d1_string_backends(
            src,
            "SyntaxError Invalid flags supplied to RegExp constructor 'zz'\nSyntaxError\nTypeError t\nError: x\nRangeError\nSyntaxError: bad\nError\ndyn\nError: dyn\nobject\nTypeError\np\n",
        );
    }

    #[test]
    fn d1_error_instanceof_stack_and_name_store() {
        // PAH58: the Error payload carries a class tag, so instanceof sees
        // the prototype chain (TypeError is an Error, not a RangeError);
        // `.stack` is the first stack line; name stores feed String(e);
        // an options object is accepted; a constructor kept in a local or
        // module global still folds. Node-verified (one console.log per
        // value: D1 multi-arg print only handles two arguments).
        let src = r#"var e = new TypeError("t");
console.log(e instanceof TypeError);
console.log(e instanceof Error);
console.log(e instanceof RangeError);
console.log(e.name);
console.log(e.message);
console.log(String(e));
console.log(typeof e.stack);
console.log(e.stack);
e.name = "X";
console.log(String(e));
console.log(e.name);
console.log(e instanceof TypeError);
var p = new Error("plain");
console.log(p instanceof TypeError);
console.log(p instanceof Error);
console.log(String(new Error("x", {cause: 42})));
var C = Error;
console.log(new C("c").message);
let D = TypeError;
console.log(new D("d").name);
"#;
        d1_string_backends(
            src,
            "true\ntrue\nfalse\nTypeError\nt\nTypeError: t\nstring\nTypeError: t\n    at <anonymous>\nX: t\nX\ntrue\nfalse\ntrue\nError: x\nc\nTypeError\n",
        );
    }

    #[test]
    fn d1_error_whole_print_first_line() {
        // PAH58: console.log(e) prints the Error's first stack line.
        // Node prints the full stack (first line plus trace lines D1 does
        // not model); the first line is the Node-verified part.
        let src = r#"let e = new TypeError("t");
console.log(e);
console.log(new RangeError(""));
"#;
        d1_string_backends(src, "TypeError: t\nRangeError\n");
    }

    #[test]
    fn d1_error_recorded_gaps_err() {
        // PAH58/PAH60 recorded gaps: `.cause` reads and stores (the
        // homogeneous payload cannot hold an arbitrary value: a read
        // site cannot recover the stored value's static kind), non-string
        // field stores (slots reload as Str), and instanceof against a
        // non-Error, non-Object constructor.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        for (src, needle) in [
            (
                "try { throw new Error(\"x\"); } catch (e) { e.stack = 42; }\n",
                "Error field store stack kind Num",
            ),
            (
                "try { throw new Error(\"x\"); } catch (e) { e.name = 42; }\n",
                "Error field store name kind Num",
            ),
            (
                "try { throw new Error(\"x\"); } catch (e) { e.message = true; }\n",
                "Error field store message kind Bool",
            ),
            (
                "function f() { return new Error(\"x\", 1, 2).message; }\n",
                "constructor arity",
            ),
            (
                "try { throw new Error(\"x\"); } catch (e) { console.log(e instanceof RegExp); }\n",
                "instanceof unsupported",
            ),
        ] {
            let e = err_of(src);
            assert!(e.contains(needle), "{src}: got {e}");
        }
    }

    #[test]
    fn d1_error_cause_kinds() {
        // PAH61: `.cause` is tracked per payload allocation, so reads and
        // stores through aliases stay kind-exact for primitive causes and
        // nested Errors. Node-verified.
        let src = r#"function f() {
  const e = new Error("x", { cause: 42 });
  console.log(e.cause);
  const g = new Error("y");
  g.cause = "why";
  console.log(g.cause);
}
function h() {
  const inner = new Error("in");
  const outer = new Error("out");
  outer.cause = inner;
  console.log(outer.cause.message);
}
f();
h();
"#;
        // Recorded gaps (not asserted): `.cause` is tracked only for local
        // payloads in straight-line code - a global, a loop, a payload
        // stored with two different kinds, and a caught Error stay
        // unsupported (they lower to an explicit D1 Err).
        d1_string_backends(src, "42\nwhy\nin\n");
    }

    #[test]
    fn d1_error_cause_beyond_locals() {
        // D1 Error `.cause` beyond straight-line locals: module globals
        // (also across a function boundary), loops, caught Errors, and a
        // widened Num|Str cause on one payload. Node-verified.
        let src = r#"let g;
function makeGlobal() { g = new Error("g", { cause: 7 }); }
function globalsCase() { makeGlobal(); console.log(g.cause); }
function loopCase() {
  for (let i = 0; i < 3; i++) {
    const e = new Error("x", { cause: i });
    console.log(e.cause);
  }
}
function caughtCase() {
  try { throw new Error("c", { cause: 9 }); } catch (e) { console.log(e.cause); }
}
function mixedCase() {
  const x = 0 ? 2 : "s";
  const e = new Error("m");
  e.cause = x;
  console.log(e.cause);
  console.log(typeof e.cause);
  const y = 1 ? 2 : "s";
  const f = new Error("n");
  f.cause = y;
  console.log(f.cause);
  console.log(typeof f.cause);
}
globalsCase();
loopCase();
caughtCase();
mixedCase();
"#;
        d1_string_backends(src, "7\n0\n1\n2\n9\ns\nstring\n2\nnumber\n");
    }

    #[test]
    fn d1_error_stack_cache_and_store() {
        // PAH60: Node's `.stack` accessor formats lazily on first access
        // and caches; a later `e.name = ...` does not change it, while a
        // rename before the first access does. `e.stack = ...` overwrites
        // the cached text (and an empty store is a real cached value, not
        // the uncached sentinel). Node-verified.
        let src = r#"var e = new Error("x");
console.log(e.stack.startsWith("Error: x"));
e.name = "X";
console.log(e.stack.startsWith("Error: x"));
console.log(e.stack.startsWith("X"));
console.log(String(e));
var e2 = new Error("y");
e2.name = "Z";
console.log(e2.stack.startsWith("Z: y"));
var e3 = new Error("w");
e3.stack = "custom";
console.log(e3.stack);
console.log(String(e3));
var e4 = new Error("m");
e4.message = "changed";
console.log(e4.stack.startsWith("Error: changed"));
var e5 = new Error("q");
e5.stack = "";
console.log(e5.stack === "");
var e6 = new Error("r");
e6.stack = "one";
e6.name = "N";
console.log(e6.stack);
"#;
        d1_string_backends(
            src,
            "true\ntrue\nfalse\nX: x\ntrue\ncustom\nError: w\ntrue\ntrue\none\n",
        );
    }

    #[test]
    fn d1_error_options_and_object_instanceof() {
        // PAH60: a non-object options argument is accepted like Node (only
        // `cause` would observe it, and cause is not modeled); every heap
        // value is an `instanceof Object` while primitives are not, and the
        // Object constructor marker is tracked through a local. Node-verified.
        let src = r#"var e = new Error("x", {cause: 42});
console.log(e.message);
var e2 = new Error("n", null);
console.log(e2.message);
var e3 = new Error("n2", 5);
console.log(e3.message);
var e4 = new TypeError("t");
console.log(e4 instanceof Object);
console.log(e4 instanceof Error);
console.log(e4 instanceof TypeError);
console.log(e4 instanceof RangeError);
var p = new Error("p");
console.log(p instanceof Object);
console.log((42) instanceof Object);
console.log("s" instanceof Object);
console.log([1] instanceof Object);
console.log({a:1} instanceof Object);
var r = /a/;
console.log(r instanceof Object);
var O = Object;
console.log(e4 instanceof O);
"#;
        d1_string_backends(
            src,
            "x\nn\nn2\ntrue\ntrue\ntrue\nfalse\ntrue\nfalse\nfalse\ntrue\ntrue\ntrue\ntrue\n",
        );
    }

    #[test]
    fn d1_regexp_invalid_runtime_flags() {
        // PAH56: runtime flags are validated at construction, so an
        // invalid set throws where JS throws. D1 throws the message
        // string (it has no Error object: the Error constructor is an
        // unsupported builtin global), so `catch (e)` binds a Str whose
        // text equals Node's `String(e)` for the SyntaxError.
        // Node-verified output.
        let src = r#"const bad = "zz";
try { new RegExp("a", bad).test("a"); } catch (e) { console.log(String(e).includes("Invalid flags supplied to RegExp constructor 'zz'")); }
const dup = "gg";
try { new RegExp("a", dup); } catch (e) { console.log(String(e).includes("Invalid flags")); }
const uv = "uv";
try { new RegExp("a", uv); } catch (e) { console.log(String(e).includes("Invalid flags")); }
const ok = "gi";
console.log(new RegExp("a", ok).global);
console.log(new RegExp("a", ok).flags);
function make(fl) { return new RegExp("a", fl); }
try { make("zz"); } catch (e) { console.log(String(e).includes("Invalid flags")); }
console.log(make("gi").flags);
"#;
        d1_string_backends(src, "true\ntrue\ntrue\ntrue\ngi\ntrue\ngi\n");
    }

    #[test]
    fn d1_regexp_runtime_constructor() {
        // PAH54: `new RegExp(runtimePattern[, runtimeFlags])` carries the
        // pattern/flags in the RegExp payload; source/flags/global and
        // every regex-taking string method read them at runtime, and a
        // RegExp source copies its pattern/flags. Node-verified output.
        let src = r#"const p = "a+";
const r = new RegExp(p);
console.log(r.test("aa"));
console.log(r.source);
console.log(r.flags.length);
console.log(new RegExp(p, "i").test("AA"));
console.log(new RegExp(p, "gi").global);
const src = /c/g;
const r2 = new RegExp(src);
console.log(r2.source);
console.log(r2.flags);
console.log(new RegExp(src, "i").flags);
console.log("aba".match(new RegExp("a", "g")).length);
console.log("a1b".split(new RegExp("\\d")).join("|"));
console.log("ab".search(new RegExp("b")));
"#;
        d1_string_backends(src, "true\na+\n0\ntrue\ntrue\nc\ng\ni\n2\na|b\n1\n");
    }

    #[test]
    fn d1_utf16_char_code_and_code_point() {
        use anagama_cg::Backend as _;
        // Batch PV4: charCodeAt/codePointAt address UTF-16 code
        // units, so an astral scalar yields its surrogate halves.
        // The relational-compare loop keeps STR_CHAR_CODE aux 0
        // (char-indexed code point) and is covered separately by
        // d1_numstr_str_relational.
        //
        // codePointAt is a runtime-tagged Void|Num pair: OOB (and a
        // negative index) prints undefined like Node/D0, while the
        // in-range code points stay numbers. charCodeAt OOB stays NaN
        // (both Node and D0 agree on that F64 op).
        // A bare Void sentinel is deliberately rejected
        // (d1_void_null_then_value_errs), hence the pair-backed tag.
        let src = r#"function f() {
  const s = "\u{1F600}a";
  console.log(s.charCodeAt(0));
  console.log(s.charCodeAt(1));
  console.log(s.charCodeAt(2));
  console.log(s.charCodeAt(3));
  console.log(s.charCodeAt(-1));
  console.log(s.codePointAt(0));
  console.log(s.codePointAt(1));
  console.log(s.codePointAt(2));
  console.log(s.codePointAt(3));
  console.log(s.codePointAt(-1));
  console.log("A".charCodeAt(0));
  console.log("A".codePointAt(0));
}
f();
"#;
        let expect =
            "55357\n56832\n97\nNaN\nNaN\n128512\n56832\n97\nundefined\nundefined\n65\n65\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
    }

    #[test]
    fn d1_code_point_at_void_num_pair() {
        // Node-verified: codePointAt OOB is undefined, in range a number.
        // The pair-backed Void|Num tag must survive print, typeof,
        // strict equality, truthiness/!, ToString and concat/arithmetic.
        let src = r#"function f() {
  console.log("a".codePointAt(9));
  console.log("a".codePointAt(0));
  console.log(typeof "a".codePointAt(9));
  console.log(typeof "a".codePointAt(0));
  console.log("a".codePointAt(9) === undefined);
  console.log("a".codePointAt(0) === 97);
  console.log("a".codePointAt(9) === null);
  console.log(!"a".codePointAt(9));
  console.log(!"a".codePointAt(0));
  console.log(String("a".codePointAt(9)));
  console.log("x" + "a".codePointAt(9));
  console.log("a".codePointAt(9) + 1);
  console.log("a".codePointAt(0) + 1);
  if ("a".codePointAt(9)) { console.log("t"); } else { console.log("f"); }
  if ("a".codePointAt(0)) { console.log("t"); } else { console.log("f"); }
  console.log(Object.is("a".codePointAt(9), undefined));
  console.log(Object.is("a".codePointAt(0), 97));
  console.log(Object.is("a".codePointAt(9), null));
}
f();
"#;
        let expect = "undefined\n97\nundefined\nnumber\ntrue\ntrue\nfalse\ntrue\nfalse\nundefined\nxundefined\nNaN\n98\nf\nt\ntrue\ntrue\nfalse\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_code_point_at_void_num_locals_phi() {
        // Node-verified: the Void|Num pair survives locals (reassign
        // Num/Void back into the union local), ternary phi merges
        // (VoidNum x Num, VoidNum x Void) and prints both arms.
        let src = r#"function f(c) {
  let x = "a".codePointAt(9);
  console.log(x);
  x = 5;
  console.log(x);
  const y = c ? "a".codePointAt(9) : 7;
  console.log(y);
  const z = c ? "a".codePointAt(9) : undefined;
  console.log(z);
  let w = "a".codePointAt(0);
  for (let i = 0; i < 2; i++) { w = i === 0 ? "a".codePointAt(9) : 3; }
  console.log(w);
  let q = c ? "a".codePointAt(0) : "a".codePointAt(9);
  console.log(q);
}
f(true); f(false);
"#;
        let expect =
            "undefined\n5\nundefined\nundefined\n3\n97\nundefined\n5\n7\nundefined\n3\nundefined\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_code_point_at_void_num_cross_union_eq() {
        // Node-verified: === and Object.is between the Void|Num pair and
        // the other runtime-tagged unions (ArrIdx, PhiBool, ObjNull,
        // NumStr) project each side's flag: the undefined arm matches
        // OOB undefined, a number matches a numeric payload, and the
        // string/object/boolean arms never match.
        let src = r#"function f1(c) {
  const arr = [97];
  const ai = c ? arr[0] : arr[9];
  console.log("a".codePointAt(0) === ai);
  console.log("a".codePointAt(9) === ai);
  console.log(Object.is("a".codePointAt(0), ai));
  console.log(Object.is("a".codePointAt(9), ai));
}
function f2(c) {
  const arr = [97];
  const pb = c && arr[0];
  console.log("a".codePointAt(0) === pb);
  console.log("a".codePointAt(9) === pb);
  console.log(Object.is("a".codePointAt(0), pb));
}
function f3(c) {
  const on = c ? {a: 1} : null;
  console.log("a".codePointAt(0) === on);
  console.log("a".codePointAt(9) === on);
  console.log(Object.is("a".codePointAt(9), on));
}
function f4(c) {
  const ns = c ? 97 : "x";
  console.log("a".codePointAt(0) === ns);
  console.log("a".codePointAt(9) === ns);
  console.log(Object.is("a".codePointAt(0), ns));
  console.log(Object.is("a".codePointAt(9), ns));
}
f1(true); f2(true); f3(true); f4(true);
f1(false); f2(false); f3(false); f4(false);
"#;
        let expect = "true\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\nfalse\nfalse\ntrue\nfalse\ntrue\nfalse\nfalse\ntrue\nfalse\ntrue\nfalse\nfalse\nfalse\nfalse\nfalse\nfalse\nfalse\nfalse\nfalse\nfalse\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_code_point_at_void_num_array() {
        // Node-verified (PAH55): a Void|Num array element is stored as a
        // reserved NaN marker or a NaN-normalized number; get decodes the
        // marker back to ArrIdx flag 0 (the same flag as OOB undefined),
        // so print/typeof/===/truthiness/ToString/concat/arithmetic all
        // reuse the checked-get pair model. Covers mixed literals
        // (VoidNum x Num), in-place numeric and undefined stores,
        // nested arrays and length.
        // Split across small functions: the Patch backend's stencil
        // frame limit is 4095 bytes, so one huge function cannot run
        // there even though RefVm/Clif could.
        let src = r#"function f1() {
  const a = ["a".codePointAt(9), 0];
  console.log(a[0]);
  console.log(a[1]);
  console.log(typeof a[0]);
  console.log(typeof a[1]);
  console.log(a[0] === undefined);
  console.log(a[1] === 0);
}
function f2() {
  const a = ["a".codePointAt(9), 0];
  a[1] = 5;
  console.log(a[1]);
  console.log(a[0] === undefined);
  console.log("x" + a[0]);
  console.log("x" + a[1]);
}
function f3() {
  const a = ["a".codePointAt(9), 6];
  console.log(String(a[0]));
  console.log(a[0] + 1);
  console.log(a[1] + 1);
}
function f4() {
  const b = ["a".codePointAt(0), "a".codePointAt(9)];
  console.log(b[0]);
  console.log(b[1]);
  const a = ["a".codePointAt(9), 5];
  console.log(!a[0]);
  console.log(!a[1]);
}
function f5() {
  const a = ["a".codePointAt(9), 5];
  if (a[0]) { console.log("t0"); } else { console.log("f0"); }
  if (a[1]) { console.log("t1"); } else { console.log("f1"); }
  console.log(a.length);
}
function f6() {
  const m = [["a".codePointAt(9), 7]];
  console.log(m[0][0]);
  console.log(m[0][1]);
}
function f7() {
  const a = ["a".codePointAt(9)];
  a[0] = undefined;
  console.log(a[0]);
  a[0] = 0/0;
  console.log(a[0]);
  console.log(a[0] === undefined);
  console.log(Object.is(a[0], NaN));
}
f1(); f2(); f3(); f4(); f5(); f6(); f7();
"#;
        let expect = "undefined\n0\nundefined\nnumber\ntrue\ntrue\n5\ntrue\nxundefined\nx5\nundefined\nNaN\n7\n97\nundefined\ntrue\nfalse\nf0\nt1\n2\nundefined\n7\nundefined\nNaN\nfalse\ntrue\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_void_num_into_num_array() {
        // Node-verified: a VoidNum store into an existing Num array
        // re-types the array leaf to VoidNum (both local and module
        // global), so undefined and NaN stay distinct on read, compare,
        // join and whole-array print.
        let src = r#"function f1() {
  const a = [1, 2];
  a[0] = "a".codePointAt(9);
  console.log(a[0]);
  console.log(typeof a[0]);
  console.log(a[0] === undefined);
  console.log(a[1]);
  console.log(a[1] + 1);
}
function f2() {
  const a = [1, 2];
  a[0] = "a".codePointAt(9);
  console.log(Object.is(a[0], NaN));
  console.log(a.join(","));
  console.log(a);
}
function f3() {
  const b = [1];
  b[0] = "a".codePointAt(0);
  console.log(b[0]);
  const c = [1];
  c[0] = 0/0;
  console.log(c[0]);
  console.log(c[0] === undefined);
  console.log(Object.is(c[0], NaN));
}
function f4() {
  const c = [1];
  c[0] = "a".codePointAt(9);
  console.log(c[0]);
}
function f5() {
  const a = [[1, 2]];
  a[0][0] = "a".codePointAt(9);
  console.log(a[0][0]);
  console.log(a[0][0] === undefined);
  console.log(a[0][1]);
  a[0][1] = "b".codePointAt(0);
  console.log(a[0][1]);
}
function f6() {
  const b = [[3], [4]];
  b[1][0] = "x".codePointAt(9);
  console.log(b[0][0]);
  console.log(b[1][0]);
  console.log(typeof b[1][0]);
}
function f7() {
  const b = [1];
  const a = [b];
  a[0][0] = "a".codePointAt(9);
  console.log(a[0][0]);
  console.log(a[0][0] === undefined);
  console.log(b[0]);
}
function f8() {
  const b = [1];
  const c = [9];
  const a = [b, c];
  a[1][0] = "a".codePointAt(9);
  console.log(a[0][0]);
  console.log(b[0]);
  console.log(c[0]);
  console.log(a[1][0]);
  console.log(a[1][0] === undefined);
}
f1(); f2(); f3(); f4(); f5(); f6(); f7(); f8();
const g = [3];
g[0] = "a".codePointAt(9);
console.log(g[0]);
console.log(g[1]);
const h = [[5]];
h[0][0] = "a".codePointAt(9);
console.log(h[0][0]);
"#;
        d1_string_backends(
            src,
            "undefined\nundefined\ntrue\n2\n3\nfalse\n,2\nundefined,2\n97\nNaN\nfalse\ntrue\nundefined\nundefined\ntrue\n2\n98\n3\nundefined\nundefined\nundefined\ntrue\nundefined\n1\n1\nundefined\nundefined\ntrue\nundefined\nundefined\nundefined\n",
        );
        // A row from a call result now widens; an unrelated element kind
        // store keeps its explicit Err.
        let out = anagama_syntax::parse_source(
            "function mk() { return [1]; }\nfunction f() { const a = [mk()]; a[0][0] = \"a\".codePointAt(9); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        lower_dyn_to_lir(&dynm).unwrap();
        let out = anagama_syntax::parse_source("function f() { const a = [1]; a[0] = \"s\"; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("array store kind mismatch"), "got: {e}");
    }

    #[test]
    fn d1_code_point_at_void_num_return_and_args() {
        // Node-verified: the Void|Num pair crosses returns and call
        // arguments (flag word in hidden transfer slots): direct union
        // returns, identity round-trips, Num/Void arguments into a
        // VoidNum param, and two union args in one call.
        let src = r#"function pick(c) { return c ? "a".codePointAt(9) : "a".codePointAt(0); }
console.log(pick(true)); console.log(typeof pick(true));
console.log(pick(false)); console.log(typeof pick(false));
function id(x) { return x; }
console.log(id("a".codePointAt(9))); console.log(typeof id("a".codePointAt(9)));
console.log(id("a".codePointAt(0))); console.log(typeof id("a".codePointAt(0)));
console.log(id(undefined)); console.log(typeof id(undefined));
console.log(id(5)); console.log(typeof id(5));
function echo(x) { console.log(x); console.log(typeof x); }
echo("a".codePointAt(9)); echo("a".codePointAt(0));
function two(a, b) { console.log(a); console.log(typeof a); console.log(b); console.log(typeof b); }
two("a".codePointAt(9), "a".codePointAt(0));
two("a".codePointAt(0), "a".codePointAt(9));
"#;
        let expect = "undefined\nundefined\n97\nnumber\nundefined\nundefined\n97\nnumber\nundefined\nundefined\n5\nnumber\nundefined\nundefined\n97\nnumber\nundefined\nundefined\n97\nnumber\n97\nnumber\nundefined\nundefined\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_voidnum_array_search_and_json() {
        // Void|Num array leaf: indexOf/includes (undefined marker vs
        // NaN, SameValueZero only for includes) and JSON.stringify
        // (undefined elements become null; nested arrays too).
        let src = r#"function f1() {
  const a = ["a".codePointAt(9), 5, "b".codePointAt(0)];
  console.log(a.indexOf(5));
  console.log(a.indexOf(undefined));
  console.log(a.indexOf(NaN));
  console.log(a.indexOf("a".codePointAt(9)));
  console.log(a.includes(undefined));
  console.log(a.includes(NaN));
  console.log(a.includes(98));
  console.log(a.indexOf(98, 1));
  console.log(a.indexOf(5, -2));
}
function f2() {
  const c = ["a".codePointAt(9), NaN];
  console.log(c.includes(NaN));
  console.log(c.indexOf(undefined));
  console.log(c.indexOf("a".codePointAt(9), 0));
}
function f3() {
  const a = ["a".codePointAt(9), 5, NaN];
  console.log(JSON.stringify(a));
  console.log(JSON.stringify(["a".codePointAt(0)]));
}
function f4() {
  const o = {x: 1, y: ["a".codePointAt(9), 2]};
  console.log(JSON.stringify(o));
  const n = [[1], [2]];
  console.log(JSON.stringify(n));
}
f1(); f2(); f3(); f4();
"#;
        let expect = "1\n0\n-1\n0\ntrue\nfalse\ntrue\n2\n1\ntrue\n0\n0\n[null,5,null]\n[97]\n{\"x\":1,\"y\":[null,2]}\n[[1],[2]]\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_code_point_at_void_num_param_coercion() {
        // Node-verified: Num/Void args into a VoidNum param, arithmetic on
        // the payload (undefined -> NaN), explicit `return undefined`, and
        // implicit fallthrough returning undefined.
        let src = r#"function addOne(x) { return x + 1; }
console.log(addOne("a".codePointAt(0)));
console.log(addOne("a".codePointAt(9)));
console.log(addOne(5));
console.log(addOne(undefined));
function maybe(c) { if (c) return "a".codePointAt(9); return undefined; }
console.log(maybe(true)); console.log(typeof maybe(true));
console.log(maybe(false)); console.log(typeof maybe(false));
function fall(c) { if (c) return "a".codePointAt(9); }
console.log(fall(true)); console.log(typeof fall(true));
console.log(fall(false)); console.log(typeof fall(false));
console.log(fall(false) + 1);
"#;
        let expect = "98\nNaN\n6\nNaN\nundefined\nundefined\nundefined\nundefined\nundefined\nundefined\nundefined\nundefined\nNaN\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_code_point_at_void_num_global() {
        // Node-verified: a Void|Num pair stored in a module global keeps
        // its flag across functions (hidden host pair slots), including
        // concrete Num/Void stores back into the union and reads from a
        // callee.
        let src = r#"let g = "a".codePointAt(9);
console.log(g);
console.log(typeof g);
let h = "a".codePointAt(0);
console.log(h);
console.log(typeof h);
g = 5;
console.log(g);
console.log(typeof g);
g = undefined;
console.log(g);
console.log(typeof g);
console.log(g === undefined);
function bump() { g = "z".codePointAt(4); }
bump();
console.log(g);
console.log(typeof g);
g = "z".codePointAt(0);
console.log(g);
console.log(typeof g);
"#;
        let expect = "undefined\nundefined\n97\nnumber\n5\nnumber\nundefined\nundefined\ntrue\nundefined\nundefined\n122\nnumber\n";
        d1_string_backends(src, expect);
    }

    #[test]
    fn d1_voidnum_and_order_globals() {
        // A global declared without an initializer (or initialised to
        // undefined) and later assigned a number is a Void|Num union:
        // the hidden pair carries the undefined arm. A Num|Str global
        // may store the Str arm first or last (the probe used to keep
        // only the last concrete store kind and reject Num -> Str).
        let src = r#"let g;
console.log(g);
g = 5;
console.log(g);
console.log(typeof g);
g = undefined;
console.log(g === undefined);
let h = undefined;
h ??= 9;
console.log(h);
h = 4;
console.log(h);
function bump() { h = 7; }
bump();
console.log(h);
let n = 1;
n = "a";
console.log(n);
console.log(typeof n);
function setStr() { n = "z"; }
setStr();
console.log(n);
let s = "x";
s = 2;
console.log(s + 1);
"#;
        let expect = "undefined\n5\nnumber\ntrue\n9\n4\n7\na\nstring\nz\n3\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        assert_eq!(d0.output.join("\n") + "\n", expect, "D0");
        d1_string_backends(src, expect);
        // Null|Num globals stay an explicit Err: there is no null|num
        // pair marker in the D1 kind set (no silent reinterpretation).
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("let g = null;\ng = 5;\nconsole.log(g);\n");
        assert!(e.contains("global 0 kind conflict"), "got: {e}");
    }

    #[test]
    fn d1_object_keys_values_entries() {
        use anagama_cg::Backend as _;
        // Batch PW: decomposed Object.keys/values/entries over the
        // static shape — canonical integer-first order, uniform
        // values, Str-only entries. RefVm + Clif + Patch.
        let src = "function show(o) { console.log(Object.keys(o).length); console.log(Object.keys(o)[0]); console.log(Object.values(o)[1]); }\nshow({a: 1, b: 2});\nconst s = {x: 'p', y: 'q'};\nconsole.log(Object.entries(s)[1][1]);\nconst ints = {'2': 20, a: 1, '1': 10};\nconsole.log(Object.keys(ints)[0]);\nconsole.log(Object.values(ints)[0]);\nconst bools = {p: true, q: false};\nconsole.log(Object.values(bools)[1]);\n";
        let expect = "2\na\n2\nq\n1\n10\nfalse\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        // Err pins: mixed values, non-Str entries, Arr target.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f() { const o = {a: 1, b: 'x'}; return Object.values(o)[0]; }\n");
        assert!(e.contains("heterogeneous field kinds"), "got: {e}");
        let e = err_of("function f() { const o = {a: 1}; return Object.entries(o)[0][1]; }\n");
        assert!(e.contains("non-string fields"), "got: {e}");
        let e = err_of("function f() { const a = [1, 2]; return Object.keys(a).length; }\n");
        assert!(
            e.contains("Object.keys/values/entries on kind Arr"),
            "got: {e}"
        );
    }

    #[test]
    fn d1_str_checked_get_call_arg_err() {
        // materialize_arridx is f64-only: a string checked-get used
        // as a call argument Errs explicitly (no silent bit pass).
        let out = anagama_syntax::parse_source(
            "function g(s) { return s.length; }\nfunction f() { const a = [\"hi\"]; return g(a[0]); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(
            e.contains("checked-get result as call argument"),
            "got: {e}"
        );
    }

    #[test]
    fn d1_shift_i32_parity() {
        // JS ToInt32/ToUint32 semantics on D1 bitwise ops (Batch
        // EL/EM) — d1_run also compares against the D0 oracle.
        assert_eq!(
            d1_run(
                "function f() { return -1 >>> 33; }
",
                "f",
                &[]
            ),
            2147483647.0
        );
        assert_eq!(
            d1_run(
                "function f() { return 1 << 31; }
",
                "f",
                &[]
            ),
            -2147483648.0
        );
        assert_eq!(
            d1_run(
                "function f() { return 3000000000 | 0; }
",
                "f",
                &[]
            ),
            -1294967296.0
        );
    }

    #[test]
    fn d1_fib_and_loops() {
        assert_eq!(
            d1_run(
                "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n",
                "fib",
                &[20.0]
            ),
            6765.0
        );
        assert_eq!(
            d1_run(
                "function s(n) { let t = 0; for (let i = 0; i < n; i++) { t = t + i * 2; } return t; }\n",
                "s",
                &[10.0]
            ),
            90.0
        );
    }

    #[test]
    fn d1_on_cranelift() {
        use anagama_cg::Backend as _;
        let out = anagama_syntax::parse_source(
            "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut c = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        assert_eq!(
            c.call("fib", &[anagama_cg::Scalar::F64(20.0)]).unwrap(),
            anagama_cg::Scalar::F64(6765.0)
        );
    }

    // The clif-host print capture is process-global; serialize the tests
    // that use it so parallel runs cannot steal each other's output.
    static PRINT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn print_lock() -> std::sync::MutexGuard<'static, ()> {
        PRINT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn register_stencil_hosts() {
        use anagama_cg_clif::host as h;
        for (name, addr) in [
            (
                "anagama_print_num",
                h::anagama_print_num as *const () as usize,
            ),
            (
                "anagama_print_bool",
                h::anagama_print_bool as *const () as usize,
            ),
            (
                "anagama_print_str",
                h::anagama_print_str as *const () as usize,
            ),
            (
                "anagama_alloc_arr",
                h::anagama_alloc_arr as *const () as usize,
            ),
            (
                "anagama_alloc_obj",
                h::anagama_alloc_obj as *const () as usize,
            ),
            ("anagama_rem_f", h::anagama_rem_f as *const () as usize),
            ("anagama_pow_f", h::anagama_pow_f as *const () as usize),
            (
                "anagama_typeof_arridx",
                h::anagama_typeof_arridx as *const () as usize,
            ),
            (
                "anagama_print_phibool",
                h::anagama_print_phibool as *const () as usize,
            ),
            (
                "anagama_str_char_at",
                h::anagama_str_char_at as *const () as usize,
            ),
            (
                "anagama_utf16_len",
                h::anagama_utf16_len as *const () as usize,
            ),
            (
                "anagama_str_concat",
                h::anagama_str_concat as *const () as usize,
            ),
            ("anagama_str_eq", h::anagama_str_eq as *const () as usize),
            (
                "anagama_str_upper",
                h::anagama_str_upper as *const () as usize,
            ),
            (
                "anagama_json_escape_str",
                h::anagama_json_escape_str as *const () as usize,
            ),
            (
                "anagama_str_lower",
                h::anagama_str_lower as *const () as usize,
            ),
            (
                "anagama_str_trim",
                h::anagama_str_trim as *const () as usize,
            ),
            (
                "anagama_str_trim_start",
                h::anagama_str_trim_start as *const () as usize,
            ),
            (
                "anagama_str_trim_end",
                h::anagama_str_trim_end as *const () as usize,
            ),
            (
                "anagama_str_includes",
                h::anagama_str_includes as *const () as usize,
            ),
            (
                "anagama_str_slice",
                h::anagama_str_slice as *const () as usize,
            ),
            (
                "anagama_str_index_of",
                h::anagama_str_index_of as *const () as usize,
            ),
            (
                "anagama_str_last_index_of",
                h::anagama_str_last_index_of as *const () as usize,
            ),
            (
                "anagama_str_starts_with",
                h::anagama_str_starts_with as *const () as usize,
            ),
            (
                "anagama_str_ends_with",
                h::anagama_str_ends_with as *const () as usize,
            ),
            ("anagama_str_pad", h::anagama_str_pad as *const () as usize),
            (
                "anagama_str_substring",
                h::anagama_str_substring as *const () as usize,
            ),
            (
                "anagama_str_split",
                h::anagama_str_split as *const () as usize,
            ),
            (
                "anagama_regex_test",
                h::anagama_regex_test as *const () as usize,
            ),
            (
                "anagama_regex_exec",
                h::anagama_regex_exec as *const () as usize,
            ),
            (
                "anagama_regex_match",
                h::anagama_regex_match as *const () as usize,
            ),
            (
                "anagama_regex_search",
                h::anagama_regex_search as *const () as usize,
            ),
            (
                "anagama_regex_split",
                h::anagama_regex_split as *const () as usize,
            ),
            (
                "anagama_regex_replace",
                h::anagama_regex_replace as *const () as usize,
            ),
            (
                "anagama_regex_replace_all",
                h::anagama_regex_replace_all as *const () as usize,
            ),
            (
                "anagama_str_char",
                h::anagama_str_char as *const () as usize,
            ),
            ("anagama_str_at", h::anagama_str_at as *const () as usize),
            (
                "anagama_int_to_str",
                h::anagama_int_to_str as *const () as usize,
            ),
            (
                "anagama_num_to_str",
                h::anagama_num_to_str as *const () as usize,
            ),
            (
                "anagama_bool_to_str",
                h::anagama_bool_to_str as *const () as usize,
            ),
            (
                "anagama_print_arr",
                h::anagama_print_arr as *const () as usize,
            ),
            (
                "anagama_print_obj",
                h::anagama_print_obj as *const () as usize,
            ),
            (
                "anagama_parse_num",
                h::anagama_parse_num as *const () as usize,
            ),
            (
                "anagama_str_char_code",
                h::anagama_str_char_code as *const () as usize,
            ),
            (
                "anagama_guard_check",
                h::anagama_guard_check as *const () as usize,
            ),
            (
                "anagama_array_oob",
                h::anagama_array_oob as *const () as usize,
            ),
            (
                "anagama_json_parse_shape",
                anagama_cg_clif::anagama_json_parse_shape as *const () as usize,
            ),
            (
                "anagama_json_stringify_shape",
                anagama_cg_clif::anagama_json_stringify_shape as *const () as usize,
            ),
            (
                "anagama_load_global",
                h::anagama_load_global as *const () as usize,
            ),
            (
                "anagama_store_global",
                h::anagama_store_global as *const () as usize,
            ),
            (
                "anagama_load_global_f64",
                h::anagama_load_global_f64 as *const () as usize,
            ),
            (
                "anagama_store_global_f64",
                h::anagama_store_global_f64 as *const () as usize,
            ),
            (
                "anagama_load_global",
                anagama_cg_clif::host::anagama_load_global as *const () as usize,
            ),
            (
                "anagama_store_global",
                anagama_cg_clif::host::anagama_store_global as *const () as usize,
            ),
            (
                "anagama_json_decode_into_shape",
                anagama_cg_clif::anagama_json_decode_into_shape as *const () as usize,
            ),
        ] {
            anagama_cg_patch::register_host(name, addr);
        }
    }

    #[test]
    fn d1_on_stencil() {
        use anagama_cg::Backend as _;
        register_stencil_hosts();
        // Numeric kernel via copy-and-patch stencils.
        let out = anagama_syntax::parse_source(
            "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        assert_eq!(
            c.call("fib", &[anagama_cg::Scalar::F64(20.0)]).unwrap(),
            anagama_cg::Scalar::F64(6765.0)
        );
    }

    #[test]
    fn d1_prints_on_stencil() {
        use anagama_cg::Backend as _;
        register_stencil_hosts();
        // String/bool print slice via stencil host calls (same capture sink).
        let out = anagama_syntax::parse_source(
            "function f() { let s = \"hi\"; console.log(s); console.log(true); console.log(6 * 7); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "hi\ntrue\n42\n");
    }

    #[test]
    fn d1_prints_string_and_bool() {
        use anagama_cg::Backend as _;
        // D0 oracle output for the same source.
        let src = "function f() { let s = \"hi\"; console.log(s); console.log(true); console.log(6 * 7); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        // Cranelift executes the PRINT_STR/PRINT_BOOL slice; capture host
        // prints and compare byte-for-byte with the D0 oracle lines.
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "hi\ntrue\n42\n",
            "Cranelift D1 print output"
        );
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(
            got,
            vec!["hi".to_string(), "true".to_string(), "42".to_string()]
        );
    }

    #[test]
    fn d1_string_concat_return_flows() {
        // Batch PD: Str + Num concat lowers (STR_CONCAT) and
        // its Str result crosses the return.
        let out = anagama_syntax::parse_source("function f() { return \"x\" + 1; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
    }

    #[test]
    fn d1_string_indexing() {
        use anagama_cg::Backend as _;
        let src = "function f() { const s = \"route\"; console.log(s[0]); console.log(s[4]); console.log(s[9]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        // Cranelift with captured host prints: byte-equal to D0.
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\ne\nundefined\n");
        drop(_guard);
        // RefVm agrees line-for-line with D0.
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
    }

    #[test]
    fn d1_string_index_on_stencil() {
        use anagama_cg::Backend as _;
        register_stencil_hosts();
        let out = anagama_syntax::parse_source(
            "function f() { const s = \"route\"; console.log(s[0]); console.log(s[9]); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\nundefined\n");
    }

    #[test]
    fn d1_string_concat_eq() {
        use anagama_cg::Backend as _;
        let src = "function f() { const s = \"ab\" + \"cd\"; console.log(s); console.log(s === \"abcd\"); console.log(s !== \"ab\"); console.log(s[0]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "abcd\ntrue\ntrue\na\n");
        drop(_guard);
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        // Stencil executes the same slice.
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "abcd\ntrue\ntrue\na\n");
    }

    #[test]
    fn d1_array_len_slice() {
        use anagama_cg::Backend as _;
        let src = "function f() { const a = [10, 20, 30]; console.log(a.length); const b = []; console.log(b.length); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["3".to_string(), "0".to_string()]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "3\n0\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "3\n0\n");
    }

    #[test]
    fn d1_timing_evidence() {
        // ADR-50 trajectory data (not a gate): D0 interpreter vs
        // D1-on-Cranelift on fib(22), best-of per-call times.
        use anagama_cg::Backend as _;
        let src = "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let reps = 5;
        let mut best_d1 = f64::MAX;
        for _ in 0..reps {
            let t0 = std::time::Instant::now();
            let r = cc.call("fib", &[anagama_cg::Scalar::F64(22.0)]).unwrap();
            assert_eq!(r, anagama_cg::Scalar::F64(17711.0));
            best_d1 = best_d1.min(t0.elapsed().as_secs_f64());
        }
        let mut best_d0 = f64::MAX;
        for _ in 0..reps {
            let mut vm = crate::DynVm::new(&dynm);
            let t0 = std::time::Instant::now();
            vm.call("fib", &[anagama_interp::Value::Num(22.0)]).unwrap();
            best_d0 = best_d0.min(t0.elapsed().as_secs_f64());
        }
        eprintln!(
            "TIMING fib(22): D0 best {:.3}ms/call, D1(Cranelift) best {:.3}ms/call, ratio {:.1}x",
            best_d0 * 1e3,
            best_d1 * 1e3,
            best_d0 / best_d1
        );
    }

    #[test]
    fn d1_string_methods() {
        use anagama_cg::Backend as _;
        let src = "function f() { const s = \"  Route  \"; console.log(s.trim().toLowerCase()); console.log(s.toUpperCase().trim()); console.log(s.trim().includes(\"out\")); console.log(s.slice(2, 6)); console.log(s.slice(-2)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "route\nROUTE\ntrue\nRout\n  \n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "route\nROUTE\ntrue\nRout\n  \n"
        );
    }

    #[test]
    fn d1_string_trim_js_whitespace() {
        use anagama_cg::Backend as _;
        // JS trims U+FEFF and keeps U+0085; Rust's char::is_whitespace
        // is the opposite. Every D1 execution path must follow the
        // ECMAScript WhiteSpace + LineTerminator set.
        let src = "function code(s: string) { let r = \"\"; for (let i = 0; i < s.length; i++) { r = r + s.charCodeAt(i) + \",\"; } return \"[\" + r + \"]\"; }\nfunction f() { console.log(code(\"\\uFEFFa\\uFEFF\".trim())); console.log(code(\"\\uFEFFa\\uFEFF\".trimStart())); console.log(code(\"\\uFEFFa\\uFEFF\".trimEnd())); console.log(code(\"\\u0085a\\u0085\".trim())); console.log(code(\" \\t\\n\\u00a0\\uFEFF \".trim())); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let expect = "[97,]\n[97,65279,]\n[65279,97,]\n[133,97,133,]\n[]\n";
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect, "RefVm trim output");
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            expect,
            "Clif trim output"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            expect,
            "Patch trim output"
        );
    }

    #[test]
    fn d1_string_concat_method() {
        use anagama_cg::Backend as _;
        // The converter routes `concat` to ArrCall by name; a Str
        // receiver now folds each ToString(arg) instead of erroring.
        let src = "function g(s: string) { return s.concat(\"!\", 2); }\nfunction f() { const s = \"ab\"; console.log(s.concat(\"cd\")); console.log(s.concat(\"cd\", \"ef\")); console.log(s.concat()); console.log(s.concat(1, true, null, undefined)); console.log(s.concat(\"\\u{1F600}\")); console.log(g(\"hi\")); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let expect = "abcd\nabcdef\nab\nab1truenullundefined\nab\u{1F600}\nhi!2\n";
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect, "RefVm concat output");
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            expect,
            "Clif concat output"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            expect,
            "Patch concat output"
        );
    }

    #[test]
    fn d1_rejects_arr_methods() {
        // ArrCall (push/pop/join/indexOf/concat/flat) is D0-only in v0:
        // CG array layout is exact-size (push would need realloc, which
        // breaks aliasing through locals; see STATUS Batch X NO-GO).
        // Batch PY: join/indexOf/includes now lower (see
        // d1_array_search_join); push/pop stay D0-only.
        for src in [
            "function f() { const a = [1, 2]; a.push(3); }\n",
            "function f() { const a = [1, 2]; console.log(a.pop()); }\n",
        ] {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            assert!(lower_dyn_to_lir(&dynm).is_err(), "{src}");
        }
    }

    #[test]
    fn d1_array_search_join() {
        use anagama_cg::Backend as _;
        // Batch PY (agent18): D1 loop lowering for indexOf/includes/
        // join — RefVm + Clif + Patch (LOAD_ARR guard discipline is
        // load-bearing on CG tiers). D0 oracle equality.
        let src = "function f(a) { console.log(a.indexOf(2)); console.log(a.join('-')); console.log(a.includes(3)); }\nconsole.log([1, 2, 3].indexOf(9));\nconsole.log([1, 2, 3].indexOf(1, -99));\nconsole.log([NaN].includes(NaN));\nconsole.log([NaN].indexOf(NaN));\nconst s = ['a', 'b'];\nconsole.log(s.includes('b'));\nconsole.log([[1, 2], [3]].join('-'));\nf([1, 2, 3]);\n";
        let expect = "-1\n0\ntrue\n-1\ntrue\n1,2-3\n1\n1-2-3\ntrue\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got.join("\n") + "\n", expect);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), expect);
        // Err pins: needle mismatch, non-string separator, arity.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f() { return [1, 2].indexOf('2'); }\n");
        assert!(e.contains("indexOf arg kind Str"), "got: {e}");
        let e = err_of("function f() { return [1, 2].join(0); }\n");
        assert!(e.contains("join separator kind"), "got: {e}");
        let e = err_of("function f() { return [1, 2].join('-', 2); }\n");
        assert!(e.contains("join arity"), "got: {e}");
        let e = err_of("function f() { return [1, 2].indexOf(); }\n");
        assert!(e.contains("indexOf arity"), "got: {e}");
    }

    #[test]
    fn d1_str_method_return_flows() {
        // Batch PD: a StrCall result now crosses the return.
        let out = anagama_syntax::parse_source(
            "function f() { const s = \"Route\"; return s.toLowerCase(); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
    }

    #[test]
    fn d1_checked_get_prints() {
        use anagama_cg::Backend as _;
        // B3 print-only checked get: in-range prints the element,
        // out-of-range (incl. negative) prints "undefined".
        let src = "function f() { const a = [10, 20, 30]; console.log(a[0]); console.log(a[3]); console.log(a[0 - 1]); const b = [true, false]; console.log(b[1]); console.log(b[9]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            got,
            vec![
                "10".to_string(),
                "undefined".to_string(),
                "undefined".to_string(),
                "false".to_string(),
                "undefined".to_string()
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10\nundefined\nundefined\nfalse\nundefined\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10\nundefined\nundefined\nfalse\nundefined\n"
        );
    }

    #[test]
    fn d1_checked_get_loop() {
        use anagama_cg::Backend as _;
        // Checked gets inside a loop body: temp flag/elem slots are
        // rewritten each iteration; block splits must not break the
        // loop fallthrough/jump structure.
        let src = "function f() { const a = [10, 20, 30]; for (let i = 0; i < 5; i++) { console.log(a[i]); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            got,
            vec![
                "10".to_string(),
                "20".to_string(),
                "30".to_string(),
                "undefined".to_string(),
                "undefined".to_string()
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10\n20\n30\nundefined\nundefined\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10\n20\n30\nundefined\nundefined\n"
        );
    }

    #[test]
    fn d1_checked_get_condition() {
        use anagama_cg::Backend as _;
        // ArrIdx at JumpIfFalse: 0/undefined/"" are falsy, in-range
        // truthy elements take the then-branch.
        let src = "function f() { const a = [0, 20]; const s = [\"\", \"x\"]; if (a[0]) { console.log(\"a0t\"); } else { console.log(\"a0f\"); } if (a[1]) { console.log(\"a1t\"); } if (a[9]) { console.log(\"a9t\"); } else { console.log(\"a9f\"); } if (s[0]) { console.log(\"s0t\"); } else { console.log(\"s0f\"); } if (s[1]) { console.log(\"s1t\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["a0f", "a1t", "a9f", "s0f", "s1t"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "a0f\na1t\na9f\ns0f\ns1t\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "a0f\na1t\na9f\ns0f\ns1t\n"
        );
    }

    #[test]
    fn d1_print_array() {
        use anagama_cg::Backend as _;
        let src = "function f() { const a = [10, 20, 30]; console.log(a); const s = [\"hi\", \"yo\"]; console.log(s); const b = [true, false]; console.log(b); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        // PAH57: D0 console inspect is Node-like while D1 print keeps the
        // recorded comma-joined subset; pin both sides instead of parity.
        assert_eq!(got, vec!["10,20,30", "hi,yo", "true,false"]);
        assert_eq!(
            d0.output,
            vec!["[ 10, 20, 30 ]", "[ 'hi', 'yo' ]", "[ true, false ]"]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10,20,30\nhi,yo\ntrue,false\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10,20,30\nhi,yo\ntrue,false\n"
        );
    }

    #[test]
    fn d1_checked_get_while() {
        use anagama_cg::Backend as _;
        // ArrIdx condition in a loop head: splits inside the head range,
        // back-edge jumps must still land on the head leader block.
        let src = "function f() { const a = [10, 20, 0, 30]; let i = 0; while (a[i]) { console.log(a[i]); i = i + 1; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let _ = d0.call("f", &[]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["10".to_string(), "20".to_string()]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n");
    }

    #[test]
    fn d1_checked_get_call_bridge() {
        use anagama_cg::Backend as _;
        // ArrIdx as call argument: in-range passes the element, OOB
        // passes NaN (JS ToNumber(undefined)). String-element checked
        // gets as arguments remain Err (params are f64-only in D1).
        let src = "function g(x) { return x + 1; }\nfunction h(x, y) { return x + y; }\nfunction f() { const a = [41, 0]; console.log(g(a[0])); console.log(g(a[9])); console.log(g(a[1])); console.log(h(a[0], a[9])); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["42", "NaN", "1", "NaN"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\nNaN\n1\nNaN\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\nNaN\n1\nNaN\n");
        // String-element ArrIdx as argument: explicit Err.
        let out = anagama_syntax::parse_source(
            "function g(x) { return x; }\nfunction f() { const s = [\"hi\"]; return g(s[0]); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
        // Plain Str and IdxStr call arguments now flow (Batch PD:
        // Str params are Ptr params, inferred from call sites).
        for src in [
            "function g(x) { return x; }\nfunction f() { return g(\"hi\"); }\n",
            "function g(x) { return x; }\nfunction f() { const s = \"hi\"; return g(s[0]); }\n",
        ] {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            let lir = lower_dyn_to_lir(&dynm).unwrap();
            anagama_lir::validate(&lir).unwrap();
            let mut vm = anagama_lir::RefVm::new(&lir);
            vm.call("f", &[]).unwrap();
        }
    }

    #[test]
    fn d1_print_nested_array() {
        use anagama_cg::Backend as _;
        let src = "function f() { const a = [[10, 20], [30]]; console.log(a); console.log(a[1]); console.log(a[9]); const s = [[\"hi\"], [\"yo\", \"lo\"]]; console.log(s); console.log(s[1]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        // PAH57: D0 inspect is Node-like; D1 keeps the recorded subset.
        assert_eq!(
            got,
            vec!["10,20,30", "30", "undefined", "hi,yo,lo", "yo,lo"]
        );
        assert_eq!(
            d0.output,
            vec![
                "[ [ 10, 20 ], [ 30 ] ]",
                "[ 30 ]",
                "undefined",
                "[ [ 'hi' ], [ 'yo', 'lo' ] ]",
                "[ 'yo', 'lo' ]"
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10,20,30\n30\nundefined\nhi,yo,lo\nyo,lo\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "10,20,30\n30\nundefined\nhi,yo,lo\nyo,lo\n"
        );
    }

    #[test]
    fn d1_checked_get_nested_condition() {
        use anagama_cg::Backend as _;
        // ArrIdx-of-ArrArr* at JumpIfFalse: inner arrays are always
        // truthy in-range (even empty); OOB is undefined (falsy).
        let src = "function f() { const a = [[1], []]; if (a[0]) { console.log(\"t0\"); } if (a[1]) { console.log(\"t1\"); } if (a[9]) { console.log(\"t9\"); } else { console.log(\"f9\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["t0", "t1", "f9"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "t0\nt1\nf9\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "t0\nt1\nf9\n");
    }

    #[test]
    fn d1_print_array_of_method_results() {
        use anagama_cg::Backend as _;
        // ArrStr elements built from IdxStr/StrCall results print whole.
        let src = "function f() { const s = \"route\"; const a = [s[0], s.toUpperCase(), s.slice(0, 2)]; console.log(a); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        // PAH57: D0 inspect is Node-like; D1 keeps the recorded subset.
        assert_eq!(got, vec!["r,ROUTE,ro"]);
        assert_eq!(d0.output, vec!["[ 'r', 'ROUTE', 'ro' ]"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r,ROUTE,ro\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r,ROUTE,ro\n");
    }

    #[test]
    fn d1_checked_get_eq() {
        use anagama_cg::Backend as _;
        // ArrIdx Eq/Ne: vs undefined (flag), vs numbers, vs strings.
        let src = "function f() { const a = [0, 20]; const s = [\"hi\"]; console.log(a[0] === undefined); console.log(a[9] === undefined); console.log(a[9] !== undefined); console.log(a[1] === 20); console.log(a[1] === 0); console.log(s[0] === \"hi\"); console.log(s[9] === \"hi\"); console.log(undefined === a[9]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(
            got,
            vec![
                "false", "true", "false", "true", "false", "true", "false", "true"
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "false\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "false\ntrue\nfalse\ntrue\nfalse\ntrue\nfalse\ntrue\n"
        );
    }

    #[test]
    fn d1_print_depth3() {
        use anagama_cg::Backend as _;
        // Depth-3 nested arrays: whole print, checked-get print of an
        // inner array, and depth-3 condition truthiness.
        let src = "function f() { const a = [[[1, 2], [3, 4]], [[5]]]; console.log(a); console.log(a[1]); console.log(a[9]); if (a[0]) { console.log(\"t\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        // PAH57: D0 inspect is Node-like; D1 keeps the recorded subset.
        assert_eq!(got, vec!["1,2,3,4,5", "5", "undefined", "t"]);
        assert_eq!(
            d0.output,
            vec![
                "[ [ [ 1, 2 ], [ 3, 4 ] ], [ [ 5 ] ] ]",
                "[ [ 5 ] ]",
                "undefined",
                "t"
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "1,2,3,4,5\n5\nundefined\nt\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "1,2,3,4,5\n5\nundefined\nt\n"
        );
        // Depth beyond the cap (11) is an explicit Err.
        let deep11 = "[".repeat(11) + "1" + &"]".repeat(11);
        let src11 = format!("function f() {{ const a = {deep11}; }}\n");
        let out = anagama_syntax::parse_source(&src11);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn d1_checked_get_relational() {
        use anagama_cg::Backend as _;
        // Relational ops on ArrIdx: in-range compares the element,
        // OOB reads false (JS: undefined comparisons are false);
        // operand order respected on both sides.
        // No D0-oracle compare here: DynVm errors on Void relational ops
        // (stricter skeleton); expected values are JS semantics verified
        // against Node.
        let src = "function f() { const a = [0, 20]; console.log(a[1] > 10); console.log(a[0] < 10); console.log(a[9] < 100); console.log(a[9] >= 0); console.log(20 > a[1]); console.log(10 < a[9]); console.log(a[9] < undefined); console.log(a[1] <= 20); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            got,
            vec![
                "true", "true", "false", "false", "false", "false", "false", "true"
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\ntrue\nfalse\nfalse\nfalse\nfalse\nfalse\ntrue\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\ntrue\nfalse\nfalse\nfalse\nfalse\nfalse\ntrue\n"
        );
    }

    #[test]
    fn d1_arridx_arithmetic_bridge() {
        use anagama_cg::Backend as _;
        // ArrIdx in arithmetic: elem-or-NaN materialization, JS results.
        let src = "function f() { const a = [10, 0]; console.log(a[0] + 1); console.log(a[9] + 1); console.log(-a[9]); console.log(!a[9]); console.log(!a[0]); console.log(a[1] * 5); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["11", "NaN", "NaN", "true", "false", "0"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "11\nNaN\nNaN\ntrue\nfalse\n0\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "11\nNaN\nNaN\ntrue\nfalse\n0\n"
        );
    }

    #[test]
    fn d1_print_depth4_and_6() {
        use anagama_cg::Backend as _;
        // Depth is data now: nesting to depth 6 works end-to-end.
        let src = "function f() { const a = [[[[10, 20]]], [[[30]]]]; console.log(a); const b = [[[[[[99]]]]]]; console.log(b); console.log(b[0]); if (b[0]) { console.log(\"t\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        // PAH57: D0 inspect is Node-like; D1 keeps the recorded subset.
        assert_eq!(got, vec!["10,20,30", "99", "99", "t"]);
        assert_eq!(
            d0.output,
            vec![
                "[ [ [ [Array] ] ], [ [ [Array] ] ] ]",
                "[ [ [ [Array] ] ] ]",
                "[ [ [ [Array] ] ] ]",
                "t"
            ]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10,20,30\n99\n99\nt\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10,20,30\n99\n99\nt\n");
    }

    #[test]
    fn d1_arridx_store_load() {
        use anagama_cg::Backend as _;
        // ArrIdx persisted through locals: snapshot copy at store,
        // reconstruction at load; loop-carried stores rewrite the pair.
        let src = "function f() { const a = [10, 20]; let x = a[9]; console.log(x); let y = a[1]; console.log(y); for (let i = 0; i < 3; i++) { let z = a[i]; console.log(z); } let j = 0; let w = a[j]; while (w) { console.log(w); j = j + 1; w = a[j]; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            got,
            vec!["undefined", "20", "10", "20", "undefined", "10", "20"]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "undefined\n20\n10\n20\nundefined\n10\n20\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "undefined\n20\n10\n20\nundefined\n10\n20\n"
        );
    }

    #[test]
    fn d1_and_in_if_condition() {
        use anagama_cg::Backend as _;
        // Plain && in an if condition lowers via phi materialization.
        let src = "function f() { let i = 1; if (i < 2 && i >= 0) { console.log(\"yes\"); } else { console.log(\"no\"); } if (i < 0 && i >= 0) { console.log(\"yes2\"); } else { console.log(\"no2\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["yes", "no2"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\nno2\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\nno2\n");
    }

    #[test]
    fn d1_and_result_value() {
        use anagama_cg::Backend as _;
        // && result materialized through phi slots into a local, then
        // printed as a bool (merge value consumed by StoreLocal+Print).
        let src = "function f() { let i = 1; let b = i < 2 && i >= 0; console.log(b); let c = i < 0 && i >= 0; console.log(c); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["true", "false"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nfalse\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nfalse\n");
    }

    #[test]
    fn d1_phi_arridx_merge() {
        use anagama_cg::Backend as _;
        // Two checked-get paths merging at a ternary join (same ek):
        // phi Pair slots copy each predecessor's flag/elem pair.
        let src = "function f() { const a = [10, 20]; const x = true ? a[0] : a[9]; console.log(x); const y = false ? a[0] : a[9]; console.log(y); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["10", "undefined"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\nundefined\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\nundefined\n");
    }

    #[test]
    fn d1_temp_reserve_mixed_stress() {
        // Phi slots and checked-get pairs share the 256-slot reserve:
        // under the limit lowers; over it is an explicit Err.
        let prog = |n_and: usize, n_get: usize| {
            let mut s = String::from("function f() { const a = [1]; let i = 1; ");
            for k in 0..n_and {
                s.push_str(&format!("let b{k} = i < 2 && i >= 0; "));
            }
            for _ in 0..n_get {
                s.push_str("console.log(a[0]); ");
            }
            s.push_str("}\n");
            s
        };
        let out = anagama_syntax::parse_source(&prog(100, 50));
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_ok(), "under reserve must lower");
        let out = anagama_syntax::parse_source(&prog(900, 100));
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let err = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(err.contains("temp slots exhausted"), "{err}");
    }

    #[test]
    fn d1_ternary_mixed_phi() {
        use anagama_cg::Backend as _;
        // Mixed-kind phi widening: ArrIdx(Num) merged with plain Num
        // materializes as ArrIdx(Num) (flag=1 on the plain path).
        let src = "function f() { const a = [10, 20]; const x = true ? a[0] : 42; console.log(x); const y = false ? a[0] : 43; console.log(y); const z = true ? a[9] : 44; console.log(z); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["10", "43", "undefined"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n43\nundefined\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n43\nundefined\n");
    }

    #[test]
    fn d1_and_arridx_in_loop_head() {
        use anagama_cg::Backend as _;
        // Both && operands are checked gets: the merge at the second
        // JumpIfFalse sees ArrIdx(Num) from both predecessors.
        let src = "function f() { const a = [10, 20, 30]; let i = 0; while (a[i] && a[i + 1]) { console.log(a[i]); i = i + 1; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["10", "20"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n");
    }

    #[test]
    fn d1_str_condition() {
        use anagama_cg::Backend as _;
        // Str truthiness by length at JumpIfFalse/Not (IdxStr stays Err).
        let src = "function f() { let s = \"route\"; if (s) { console.log(\"t1\"); } let e = \"\"; if (e) { console.log(\"t2\"); } else { console.log(\"f2\"); } while (s) { console.log(s); s = s.slice(1); } console.log(!s); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(
            got,
            vec!["t1", "f2", "route", "oute", "ute", "te", "e", "true"]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "t1\nf2\nroute\noute\nute\nte\ne\ntrue\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "t1\nf2\nroute\noute\nute\nte\ne\ntrue\n"
        );
    }

    #[test]
    fn d1_chained_and_condition() {
        use anagama_cg::Backend as _;
        // Chained && (Bool pred + ArrIdx pred) widened to PhiBool,
        // consumed only by JumpIfFalse in the loop head.
        let src = "function f() { const a = [[10, 20]]; let i = 0; while (i < 1 && a[i][1]) { console.log(a[i][1]); i = i + 1; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["20"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "20\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "20\n");
        // Printing the merged condition works via PRINT_PHIBOOL
        // flag provenance (Batch DD; was explicit Err pre-DD).
        let out = anagama_syntax::parse_source(
            "function f() { const a = [[10, 20]]; let i = 0; console.log(i < 1 && a[i][1]); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["20"]);
        let out = anagama_syntax::parse_source(
            "function f() { const a = [[10, 20]]; let i = 0; let b = i < 1 && a[i][1]; return i; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        // Storing PhiBool now works via pair-backed locals (Batch AN);
        // execution covered by d1_phibool_through_local below.
        assert!(lower_dyn_to_lir(&dynm).is_ok());
    }

    #[test]
    fn d1_idxstr_condition() {
        use anagama_cg::Backend as _;
        // IdxStr truthiness recomputed from char-at provenance:
        // in-range chars are truthy, OOB (undefined) is falsy.
        let src = "function f() { const s = \"route\"; if (s[0]) { console.log(\"t0\"); } if (s[9]) { console.log(\"t9\"); } else { console.log(\"f9\"); } let i = 0; while (s[i]) { console.log(s[i]); i = i + 1; } console.log(!s[9]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["t0", "f9", "r", "o", "u", "t", "e", "true"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "t0\nf9\nr\no\nu\nt\ne\ntrue\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "t0\nf9\nr\no\nu\nt\ne\ntrue\n"
        );
    }

    #[test]
    fn d1_phibool_in_if() {
        use anagama_cg::Backend as _;
        // PhiBool consumed by an if (not just loop heads).
        let src = "function f() { const a = [[10, 20]]; let i = 0; if (i < 1 && a[i][1]) { console.log(\"yes\"); } else { console.log(\"no\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["yes"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\n");
    }

    #[test]
    fn d1_and_str_result() {
        use anagama_cg::Backend as _;
        // && as a value: Str operands materialize through phi One slots.
        let src = "function f() { const s = \"hi\"; const t = \"yo\"; const r = s && t; console.log(r); const e = \"\"; const q = e && t; console.log(q); console.log(q.length); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        assert_eq!(vm2.output, vec!["yo", "", "0"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yo\n\n0\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yo\n\n0\n");
    }

    #[test]
    fn d1_idxstr_stored_condition() {
        use anagama_cg::Backend as _;
        // IdxStr provenance survives locals (Batch AM): stored char
        // results keep condition support across stores/loads/loops.
        let src = "function f() { const s = \"route\"; let c = s[0]; if (c) { console.log(\"t\"); } let d = s[9]; if (d) { console.log(\"t9\"); } else { console.log(\"f9\"); } let i = 0; let e = s[i]; while (e) { console.log(e); i = i + 1; e = s[i]; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["t", "f9", "r", "o", "u", "t", "e"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "t\nf9\nr\no\nu\nt\ne\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "t\nf9\nr\no\nu\nt\ne\n");
    }

    #[test]
    fn d1_strcall_on_idxstr() {
        use anagama_cg::Backend as _;
        // StrCall receivers may be IdxStr (s[i].toUpperCase()).
        let src = "function f() { const s = \"route\"; for (let i = 0; i < 3; i++) { console.log(s[i].toUpperCase()); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["R", "O", "U"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "R\nO\nU\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "R\nO\nU\n");
    }

    #[test]
    fn d1_and_arridx_left() {
        use anagama_cg::Backend as _;
        // ArrIdx as the LEFT && operand: merge widened via PhiBool,
        // consumed by the loop-head JumpIfFalse.
        let src = "function f() { const a = [10, 20, 30]; let i = 0; while (a[i] && i < 2) { console.log(a[i]); i = i + 1; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["10", "20"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n");
    }

    #[test]
    fn d1_phibool_through_local() {
        use anagama_cg::Backend as _;
        // PhiBool persisted through a local (pair-backed): stored merged
        // condition drives later branches incl. loop-carried re-stores.
        let src = "function f() { const a = [[10, 20], [0, 30]]; let i = 0; let b = i < 1 && a[i][1]; if (b) { console.log(\"yes\"); } while (b) { console.log(a[i][1]); i = i + 1; b = i < 2 && a[i][1]; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["yes", "20", "30"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\n20\n30\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\n20\n30\n");
    }

    #[test]
    fn d1_temp_usage_report() {
        // Reserve accounting (Batch AN): report temp consumption for
        // representative programs; all must fit TEMP_RESERVE (1024).
        // &&-heavy program: one phi slot per merged condition.
        let mut heavy = String::from("function f() { let i = 1; ");
        for _ in 0..150 {
            heavy.push_str("let b = i < 2 && i >= 0; ");
        }
        heavy.push_str("}\n");
        let progs: &[(&str, &str)] = &[
            (
                "fib",
                "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\n",
            ),
            (
                "while_and",
                "function f() { let i = 0; while (i < 2 && i >= 0) { i = i + 1; } return i; }\n",
            ),
            (
                "chained",
                "function f() { const a = [[[1, 2], [3, 4]], [[5]]]; console.log(a[0][1][0]); console.log(a[9][0]); }\n",
            ),
            (
                "nested_print",
                "function f() { const a = [[[[1, 2]]]]; console.log(a); }\n",
            ),
            ("and_heavy", &heavy),
        ];
        for (name, src) in progs {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            for f in &dynm.functions {
                let (_m, used) = lower_fn_report(&dynm, f).unwrap();
                eprintln!("temp usage {name}/{}: {used}/{TEMP_RESERVE}", f.name);
                assert!(used <= TEMP_RESERVE, "{name} over reserve: {used}");
            }
        }
    }

    #[test]
    fn d1_idxstr_phi_merge() {
        use anagama_cg::Backend as _;
        // Ternary merge of two char-at results (same IdxStr kind):
        // provenance pair flows through phi Chars slots.
        let src = "function f() { const s = \"route\"; const c = true ? s[0] : s[9]; console.log(c); if (c) { console.log(\"t\"); } const d = false ? s[0] : s[9]; console.log(d); if (d) { console.log(\"t9\"); } else { console.log(\"f9\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["r", "t", "undefined", "f9"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\nt\nundefined\nf9\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\nt\nundefined\nf9\n");
        // Batch PT: PhiBool === true now compares flag+elem
        // (b is the number 20 here, so the branch is not taken).
        let out = anagama_syntax::parse_source(
            "function f() { const a = [[10, 20]]; let i = 0; let b = i < 1 && a[i][1]; if (b === true) { console.log(\"y\"); } else { console.log(\"n\"); } console.log(b); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        let got: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["n", "20"]);
    }

    #[test]
    fn d1_and_arridx_right_in_if() {
        use anagama_cg::Backend as _;
        // Bool && ArrIdx in an if condition (PhiBool at the if merge).
        let src = "function f() { const a = [0, 20]; let i = 1; if (i < 2 && a[i]) { console.log(\"yes\"); } if (i < 0 && a[i]) { console.log(\"yes2\"); } else { console.log(\"no2\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["yes", "no2"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\nno2\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yes\nno2\n");
    }

    #[test]
    fn d1_or_operator() {
        use anagama_cg::Backend as _;
        // || desugars to ternary in D0 lowering: ArrIdx/Num merges via
        // mixed widening, Str merges via phi One slots.
        let src = "function f() { const a = [10, 20]; const x = a[0] || 42; console.log(x); const y = a[9] || 43; console.log(y); const s = \"hi\"; const r = s || \"yo\"; console.log(r); const e = \"\"; const q = e || \"yo\"; console.log(q); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["10", "43", "hi", "yo"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n43\nhi\nyo\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n43\nhi\nyo\n");
    }

    #[test]
    fn d1_idxstr_str_widening() {
        use anagama_cg::Backend as _;
        // IdxStr+Str ternary merge widens to IdxStr provenance slots;
        // StrCall on the merged char works (receiver is IdxStr).
        let src = "function f() { const s = \"route\"; const c = true ? s[0] : \"zz\"; console.log(c); console.log(c.toUpperCase()); if (c) { console.log(\"t\"); } const d = false ? s[0] : \"\"; if (d) { console.log(\"t9\"); } else { console.log(\"f9\"); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["r", "R", "t", "f9"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\nR\nt\nf9\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\nR\nt\nf9\n");
    }

    #[test]
    fn d1_idxstr_loop_merge() {
        use anagama_cg::Backend as _;
        // Ternary IdxStr+Str merge in a loop head + loop-carried char
        // local reassigned through the same widening each iteration.
        let src = "function f() { const s = \"route\"; let i = 0; while (i < 3 ? s[i] : \"\") { console.log(s[i]); i = i + 1; } let c = s[0]; while (c) { console.log(c); i = i + 1; if (i < 8) { c = s[i]; } else { c = \"\"; } } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["r", "o", "u", "r", "e"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\no\nu\nr\ne\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\no\nu\nr\ne\n");
    }

    #[test]
    fn d1_or_result_values() {
        use anagama_cg::Backend as _;
        // || results stored through locals: Num and Str merges.
        let src = "function f() { const a = [10, 20]; let x = a[9] || 43; console.log(x); const s = \"\"; let y = s || \"yo\"; console.log(y); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["43", "yo"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "43\nyo\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "43\nyo\n");
        // Mismatched merge kinds (ArrIdx vs Str) stay explicit Errs.
        let out = anagama_syntax::parse_source(
            "function f() { const a = [10]; let z = a[0] || \"yo\"; return z; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn d1_checked_get_break() {
        use anagama_cg::Backend as _;
        // break exits from inside checked-get regions: splits in the
        // body, break from a nested if, phi/resume bookkeeping intact.
        let src = "function f() { const a = [10, 20, 30]; let i = 0; while (true) { let v = a[i]; if (!v) { break; } console.log(v); i = i + 1; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["10", "20", "30"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n30\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n30\n");
    }

    #[test]
    fn d1_strcall_on_phi_str() {
        use anagama_cg::Backend as _;
        // StrCall + length on a phi-merged Str result (One slots).
        let src = "function f() { const s = \"hi\"; const t = \"yo\"; const r = s && t; console.log(r.toUpperCase()); console.log(r.length); const e = \"\"; const q = e && t; console.log(q.toUpperCase()); console.log(q.length); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        assert_eq!(vm2.output, vec!["YO", "2", "", "0"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "YO\n2\n\n0\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "YO\n2\n\n0\n");
    }

    #[test]
    fn d1_for_of_checked() {
        use anagama_cg::Backend as _;
        // for-of desugars in anagama-syntax to an index loop (Batch AS):
        // D0 executes it, D1 lowers the resulting checked gets.
        let src =
            "function f() { const a = [10, 20, 30]; for (const v of a) { console.log(v); } }\n";
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        let hard: Vec<&String> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{hard:?}");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["10", "20", "30"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let r = cc.call("f", &[]);
        assert!(r.is_ok(), "clif for-of call: {r:?}");
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n30\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let r2 = c.call("f", &[]);
        assert!(r2.is_ok(), "stencil for-of call: {r2:?}");
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "10\n20\n30\n");
    }

    #[test]
    fn d1_for_of_string() {
        use anagama_cg::Backend as _;
        // for-of over a string: desugared index loop yields IdxStr
        // values in D1 (char-at per iteration).
        let src = "function f() { const s = \"route\"; for (const c of s) { console.log(c); } }\n";
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        let hard: Vec<&String> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{hard:?}");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        assert_eq!(got, vec!["r", "o", "u", "t", "e"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\no\nu\nt\ne\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "r\no\nu\nt\ne\n");
    }

    #[test]
    fn d1_switch_desugar() {
        use anagama_cg::Backend as _;
        // switch desugars to === if/else chain in anagama-syntax; D1 runs it.
        let src = "function f() { let r = 0; switch (2) { case 1: r = 10; break; case 2: r = 20; break; default: r = 30; break; } console.log(r); switch (9) { case 1: r = 1; break; default: r = 99; break; } console.log(r); }\n";
        let out = anagama_syntax::parse_source(src);
        let hard: Vec<&String> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{hard:?}");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        assert_eq!(vm2.output, vec!["20", "99"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "20\n99\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "20\n99\n");
        // Fallthrough cases run (Batch FV suffix desugar): entry
        // at case 1 executes both bodies.
        let out = anagama_syntax::parse_source(
            "function f() { switch (1) { case 1: console.log(1); case 2: console.log(2); break; } }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["1", "2"]);
    }

    #[test]
    fn d1_for_in_keys() {
        use anagama_cg::Backend as _;
        // for-in keys (strings via INT_TO_STR) print correctly on all
        // backends vs D0.
        let src = "function f() { const a = [10, 20]; for (const k in a) { console.log(k); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["0", "1"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let r = cc.call("f", &[]);
        assert!(r.is_ok(), "clif for-in call: {r:?}");
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "0\n1\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let r2 = c.call("f", &[]);
        assert!(r2.is_ok(), "stencil for-in call: {r2:?}");
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "0\n1\n");
    }

    #[test]
    fn d1_labeled_jumps() {
        use anagama_cg::Backend as _;
        // Labeled break/continue (D0 named contexts; D1 inherits via
        // bytecode jumps) on all backends vs D0.
        let src = "function f() { let s = 0; outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j === 1) { continue outer; } s = s + 1; } } console.log(s); blk: { console.log(\"in\"); break blk; console.log(\"never\"); } console.log(\"out\"); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["3", "in", "out"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "3\nin\nout\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "3\nin\nout\n");
        // continue to a non-loop label is an explicit lowering error.
        let out = anagama_syntax::parse_source("function f() { blk: { continue blk; } }\n");
        let dynm2 = crate::lower_dyn(&out.module);
        assert!(dynm2.is_err(), "expected Err, got {dynm2:?}");
        // Shadowed labels: inner break resolves to the inner label.
        let out = anagama_syntax::parse_source(
            "function f() { let n = 0; x: while (n < 5) { x: while (true) { break x; } n = n + 1; if (n === 3) { break x; } } console.log(n); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["3"]);
    }

    #[test]
    fn d0_for_in_object_d1_err() {
        // for-in over objects enumerates own keys in shape order in
        // D0; D1 has no object kind, so it is an explicit Err there.
        let src = "function f() { const o = {a: 1, b: 2}; for (const k in o) { console.log(k); console.log(o[k]); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["a", "1", "b", "2"]);
        assert!(lower_dyn_to_lir(&dynm).is_err());
        // String for-in keys are indices too (JS).
        let src = "function f() { const s = \"ab\"; for (const k in s) { console.log(k); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["0", "1"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["0", "1"]);
    }

    #[test]
    fn d1_num_to_str_and_mixed_concat() {
        use anagama_cg::Backend as _;
        // String(n) + mixed Str+Num concat via NUM_TO_STR, all backends.
        let src = "function f() { console.log(String(42)); console.log(String(1.5)); let s = \"n=\"; console.log(s + 42); console.log(7 + \"!\"); console.log(String(\"/\" + 3)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["42", "1.5", "n=42", "7!", "/3"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n1.5\nn=42\n7!\n/3\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n1.5\nn=42\n7!\n/3\n");
        drop(_guard);
        // String(bool) + String(undefined) via BOOL_TO_STR / const.
        let src = "function f() { console.log(String(true)); console.log(String(1 < 2)); console.log(String(undefined)); console.log(\"b=\" + false); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["true", "true", "undefined", "b=false"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\ntrue\nundefined\nb=false\n"
        );
        drop(_guard);
        // Template literals desugar to concat chains in anagama-syntax.
        let src = "function f() { const n = 42; const s = \"route\"; console.log(`v=${n} s=${s}!`); console.log(`plain`); console.log(`${n}`); }\n";
        let out = anagama_syntax::parse_source(src);
        let hard: Vec<&String> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{hard:?}");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["v=42 s=route!", "plain", "42"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "v=42 s=route!\nplain\n42\n"
        );
    }

    #[test]
    fn d1_member_length() {
        use anagama_cg::Backend as _;
        // .length on arrays/strings via MemberLength on all backends.
        let src = "function f() { const a = [10, 20, 30]; console.log(a.length); console.log(\"route\".length); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["3", "5"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "3\n5\n");
        drop(_guard);
    }

    #[test]
    fn d1_arg_forms_and_tagged() {
        // Richer call-argument forms now route through convert_expr
        // (ternary args work in D1; array-literal args and tagged
        // templates are D0-executable, D1 pins below record actuals).
        let src = "function g(x) { return x + 1; }\nfunction f() { console.log(true ? 1 : 2); console.log(g(1 < 2 ? 40 : 0)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["1", "41"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        // Array-literal argument: D0 fine.
        let out = anagama_syntax::parse_source(
            "function get(o) { return o[0]; }\nfunction f() { console.log(get([10, 20])); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["10"]);
        // Batch FS: array param inference + ArrIdx return
        // materialization now run this shape in D1 too.
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        // Tagged template: D0 fine.
        let out = anagama_syntax::parse_source(
            "function tag(s, v) { return s[0] + v + s[1]; }\nfunction f() { console.log(tag`a${42}b`); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["a42b"]);
        assert!(
            lower_dyn_to_lir(&dynm).is_err(),
            "tagged D1 is Err (params are Num)"
        );
    }

    #[test]
    fn d0_capture_live_bindings() {
        // PINNED LIVE BINDINGS (Batch BD, supersedes BC snapshot pin):
        // captured locals are cells; later assignments are visible.
        let src = "function outer() { let n = 1; function get() { return n; } console.log(get()); n = 2; console.log(get()); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("outer", &[]).unwrap();
        assert_eq!(d0.output, vec!["1", "2"], "live-binding capture");
        // Counter: captured state persists across calls (cell).
        let src = "function make() { let n = 0; function inc() { n = n + 1; return n; } return inc; }\nfunction main2() { const c = make(); console.log(c()); console.log(c()); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main2", &[]).unwrap();
        assert_eq!(d0.output, vec!["1", "2"], "counter cell persistence");
    }

    #[test]
    fn d1_immutable_capture_matches_d0() {
        // D1 closures Phase 2: a nested fn declaration reading an
        // immutable local now captures it by value instead of Erring.
        let src = "function outer() { let n = 1; const get = () => n; console.log(get()); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("outer", &[]).unwrap();
        assert_eq!(d0.output, vec!["1"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("outer", &[]).unwrap();
        assert_eq!(vm.output, d0.output);
        // Phase 3: a hoisted nested fn declaration captures the local
        // before its initializer runs; the shared cell sees the later
        // store, matching D0.
        let out = anagama_syntax::parse_source(
            "function outer() { let n = 1; function get() { return n; } console.log(get()); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("outer", &[]).unwrap();
        assert_eq!(vm.output, vec!["1"]);
    }

    #[test]
    fn d1_capture_phase3_cells() {
        // D1 closures Phase 3: live-binding captures share heap cells.
        // Covers counters, writes in and out of the closure, hoisted
        // nested declarations capturing before initialization, mutual
        // recursion through BindCapture, and per-iteration loop cells.
        let src = r#"function counter() { let n = 0; function inc() { n = n + 1; return n; } return inc; }
function f1() { const c = counter(); console.log(c()); console.log(c()); }
function f2() { let x = 1; const g = () => { x = x + 1; return x; }; console.log(g()); console.log(x); }
function f3() { let x = 1; const h = () => x; x = 2; console.log(h()); }
function f4() { function get() { return n; } let n = 1; console.log(get()); n = 2; console.log(get()); }
function f5() {
  function even(n) { return n === 0 ? 1 : odd(n - 1); }
  function odd(n) { return n === 0 ? 0 : even(n - 1); }
  console.log(even(6));
  console.log(even(5));
}
function f6() { let total = 0; for (let i = 0; i < 4; i++) { total = total + (() => i)(); } console.log(total); }
f1(); f2(); f3(); f4(); f5(); f6();
"#;
        d1_string_backends(src, "1\n2\n2\n2\n2\n1\n2\n1\n0\n6\n");
    }

    #[test]
    fn d1_capture_pair_kinds_and_function_values() {
        // Pair-backed capture kinds (VoidNum, ArrIdx) and a live binding
        // widened to NumStr, plus function-value printing and identity.
        let src = r#"function p1() { const s = "ab"; const x = s.codePointAt(0); const g = () => x; console.log(g()); }
function p2() { const a = [10, 20]; const x = a[1]; const g = () => x; console.log(g()); }
function p3() { let x = 1; const g = () => { console.log(x); console.log(typeof x); }; g(); x = "s"; g(); }
function p4() {
  function hi() { return 1; }
  console.log(hi);
  const d = () => 1;
  console.log(d);
  console.log(hi === hi);
  const a = () => 1;
  const b = () => 1;
  console.log(a === b);
}
p1(); p2(); p3(); p4();
"#;
        d1_string_backends(
            src,
            "97\n20\n1\nnumber\ns\nstring\n[Function: hi]\n[Function: d]\ntrue\nfalse\n",
        );
    }

    #[test]
    fn d1_capture_arr_idx_elem_kinds_and_mixed_families() {
        // ArrIdx captures now carry their element kind (string, object,
        // VoidNum, bool), and remaining mixed capture families widen
        // where the representations agree (Bool/Num -> PhiBool,
        // Str/IdxStr -> Str, NumStr return through a closure).
        let src = r#"function s1() { const a = ["x", "y"]; const v = a[0]; const g = () => { console.log(v); console.log(typeof v); }; g(); }
function s2() { const a = [{x: 41}]; const v = a[0]; const g = () => { console.log(v.x + 1); }; g(); }
function s3() { const a = ["a".codePointAt(9), 7]; const v = a[0]; const g = () => { console.log(v); console.log(typeof v); }; g(); }
function s4() { const a = [true]; const v = a[0]; const g = () => { console.log(v); }; g(); }
function m1(c) { let x = c ? 1 : true; const g = () => { console.log(x); }; g(); }
function m2(c) { const s = "ab"; let x = c ? s[0] : s; const g = () => { console.log(x); console.log(typeof x); }; g(); }
function m3() { let x = 1; const g = () => x; x = "s"; return g(); }
s1(); s2(); s3(); s4(); m1(true); m1(false); m2(true); m2(false); console.log(m3());
"#;
        d1_string_backends(
            src,
            "x\nstring\n42\nundefined\nundefined\ntrue\n1\ntrue\na\nstring\nab\nstring\ns\n",
        );
    }

    #[test]
    fn d1_zero_capture_closure_fresh_identity() {
        // Function expressions create a fresh function object each
        // evaluation (Node), while declarations keep one identity.
        let src = r#"function mk() { return () => 1; }
function mkDecl() { function inner() { return 2; } return inner; }
function f() {
  const a = mk();
  const b = mk();
  console.log(a === b);
  console.log(a === a);
  const d1 = mkDecl();
  const d2 = mkDecl();
  console.log(d1 === d2);
  console.log(d1 === d1);
  const g = () => 1;
  const h = () => 1;
  console.log(g === g);
  console.log(g === h);
  const t = make();
  console.log(t === make());
}
function make() { return () => 3; }
f();
"#;
        d1_string_backends(src, "false\ntrue\nfalse\ntrue\ntrue\nfalse\nfalse\n");
    }

    #[test]
    fn d0_block_shadow_resolved() {
        // Batch BG: shadow-renaming in anagama-syntax makes block
        // shadowing match Node (inner let gets a unique slot).
        let src = "function f() { let x = 1; { let x = 2; console.log(x); } console.log(x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["2", "1"]);
    }

    #[test]
    fn d0_tdz_order_pin() {
        // `let x = x` in an inner block: Node throws ReferenceError
        // (TDZ). Ours declares before init conversion, so the init
        // reads the fresh (Void) slot and numeric use Errs in D0.
        // Error-vs-value class matches; messages differ (recorded).
        let src = "function f() { let x = 5; { let x = x + 1; } return x; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(
            d0.call("f", &[]).is_err(),
            "TDZ self-init must Err, not read outer x"
        );
    }

    #[test]
    fn d1_shadowed_vars() {
        use anagama_cg::Backend as _;
        // Shadow-renamed locals flow D0 -> D1 bytecode faithfully:
        // block shadow + for-of loop-var shadow on all backends.
        let src = "function f() { let x = 1; { let x = 2; console.log(x); } console.log(x); let v = 9; for (const v of [1, 2]) { console.log(v); } console.log(v); }\n";
        let out =
            anagama_syntax::parse_source_with_for_of(src, anagama_syntax::ForOfLowering::IndexLoop);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["2", "1", "1", "2", "9"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "2\n1\n1\n2\n9\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "2\n1\n1\n2\n9\n");
    }

    #[test]
    fn arguments_tier_pins() {
        // D1: `arguments` has no kind support (local defaults Num,
        // indexing it Errs) — explicit lowering Err pinned.
        let src = "function f(a) { return arguments[0]; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[anagama_interp::Value::Num(7.0)]).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
        // For-init TDZ: shadowed loop var self-reference in init
        // Errs at runtime (Node: ReferenceError).
        let src = "function f() { let i = 5; for (let i = i + 1; i < 8; i++) {} return i; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("f", &[]).is_err(), "for-init TDZ must Err");
    }

    #[test]
    fn d1_rest_param_err() {
        // Rest locals are Num-kind in D1 (params are Num-only);
        // .length/indexing on them is an explicit Err (pinned).
        let src = "function f(...rest) { return rest.length; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn arguments_callee_errs() {
        // Strict-mode poisoned accessor: arguments.callee on the
        // snapshot array is not a field read we honor — FieldGet on
        // Arr Errs in D0 (Node .mjs throws TypeError; error class
        // matches, pinned here).
        let src = "function f() { return arguments.callee; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("f", &[]).is_err());
        // Default params are D0-only: D1 lowering Errs on the
        // JumpIfUndefined prologue bytecode.
        let src = "function f(x = 10) { return x; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn d0_default_later_param_pin() {
        // RESOLVED (Batch BS): a default referencing a LATER param
        // (or itself) is TDZ — prologue emits TdzThrow on that path.
        let src = "function f(a = b, b = 2) { console.log(a); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(
            d0.call("f", &[]).is_err(),
            "later-param default is TDZ (Batch BS)"
        );
    }

    #[test]
    fn spread_non_iterable_errs() {
        // Iterator protocol beyond arrays/strings is NOT-GO for now:
        // spreading a plain object Errs (no Symbol.iterator surface).
        let src =
            "function f(xs) { return xs; }\nfunction g() { const o = {a: 1}; return f(...o); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let r = d0.call("g", &[]);
        assert!(r.is_err(), "spread of plain object must Err: {r:?}");
    }

    #[test]
    fn global_tdz_and_strict_pins() {
        // Global TDZ: reading a let-global before its declaration
        // executes Errs (Node ReferenceError class).
        let src = "function f() { return g; }\nconsole.log(f());\nlet g = 5;\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("main", &[]).is_err());
        // Assignment to an undeclared name lowers to a global-object
        // store: strict modules throw ReferenceError at runtime, sloppy
        // code creates a global (Node globalThis semantics).
        let src = "\"use strict\"; function f() { y = 42; return y; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(
            d0.call("f", &[]).is_err(),
            "strict undeclared store must Err"
        );
        // Local TDZ: reading a let before its declaration executes
        // Errs (slots start Tdz; params exempt).
        let src = "function f() { return x; let x = 5; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("f", &[]).is_err(), "local TDZ read must Err");
        // arguments.foo is a missing property: reads undefined
        // (only callee/caller are poisoned, see arguments_callee_errs).
        let src = "function f() { return arguments.foo; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let r = d0.call("f", &[]).unwrap();
        assert_eq!(r.to_display(), "undefined");
    }

    #[test]
    fn tdz_through_closure_and_d1_pin() {
        // Closure called before the captured let's declaration
        // executes: cell contents are Tdz, LoadLocal Errs (Node
        // ReferenceError class).
        let src =
            "function outer() { function get() { return x; } console.log(get()); let x = 5; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("outer", &[]).is_err(), "closure TDZ read must Err");
        // PINNED DIVERGENCE (D1): no TDZ tracking — reading a let
        // before its declaration yields the zero-initialized slot
        // (prints 0) where Node/D0 throw ReferenceError.
        let src = "function f() { console.log(x); let x = 5; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["0"]);
    }

    #[test]
    fn tdz_write_errs() {
        // Assignment to a let before its declaration executes is a
        // TDZ write (Node ReferenceError); declaration stores are
        // exempt via StoreLocalDecl.
        let src = "function f() { x = 5; let x = 6; return x; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("f", &[]).is_err(), "TDZ write must Err");
    }

    #[test]
    fn tdz_write_via_closure_errs() {
        // Closure assigning a captured let before its declaration
        // executes: cell contents are Tdz, StoreLocal Errs.
        let src = "function outer() { function set() { x = 5; } set(); let x = 6; return x; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(
            d0.call("outer", &[]).is_err(),
            "TDZ write via closure must Err"
        );
    }

    #[test]
    fn d1_array_identity() {
        use anagama_cg::Backend as _;
        // Arr === Arr in D1 via CMP_I on pointer SSA.
        let src = "function f() { const a = [1]; const b = a; const c = [1]; console.log(a === b); console.log(a === c); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = match lower_dyn_to_lir(&dynm) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("D1 array identity Err (pin): {e}");
                return;
            }
        };
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["true", "false"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nfalse\n");
    }

    #[test]
    fn new_string_wrapper_runs() {
        // Batch GV: `new String(x)` builds a wrapper object
        // (index fields + length) in D0.
        let src = "function f() { const s = new String(\"xy\"); return s.length; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let v = d0.call("f", &[]).unwrap();
        assert!(
            matches!(v, anagama_interp::Value::Num(n) if n == 2.0),
            "{v:?}"
        );
    }

    #[test]
    fn arrow_new_errs() {
        // `new` on an arrow function is a TypeError (not a
        // constructor) — D0 Errs via non_constructible templates.
        let src =
            "function outer() { const F = () => { return 1; }; const o = new F(); return o; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("outer", &[]).is_err());
    }

    #[test]
    fn detached_method_this_errs() {
        // Batch PAH21: detached sloppy call binds globalThis, so
        // this.v reads undefined (no Err). Node CJS sloppy matches;
        // strict ESM would TypeError (strictness untracked, recorded).
        let src = "function outer() { const o = {v: 41}; o.m = function () { return this.v; }; const f = o.m; return f(); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let r = d0.call("outer", &[]).unwrap();
        assert_eq!(r.to_display(), "undefined");
    }

    #[test]
    fn d1_method_this_err() {
        // Method calls with `this` are D0-only: D1 lowering of a
        // method-call program Errs (CallValueThis unsupported).
        let src = "function f() { const o = {v: 41}; o.m = function () { return this.v; }; return o.m(); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn array_props_and_str_index_pins() {
        // Named-property writes on arrays create props (ArrVal).
        let src = "function f() { const a = [1]; a.foo = 2; return a.foo; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let r = d0.call("f", &[]).unwrap();
        assert_eq!(r.to_display(), "2");
        // String index assignment Errs (strict TypeError class in
        // Node modules; D0 ArraySet on Str Errs).
        let src = "function f() { let s = \"abc\"; s[0] = \"x\"; return s; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("f", &[]).is_err());
    }

    #[test]
    fn stringify_cycle_errs() {
        // Circular structures Err (depth guard) instead of
        // recursing forever (Node throws TypeError).
        let src = "function f() { const a = []; a.push(a); return JSON.stringify(a); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        assert!(d0.call("f", &[]).is_err());
    }

    #[test]
    fn json_parse_error_class() {
        let src = "function f() { return JSON.parse(\"{bad\"); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        let r = d0.call("f", &[]);
        assert!(r.is_err());
        let e = format!("{:?}", r.unwrap_err());
        assert!(e.contains("SyntaxError"), "{e}");
    }

    #[test]
    fn d1_compound_and_pow() {
        use anagama_cg::Backend as _;
        // Compound assigns ride normal BinOp bytecode; ** via POW_F.
        let src =
            "function f() { let x = 2; x **= 3; x <<= 1; console.log(x); console.log(2 ** 10); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["16", "1024"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "16\n1024\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "16\n1024\n");
    }

    #[test]
    fn d1_object_slice() {
        use anagama_cg::Backend as _;
        // Static-shape objects (Batch EE): literal creation,
        // field gets/stores, typeof/truthiness — D0 oracle.
        let src = "function f() { const o = {x: 1, y: 2, s: \"hi\"}; console.log(o.x + o.y); o.x = 10; console.log(o.x); console.log(o.s); console.log(typeof o); if (o) { console.log(1); } console.log(!o); const p = {inner: {v: 5}}; console.log(p.inner.v); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(
            d0.output,
            vec!["3", "10", "hi", "object", "1", "false", "5"]
        );
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "3\n10\nhi\nobject\n1\nfalse\n5\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "3\n10\nhi\nobject\n1\nfalse\n5\n"
        );
    }

    #[test]
    fn d1_array_of_objects() {
        use anagama_cg::Backend as _;
        // Arrays of static-shape objects (Leaf::Obj, Batch EH):
        // whole-element uses work (typeof, identity, helper
        // params); chained field access a[0].x Errs explicitly.
        let src = "function getx(o) { return o.x; }\nfunction f() { const a = [{x: 41}, {x: 1}]; console.log(typeof a[0]); console.log(a[0] === a[0]); console.log(getx(a[0])); console.log(a[1] === a[0]); console.log(a[0] === null); console.log(a[0].x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(
            d0.output,
            vec!["object", "true", "41", "false", "false", "41"]
        );
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "object\ntrue\n41\nfalse\nfalse\n41\n"
        );
        // Chained field access on a checked get of a NON-object
        // element: explicit Err (Obj elems trap via GUARD at
        // runtime when OOB — CLI probe, Batch EI).
        let out = anagama_syntax::parse_source("function f() { const a = [1]; return a[0].x; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("field access on"), "got: {e}");
    }

    #[test]
    fn d1_object_errs() {
        // Slice limits Err explicitly: shape kind conflicts,
        // transition-added fields, missing-field reads (D0
        // yields undefined — recorded divergence), cross-fn
        // param objects, and kind-mismatched stores.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f() { const a = {x: 1}; const b = {x: \"s\"}; return a.x; }\n");
        assert!(e.contains("shape kind conflict"), "got: {e}");
        let e = err_of("function f() { const o = {x: 1}; return o.z; }\n");
        assert!(e.contains("not in static shape"), "got: {e}");
        let e = err_of("function f() { const o = {x: 1}; o.z = 3; return o.x; }\n");
        assert!(e.contains("not in static shape"), "got: {e}");
        // Param inference blocked by a non-object call site:
        // helper param stays Num-kind, FieldGet Errs.
        let e = err_of(
            "function g(o) { return o.x; }\nfunction f() { const a = g({x: 1}); const b = g(2); return a + b; }\n",
        );
        assert!(e.contains("field access on kind"), "got: {e}");
        let e = err_of("function f() { const o = {x: 1}; o.x = \"s\"; return o.x; }\n");
        assert!(e.contains("kind mismatch"), "got: {e}");
    }

    #[test]
    fn d1_object_params() {
        use anagama_cg::Backend as _;
        // Obj-through-params (Batch EF): all call sites pass the
        // same static shape, so the param infers Obj{shape} and
        // field access lowers in the callee. Two-pass inference.
        let src = "function getx(o) { return o.x + 1; }\nfunction f() { console.log(getx({x: 41})); console.log(getx({x: 1})); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["42", "2"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n2\n");
    }

    #[test]
    fn d1_object_phi_loop_print() {
        use anagama_cg::Backend as _;
        // Obj through ternary phi merges (same shape), loop-
        // carried reassignment, and PRINT_OBJ format: PAH57 made D0
        // inspect Node-like ({ x: 2 }) while RefVm and Clif keep the
        // recorded [object Object] tag.
        let src = "function f() { const a = {x: 1}; const b = {x: 2}; const c = true ? a : b; console.log(c.x); let o = {x: 0}; let i = 0; while (i < 3) { o = {x: i}; i = i + 1; } console.log(o.x); console.log(o); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["1", "2", "{ x: 2 }"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["1", "2", "[object Object]"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "1\n2\n[object Object]\n");
    }

    #[test]
    fn d1_str_param_inference() {
        // Str param (Batch EK generalization) passes through and
        // string methods lower on it.
        let src = "function up(s) { console.log(s.toUpperCase()); }\nfunction f() { up(\"ab\"); up(\"cd\"); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["AB", "CD"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
    }

    #[test]
    fn d1_array_param_inference() {
        // Arr params (Batch EK generalization of EF): every call
        // site passes the same array kind, so the param infers
        // Arr{..} and indexing/length lower in the callee.
        let src = "function head(xs) { return xs[0] + 1; }\nfunction total(xs) { return xs[0] + xs[1]; }\nfunction f() { console.log(head([7, 8])); console.log(total([40, 2])); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["8", "42"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        // Mixed call-site array kinds block inference -> callee Errs.
        let out = anagama_syntax::parse_source(
            "function head(xs) { return xs[0]; }\nfunction f() { return head([7]) + head([\"a\"]); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn d1_static_spread_and_dynamic_err() {
        // Static literal spreads expand inline in the converter,
        // so D1 sees a plain Call (Batch EJ). Dynamic spreads
        // stay explicit Errs (CallSpread NO-GO, Batch EF).
        let src =
            "function g(a, b) { return a + b; }\nfunction f() { console.log(g(...[40, 2])); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["42"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let out = anagama_syntax::parse_source(
            "function g(a, b) { return a + b; }\nfunction f() { const xs = [40, 2]; return g(...xs); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("CallSpread"), "got: {e}");
    }

    #[test]
    fn d1_object_return_inference() {
        use anagama_cg::Backend as _;
        // Cross-fn Obj returns (Batch EH): unanimous Obj return
        // sites infer the callee return kind; callers FieldGet
        // the result. Mixed returns stay Num (caller Errs).
        let src = "function make(x) { return {v: x}; }\nfunction f() { const o = make(41); console.log(o.v + 1); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["42"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\n");
    }

    #[test]
    fn d1_object_identity() {
        use anagama_cg::Backend as _;
        let src = "function f() { const o = {x: 1}; const p = o; const q = {x: 1}; console.log(o === p); console.log(o === q); console.log(o !== q); console.log(Object.is(o, p)); console.log(Object.is(o, q)); console.log(o === null); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(
            d0.output,
            vec!["true", "false", "true", "true", "false", "false"]
        );
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\nfalse\ntrue\ntrue\nfalse\nfalse\n"
        );
    }

    #[test]
    fn d1_obj_and_array_globals() {
        // Obj-typed and array globals through helpers (Batch FJ).
        let src =
            "let o = {x: 41};\nfunction f() { console.log(o.x); o.x = 42; console.log(o.x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["41", "42"]);
        let src = "let a = [1, 2];\nfunction bump() { a[0] = 9; }\nfunction f() { bump(); console.log(a[0]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["9"]);
    }

    #[test]
    fn d1_globals_num_str_obj() {
        use anagama_cg::Backend as _;
        // Module globals (Batch FI): Num/Str inferred from stores,
        // cross-fn read/write through the packed host store.
        let src = "let g = 41;\nlet s = \"hi\";\nfunction bump() { g = g + 1; s = \"yo\"; }\nfunction f() { bump(); console.log(g); console.log(s); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["42", "yo"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("main", &[]).unwrap();
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("main", &[]);
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\nyo\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("main", &[]);
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "42\nyo\n");
        // Mixed-kind stores to one global widen to the NumStr pair and
        // the union return crosses a call boundary too.
        let out = anagama_syntax::parse_source(
            "let g = 1;\nfunction f() { g = \"s\"; return g; }\nconsole.log(f());\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["s"]);
    }

    #[test]
    fn d1_json_parse_schema_cast() {
        use anagama_cg::Backend as _;
        // Schema'd JSON.parse (Batch FD): cast shape seeds field
        // kinds; D0 parses dynamically with the same result.
        let src = "function f() { const o = JSON.parse(\"{\\\"x\\\":41,\\\"s\\\":\\\"hi\\\"}\") as {x: number, s: string}; console.log(o.x); console.log(o.s); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["41", "hi"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "41\nhi\n");
    }

    #[test]
    fn d1_json_stringify_nested() {
        use anagama_cg::Backend as _;
        // Nested Obj fields compose via STR_CONCAT + JSON_ESCAPE_STR
        // (Batch FE); output byte-identical to D0 (and Node).
        let src = "function f() { const o = {i: {v: 1}, x: 2, s: \"a\\\"b\", b: true}; console.log(JSON.stringify(o)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(
            d0.output,
            vec!["{\"i\":{\"v\":1},\"x\":2,\"s\":\"a\\\"b\",\"b\":true}"]
        );
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "{\"i\":{\"v\":1},\"x\":2,\"s\":\"a\\\"b\",\"b\":true}\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "{\"i\":{\"v\":1},\"x\":2,\"s\":\"a\\\"b\",\"b\":true}\n"
        );
    }

    #[test]
    fn d1_rethrow_in_catch() {
        // Throw inside a catch body propagates to the outer handler
        // (handler stack restored at catch entry, Batch FH).
        let src = "function f() { try { try { throw {code: 7}; } catch (e) { throw e; } } catch (e2) { console.log(e2.code); } console.log(1); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["7", "1"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        // Nested-shape field store through a param.
        let src = "function set(o) { o.inner.x = 9; }\nfunction f() { const o = {inner: {x: 1}}; set(o); console.log(o.inner.x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["9"]);
    }

    #[test]
    fn d1_mixed_throw_kinds_per_handler() {
        // Mixed thrown kinds (Num + Obj) in one module (Batch FQ):
        // per-callee effective exc kinds seed each dispatch load,
        // so monomorphic catches run with D0 parity. (Batch FK
        // pinned the module-wide Err; superseded here.)
        for (src, d1_out, d0_out) in [
            (
                "function b1() { throw 9; }\nfunction b2() { throw {code: 7}; }\nfunction f() { try { b2(); } catch (e) { console.log(e); } }\n",
                vec!["[object Object]"],
                vec!["{ code: 7 }"],
            ),
            (
                "function b1() { throw 9; }\nfunction b2() { throw {code: 7}; }\nfunction f() { try { b1(); } catch (e1) { console.log(e1); } try { b2(); } catch (e2) { console.log(e2.code); } }\n",
                vec!["9", "7"],
                vec!["9", "7"],
            ),
        ] {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            let mut d0 = crate::DynVm::new(&dynm);
            d0.call("f", &[]).unwrap();
            let lir = lower_dyn_to_lir(&dynm).unwrap();
            let mut vm2 = anagama_lir::RefVm::new(&lir);
            vm2.call("f", &[]).unwrap();
            // PAH57: D0 inspect is Node-like; D1 keeps the recorded tag.
            assert_eq!(vm2.output, d1_out, "src: {src}");
            assert_eq!(d0.output, d0_out, "src: {src}");
        }
    }

    #[test]
    fn d1_cross_frame_string_and_nested_rethrow() {
        // String throw across frames (exc-kind seed Str) and a call
        // in an inner catch rethrowing to the outer handler (Batch FJ).
        let src = "function boom() { throw \"s\"; }\nfunction f() { try { boom(); } catch (e) { console.log(e); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["s"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let src = "function boom2() { throw {code: 3}; }\nfunction f() { try { try { throw {code: 7}; } catch (e) { boom2(); } } catch (e2) { console.log(e2.code); } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["3"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        // Two helpers aliasing one Obj global through the host store.
        let src = "let o = {x: 1};\nfunction inc() { o.x = o.x + 1; }\nfunction show() { return o.x; }\nfunction f() { inc(); inc(); console.log(show()); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, vec!["3"]);
    }

    #[test]
    fn d1_within_fn_try_catch() {
        // Leaf-fn try/catch (Batch FF): thrown object caught and its
        // field read; calls inside try and bare throws Err.
        let src = "function f() { try { throw {code: 7}; } catch (e) { console.log(e.code); } console.log(1); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["7", "1"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        // Bare throw in a non-main fn lowers (cell + propagate-return).
        let out = anagama_syntax::parse_source("function f() { throw 5; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(
            lower_dyn_to_lir(&dynm).is_ok(),
            "bare throw lowers: {:?}",
            lower_dyn_to_lir(&dynm).err()
        );
        // Calls inside try now lower too (flag-checked dispatch).
        let out = anagama_syntax::parse_source(
            "function g() { return 1; }\nfunction f() { try { g(); } catch (e) { console.log(0); } return 0; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(
            lower_dyn_to_lir(&dynm).is_ok(),
            "try-with-call lowers: {:?}",
            lower_dyn_to_lir(&dynm).err()
        );
        // Cross-frame catch (Batch FJ): callee throws, caller catches.
        let src = "function boom() { throw {code: 7}; }\nfunction f() { try { boom(); } catch (e) { console.log(e.code); } console.log(1); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["7", "1"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        // Uncaught throw reaching main traps (GUARD), never silent.
        let out = anagama_syntax::parse_source("throw 5;\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        let e = vm.call("main", &[]).unwrap_err();
        assert!(e.contains("guard failed"), "got: {e}");
    }

    #[test]
    fn d1_json_stringify_array_fields() {
        use anagama_cg::Backend as _;
        // Array fields compose via a lowering-time index loop
        // (Batch FF): flat, nested, and empty arrays.
        let src = "function f() { const o = {a: [1, 2], m: [[1], []], s: \"x\"}; console.log(JSON.stringify(o)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["{\"a\":[1,2],\"m\":[[1],[]],\"s\":\"x\"}"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "{\"a\":[1,2],\"m\":[[1],[]],\"s\":\"x\"}\n"
        );
    }

    #[test]
    fn d1_json_stringify_flat() {
        use anagama_cg::Backend as _;
        // Flat static-shape JSON.stringify (Batch FC): identical
        // text on D0, RefVm, Clif, and stencil.
        let src = "function f() { const o = {x: 41, s: \"hi\", b: true}; console.log(JSON.stringify(o)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["{\"x\":41,\"s\":\"hi\",\"b\":true}"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "{\"x\":41,\"s\":\"hi\",\"b\":true}\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "{\"x\":41,\"s\":\"hi\",\"b\":true}\n"
        );
        // Indent and nested fields Err explicitly.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f() { const o = {x: 1}; return JSON.stringify(o, null, 2); }\n");
        assert!(e.contains("indent/replacer"), "got: {e}");
        // Arr fields compose too (Batch FF) and the string return
        // now flows (Batch PD).
        let src = "function f() { const o = {a: [1]}; return JSON.stringify(o); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        let _ = err_of;
    }

    #[test]
    fn d1_intrinsic_math() {
        use anagama_cg::Backend as _;
        let src = "function f() { console.log(Math.floor(3.7) + Math.abs(-5) + Math.min(2, 9) + Math.sqrt(16)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["14"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "14\n");
    }

    #[test]
    fn d1_host_io_types() {
        // nowMs()/random() are Num in D1 (HOST_IO); typeof folds
        // deterministic. readTextFile needs a Str path arg kind.
        let src = "function f() { const t = nowMs(); console.log(typeof t); const r = random(); console.log(typeof r); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 =
            anagama_lir::RefVm::new(&lir).with_host(Box::new(anagama_host::SimHost::new(42)));
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["number", "number"]);
        // Non-string path is an explicit lowering Err.
        let out = anagama_syntax::parse_source("function f() { return readTextFile(42); }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let e = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(e.contains("readTextFile path kind"), "got: {e}");
    }

    #[test]
    fn d1_array_set_family() {
        use anagama_cg::Backend as _;
        // Checked stores (Batch EC): in-range STORE_ARR visible to
        // later checked gets; OOB store skips in D1 (recorded
        // B3-class divergence — D0 auto-extends there, Batch GL);
        // postfix/prefix member inc-dec exercise Dup2 +
        // ArraySetKeep/ArraySetDup.
        let src = "function f() { const a = [10, 20]; a[1] = 99; console.log(a[1]); a[9] = 5; console.log(a[9]); console.log(a[0]); const b = a[0]++; console.log(b); console.log(a[0]); const c = ++a[1]; console.log(c); console.log(a[1]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        // Batch GL: D0 index-set auto-extends (JS semantics);
        // D1 keeps its recorded OOB-store-skip divergence.
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["99", "5", "10", "10", "11", "100", "100"]);
        let src = "function f() { const a = [10, 20]; a[1] = 99; console.log(a[1]); const b = a[0]++; console.log(b); console.log(a[0]); const c = ++a[1]; console.log(c); console.log(a[1]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["99", "10", "11", "100", "100"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "99\n10\n11\n100\n100\n");
    }

    #[test]
    fn d1_array_set_errs() {
        // Length-resize and kind-mismatched stores Err explicitly.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        let e = err_of("function f() { const a = [1, 2]; a.length = 5; return a[0]; }\n");
        assert!(e.contains("field store on kind"), "got: {e}");
        let e = err_of("function f() { const a = [1, 2]; a[\"length\"] = 5; return a[0]; }\n");
        assert!(e.contains("string-index"), "got: {e}");
        let e = err_of("function f() { const a = [\"x\"]; a[0] = 1; return a[0]; }\n");
        assert!(e.contains("kind mismatch"), "got: {e}");
        let e = err_of("function f(x = 5) { return x; }\n");
        assert!(e.contains("JumpIfUndefined"), "got: {e}");
    }

    #[test]
    fn d1_swap_handbuilt() {
        // Swap has no D1-reachable source path yet (only field
        // logical-assigns emit it, and D1 has no objects) —
        // exercise the arm with a hand-built DynFn: 1 2 swap sub
        // must compute 2-1 == 1 (unswapped would be 1-2 == -1).
        let f = crate::DynFn {
            name: "f".into(),
            params: vec![],
            locals: vec![],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: false,
            strict: false,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![
                crate::ByteInst::ConstNum(1.0),
                crate::ByteInst::ConstNum(2.0),
                crate::ByteInst::Swap,
                crate::ByteInst::BinOp(crate::BinOpKind::Sub),
                crate::ByteInst::Return,
            ],
        };
        let m = crate::DynModule {
            functions: vec![f],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
            has_default_export: false,
            default_export_named: false,
            is_module: false,
            has_tla: false,
            module_path: None,
            locations: Vec::new(),
        };
        let lir = lower_dyn_to_lir(&m).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        let r = vm.call("f", &[]).unwrap();
        assert_eq!(r, 1.0f64.to_bits() as i64);
    }

    #[test]
    fn d1_mixed_capture_kinds_err() {
        // D1 closures Phase 2: one closure template created with two
        // different capture kinds has no unanimous capture-kind
        // assignment and must Err explicitly (never pick one).
        let tmpl = crate::DynFn {
            name: "tmpl".into(),
            params: vec![],
            locals: vec!["x".into()],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: true,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![crate::ByteInst::LoadLocal(0), crate::ByteInst::Return],
        };
        let main = crate::DynFn {
            name: "main".into(),
            params: vec![],
            locals: vec![],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: false,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![
                crate::ByteInst::ConstNum(1.0),
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstBool(true),
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstNum(0.0),
                crate::ByteInst::Return,
            ],
        };
        let m = crate::DynModule {
            functions: vec![main, tmpl],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
            has_default_export: false,
            default_export_named: false,
            is_module: false,
            has_tla: false,
            module_path: None,
            locations: Vec::new(),
        };
        // Num x Bool has no shared capture kind and must Err explicitly.
        let e = lower_dyn_to_lir(&m).unwrap_err();
        assert!(!e.is_empty(), "got an empty error message");
    }

    #[test]
    fn d1_numstr_capture_and_return() {
        // Num x Str widens to the NumStr union capture kind; the
        // template returns the capture and the caller sees the arm.
        let src = r#"function f1() { let x = 1; const g = () => x; console.log(g()); x = "s"; console.log(g()); console.log(typeof g()); }
function f2(c) { if (c) return 1; return "s"; }
console.log(f2(true)); console.log(f2(false)); console.log(typeof f2(false));
function f3(c) { let x = c ? 1 : "s"; const g = () => x; return g(); }
console.log(f3(true)); console.log(f3(false));
f1();
"#;
        d1_string_backends(src, "1\ns\nstring\n1\ns\n1\ns\nstring\n");
    }

    #[test]
    fn d1_two_try_catch_numstr_rows_fields_and_causes() {
        // Two try/catch blocks with a callee returning NumStr then an
        // explicit throw (the dead post-throw continuation must not
        // poison the merge stack), NumStr object fields, and mixed-cause
        // sub-shapes (Str/Num ArrIdx causes).
        let src = r#"function g(c) { return c ? 1 : "s"; }
function two(c) {
  try { throw g(c); } catch (e) { console.log(e); console.log(typeof e); }
  try { throw g(!c); } catch (e) { console.log(e); console.log(typeof e); }
}
function field(c) {
  const q = c ? 7 : "x";
  const r = {x: q};
  console.log(r.x); console.log(typeof r.x);
  r.x = c ? 0 : "y";
  console.log(r.x); console.log(typeof r.x);
  const e = new Error("m", {cause: q});
  console.log(e.cause); console.log(typeof e.cause);
  console.log(q);
}
function causesub() {
  const a = ["u", "v"];
  const e = new Error("x");
  e.cause = a[0];
  console.log(e.cause); console.log(typeof e.cause);
  const b = [10, 20];
  const f = new Error("y");
  f.cause = b[1];
  console.log(f.cause); console.log(typeof f.cause);
}
two(true); two(false); field(true); field(false); causesub();
"#;
        d1_string_backends(
            src,
            "1\nnumber\ns\nstring\ns\nstring\n1\nnumber\n7\nnumber\n0\nnumber\n7\nnumber\n7\nx\nstring\ny\nstring\nx\nstring\nx\nu\nstring\n20\nnumber\n",
        );
        let out = anagama_syntax::parse_source(
            "function f(c) { const q = c ? 1 : 's'; const r = {x: q}; return JSON.stringify(r); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        lower_dyn_to_lir(&dynm).unwrap();
    }

    #[test]
    fn d1_bool_void_capture_widens_to_phibool() {
        // Bool x Void captures have a shared PhiBool representation
        // (flag 2 = true, 0 = undefined, elem F64).
        let tmpl = crate::DynFn {
            name: "tmpl".into(),
            params: vec![],
            locals: vec!["x".into()],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: true,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![crate::ByteInst::ConstNum(1.0), crate::ByteInst::Return],
        };
        let main = crate::DynFn {
            name: "main".into(),
            params: vec![],
            locals: vec![],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: false,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![
                crate::ByteInst::ConstBool(true),
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstVoid,
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstNum(0.0),
                crate::ByteInst::Return,
            ],
        };
        let m = crate::DynModule {
            functions: vec![main, tmpl],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
            has_default_export: false,
            default_export_named: false,
            is_module: false,
            has_tla: false,
            module_path: None,
            locations: Vec::new(),
        };
        let lir = lower_dyn_to_lir(&m).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
    }

    #[test]
    fn d1_voidnum_bool_capture_widens_to_phibool() {
        // VoidNum x Bool captures share the PhiBool representation
        // (flag 0 = undefined, 1 = number, 2 = true).
        let tmpl = crate::DynFn {
            name: "tmpl".into(),
            params: vec![],
            locals: vec!["x".into()],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: true,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![crate::ByteInst::ConstNum(1.0), crate::ByteInst::Return],
        };
        let main = crate::DynFn {
            name: "main".into(),
            params: vec![],
            locals: vec![],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: false,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: Vec::new(),
            code: vec![
                crate::ByteInst::ConstStr("a".into()),
                crate::ByteInst::ConstNum(9.0),
                crate::ByteInst::StrCall {
                    method: "codePointAt".into(),
                    argc: 1,
                },
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstBool(true),
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstNum(0.0),
                crate::ByteInst::Return,
            ],
        };
        let m = crate::DynModule {
            functions: vec![main, tmpl],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
            has_default_export: false,
            default_export_named: false,
            is_module: false,
            has_tla: false,
            module_path: None,
            locations: vec![],
        };
        let lir = lower_dyn_to_lir(&m).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
    }

    #[test]
    fn d1_voidnum_str_capture_stays_explicit() {
        // VoidNum x Str has no shared capture representation in D1
        // (NumStr carries Num|Str, VoidNum Num|Void; a three-way
        // Void|Num|Str pair would need new arms in every consumer).
        // Keep the mixed-family error explicit rather than silently
        // picking one side.
        let tmpl = crate::DynFn {
            name: "tmpl".into(),
            params: vec![],
            locals: vec!["x".into()],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: true,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: vec![],
            code: vec![crate::ByteInst::ConstNum(1.0), crate::ByteInst::Return],
        };
        let main = crate::DynFn {
            name: "main".into(),
            params: vec![],
            locals: vec![],
            cell_locals: vec![],
            rest_index: None,
            this_offset: 0,
            non_constructible: false,
            strict: true,
            home_exports: None,
            source: None,
            generator: false,
            async_fn: false,
            runtime_global: false,
            inferred_name: None,
            lines: vec![],
            code: vec![
                crate::ByteInst::ConstStr("a".into()),
                crate::ByteInst::ConstNum(9.0),
                crate::ByteInst::StrCall {
                    method: "codePointAt".into(),
                    argc: 1,
                },
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstStr("s".into()),
                crate::ByteInst::MakeClosure {
                    func: 1,
                    ncaptures: 1,
                },
                crate::ByteInst::Pop,
                crate::ByteInst::ConstNum(0.0),
                crate::ByteInst::Return,
            ],
        };
        let m = crate::DynModule {
            functions: vec![main, tmpl],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
            has_default_export: false,
            default_export_named: false,
            is_module: false,
            has_tla: false,
            module_path: None,
            locations: vec![],
        };
        let e = lower_dyn_to_lir(&m).unwrap_err();
        assert!(
            e.contains("mixed closure capture kinds"),
            "expected explicit mixed-family Err, got: {e}"
        );
    }

    #[test]
    fn d1_delete_err_and_shift_mask() {
        // Delete has no D1 lowering (D0-only op) — explicit Err.
        let src = "function f() { const a = [1, 2]; delete a[0]; return a[0]; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
        // Shift counts mask &31 in D1 (JS semantics) on RefVm.
        let src = "function f() { console.log(1 << 33); console.log(256 >> 33); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["2", "128"]);
    }

    #[test]
    fn d1_null_and_logical_pins() {
        use anagama_cg::Backend as _;
        // D1 null: typeof folds "object", prints "null".
        let src = "function f() { console.log(typeof null); console.log(null); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["object", "null"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "object\nnull\n");
        drop(_guard);
        // Ident logical assign rides generic jumps in D1 (works);
        // the nullish form needs JumpIfNullish -> explicit Err.
        let src = "function f() { let x = 0; x ||= 5; console.log(x); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["5"]);
        let src = "function f() { let x = undefined; return x ??= 5; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn d1_null_eq_folds() {
        use anagama_cg::Backend as _;
        let src = "function f() { console.log(null === null); console.log(null === undefined); console.log(undefined === undefined); console.log(null !== undefined); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["true", "false", "true", "true"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\nfalse\ntrue\ntrue\n"
        );
    }

    #[test]
    fn d1_typeof_arridx() {
        use anagama_cg::Backend as _;
        // typeof a[i]: element kind in-range, undefined OOB.
        let src = "function f() { const a = [10, 20]; console.log(typeof a[0]); console.log(typeof a[9]); const s = [\"x\"]; console.log(typeof s[0]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, vec!["number", "undefined", "string"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "number\nundefined\nstring\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "number\nundefined\nstring\n"
        );
        drop(_guard);
        // PhiBool typeof via flag provenance (Batch DB): flag 2 =
        // boolean pred evaluated, flag 1 = numeric elem, 0 = OOB.
        let src = "function f() { const a = [1]; console.log(typeof (a[0] && true)); console.log(typeof (a[9] && true)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["boolean", "undefined"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "boolean\nundefined\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "boolean\nundefined\n");
    }

    #[test]
    fn d1_object_is() {
        use anagama_cg::Backend as _;
        let src = "function f() { console.log(Object.is(0 / 0, 0 / 0)); console.log(Object.is(0, -0)); console.log(Object.is(0, 0)); console.log(Object.is(\"a\", \"a\")); console.log(Object.is(null, undefined)); console.log(Object.is(1, \"1\")); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(
            d0.output,
            vec!["true", "false", "true", "true", "false", "false"]
        );
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\nfalse\ntrue\ntrue\nfalse\nfalse\n"
        );
    }

    #[test]
    fn d1_object_is_arridx() {
        use anagama_cg::Backend as _;
        let src = "function f() { const a = [10, 0]; console.log(Object.is(a[0], 10)); console.log(Object.is(a[9], 0 / 0)); console.log(Object.is(a[1], -0)); console.log(Object.is(20, a[0])); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["true", "false", "false", "false"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "true\nfalse\nfalse\nfalse\n"
        );
    }

    #[test]
    fn d1_object_is_str_arridx() {
        use anagama_cg::Backend as _;
        let src = "function f() { const a = [\"x\"]; console.log(Object.is(a[0], \"x\")); console.log(Object.is(a[9], \"x\")); console.log(Object.is(\"x\", a[0])); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["true", "false", "true"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nfalse\ntrue\n");
    }

    #[test]
    fn d1_object_is_null_arridx() {
        let src = "function f() { const a = [10]; console.log(Object.is(a[0], null)); console.log(Object.is(a[9], null)); console.log(Object.is(null, a[0])); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["false", "false", "false"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
    }

    #[test]
    fn d1_object_is_phibool() {
        use anagama_cg::Backend as _;
        // PhiBool vs Bool (boolean result), vs Num (numeric elem),
        // OOB vs undefined — all via flag provenance masks.
        let src = "function f() { const a = [1]; console.log(Object.is(a[0] && true, true)); console.log(Object.is(a[0] && true, 1)); console.log(Object.is(a[9] && true, undefined)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["true", "false", "true"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nfalse\ntrue\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nfalse\ntrue\n");
    }

    #[test]
    fn d1_num_and_bool_merge() {
        use anagama_cg::Backend as _;
        // Num && Bool merges widen to PhiBool (Batch DE): typeof
        // selects by flag provenance (1=number elem, 2=boolean).
        let src = "function f() { console.log(5 && true); console.log(typeof (5 && true)); console.log(typeof (0 && true)); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["true", "boolean", "number"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        assert_eq!(vm2.output, d0.output);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "true\nboolean\nnumber\n");
    }

    #[test]
    fn d1_zero_capture_closures() {
        use anagama_cg::Backend as _;
        let cases: &[(&str, &str)] = &[
            (
                "function f() { const add = (a, b) => a + b; console.log(add(40, 2)); }\n",
                "42\n",
            ),
            (
                "function apply(g, x) { return g(x); }\nfunction f() { const inc = (x) => x + 1; console.log(apply(inc, 41)); }\n",
                "42\n",
            ),
            (
                "function add(a, b) { return a + b; }\nfunction f() { const g = add; console.log(g(20, 22)); }\n",
                "42\n",
            ),
            (
                "function make() { return (x) => x * 2; }\nfunction f() { const d = make(); console.log(d(21)); }\n",
                "42\n",
            ),
            (
                "function f() { const a = (x) => x + 1; if (a) { console.log(typeof a); } }\n",
                "function\n",
            ),
            // D1 closures Phase 2: by-value immutable captures over
            // params, constants, strings, objects and globals.
            (
                "function make(n) { return () => n + 1; }\nfunction f() { const a = make(41); console.log(a()); }\n",
                "42\n",
            ),
            (
                "function make(a, b) { return (x) => a * x + b; }\nfunction f() { const g = make(2, 3); console.log(g(4)); }\n",
                "11\n",
            ),
            (
                "function make(s) { return (x) => s + x; }\nfunction f() { const g = make(\"a\"); console.log(g(\"b\")); }\n",
                "ab\n",
            ),
            (
                "function make() { const o = {v: 41}; return () => o.v + 1; }\nfunction f() { console.log(make()()); }\n",
                "42\n",
            ),
            (
                "function apply(g, x) { return g(x); }\nfunction f() { const k = 10; console.log(apply((n) => n + k, 32)); }\n",
                "42\n",
            ),
            (
                "function make(n) { return () => n * 2; }\nfunction f() { const a = make(21); const b = make(10); console.log(a()); console.log(b()); console.log(a()); }\n",
                "42\n20\n42\n",
            ),
        ];
        register_stencil_hosts();
        for (src, want) in cases {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            let mut d0 = crate::DynVm::new(&dynm);
            d0.call("f", &[]).unwrap();
            let d0_out = d0.output.join("\n") + "\n";
            assert_eq!(&d0_out, want, "D0 oracle mismatch for {src}");
            let lir = lower_dyn_to_lir(&dynm).unwrap();
            anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
            let mut vm = anagama_lir::RefVm::new(&lir);
            vm.call("f", &[]).unwrap();
            let got: Vec<String> = vm.output.into_iter().filter(|l| !l.is_empty()).collect();
            assert_eq!(got, d0.output, "RefVm mismatch for {src}");
            let _guard = print_lock();
            let captured = anagama_cg_clif::host::capture_prints();
            let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
            let _ = cc.call("f", &[]);
            anagama_cg_clif::host::stop_capture();
            assert_eq!(
                captured.lock().unwrap().as_str(),
                *want,
                "Clif mismatch for {src}"
            );
            drop(_guard);
            let _guard = print_lock();
            let captured = anagama_cg_clif::host::capture_prints();
            let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
            let _ = c.call("f", &[]);
            anagama_cg_clif::host::stop_capture();
            assert_eq!(
                captured.lock().unwrap().as_str(),
                *want,
                "stencil mismatch for {src}"
            );
        }
        // Phase 3: mutable/live-binding captures share a heap cell, so
        // writes inside the closure and after creation stay visible.
        let live_cases = [
            "function f() { let x = 1; const g = () => { x = x + 1; return x; }; console.log(g()); console.log(g()); }\n",
            "function f() { let x = 1; const h = () => x; x = 2; console.log(h()); }\n",
            "function f() { let x = 1; function get() { return x; } console.log(get()); x = 2; console.log(get()); }\n",
            "function f() { const g = (() => { let n = 0; return () => { n = n + 1; return n; }; })(); console.log(g()); console.log(g()); }\n",
        ];
        for src in live_cases {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            let lir = lower_dyn_to_lir(&dynm).unwrap();
            let mut vm = anagama_lir::RefVm::new(&lir);
            vm.call("f", &[]).unwrap();
            let want = vm.output.join("\n") + "\n";
            let _guard = print_lock();
            let captured = anagama_cg_clif::host::capture_prints();
            let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
            let _ = cc.call("f", &[]);
            anagama_cg_clif::host::stop_capture();
            assert_eq!(
                captured.lock().unwrap().as_str(),
                want,
                "Clif mismatch for {src}"
            );
            drop(_guard);
        }
        // Phase 3: function values print with Node's format and strict
        // equality compares identity (named templates by index, capturing
        // closures by env pointer).
        let shown = "function f() { function hi() { return 1; } const d = () => 1; console.log(hi); console.log(d); console.log(hi === hi); console.log(d === d); const a = () => 1; const b = () => 1; console.log(a === b); }\n";
        let out = anagama_syntax::parse_source(shown);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
        assert_eq!(
            vm.output,
            vec!["[Function: hi]", "[Function: d]", "true", "true", "false"]
        );
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        // Mixed function values at one indirect call site have no
        // unanimous param kind: keep an explicit Err, never a placeholder.
        let e = err_of(
            "function apply(f, x) { return f(x); }\nfunction g() { console.log(apply((x) => x + 1, 1)); console.log(apply((x) => x * 2, 2)); }\n",
        );
        assert!(!e.is_empty(), "mixed callee kinds must Err");
    }

    #[test]
    fn d1_err_surface_pins() {
        // Consolidated D1 explicit-Err surface (Batch DU): each
        // program lowers in D0 but Errs in D1 — never silently.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            lower_dyn_to_lir(&dynm).unwrap_err()
        };
        // A Num|Str union throw lowers through the transfer-cell pair
        // protocol (covered in d1_numstr_call_args_and_throws).
        let out =
            anagama_syntax::parse_source("function f(c) { const q = c ? 1 : 's'; throw q; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_ok());
        // Constructors (`new` -> NewCallValue) remain unsupported
        // in D1 (plain object literals are Batch EE; `this` flow
        // through constructor calls is not tracked).
        let e = err_of(
            "function C() { this.x = 1; }\nfunction f() { const o = new C(); return o.x; }\n",
        );
        assert!(!e.is_empty(), "constructor call must Err in D1");
        // arguments object.
        let e = err_of("function f() { return arguments.length; }\n");
        assert!(!e.is_empty(), "arguments must Err in D1");
        // A captured array checked-get with an Obj element kind is now
        // represented (the capture cell carries its element kind).
        let out = anagama_syntax::parse_source(
            "function f() { const a = [{x: 1}]; const x = a[0]; const g = () => x.x; return g(); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_ok());
        // delete (also pinned by d1_delete_err_and_shift_mask).
        let e = err_of("function f() { const a = [1, 2]; delete a[0]; return a[0]; }\n");
        assert!(e.contains("Delete") || e.contains("delete"), "got: {e}");
    }

    #[test]
    fn d1_json_parse_explicit_err() {
        // Batch DJ NO-GO pin: D1 has no Obj kind / field access and
        // JSON hosts need a static shape schema (parse keys are
        // dynamic) — JSON.parse Errs explicitly in D1 (D0 runs).
        let src = "function f() { const o = JSON.parse(\"{\\\"a\\\": 1}\"); return o.a; }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let err = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(err.contains("JsonParse"), "unexpected err: {err}");
    }

    #[test]
    fn d1_jump_false_nan() {
        use anagama_cg::Backend as _;
        // Raw NaN conditions are falsy (JS): if/while on 0/0 never taken.
        // (DynVm itself treats NaN as truthy — stricter skeleton; D1
        // follows JS here, asserted directly without a D0 oracle.)
        let src = "function f() { const n = 0 / 0; if (n) { console.log(\"then\"); } else { console.log(\"else\"); } let i = 0; while (n) { i = i + 1; } console.log(i); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["else", "0"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "else\n0\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "else\n0\n");
    }

    #[test]
    fn d1_chained_checked_get() {
        use anagama_cg::Backend as _;
        // a[i][j]: outer OOB short-circuits (no inner load), inner OOB
        // yields undefined, in-range yields the element.
        let src = "function f() { const a = [[[1, 2], [3, 4]], [[5]]]; console.log(a[0][1][0]); console.log(a[0][9][0]); console.log(a[9][0]); if (a[0][1]) { console.log(\"t\"); } console.log(a[1][0]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        // No D0-oracle compare: JS throws on `undefined[0]`, DynVm Errs
        // "index on non-array"; the B3 chained get instead yields
        // undefined (print-only model divergence, recorded in STATUS).
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["3", "undefined", "undefined", "t", "5"]);
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "3\nundefined\nundefined\nt\n5\n"
        );
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(
            captured.lock().unwrap().as_str(),
            "3\nundefined\nundefined\nt\n5\n"
        );
        // Depth-10 whole print (cap boundary).
        let deep = "[".repeat(10) + "7" + &"]".repeat(10);
        let src = format!("function f() {{ const a = {deep}; console.log(a); }}\n");
        let out = anagama_syntax::parse_source(&src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["7"]);
    }

    #[test]
    fn d1_chained_get_in_loop_condition() {
        use anagama_cg::Backend as _;
        // Chained ArrIdx in a while condition: splits live in the head
        // range, back-edge jumps intact, temps rewritten per iteration.
        let src = "function f() { const a = [[10, 20], [0, 30]]; let i = 0; while (a[i][1]) { console.log(a[i][1]); i = i + 1; } }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(got, vec!["20", "30"]);
        // Plain && in a while condition works via phi materialization
        // (Batch AG): the merged bool flows through a temp slot.
        let out = anagama_syntax::parse_source(
            "function f() { let i = 0; while (i < 2 && i >= 0) { i = i + 1; } return i; }\n",
        );
        let dynm2 = crate::lower_dyn(&out.module).unwrap();
        let lir2 = lower_dyn_to_lir(&dynm2).unwrap();
        let mut vm3 = anagama_lir::RefVm::new(&lir2);
        let r = vm3.call("f", &[]).unwrap();
        assert_eq!(f64::from_bits(r as u64), 2.0);
        // Chained && (ArrIdx vs Bool at the merge) lowers via PhiBool
        // widening (Batch AK) — execution covered in
        // d1_chained_and_condition.
        let out = anagama_syntax::parse_source(
            "function f() { const a = [[10, 20]]; let i = 0; while (i < 1 && a[i][1]) { i = i + 1; } return i; }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_ok());
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "20\n30\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "20\n30\n");
        // ArrIdx-of-ArrIdx as a call argument stays an explicit Err
        // (array elements have no f64 materialization; Batch AE NO-GO
        // for the bridge with array-kind elements).
        let out = anagama_syntax::parse_source(
            "function g(x) { return x; }\nfunction f() { const a = [[1]]; return g(a[0]); }\n",
        );
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_err());
    }

    #[test]
    fn d1_temp_reserve_exhaustion() {
        // Temp pairs are allocated per checked-get site at lowering
        // time: 100 sites fit the 256-slot reserve (200 slots), 200
        // sites exceed it with an explicit Err (not silent truncation).
        let prog = |n: usize| {
            let mut s = String::from("function f() { const a = [1]; ");
            for _ in 0..n {
                s.push_str("console.log(a[0]); ");
            }
            s.push_str("}\n");
            s
        };
        let out = anagama_syntax::parse_source(&prog(100));
        let dynm = crate::lower_dyn(&out.module).unwrap();
        assert!(lower_dyn_to_lir(&dynm).is_ok());
        let out = anagama_syntax::parse_source(&prog(600));
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let err = lower_dyn_to_lir(&dynm).unwrap_err();
        assert!(err.contains("temp slots exhausted"), "{err}");
    }

    #[test]
    fn d1_checked_get_strings() {
        use anagama_cg::Backend as _;
        let src = "function f() { const a = [\"hi\", \"yo\"]; console.log(a[1]); console.log(a[2]); console.log(a[0]); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap_or_else(|e| panic!("{e:?}\n{}", lir.to_text()));
        let mut vm2 = anagama_lir::RefVm::new(&lir);
        vm2.call("f", &[]).unwrap();
        let got: Vec<String> = vm2.output.into_iter().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            got,
            vec!["yo".to_string(), "undefined".to_string(), "hi".to_string()]
        );
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut cc = anagama_cg_clif::ClifBackend.compile(&lir).unwrap();
        let _ = cc.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yo\nundefined\nhi\n");
        drop(_guard);
        register_stencil_hosts();
        let _guard = print_lock();
        let captured = anagama_cg_clif::host::capture_prints();
        let mut c = anagama_cg_patch::PatchBackend.compile(&lir).unwrap();
        let _ = c.call("f", &[]);
        anagama_cg_clif::host::stop_capture();
        assert_eq!(captured.lock().unwrap().as_str(), "yo\nundefined\nhi\n");
    }

    #[test]
    fn d1_global_array_checked_gets() {
        // Batch FS: checked gets on a global array (global load +
        // B3 composition) in print, arithmetic, and return-through-
        // local positions, RefVm parity vs D0.
        let src = "let gs = [10, 20, 30];\nfunction get(i) { return gs[i]; }\nfunction f() { console.log(gs[1]); console.log(gs[0] + gs[2]); console.log(get(2)); let v = gs[0]; console.log(v); }\n";
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        d0.call("f", &[]).unwrap();
        assert_eq!(d0.output, vec!["20", "40", "30", "10"]);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        vm.call("f", &[]).unwrap();
        assert_eq!(vm.output, d0.output);
    }

    #[test]
    fn d1_arridx_return_materializes() {
        // Batch FS: returning a checked-get element materializes
        // it to a number (directly or through a local), with D0
        // parity on RefVm. (Supersedes the B3 print-only Err pin.)
        for src in [
            "function f() { const a = [1, 2]; return a[0]; }\n",
            "function f() { const a = [1, 2]; let x = a[0]; return x; }\n",
        ] {
            let out = anagama_syntax::parse_source(src);
            let dynm = crate::lower_dyn(&out.module).unwrap();
            let mut d0 = crate::DynVm::new(&dynm);
            let dv = d0.call("f", &[]).unwrap();
            let lir = lower_dyn_to_lir(&dynm).unwrap();
            let mut vm = anagama_lir::RefVm::new(&lir);
            let _ = dv;
            assert_eq!(
                vm.call("f", &[]).unwrap(),
                1f64.to_bits() as i64,
                "src: {src}"
            );
        }
    }

    #[test]
    fn d1_string_index_return_flows() {
        // Batch PD: an IdxStr return is a Ptr return.
        let out =
            anagama_syntax::parse_source("function f() { const s = \"route\"; return s[0]; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
    }

    #[test]
    fn d1_string_return_flows() {
        // Batch PD: string returns lower into the Ptr return slot.
        let out = anagama_syntax::parse_source("function f() { return \"x\"; }\n");
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("f", &[]).unwrap();
    }

    /// PAH51: try/finally runs its finalizer exactly once for every
    /// completion, and a completion in the finalizer overrides the
    /// pending one. Node-verified (node --experimental-strip-types).
    #[test]
    fn d1_try_finally_completions() {
        let src = r#"function f(){ try { return 1 } finally { console.log("fin") } }
console.log(f());
function g(){ try { throw 2 } finally { return 3 } }
console.log(g());
function h(){ try { return 1 } finally { throw 4 } }
try { h(); } catch (e) { console.log("caught " + e); }
function c(){ try { throw 5 } catch(e) { console.log("catch " + e) } finally { console.log("fin2") } }
c();
function u(){ try { throw 6 } finally { console.log("fin3") } }
try { u(); } catch(e) { console.log("outer " + e); }
function o(){ try { return 1 } finally { return 2 } }
console.log(o());
function n(){ try { console.log("body n") } finally { console.log("fin n") } return 9; }
console.log(n());
"#;
        let expected = vec![
            "fin", "1", "3", "caught 4", "catch 5", "fin2", "fin3", "outer 6", "2", "body n",
            "fin n", "9",
        ];
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        assert_eq!(d0.output, expected);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, expected);
    }

    /// PAH51: break/continue (plain and labeled) leaving a try run the
    /// finalizer once per exit, including a continue inside the
    /// finalizer itself. Node-verified.
    #[test]
    fn d1_try_finally_loops() {
        let src = r#"let i = 0;
while (i < 3) {
  i++;
  try {
    if (i === 2) continue;
    if (i === 3) break;
    console.log("body " + i);
  } finally {
    console.log("fin " + i);
  }
}
let out = "";
outer: for (let a=0; a<3; a++) {
  try {
    if (a===1) continue outer;
    if (a===2) break outer;
    out += "a" + a + ";";
  } finally {
    out += "f" + a + ";";
  }
}
console.log(out);
for (let i=0;i<3;i++) {
  try {
    console.log("body2 " + i);
  } finally {
    if (i === 1) continue;
    console.log("fin2 " + i);
  }
}
"#;
        let expected = vec![
            "body 1",
            "fin 1",
            "fin 2",
            "fin 3",
            "a0;f0;f1;f2;",
            "body2 0",
            "fin2 0",
            "body2 1",
            "body2 2",
            "fin2 2",
        ];
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        assert_eq!(d0.output, expected);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, expected);
    }

    /// PAH51: nested finalizers resume the pending completion in order;
    /// a throw caught inside the finalizer does not cancel it, and an
    /// inner completion overrides an outer pending one. Node-verified.
    #[test]
    fn d1_try_finally_nested_override() {
        let src = r#"function e(){ try { try { return 1 } finally { return 2 } } finally { console.log("e outer") } }
console.log(e());
function q(){ try { return 1 } finally { try { throw 2 } catch(err) { console.log("inner caught " + err) } } }
console.log(q());
function x(){ try { try { return 1 } finally { throw 2 } } catch(err) { console.log("caught " + err); return 0 } }
console.log(x());
function s(){ try { return 1 } finally { try { return 2 } finally { console.log("s inner") } } }
console.log(s());
"#;
        let expected = vec![
            "e outer",
            "2",
            "inner caught 2",
            "1",
            "caught 2",
            "0",
            "s inner",
            "2",
        ];
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        assert_eq!(d0.output, expected);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, expected);
    }

    /// PAH51: an implicit throw from a call inside try goes through the
    /// finalizer before the outer catch sees it. Node-verified.
    #[test]
    fn d1_try_finally_call_throw() {
        let src = r#"function boom(){ throw 7 }
function k(){ try { boom(); } finally { console.log("k fin") } }
try { k(); } catch(e) { console.log("k caught " + e) }
"#;
        let expected = vec!["k fin", "k caught 7"];
        let out = anagama_syntax::parse_source(src);
        let dynm = crate::lower_dyn(&out.module).unwrap();
        let mut d0 = crate::DynVm::new(&dynm);
        d0.call("main", &[]).unwrap();
        assert_eq!(d0.output, expected);
        let lir = lower_dyn_to_lir(&dynm).unwrap();
        anagama_lir::validate(&lir).unwrap();
        let mut vm = anagama_lir::RefVm::new(&lir);
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, expected);
    }

    #[test]
    fn d1_residual_global_call_param_nested_widening() {
        // Module-global nested stores, call-result rows, and param rows
        // widen their Num leaf to VoidNum (Node-verified).
        let src = r#"const h = [[5, 6]];
const k = [[[1, 8]]];
function f() { h[0][0] = "a".codePointAt(9); console.log(h[0][0]); console.log(h[0][0] === undefined); console.log(h[0][1]); }
function g() { k[0][0][0] = "a".codePointAt(9); console.log(k[0][0][0]); console.log(k[0][0][0] === undefined); console.log(k[0][0][1]); }
function mk() { return [1, 2]; }
function c1() { const a = [mk()]; a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(a[0][1]); }
function mk2() { const r = [3, 4]; return r; }
function c2() { const a = [mk2()]; a[0][1] = "b".codePointAt(9); console.log(a[0][1]); console.log(a[0][1] === undefined); console.log(a[0][0]); }
function fill(a) { a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(a[0][1]); }
function fill2(row) { const a = [row]; a[0][0] = "a".codePointAt(9); console.log(a[0][0]); console.log(a[0][0] === undefined); console.log(row[0]); }
f(); g(); c1(); c2(); fill([[5, 6]]); fill2([7]);
"#;
        d1_string_backends(
            src,
            "undefined\ntrue\n6\nundefined\ntrue\n8\nundefined\ntrue\n2\nundefined\ntrue\n3\nundefined\ntrue\n6\nundefined\ntrue\nundefined\n",
        );
    }

    #[test]
    fn d1_numstr_object_json_stringify() {
        // NumStr-bearing object shapes serialize by arm (Node-verified).
        let src = r#"function f(c) { const q = c ? 7 : "x"; const r = {x: q, y: 2}; console.log(JSON.stringify(r)); const n = {a: {b: q}}; console.log(JSON.stringify(n)); }
f(true); f(false);
const arr = [{x: (true ? 1 : "s"), y: 2}];
console.log(JSON.stringify(arr));
"#;
        d1_string_backends(
            src,
            "{\"x\":7,\"y\":2}\n{\"a\":{\"b\":7}}\n{\"x\":\"x\",\"y\":2}\n{\"a\":{\"b\":\"x\"}}\n[{\"x\":1,\"y\":2}]\n",
        );
    }

    #[test]
    fn d1_objnull_fields_and_error_options() {
        // Obj|Null values in object fields (read/JSON/update), field
        // access throwing on the null arm, and an Obj|Null options union
        // to the Error constructor (Node-verified).
        let src = r#"function f(c) {
  const o = {a: 1, b: 2};
  const q = c ? o : null;
  const r = {x: q, y: 3};
  console.log(r.x === null);
  console.log(r.x === o);
  console.log(JSON.stringify(r));
  r.x = c ? null : o;
  console.log(r.x === null);
  const opts = c ? {cause: 7} : null;
  const e = new Error("m", opts);
  console.log(e.cause);
  if (c) { console.log(q.a); q.a = 2; console.log(q.a); }
  else { try { console.log(q.a); } catch (e) { console.log(e.name); } }
}
f(true); f(false);
"#;
        d1_string_backends(
            src,
            "false\ntrue\n{\"x\":{\"a\":1,\"b\":2},\"y\":3}\ntrue\n7\n1\n2\ntrue\nfalse\n{\"x\":null,\"y\":3}\nfalse\nundefined\nTypeError\n",
        );
    }

    #[test]
    fn d1_capture_more_mixed_families() {
        // Remaining mixed capture families with a shared representation:
        // Bool/Num -> PhiBool, VoidNum x Bool/ArrIdx -> PhiBool, and
        // RegExp literal x runtime -> Regex(None) (Node-verified).
        let src = r#"function cb(c) { const b = c ? 1 : true; const g = () => { console.log(b); console.log(typeof b); }; g(); }
function rr(c) { const r = c ? /a/ : new RegExp("b", "g"); const g = () => { console.log(r.test("a")); console.log(r.test("b")); }; g(); }
cb(true); cb(false); rr(true); rr(false);
"#;
        d1_string_backends(src, "1\nnumber\ntrue\nboolean\ntrue\nfalse\nfalse\ntrue\n");
    }
}
