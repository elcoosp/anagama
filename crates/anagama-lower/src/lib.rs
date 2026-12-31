//! `anagama-lower`: SyntaxModule + resolved types -> TIR v0 (ADR-11/29 stratum-M ABI).
//! Stratum M: `number`->F64, `boolean`->i64, `string`->ptr, objects->fixed shapes.

use anagama_syntax::{BinOpKind, Expr, MemberKey, Stmt, StmtKind, SyntaxModule, TyExpr};
use anagama_tir::{
    BinOp, Block, BranchTarget, CmpOp, Function, Inst, Module as TirModule, Op, Shape, Terminator,
    Ty,
};
use std::collections::{BTreeMap, BTreeSet};

pub struct ShapeBuilder {
    pub shapes: Vec<Shape>,
    cache: BTreeMap<String, u32>,
}

impl ShapeBuilder {
    pub fn new() -> Self {
        Self {
            shapes: Vec::new(),
            cache: BTreeMap::new(),
        }
    }
    pub fn intern(&mut self, name: &str, fields: Vec<(String, Ty)>) -> u32 {
        let key = fields
            .iter()
            .map(|(n, t)| format!("{n}:{:?}", t))
            .collect::<Vec<_>>()
            .join(",");
        if let Some(id) = self.cache.get(&key) {
            return *id;
        }
        let id = self.shapes.len() as u32;
        self.shapes.push(Shape {
            name: name.to_string(),
            fields,
        });
        self.cache.insert(key, id);
        id
    }
    pub fn shape(&self, id: u32) -> &Shape {
        &self.shapes[id as usize]
    }
}

impl Default for ShapeBuilder {
    fn default() -> Self {
        Self::new()
    }
}

fn resolve_ty(
    sb: &mut ShapeBuilder,
    module: &SyntaxModule,
    resolved: &anagama_types::ResolvedTypes,
    ty: &TyExpr,
    depth: usize,
) -> Ty {
    if depth > 16 {
        return Ty::Any;
    }
    match ty {
        TyExpr::Num => Ty::Num,
        TyExpr::Bool => Ty::Bool,
        TyExpr::Str | TyExpr::Literal(_) => Ty::Str,
        TyExpr::Void => Ty::Void,
        TyExpr::Any => Ty::Any,
        TyExpr::Arr(t) => Ty::Arr(Box::new(resolve_ty(sb, module, resolved, t, depth + 1))),
        TyExpr::Fn(ret) => Ty::Fn(Box::new(resolve_ty(sb, module, resolved, ret, depth + 1))),
        TyExpr::Obj(fields) => {
            let fs: Vec<(String, Ty)> = fields
                .iter()
                .map(|(n, t)| (n.clone(), resolve_ty(sb, module, resolved, t, depth + 1)))
                .collect();
            Ty::Obj(sb.intern("anon", fs))
        }
        TyExpr::Union(members) => {
            let tys: Vec<Ty> = members
                .iter()
                .map(|m| resolve_ty(sb, module, resolved, m, depth + 1))
                .collect();
            // `any` absorbs every union member: at runtime the value is
            // fully dynamic, so keep the declared type Any.
            if tys.iter().any(|t| matches!(t, Ty::Any)) {
                return Ty::Any;
            }
            if tys.iter().all(|t| matches!(t, Ty::Obj(_))) && tys.len() > 1 {
                // ADR-36 discriminated union: merged superset shape, tag field first if present.
                let mut merged: Vec<(String, Ty)> = Vec::new();
                let mut order: Vec<String> = Vec::new();
                for t in &tys {
                    if let Ty::Obj(sid) = t {
                        for (n, ft) in sb.shape(*sid).fields.clone() {
                            if let Some(e) = merged.iter_mut().find(|(mn, _)| mn == &n) {
                                if e.1 != ft {
                                    e.1 = Ty::Any;
                                }
                            } else {
                                order.push(n.clone());
                                merged.push((n, ft));
                            }
                        }
                    }
                }
                Ty::Obj(sb.intern("union", merged))
            } else if tys.len() == 1 || tys.iter().all(|t| t == &tys[0]) {
                tys.into_iter().next().unwrap()
            } else {
                Ty::Union(tys)
            }
        }
        TyExpr::Named(name) => {
            if name == "null" {
                return Ty::Null;
            }
            if name == "undefined" {
                return Ty::Void;
            }
            if let Some(a) = module.alias(name) {
                let inner = a.ty.clone();
                return resolve_ty(sb, module, resolved, &inner, depth + 1);
            }
            // T0-only collection annotations (`Map<K, V>` loses its type
            // arguments at conversion, so the name alone is the tag).
            if name == "Map" {
                return Ty::Map;
            }
            if name == "Set" {
                return Ty::Set;
            }
            if name == "WeakMap" {
                return Ty::Map;
            }
            if name == "WeakSet" {
                return Ty::Set;
            }
            let _ = resolved;
            Ty::Any
        }
    }
}

/// Parse a tsgo-resolved type string ("{ a: number; }", "number | string", "number[]", alias).
pub fn resolve_str(sb: &mut ShapeBuilder, module: &SyntaxModule, s: &str, depth: usize) -> Ty {
    resolve_ty(
        sb,
        module,
        &anagama_types::ResolvedTypes {
            source: String::new(),
            functions: Default::default(),
            diagnostics: Vec::new(),
        },
        &parse_ty_str(s),
        depth,
    )
}

fn strip_outer_parens(s: &str) -> &str {
    let mut cur = s.trim();
    'outer: loop {
        if !(cur.starts_with('(') && cur.ends_with(')')) {
            break;
        }
        let bytes = cur.as_bytes();
        let mut depth = 0i32;
        let mut quote: Option<u8> = None;
        for (i, &b) in bytes.iter().enumerate() {
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
                continue;
            }
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < bytes.len() {
                        break 'outer;
                    }
                }
                _ => {}
            }
        }
        if depth == 0 {
            cur = cur[1..cur.len() - 1].trim();
            continue;
        }
        break;
    }
    cur
}

fn split_arrow_top(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'=' && bytes[i + 1] == b'>' {
            if depth == 0 {
                return Some((&s[..i], &s[i + 2..]));
            }
            i += 2;
            continue;
        }
        match bytes[i] {
            b'(' | b'<' | b'[' | b'{' => depth += 1,
            b')' | b'>' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn call_sig_return(part: &str) -> Option<String> {
    let p = part.trim();
    let p = p.strip_prefix("abstract").map(str::trim_start).unwrap_or(p);
    let p = p.strip_prefix("new").map(str::trim_start).unwrap_or(p);
    if !(p.starts_with('(') || p.starts_with('<')) {
        return None;
    }
    let parts = split_top(p, ':');
    if parts.len() != 2 {
        return None;
    }
    let head = parts[0].trim();
    if !(head.starts_with('(') || head.starts_with('<')) {
        return None;
    }
    Some(parts[1].trim().to_string())
}

pub fn parse_ty_str(s: &str) -> TyExpr {
    let s = strip_outer_parens(s.trim());
    if let Some((_, ret)) = split_arrow_top(s) {
        return TyExpr::Fn(Box::new(parse_ty_str(ret)));
    }
    if let Some(inner) = s.strip_prefix('{').and_then(|x| x.strip_suffix('}')) {
        let mut parts: Vec<String> = Vec::new();
        for part in split_top(inner, ';') {
            for p in split_top(&part, ',') {
                let p = p.trim().to_string();
                if !p.is_empty() {
                    parts.push(p);
                }
            }
        }
        if parts.len() == 1
            && let Some(ret) = call_sig_return(&parts[0])
        {
            return TyExpr::Fn(Box::new(parse_ty_str(&ret)));
        }
        let mut fields = Vec::new();
        for part in parts {
            if call_sig_return(&part).is_some() {
                continue;
            }
            let colons = split_top(&part, ':');
            if colons.len() >= 2 {
                let name = colons[0].trim().trim_matches('"').to_string();
                let ty = colons[1..].join(":").trim().to_string();
                fields.push((name, parse_ty_str(&ty)));
            }
        }
        return TyExpr::Obj(fields);
    }
    let parts = split_top(s, '|');
    if parts.len() > 1 {
        return TyExpr::Union(parts.iter().map(|p| parse_ty_str(p)).collect());
    }
    if let Some(inner) = s.strip_suffix("[]") {
        return TyExpr::Arr(Box::new(parse_ty_str(inner)));
    }
    match s {
        "number" => TyExpr::Num,
        "boolean" => TyExpr::Bool,
        "string" => TyExpr::Str,
        "void" => TyExpr::Void,
        "any" | "unknown" => TyExpr::Any,
        _ if s.starts_with('"') => TyExpr::Literal(s.trim_matches('"').into()),
        _ => TyExpr::Named(s.to_string()),
    }
}

fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '{' | '(' | '<' | '[' => depth += 1,
            '}' | ')' | '>' | ']' if !(c == '>' && cur.ends_with('=')) => depth -= 1,
            c2 if c2 == sep && depth == 0 => {
                out.push(cur.clone());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

type Env = Vec<(String, (Ty, u32))>;

/// Batch OJ: numeric constants on the Math/Number builtin
/// roots (sealed-tier intercepts in infer/lower_expr).
fn builtin_const(root: &str, field: &str) -> Option<f64> {
    match (root, field) {
        ("Math", "PI") => Some(std::f64::consts::PI),
        ("Math", "E") => Some(std::f64::consts::E),
        ("Math", "LN2") => Some(std::f64::consts::LN_2),
        ("Math", "LN10") => Some(std::f64::consts::LN_10),
        ("Math", "LOG2E") => Some(std::f64::consts::LOG2_E),
        ("Math", "LOG10E") => Some(std::f64::consts::LOG10_E),
        ("Math", "SQRT1_2") => Some(std::f64::consts::FRAC_1_SQRT_2),
        ("Math", "SQRT2") => Some(std::f64::consts::SQRT_2),
        ("Number", "MAX_SAFE_INTEGER") => Some(9007199254740991.0),
        ("Number", "MIN_SAFE_INTEGER") => Some(-9007199254740991.0),
        ("Number", "MAX_VALUE") => Some(f64::MAX),
        ("Number", "MIN_VALUE") => Some(f64::MIN_POSITIVE),
        ("Number", "EPSILON") => Some(f64::EPSILON),
        ("Number", "NaN") => Some(f64::NAN),
        ("Number", "POSITIVE_INFINITY") => Some(f64::INFINITY),
        ("Number", "NEGATIVE_INFINITY") => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// PAH52: the JS `undefined` literal, the only Void expression with a
/// defined Ptr-sentinel representation in the sealed tier.
fn is_undefined_ident(e: &Expr) -> bool {
    matches!(e, Expr::Ident(n) if n == "undefined")
}

/// PAH56: a bare F64 slot that can carry the reserved undefined marker.
/// `Any` and numeric Void unions lower to F64 as well; CanonNan leaves
/// non-F64 words (the undefined sentinel, pointers) untouched, so the same
/// encode/decode applies to them.
fn f64_slot(ty: &Ty) -> bool {
    match ty {
        Ty::Num | Ty::Any => true,
        Ty::Union(ms) => !ms.is_empty() && ms.iter().all(|m| matches!(m, Ty::Num | Ty::Void)),
        _ => false,
    }
}

/// PAH61: a numeric union that includes JS `undefined` (`number | undefined`).
/// It is a bare F64 slot whose `undefined` arm is the marker/sentinel, so
/// numeric consumers can treat it like a possibly-undefined number.
fn numeric_void_union(ty: &Ty) -> bool {
    matches!(ty, Ty::Union(ms)
        if !ms.is_empty()
            && ms.contains(&Ty::Void)
            && ms.iter().all(|m| matches!(m, Ty::Num | Ty::Void)))
}

/// A `string | undefined` scalar union. Both arms are Ptr values (the
/// `undefined` sentinel is a distinct Ptr), so StrEq/PtrEq consumers work.
fn str_void_union(ty: &Ty) -> bool {
    matches!(ty, Ty::Union(ms)
        if !ms.is_empty()
            && ms.contains(&Ty::Void)
            && ms.iter().all(|m| matches!(m, Ty::Str | Ty::Void)))
}

/// PAH61: a load from this slot is always numeric-or-undefined (never a
/// pointer such as a string), so it can be tagged as maybe-marker at the
/// load. `Any` is excluded: it may hold pointers that must not be treated
/// as numbers; its undefined check runs dynamically at consumers instead.
fn f64_num_load(ty: &Ty) -> bool {
    matches!(ty, Ty::Num) || numeric_void_union(ty)
}

fn union_all(ms: &[Ty], f: impl Fn(&Ty) -> bool) -> bool {
    !ms.is_empty() && ms.iter().all(f)
}

/// A function type, possibly as a member of a union (`((x: number) =>
/// number) | null`). T0 calls function values dynamically, so any union
/// carrying a function member is callable/protocol-capable at runtime.
fn fn_callable_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Fn(_) => true,
        Ty::Union(ms) => ms.iter().any(fn_callable_ty),
        _ => false,
    }
}

/// Is `ty` callable in T0's dynamic function-value protocol (`Any` may
/// also hold a function value at run time).
fn is_callable_ty(ty: &Ty) -> bool {
    matches!(ty, Ty::Any) || fn_callable_ty(ty)
}

/// Is this type `any` (or a union containing `any`)? Such values use the
/// dynamic T0 property/index ops.
fn any_like_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Any => true,
        Ty::Union(ms) => ms.iter().any(any_like_ty),
        _ => false,
    }
}

/// A ternary/logical join destination (or branch) that carries `any` or a
/// T0-only member such as a function value can join heterogeneous branches
/// dynamically.
fn dynamic_join_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Any => true,
        Ty::Union(ms) => ms
            .iter()
            .any(|m| matches!(m, Ty::Any | Ty::Fn(_) | Ty::Map | Ty::Set | Ty::Iter(_))),
        _ => false,
    }
}

/// Dynamic truthiness (`if (x)`, `&&`, `||`) is needed when a value may be
/// `any` or a union carrying a T0-only member such as a function value.
fn dynamic_truthy_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Any => true,
        Ty::Union(ms) => ms
            .iter()
            .any(|m| matches!(m, Ty::Any | Ty::Fn(_) | Ty::Map | Ty::Set | Ty::Iter(_))),
        _ => false,
    }
}

/// Does this type carry a T0-only value kind (function or collection)
/// in a heterogeneous union (or concretely)? Operations on such values
/// route through T0's dynamic runtime ops; the sealed LIR tier rejects the
/// explicit `DYN_KIND_ANY` box they carry.
fn t0_dyn_operand_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Fn(_) | Ty::Map | Ty::Set | Ty::Iter(_) => true,
        Ty::Union(ms) => ms
            .iter()
            .any(|m| matches!(m, Ty::Fn(_) | Ty::Map | Ty::Set | Ty::Iter(_))),
        _ => false,
    }
}

/// Return type of a callable type: a single function's return type, or for
/// a union carrying function members the join of those return types.
fn callable_return_ty(ty: &Ty) -> Option<Ty> {
    match ty {
        Ty::Fn(r) => Some((**r).clone()),
        Ty::Union(ms) => {
            let mut rets: Vec<Ty> = ms.iter().filter_map(callable_return_ty).collect();
            if rets.is_empty() {
                None
            } else if rets.iter().all(|r| r == &rets[0]) {
                Some(rets.remove(0))
            } else {
                Some(Ty::Union(rets))
            }
        }
        _ => None,
    }
}

/// Does `src` (an inferred value type) belong to the declared destination
/// type `dst`? Only union destinations used by array literals need this
/// here; nested unions are flattened.
fn ty_fits_declared(dst: &Ty, src: &Ty) -> bool {
    if dst == src || matches!(dst, Ty::Any) {
        return true;
    }
    match dst {
        Ty::Union(ms) => ms
            .iter()
            .any(|m| matches!(m, Ty::Any) || ty_fits_declared(m, src)),
        _ => false,
    }
}

/// PAH62: dynamic slots (`Any` and mixed scalar unions) use the NaN-boxed
/// representation. The existing untagged families (numeric/string void
/// unions, homogeneous unions) keep their raw representation.
fn is_tagged_dyn(ty: &Ty) -> bool {
    match ty {
        Ty::Any => true,
        Ty::Union(ms) => {
            if ms.iter().any(|m| matches!(m, Ty::Any)) {
                return true;
            }
            if numeric_void_union(ty) || str_void_union(ty) {
                return false;
            }
            let representable = union_all(ms, |m| {
                matches!(
                    m,
                    Ty::Num | Ty::Str | Ty::Bool | Ty::Null | Ty::Void | Ty::Obj(_) | Ty::Arr(_)
                )
            });
            if !representable {
                return false;
            }
            let homogeneous = union_all(ms, |m| matches!(m, Ty::Num))
                || union_all(ms, |m| matches!(m, Ty::Str))
                || union_all(ms, |m| matches!(m, Ty::Bool))
                || union_all(ms, |m| matches!(m, Ty::Obj(_) | Ty::Arr(_) | Ty::Null))
                || union_all(ms, |m| matches!(m, Ty::Void));
            !homogeneous
        }
        _ => false,
    }
}

/// T0 Error constructors: built as a static Error shape so
/// `catch (e) { e.message }` is a normal field read. The shape carries
/// the Error prototype surface T0 can express (`stack`, `cause`); the
/// `instanceof Error` identity is a T0-only op (see `Op::IsError`).
fn is_error_ctor(name: &str) -> bool {
    matches!(
        name,
        "Error"
            | "TypeError"
            | "RangeError"
            | "SyntaxError"
            | "ReferenceError"
            | "EvalError"
            | "URIError"
    )
}

fn env_get(env: &Env, name: &str) -> Option<(Ty, u32)> {
    env.iter()
        .rev()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.clone())
}
fn env_set(env: &mut Env, name: &str, ty: Ty, id: u32) {
    if let Some(e) = env.iter_mut().rev().find(|(n, _)| n == name) {
        e.1 = (ty, id);
    } else {
        env.push((name.to_string(), (ty, id)));
    }
}

#[derive(Clone)]
struct LoopCtx {
    header: usize,
    header_vars: Vec<String>,
    exit: usize,
    exit_vars: Vec<String>,
    update: Option<Stmt>,
    /// `for (let ...)` bindings that are captured by closures: the loop
    /// carries their unboxed values and creates a fresh box per iteration.
    rebox: Vec<String>,
    /// T0 exception handlers active when the loop was entered: a
    /// break/continue from a deeper try region must unwind through
    /// them (running finalizers) before jumping.
    handler_depth: usize,
}

/// T0 lexical scope inside a try region: a `let`/`const` that shadows a
/// slot-backed name stops sharing that slot for the rest of its block and
/// the outer binding is restored when the scope ends.
struct LexScope {
    /// `slot_stack` length at entry (region slots are below this).
    slot_depth: usize,
    /// Names shadowed in this scope with their pre-shadow env entry.
    shadows: Vec<(String, Option<(Ty, u32)>)>,
}

struct FnLower<'a> {
    syntax: &'a SyntaxModule,
    resolved: &'a anagama_types::ResolvedTypes,
    sb: &'a mut ShapeBuilder,
    sigs: &'a BTreeMap<String, (Vec<Ty>, Ty)>,
    blocks: Vec<Block>,
    cur: usize,
    next_id: u32,
    ret_ty: Ty,
    loops: Vec<LoopCtx>,
    /// PAH55: value ids that may hold the codePointAt undefined sentinel
    /// (`undefined` in JS, NaN in the sealed F64 op, Void in T0).
    undef_vals: BTreeSet<u32>,
    /// Functions whose Num return may carry the sentinel (syntactic
    /// summary over the call graph).
    undef_fns: &'a BTreeSet<String>,
    /// T0-only: frame slots for variables that cross exception edges.
    slots: u32,
    slot_stack: Vec<(String, u32)>,
    /// Number of runtime exception handlers active at the current point.
    handler_depth: usize,
    finally_sites: u32,
    /// Abrupt jumps that left a finally: the resume block they target,
    /// the real destination, and the variables its block params need.
    pending_resumes: Vec<(usize, usize, Vec<String>)>,
    /// T0 lexical scopes nested inside exception regions (see [`LexScope`]).
    lex_scopes: Vec<LexScope>,
    /// Names captured by nested function expressions in this body: their
    /// bindings are boxed in one-element arrays so nested closures share
    /// live bindings with the enclosing function.
    captured: BTreeSet<String>,
    /// Names currently bound to a capture box (a boxed local or an
    /// incoming capture parameter) and the boxed value's type.
    cells: BTreeMap<String, Ty>,
    /// Captured locals whose box was allocated at function entry; their
    /// declaration statement stores into that box instead of a new one.
    preboxed: BTreeSet<String>,
    /// Nested function bodies generated for function expressions, drained
    /// by lower_module after the top-level functions.
    pending_fns: std::rc::Rc<std::cell::RefCell<Vec<(String, Function)>>>,
    /// Shared counter for unique nested function names.
    nested_seq: std::rc::Rc<std::cell::Cell<u32>>,
    /// Source call sites recorded for the enclosing function, keyed by
    /// callee label in source order (Error.stack frames).
    call_sites: std::collections::HashMap<String, Vec<anagama_syntax::SourceLoc>>,
    call_cursor: std::collections::HashMap<String, usize>,
    /// Converter temps holding the `Error` builtin (`__tmp_obj_N`), so a
    /// desugared `Error.stackTraceLimit = n` store is still recognized.
    error_aliases: BTreeSet<String>,
}

enum Flow {
    Falls,
    Diverges,
}

impl<'a> FnLower<'a> {
    fn alloc(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    fn emit(&mut self, op: Op, dst: bool) -> u32 {
        let d = if dst { Some(self.alloc()) } else { None };
        let id = d.unwrap_or(u32::MAX);
        self.blocks[self.cur].insts.push(Inst { dst: d, op });
        if dst { id } else { u32::MAX }
    }
    /// Emit a call-like op preceded by the current source position, so
    /// an Error captured inside the callee reports this call site.
    fn emit_with_loc(&mut self, loc: Option<anagama_syntax::SourceLoc>, op: Op, dst: bool) -> u32 {
        if let Some(l) = loc {
            self.emit(
                Op::SetLoc {
                    line: l.line,
                    column: l.column,
                },
                false,
            );
        }
        self.emit(op, dst)
    }
    /// Consume the next recorded source call site for `callee`'s label.
    fn note_call_site(&mut self, callee: &Expr) -> Option<anagama_syntax::SourceLoc> {
        let label = match callee {
            Expr::Ident(n) => n.as_str(),
            Expr::Member(_, f) => f.as_str(),
            _ => return None,
        };
        let i = *self.call_cursor.get(label).unwrap_or(&0);
        let loc = *self.call_sites.get(label)?.get(i)?;
        self.call_cursor.insert(label.to_string(), i + 1);
        Some(loc)
    }
    fn new_block(&mut self, param_tys: Vec<Ty>) -> (usize, Vec<u32>) {
        let mut ids = Vec::new();
        for _ in &param_tys {
            ids.push(self.alloc());
        }
        self.blocks.push(Block {
            params: param_tys,
            param_ids: ids.clone(),
            insts: Vec::new(),
            term: Terminator::Return(None),
        });
        (self.blocks.len() - 1, ids)
    }
    fn set_term(&mut self, term: Terminator) {
        self.blocks[self.cur].term = term;
    }
    fn branch_cur(&mut self, target: usize, args: Vec<u32>) {
        self.set_term(Terminator::Branch(BranchTarget {
            block: target,
            args,
        }));
    }
    fn fresh_unreachable(&mut self) {
        let (b, _) = self.new_block(vec![]);
        self.cur = b;
    }

    // ---- T0 exception regions: frame slots ----------------------
    //
    // Sealed TIR carries locals as SSA values, but an exception edge
    // can leave a block before its later assignments run. Names that
    // survive a try/catch/finally edge live in frame slots instead:
    // every read becomes SlotGet and every write SlotSet, so the
    // handler sees exactly the values written on the throwing path.

    fn slot_of(&self, name: &str) -> Option<u32> {
        self.slot_stack
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, s)| *s)
            .filter(|s| *s != u32::MAX)
    }

    /// Read an identifier's value, unwrapping its capture box when the
    /// binding is boxed for a nested closure.
    fn read_ident(&mut self, name: &str, id: u32) -> u32 {
        let base = match self.slot_of(name) {
            Some(slot) => self.emit(Op::SlotGet { slot }, true),
            None => id,
        };
        if self.cells.contains_key(name) {
            let zero = self.emit(Op::ConstNum(0.0), true);
            self.emit(
                Op::ArrayGet {
                    arr: base,
                    idx: zero,
                },
                true,
            )
        } else {
            base
        }
    }

    /// Function-entry prelude: allocate boxes for captured locals (so
    /// hoisted nested function declarations close over the same bindings
    /// their declarations later initialize) and instantiate nested
    /// function declarations (JS hoisting).
    fn hoist_entry(&mut self, env: &mut Env, body: &[Stmt]) -> Result<(), String> {
        let mut decls = Vec::new();
        collect_var_decl_all(body, &mut decls);
        for name in decls {
            if self.captured.contains(&name) && env_get(env, &name).is_none() {
                let undef = self.emit(Op::ConstUndef, true);
                let box_id = self.emit(
                    Op::ArrayNew {
                        values: vec![undef],
                    },
                    true,
                );
                self.cells.insert(name.clone(), Ty::Any);
                self.preboxed.insert(name.clone());
                env_set(env, &name, Ty::Any, box_id);
            }
        }
        let mut fns: Vec<Stmt> = Vec::new();
        collect_fn_decls(body, &mut fns);
        // First pass: bind every declared name to a box, so mutual
        // recursion captures boxes that already exist.
        let mut names: Vec<String> = Vec::new();
        for st in &fns {
            if let StmtKind::FnDecl { name, .. } = &st.kind
                && env_get(env, name).is_none()
            {
                let undef = self.emit(Op::ConstUndef, true);
                let box_id = self.emit(
                    Op::ArrayNew {
                        values: vec![undef],
                    },
                    true,
                );
                self.cells.insert(name.clone(), Ty::Any);
                env_set(env, name, Ty::Any, box_id);
                names.push(name.clone());
            }
        }
        // Second pass: build each function value and store it in its box.
        for st in &fns {
            let StmtKind::FnDecl {
                name,
                params,
                body,
                rest,
                defaults,
                source,
                ..
            } = &st.kind
            else {
                continue;
            };
            if !names.iter().any(|n| n == name) {
                continue;
            }
            let summary = self.fn_ret_summary(env, params, defaults, body, None);
            let f = self.lower_nested_fn(env, params, defaults, body, *rest, source.clone())?;
            let (_, box_id) = env_get(env, name).ok_or_else(|| format!("missing {name}"))?;
            // The declared name now carries the function type with its
            // summarised return type, so calls can infer their result.
            env_set(env, name, Ty::Fn(Box::new(summary)), box_id);
            let zero = self.emit(Op::ConstNum(0.0), true);
            self.emit(
                Op::ArraySet {
                    arr: box_id,
                    idx: zero,
                    val: f,
                },
                false,
            );
        }
        Ok(())
    }

    /// Write an identifier, updating its capture box when boxed. A boxed
    /// binding keeps the box as its env value; only the boxed cell changes.
    fn write_ident(&mut self, env: &mut Env, name: &str, ty: Ty, value: u32) {
        if self.cells.contains_key(name) {
            let box_id = match self.slot_of(name) {
                Some(slot) => self.emit(Op::SlotGet { slot }, true),
                None => env_get(env, name).map(|(_, i)| i).unwrap_or(value),
            };
            let zero = self.emit(Op::ConstNum(0.0), true);
            self.emit(
                Op::ArraySet {
                    arr: box_id,
                    idx: zero,
                    val: value,
                },
                false,
            );
        } else {
            if let Some(slot) = self.slot_of(name) {
                self.emit(Op::SlotSet { slot, value }, false);
            }
            env_set(env, name, ty, value);
        }
    }

    /// Shadow a name's slot for a lexical binding (a catch parameter):
    /// pushes a sentinel that `slot_of` ignores.
    fn shadow_slot(&mut self, name: Option<&String>) -> bool {
        match name {
            Some(n) if self.slot_of(n).is_some() => {
                self.slot_stack.push((n.clone(), u32::MAX));
                true
            }
            _ => false,
        }
    }

    // ---- T0 lexical scopes inside exception regions --------------
    //
    // The syntax converter renames ordinary shadowing (`x` -> `x__s0`),
    // but a `let` can still land on a slot-backed name when the outer
    // binding is not in the converter's scope at that point (a `var`
    // declared in an earlier sibling block is function-scoped in JS but
    // keeps its runtime env entry here). Inside a try region that inner
    // `let` must not write the outer slot: shadow it for the block and
    // restore the outer env entry on exit.

    fn begin_lex(&mut self) {
        self.lex_scopes.push(LexScope {
            slot_depth: self.slot_stack.len(),
            shadows: Vec::new(),
        });
    }

    fn shadow_lex(&mut self, env: &Env, name: &str) {
        if self.slot_of(name).is_none() {
            return;
        }
        let Some(scope) = self.lex_scopes.last() else {
            return;
        };
        if scope.shadows.iter().any(|(n, _)| n == name) {
            return;
        }
        let old = env_get(env, name);
        self.slot_stack.push((name.to_string(), u32::MAX));
        self.lex_scopes
            .last_mut()
            .expect("lex scope")
            .shadows
            .push((name.to_string(), old));
    }

    fn end_lex(&mut self, env: &mut Env) {
        let Some(scope) = self.lex_scopes.pop() else {
            return;
        };
        for (name, old) in scope.shadows.into_iter().rev() {
            self.slot_stack.pop();
            match old {
                Some((ty, id)) => env_set(env, &name, ty, id),
                None => {
                    if let Some(pos) = env.iter().rposition(|(n, _)| n == &name) {
                        env.remove(pos);
                    }
                }
            }
        }
        self.slot_stack.truncate(scope.slot_depth);
    }

    /// Hoist `var` declarations out of a try region (JS function scope).
    /// The sealed env is flat, so a var declared in the try body is not
    /// visible to the catch/finally env unless it is present before the
    /// region starts. Each new name gets the undefined value (and the
    /// initializer's static type when it has one) so handlers can read it.
    fn hoist_vars(&mut self, env: &mut Env, stmts: &[Stmt]) {
        fn collect<'s>(stmts: &'s [Stmt], out: &mut Vec<(&'s str, Option<&'s TyExpr>, &'s Expr)>) {
            for s in stmts {
                match &s.kind {
                    StmtKind::VarDecl {
                        name,
                        ty,
                        init,
                        is_var: true,
                    } => out.push((name, ty.as_ref(), init)),
                    StmtKind::Block(ss) => collect(ss, out),
                    StmtKind::If { then, els, .. } => {
                        collect(then, out);
                        collect(els, out);
                    }
                    StmtKind::While { body, .. } => collect(body, out),
                    StmtKind::For {
                        init, update, body, ..
                    } => {
                        collect(std::slice::from_ref(init.as_ref()), out);
                        collect(std::slice::from_ref(update.as_ref()), out);
                        collect(body, out);
                    }
                    StmtKind::TryCatch {
                        body, catch_body, ..
                    } => {
                        collect(body, out);
                        collect(catch_body, out);
                    }
                    StmtKind::TryFinally { body, finalizer } => {
                        collect(body, out);
                        collect(finalizer, out);
                    }
                    StmtKind::Labeled { body, .. } => {
                        collect(std::slice::from_ref(body.as_ref()), out)
                    }
                    // A nested function owns its own var scope.
                    StmtKind::FnDecl { .. } => {}
                    _ => {}
                }
            }
        }
        let mut decls = Vec::new();
        collect(stmts, &mut decls);
        for (name, ty, _) in &decls {
            if env_get(env, name).is_some() {
                continue;
            }
            let t = ty.map(|t| self.resolve(t)).unwrap_or(Ty::Void);
            let v = self.emit(Op::ConstUndef, true);
            env.push((name.to_string(), (t, v)));
        }
        // Refine unannotated names from their initializers now that every
        // hoisted name is visible (a plain `var y = 5` reads as number).
        for (name, ty, init) in decls {
            if ty.is_some() {
                continue;
            }
            let t = self.infer(env, init);
            if t == Ty::Void {
                continue;
            }
            if let Some(e) = env.iter_mut().rev().find(|(n, _)| n == name) {
                e.1.0 = t;
            }
        }
    }

    /// Enter a try region: give every visible name a slot (if it does
    /// not have one from an enclosing region) and initialize it.
    fn begin_region(&mut self, env: &Env) -> Vec<(String, u32)> {
        let mut added = Vec::new();
        for (name, (_, id)) in env.clone() {
            if self.slot_of(&name).is_some() {
                continue;
            }
            let slot = self.slots;
            self.slots += 1;
            self.slot_stack.push((name.clone(), slot));
            self.emit(Op::SlotSet { slot, value: id }, false);
            added.push((name, slot));
        }
        added
    }

    /// Environment for a handler body: every active slot read fresh
    /// (catch/finally see the values written before the abrupt exit).
    fn region_env(&mut self, base: &Env) -> Env {
        let mut env = base.clone();
        for (name, slot) in self.slot_stack.clone() {
            let ty = env_get(&env, &name).map(|(t, _)| t).unwrap_or(Ty::Any);
            let v = self.emit(Op::SlotGet { slot }, true);
            env_set(&mut env, &name, ty, v);
        }
        env
    }

    /// Leave a region: publish slot values into the continuation env
    /// and drop this region's mappings.
    fn end_region(&mut self, env: &mut Env, added: &[(String, u32)]) {
        for (name, slot) in added {
            let v = self.emit(Op::SlotGet { slot: *slot }, true);
            let ty = env_get(env, name).map(|(t, _)| t).unwrap_or(Ty::Any);
            env_set(env, name, ty, v);
        }
        for _ in added {
            self.slot_stack.pop();
        }
    }

    /// Emit a resume block for each break/continue that left a finally
    /// while lowering this region. The block runs after every crossed
    /// finalizer and branches to the real destination with the loop
    /// variables read back from their slots.
    fn gen_resumes(&mut self, start: usize, env: &Env) -> Result<(), String> {
        let pending: Vec<_> = self.pending_resumes.drain(start..).collect();
        let saved = self.cur;
        for (resume, target, vars) in pending {
            self.cur = resume;
            let mut args = Vec::new();
            for name in &vars {
                match self.slot_of(name) {
                    Some(slot) => args.push(self.emit(Op::SlotGet { slot }, true)),
                    None => {
                        let (_, id) =
                            env_get(env, name).ok_or_else(|| format!("resume: unknown {name}"))?;
                        args.push(id);
                    }
                }
            }
            self.branch_cur(target, args);
        }
        self.cur = saved;
        Ok(())
    }

    fn resolve(&mut self, ty: &TyExpr) -> Ty {
        // SAFETY of aliasing: sb and syntax are disjoint fields via std::mem-swap pattern below.
        let syntax_ptr: *const SyntaxModule = self.syntax;
        let sb_ptr: *mut ShapeBuilder = self.sb;
        unsafe { resolve_ty(&mut *sb_ptr, &*syntax_ptr, self.resolved, ty, 0) }
    }

    fn infer(&mut self, env: &Env, e: &Expr) -> Ty {
        match e {
            Expr::Sequence(es) => es.last().map(|e| self.infer(env, e)).unwrap_or(Ty::Void),
            Expr::RegExp { .. } => Ty::Any,
            // Batch PAF: literal holes have no sealed representation.
            Expr::Hole => Ty::Any,
            // Batch PAH: template substitution infers Str.
            Expr::TemplateString(_) => Ty::Str,
            Expr::WithRef { fallback, .. } => self.infer(env, fallback),
            Expr::WithUpdate { target, .. } => self.infer(env, target),
            Expr::Await(_) => Ty::Any,
            Expr::Num(_) => Ty::Num,
            // BigInt has no sealed-tier representation (D0 only).
            Expr::BigInt(_) => Ty::Any,
            // ~x is a Number in the sealed tier (ToInt32).
            Expr::UnaryBitNot(_) => Ty::Num,
            Expr::Str(_) => Ty::Str,
            Expr::Bool(_) => Ty::Bool,
            Expr::Ident(n) => {
                if n == "null" {
                    Ty::Null
                } else if n == "undefined" && env_get(env, n).is_none() {
                    Ty::Void
                } else if matches!(n.as_str(), "NaN" | "Infinity") && env_get(env, n).is_none() {
                    // Batch OJ: global numeric constants.
                    Ty::Num
                } else if let Some((t, _)) = env_get(env, n) {
                    t
                } else if let Some((_, r)) = self.sigs.get(n) {
                    // A top-level function used as a value.
                    Ty::Fn(Box::new(r.clone()))
                } else {
                    Ty::Any
                }
            }
            Expr::BinOp(op, a, b) => match op {
                BinOpKind::Eq
                | BinOpKind::Ne
                | BinOpKind::Lt
                | BinOpKind::Le
                | BinOpKind::Gt
                | BinOpKind::Ge
                | BinOpKind::LooseEq
                | BinOpKind::LooseNe
                | BinOpKind::In
                | BinOpKind::Instanceof => Ty::Bool,
                BinOpKind::Add => {
                    let (ta, tb) = (self.infer(env, a), self.infer(env, b));
                    if ta == Ty::Str || tb == Ty::Str {
                        Ty::Str
                    } else if t0_dyn_operand_ty(&ta) || t0_dyn_operand_ty(&tb) {
                        // Dynamic `+` may concatenate (function/collection
                        // ToPrimitive yields a string) or add numbers.
                        Ty::Any
                    } else {
                        Ty::Num
                    }
                }
                _ => Ty::Num,
            },
            Expr::UnaryNot(_) => Ty::Bool,
            Expr::UnaryNeg(_) | Expr::UnaryPlus(_) => Ty::Num,
            Expr::IncDec { name, .. } => env_get(env, name).map(|(t, _)| t).unwrap_or(Ty::Num),
            Expr::Member(o, f) => {
                // Batch OJ: Math/Number numeric constants infer Num
                // (when the root name is not a user variable).
                if let Expr::Ident(root) = &**o
                    && env_get(env, root).is_none()
                    && builtin_const(root, f).is_some()
                {
                    return Ty::Num;
                }
                if let Expr::Ident(root) = &**o
                    && root == "Error"
                    && env_get(env, root).is_none()
                    && f == "stackTraceLimit"
                {
                    return Ty::Num;
                }
                if f == "length" {
                    // Arrays/strings: number. Objects: their own length
                    // field type (or undefined). (Batch EL)
                    return match self.infer(env, o) {
                        Ty::Obj(sid) => self.sb.shape(sid).field_ty(f).unwrap_or(Ty::Void),
                        _ => Ty::Num,
                    };
                }
                if f == "size" && matches!(self.infer(env, o), Ty::Map | Ty::Set) {
                    return Ty::Num;
                }
                match self.infer(env, o) {
                    Ty::Obj(sid) => self.sb.shape(sid).field_ty(f).unwrap_or(Ty::Any),
                    _ => Ty::Any,
                }
            }
            Expr::Index(o, _) => match self.infer(env, o) {
                Ty::Arr(t) => *t,
                // Batch PQ: string indexing yields a 1-char Str.
                Ty::Str => Ty::Str,
                _ => Ty::Any,
            },
            Expr::ObjectLit(fields) => {
                // Infer the literal shape from its fields (Batch EM):
                // field types come from the values, so `{length: 42}`
                // is Obj{length: Num} instead of Any (which made
                // `.length` Err).
                let fs: Vec<(String, Ty)> = fields
                    .iter()
                    .map(|(n, e)| (n.clone(), self.infer(env, e)))
                    .collect();
                Ty::Obj(self.sb.intern("obj", fs))
            }
            Expr::ArrayLit(es) => Ty::Arr(Box::new(
                es.first().map(|x| self.infer(env, x)).unwrap_or(Ty::Num),
            )),
            Expr::Call(callee, args) => match &**callee {
                // PAH52: T0-native iterator ops emitted by the
                // ForOfLowering::NativeProtocol desugar.
                Expr::Ident(n)
                    if env_get(env, n).is_none()
                        && !self.sigs.contains_key(n)
                        && matches!(
                            n.as_str(),
                            "__t0_iter_init"
                                | "__t0_iter_step"
                                | "__t0_iter_value"
                                | "__t0_iter_close"
                        ) =>
                {
                    match n.as_str() {
                        "__t0_iter_init" => match args.first().map(|a| self.infer(env, a)) {
                            Some(Ty::Arr(t)) => Ty::Iter(t),
                            Some(Ty::Str) => Ty::Iter(Box::new(Ty::Str)),
                            // Map's default iterator yields [key, value];
                            // Set's yields values.
                            Some(Ty::Map) => Ty::Iter(Box::new(Ty::Arr(Box::new(Ty::Any)))),
                            Some(Ty::Set) => Ty::Iter(Box::new(Ty::Any)),
                            Some(t @ Ty::Iter(_)) => t,
                            _ => Ty::Any,
                        },
                        "__t0_iter_value" => match args.first().map(|a| self.infer(env, a)) {
                            Some(Ty::Iter(t)) => *t,
                            Some(Ty::Arr(t)) => *t,
                            Some(Ty::Str) => Ty::Str,
                            _ => Ty::Any,
                        },
                        "__t0_iter_close" => Ty::Void,
                        _ => Ty::Bool,
                    }
                }
                // PAH60: dynamic array spread helper emitted by the
                // syntax desugar (`[...x]`).
                Expr::Ident(n)
                    if n == "__anagama_iter_array__"
                        && env_get(env, n).is_none()
                        && !self.sigs.contains_key(n) =>
                {
                    match args.first().map(|a| self.infer(env, a)) {
                        Some(Ty::Map) => Ty::Arr(Box::new(Ty::Arr(Box::new(Ty::Any)))),
                        Some(Ty::Set) => Ty::Arr(Box::new(Ty::Any)),
                        Some(Ty::Arr(t)) => Ty::Arr(t),
                        Some(Ty::Str) => Ty::Arr(Box::new(Ty::Str)),
                        Some(Ty::Iter(t)) => Ty::Arr(t),
                        _ => Ty::Arr(Box::new(Ty::Any)),
                    }
                }
                // T0 `bind` produces a function value: keep the target's
                // return summary (Any when the receiver was `any`).
                Expr::Member(obj, m) if m == "bind" && is_callable_ty(&self.infer(env, obj)) => {
                    let ret = callable_return_ty(&self.infer(env, obj)).unwrap_or(Ty::Any);
                    Ty::Fn(Box::new(ret))
                }
                // T0-only Map/Set prototype subset result types.
                Expr::Member(obj, m) if matches!(self.infer(env, obj), Ty::Map | Ty::Set) => {
                    match (self.infer(env, obj), m.as_str()) {
                        (Ty::Map, "set") => Ty::Map,
                        (Ty::Set, "add") => Ty::Set,
                        (_, "has") | (_, "delete") => Ty::Bool,
                        (_, "entries") => Ty::Iter(Box::new(Ty::Arr(Box::new(Ty::Any)))),
                        (_, "keys") | (_, "values") => Ty::Iter(Box::new(Ty::Any)),
                        (_, "clear") | (_, "forEach") => Ty::Void,
                        _ => Ty::Any,
                    }
                }
                // Batch OU: conversions / parsers -> Num.
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Number")
                        && matches!(m.as_str(), "parseInt" | "parseFloat") =>
                {
                    Ty::Num
                }
                Expr::Ident(n)
                    if matches!(n.as_str(), "parseInt" | "parseFloat" | "Number")
                        && !self.sigs.contains_key(n)
                        && env_get(env, n).is_none() =>
                {
                    Ty::Num
                }
                Expr::Ident(n)
                    if n == "String" && !self.sigs.contains_key(n) && env_get(env, n).is_none() =>
                {
                    Ty::Str
                }
                // Batch OQ: global isNaN/isFinite predicates -> Bool.
                Expr::Ident(n)
                    if matches!(n.as_str(), "isNaN" | "isFinite")
                        && !self.sigs.contains_key(n)
                        && env_get(env, n).is_none() =>
                {
                    Ty::Bool
                }
                // Batch PAB4: Object.is -> Bool (ternary cond
                // materialization keys off infer()).
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Object") && m == "is" =>
                {
                    Ty::Bool
                }
                // Batch PAH48: Object integrity statics. freeze/seal/
                // preventExtensions return their operand; the queries
                // are Bool; defineProperties returns the target.
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Object")
                        && matches!(
                            m.as_str(),
                            "freeze"
                                | "isFrozen"
                                | "seal"
                                | "isSealed"
                                | "preventExtensions"
                                | "isExtensible"
                        ) =>
                {
                    if matches!(m.as_str(), "isFrozen" | "isSealed" | "isExtensible") {
                        Ty::Bool
                    } else {
                        args.first()
                            .map(|a0| self.infer(env, a0))
                            .unwrap_or(Ty::Any)
                    }
                }
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Object")
                        && m == "defineProperties" =>
                {
                    args.first()
                        .map(|a0| self.infer(env, a0))
                        .unwrap_or(Ty::Any)
                }
                // Batch PW: Object.keys/values/entries result types
                // from the operand shape (uniformity gates in
                // lower_call keep Arr(elem) honest).
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Object")
                        && matches!(m.as_str(), "keys" | "values" | "entries") =>
                {
                    let shape = args.first().and_then(|a0| match self.infer(env, a0) {
                        Ty::Obj(sid) => Some(sid),
                        _ => None,
                    });
                    match shape {
                        Some(sid) => {
                            let fs = &self.sb.shape(sid).fields;
                            match m.as_str() {
                                "keys" => Ty::Arr(Box::new(Ty::Str)),
                                "values" => {
                                    let first =
                                        fs.first().map(|(_, t)| t.clone()).unwrap_or(Ty::Num);
                                    if fs.iter().all(|(_, t)| *t == first) {
                                        Ty::Arr(Box::new(first))
                                    } else {
                                        Ty::Any
                                    }
                                }
                                _ => {
                                    if fs.iter().all(|(_, t)| *t == Ty::Str) {
                                        Ty::Arr(Box::new(Ty::Arr(Box::new(Ty::Str))))
                                    } else {
                                        Ty::Any
                                    }
                                }
                            }
                        }
                        None => match m.as_str() {
                            "keys" => Ty::Arr(Box::new(Ty::Str)),
                            "values" => Ty::Arr(Box::new(Ty::Any)),
                            _ => Ty::Arr(Box::new(Ty::Arr(Box::new(Ty::Any)))),
                        },
                    }
                }
                // A call through a function value: the callee's type carries
                // the syntactically summarised return type (`Fn(ret)`).
                Expr::Ident(n) => match env_get(env, n) {
                    Some((Ty::Fn(ret), _)) => *ret,
                    _ => self.sigs.get(n).map(|(_, r)| r.clone()).unwrap_or(Ty::Any),
                },
                // Batch OT: string search methods on Str
                // receivers -> Bool (includes family) / Num.
                Expr::Member(obj, m)
                    if self.infer(env, obj) == Ty::Str
                        && matches!(m.as_str(), "includes" | "startsWith" | "endsWith") =>
                {
                    Ty::Bool
                }
                // Batch OW/PA: charCodeAt -> Num; repeat/padStart/
                // padEnd -> Str.
                Expr::Member(obj, m)
                    if self.infer(env, obj) == Ty::Str
                        && matches!(
                            m.as_str(),
                            "charCodeAt"
                                | "repeat"
                                | "padStart"
                                | "padEnd"
                                | "charAt"
                                | "trimStart"
                                | "trimEnd"
                                | "trim"
                                | "toUpperCase"
                                | "toLowerCase"
                                | "slice"
                                | "replace"
                                | "replaceAll"
                                | "substring"
                                | "substr"
                                | "at"
                                | "codePointAt"
                                | "split"
                        ) =>
                {
                    if m == "charCodeAt" || m == "codePointAt" {
                        Ty::Num
                    } else if m == "split" {
                        Ty::Arr(Box::new(Ty::Str))
                    } else {
                        Ty::Str
                    }
                }
                Expr::Member(obj, m)
                    if self.infer(env, obj) == Ty::Str
                        && matches!(m.as_str(), "indexOf" | "lastIndexOf") =>
                {
                    Ty::Num
                }
                // Batch PAA: sealed array search/join result types.
                Expr::Member(obj, m)
                    if matches!(self.infer(env, obj), Ty::Arr(_))
                        && matches!(m.as_str(), "indexOf" | "includes" | "join") =>
                {
                    match m.as_str() {
                        "indexOf" => Ty::Num,
                        "includes" => Ty::Bool,
                        _ => Ty::Str,
                    }
                }
                // PAH60: sealed array concat (spread desugar). The first
                // array argument carries the element type; a non-array
                // argument contributes anything.
                Expr::Member(obj, m)
                    if m == "concat" && matches!(self.infer(env, obj), Ty::Arr(_)) =>
                {
                    args.iter()
                        .find_map(|a| match self.infer(env, a) {
                            Ty::Arr(t) => Some(Ty::Arr(t)),
                            _ => None,
                        })
                        .unwrap_or(Ty::Any)
                }
                // Batch OQ: Number.is* predicates -> Bool.
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Number")
                        && anagama_tir::num_pred_code(m).is_some() =>
                {
                    Ty::Bool
                }
                // Batch PU2: Array.isArray -> Bool.
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(x) if x == "Array") && m == "isArray" =>
                {
                    Ty::Bool
                }
                // Batch OJ: Math intrinsic calls return Num, so
                // nested Math (floor(abs(x))) passes the outer
                // gate's exact-Num check.
                Expr::Member(obj, m)
                    if matches!(&**obj, Expr::Ident(n) if n == "Math")
                        && anagama_std::IntrinsicKind::from_math_name(m).is_some() =>
                {
                    Ty::Num
                }
                // PAH60: the Map/Set method surface reached through an
                // `any`-typed receiver (dynamic dispatch at run time).
                // Last, so builtin namespaces keep their specific types.
                Expr::Member(obj, m)
                    if matches!(self.infer(env, obj), Ty::Any)
                        && matches!(
                            m.as_str(),
                            "get"
                                | "set"
                                | "add"
                                | "has"
                                | "delete"
                                | "clear"
                                | "forEach"
                                | "keys"
                                | "values"
                                | "entries"
                        ) =>
                {
                    match m.as_str() {
                        "has" | "delete" => Ty::Bool,
                        "entries" => Ty::Iter(Box::new(Ty::Arr(Box::new(Ty::Any)))),
                        "keys" | "values" => Ty::Iter(Box::new(Ty::Any)),
                        "clear" | "forEach" => Ty::Void,
                        _ => Ty::Any,
                    }
                }
                // Any other callee expression (IIFE, a call result, a field
                // holding a function): its inferred `Fn(ret)` type is the
                // call's result type; everything else keeps the old Any.
                other => match self.infer(env, other) {
                    Ty::Fn(ret) => *ret,
                    _ => Ty::Any,
                },
            },
            Expr::TypeCast(_, t) => {
                let t = t.clone();
                self.resolve(&t)
            }
            Expr::Ternary(c, a, b) => {
                let _ = c;
                let ta = self.infer(env, a);
                let tb = self.infer(env, b);
                // Mirrors lower_ternary's join: differing branches are a
                // Union (never silently one branch's type, Batch EM).
                if ta == tb {
                    ta
                } else {
                    Ty::Union(vec![ta, tb])
                }
            }
            Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
                let tl = self.infer(env, left);
                let tr = self.infer(env, right);
                if tl == tr {
                    tl
                } else {
                    Ty::Union(vec![tl, tr])
                }
            }
            Expr::OptionalChain { .. } => Ty::Any,
            Expr::Spread(_) => Ty::Any,
            // Batch PU2: member inc/dec yields the element/field type.
            Expr::IncDecMember { obj, key, .. } => match key {
                MemberKey::Index(_) => match self.infer(env, obj) {
                    Ty::Arr(t) => *t,
                    _ => Ty::Num,
                },
                MemberKey::Field(f) => match self.infer(env, obj) {
                    Ty::Obj(sid) => self.sb.shape(sid).field_ty(f).unwrap_or(Ty::Num),
                    _ => Ty::Num,
                },
            },
            Expr::Delete(_) => Ty::Bool,
            Expr::AssignVal(..) => Ty::Any,
            Expr::LogicalAssign { .. } => Ty::Any,
            Expr::Typeof(_) => Ty::Str,
            Expr::New(callee, args) => match &**callee {
                Expr::Ident(n)
                    if n == "Map" && env_get(env, n).is_none() && !self.sigs.contains_key(n) =>
                {
                    Ty::Map
                }
                Expr::Ident(n)
                    if n == "Set" && env_get(env, n).is_none() && !self.sigs.contains_key(n) =>
                {
                    Ty::Set
                }
                // WeakMap/WeakSet share the collection surface; the
                // runtime hides size and iteration for the weak ones.
                Expr::Ident(n)
                    if n == "WeakMap"
                        && env_get(env, n).is_none()
                        && !self.sigs.contains_key(n) =>
                {
                    Ty::Map
                }
                Expr::Ident(n)
                    if n == "WeakSet"
                        && env_get(env, n).is_none()
                        && !self.sigs.contains_key(n) =>
                {
                    Ty::Set
                }
                Expr::Ident(n) if is_error_ctor(n) => {
                    let cause = self.error_cause_ty(env, args);
                    Ty::Obj(self.error_shape(cause))
                }
                _ => Ty::Any,
            },
            Expr::FnExpr {
                params,
                body,
                defaults,
                ..
            } => {
                let ret = self.fn_ret_summary(env, params, defaults, body, None);
                Ty::Fn(Box::new(ret))
            }
            Expr::GeneratorFnExpr(_) | Expr::AsyncFnExpr(_) => Ty::Any,
            // Generator suspension has no sealed representation.
            Expr::Yield { .. } => Ty::Any,
        }
    }

    /// Syntactic return-type summary of a nested function (function
    /// expression, arrow or nested declaration): the common type of every
    /// value-returning `return` when it is concrete and every path returns
    /// a value; `Void` when the body never returns a value; `Any` otherwise
    /// (the pre-summary behavior).
    fn fn_ret_summary(
        &mut self,
        outer: &Env,
        params: &[String],
        defaults: &[Option<Expr>],
        body: &[Stmt],
        param_tys: Option<&[Ty]>,
    ) -> Ty {
        let mut env = outer.clone();
        for (i, p) in params.iter().enumerate() {
            let ty = match param_tys.and_then(|ts| ts.get(i)) {
                Some(t) => t.clone(),
                None => match defaults.get(i).and_then(|d| d.as_ref()) {
                    Some(d) => self.infer(&env, d),
                    None => Ty::Any,
                },
            };
            env_set(&mut env, p, ty, u32::MAX);
        }
        let mut rets: Vec<Ty> = Vec::new();
        self.scan_returns(&mut env, body, &mut rets);
        let ty = match rets.first() {
            None => Ty::Void,
            Some(t) if rets.iter().all(|r| r == t) => t.clone(),
            Some(_) => return Ty::Any,
        };
        if ty != Ty::Void && !stmts_always_return(body) {
            return Ty::Any;
        }
        ty
    }

    /// Collect the static type of every `return` in a body (nested
    /// function bodies excluded) through a light local-type environment.
    fn scan_returns(&mut self, env: &mut Env, stmts: &[Stmt], rets: &mut Vec<Ty>) {
        for s in stmts {
            match &s.kind {
                StmtKind::VarDecl { name, ty, init, .. } => {
                    let t = match ty {
                        Some(t) => self.resolve(t),
                        None => self.infer(env, init),
                    };
                    env_set(env, name, t, u32::MAX);
                }
                StmtKind::Assign {
                    target: Expr::Ident(name),
                    value,
                } => {
                    let t = self.infer(env, value);
                    if env_get(env, name).is_some() {
                        env_set(env, name, t, u32::MAX);
                    }
                }
                StmtKind::Return(Some(e)) => {
                    let t = self.infer(env, e);
                    rets.push(t);
                }
                StmtKind::Return(None) => rets.push(Ty::Void),
                StmtKind::If { then, els, .. } => {
                    let mut t_env = env.clone();
                    self.scan_returns(&mut t_env, then, rets);
                    let mut e_env = env.clone();
                    self.scan_returns(&mut e_env, els, rets);
                }
                StmtKind::While { body, .. } => {
                    let mut b_env = env.clone();
                    self.scan_returns(&mut b_env, body, rets);
                }
                StmtKind::For {
                    init, update, body, ..
                } => {
                    let mut b_env = env.clone();
                    self.scan_returns(&mut b_env, std::slice::from_ref(init.as_ref()), rets);
                    self.scan_returns(&mut b_env, body, rets);
                    self.scan_returns(&mut b_env, std::slice::from_ref(update.as_ref()), rets);
                }
                StmtKind::ForIn { name, body, .. } => {
                    let mut b_env = env.clone();
                    env_set(&mut b_env, name, Ty::Any, u32::MAX);
                    self.scan_returns(&mut b_env, body, rets);
                }
                StmtKind::Block(ss) => {
                    let mut b_env = env.clone();
                    self.scan_returns(&mut b_env, ss, rets);
                }
                StmtKind::Labeled { body, .. } => {
                    let mut b_env = env.clone();
                    self.scan_returns(&mut b_env, std::slice::from_ref(body.as_ref()), rets);
                }
                StmtKind::TryCatch {
                    body,
                    param,
                    catch_body,
                } => {
                    let mut b_env = env.clone();
                    self.scan_returns(&mut b_env, body, rets);
                    let mut c_env = env.clone();
                    if let Some(p) = param {
                        env_set(&mut c_env, p, Ty::Any, u32::MAX);
                    }
                    self.scan_returns(&mut c_env, catch_body, rets);
                }
                StmtKind::TryFinally { body, finalizer } => {
                    let mut b_env = env.clone();
                    self.scan_returns(&mut b_env, body, rets);
                    let mut f_env = env.clone();
                    self.scan_returns(&mut f_env, finalizer, rets);
                }
                StmtKind::FnDecl {
                    name,
                    params,
                    defaults,
                    body,
                    ..
                } => {
                    let t = self.fn_ret_summary(env, params, defaults, body, None);
                    env_set(env, name, Ty::Fn(Box::new(t)), u32::MAX);
                }
                StmtKind::Throw(e) | StmtKind::ExprStmt(e) => {
                    let _ = self.infer(env, e);
                }
                _ => {}
            }
        }
    }

    /// Batch PAH6 (sealed sweep D8): a literal non-canonical
    /// index is a JS property access (`a[1.9]` reads undefined,
    /// `a[1.9] = v` writes a property), which the sealed tier
    /// cannot represent. Err instead of silently truncating to an
    /// element (negative, fractional, NaN, >= 2^32-1).
    fn check_static_index(idx: &Expr) -> Result<(), String> {
        // Fold unary +/- around a literal (`-1` is UnaryNeg(1)).
        fn lit(e: &Expr) -> Option<f64> {
            match e {
                Expr::Num(n) => Some(*n),
                Expr::UnaryNeg(x) => lit(x).map(|n| -n),
                Expr::UnaryPlus(x) => lit(x),
                _ => None,
            }
        }
        if let Some(n) = lit(idx) {
            let canonical = n >= 0.0 && n == n.trunc() && n < 4_294_967_295.0;
            if !canonical {
                return Err(format!(
                    "non-canonical array index {n} unsupported in sealed tier (JS property access; D0 only)"
                ));
            }
        }
        Ok(())
    }

    fn default_const(&mut self, ty: &Ty) -> u32 {
        if is_tagged_dyn(ty) {
            let v = self.emit(Op::ConstUndef, true);
            return self.emit(
                Op::BoxDyn {
                    kind: anagama_tir::DYN_KIND_UNDEF,
                    value: v,
                },
                true,
            );
        }
        match ty {
            Ty::Str => self.emit(Op::ConstStr(String::new()), true),
            Ty::Null => self.emit(Op::ConstNull, true),
            Ty::Bool | Ty::Obj(_) | Ty::Arr(_) | Ty::Union(_) => {
                self.emit(Op::ConstBool(false), true)
            }
            Ty::Fn(_) => self.emit(Op::ConstUndef, true),
            _ => self.emit(Op::ConstNum(0.0), true),
        }
    }

    fn lower_expr(
        &mut self,
        env: &mut Env,
        e: &Expr,
        expected: Option<&Ty>,
    ) -> Result<u32, String> {
        match e {
            Expr::WithRef { .. } | Expr::WithUpdate { .. } => {
                Err("with statement unsupported in sealed tier (use D0)".into())
            }
            Expr::Await(_) => {
                Err("await unsupported in sealed tier (async desugars to Promise chains, D0 only, Batch GS)".into())
            }
            Expr::Yield { .. } => Err(
                "yield unsupported in sealed tier (generator function, D0 only)".into(),
            ),
            Expr::GeneratorFnExpr(_) => Err(
                "generator function expression unsupported in sealed tier (D0 only)".into(),
            ),
            Expr::AsyncFnExpr(_) => Err(
                "async function expression unsupported in sealed tier (D0 only)".into(),
            ),
            Expr::RegExp { .. } => {
                Err("regex literals unsupported in sealed tier (D0 only, Batch FT)".into())
            }
            // Batch PAF: literal holes have no sealed representation.
            Expr::Hole => Err("array literal holes unsupported in sealed tier (D0 only)".into()),
            // Batch PAH: template substitution mirrors String(x)
            // (Num/Bool via existing ops, Str identity, else Err).
            Expr::TemplateString(inner) => {
                match self.infer(env, inner) {
                    Ty::Num => {
                        let v = self.lower_expr(env, inner, Some(&Ty::Num))?;
                        // PAH55: template substitution of codePointAt OOB.
                        Ok(match self.undef_flag(v) {
                            Some(flag) => self.undef_num_to_str(v, flag),
                            None => self.emit(Op::NumToStr(v), true),
                        })
                    }
                    t if numeric_void_union(&t) => {
                        let v = self.lower_expr(env, inner, None)?;
                        let flag = self.is_undef_value(v);
                        Ok(self.undef_num_to_str(v, flag))
                    }
                    Ty::Bool => {
                        let v = self.lower_expr(env, inner, Some(&Ty::Bool))?;
                        Ok(self.emit(Op::BoolToStr(v), true))
                    }
                    Ty::Str => self.lower_expr(env, inner, Some(&Ty::Str)),
                    // PAH60: Map/Set (and values that flowed through
                    // `any`) stringify through the runtime display form
                    // (`[object Map]` / `[object Set]`). PAH61: an `any`
                    // marker stringifies as "undefined".
                    Ty::Map | Ty::Set => {
                        let v = self.lower_expr(env, inner, None)?;
                        let empty = self.emit(Op::ConstStr(String::new()), true);
                        Ok(self.emit(Op::StrConcat(v, empty), true))
                    }
                    Ty::Any => {
                        let v = self.lower_expr(env, inner, None)?;
                        Ok(self.str_display_any(v))
                    }
                    t => Err(format!(
                        "template substitution of {t:?} unsupported in sealed tier (D0 only)"
                    )),
                }
            }
            Expr::Sequence(_) => {
                Err("sequence expressions unsupported in sealed tier (D0 only, Batch FT)".into())
            }
            Expr::Num(n) => Ok(self.emit(Op::ConstNum(*n), true)),
            Expr::BigInt(_) => {
                Err("BigInt literals unsupported in sealed tier (D0 only)".into())
            }
            // Sealed ~x stays the Number form x ^ -1.
            Expr::UnaryBitNot(a) => {
                if !matches!(self.infer(env, a), Ty::Num | Ty::Any) {
                    return Err("bitwise NOT on non-number operand unsupported in sealed tier"
                        .into());
                }
                let x = self.lower_expr(env, a, Some(&Ty::Num))?;
                let m1 = self.emit(Op::ConstNum(-1.0), true);
                Ok(self.emit(Op::BinOp(BinOp::BitXor, x, m1), true))
            }
            Expr::Str(s) => Ok(self.emit(Op::ConstStr(s.clone()), true)),
            Expr::Bool(b) => Ok(self.emit(Op::ConstBool(*b), true)),
            Expr::Ident(name) => {
                if name == "null" {
                    Ok(self.emit(Op::ConstNull, true))
                } else if name == "undefined" {
                    // A `number | undefined` slot carries undefined as the
                    // reserved NaN marker so numeric comparisons stay F64.
                    if matches!(expected, Some(t) if numeric_void_union(t)) {
                        let v = self.marker_const();
                        self.mark_undef(v);
                        Ok(v)
                    } else {
                        Ok(self.emit(Op::ConstUndef, true))
                    }
                } else {
                    match env_get(env, name) {
                        Some((_, id)) => Ok(self.read_ident(name, id)),
                        // PAH53: a top-level function used as a value is a
                        // T0 function reference (no captures).
                        None if self.sigs.contains_key(name) => {
                            Ok(self.emit(Op::FnRef { name: name.clone() }, true))
                        }
                        // Batch OJ: global numeric constants.
                        None if name == "NaN" => Ok(self.emit(Op::ConstNum(f64::NAN), true)),
                        None if name == "Infinity" => {
                            Ok(self.emit(Op::ConstNum(f64::INFINITY), true))
                        }
                        None => Err(format!("unknown identifier {name}")),
                    }
                }
            }
            Expr::UnaryNeg(x) => {
                let v = self.lower_expr(env, x, Some(&Ty::Num))?;
                let r = self.emit(Op::Neg(v), true);
                Ok(self.canon_nan(r))
            }
            Expr::UnaryPlus(x) => {
                // Sealed subset: identity on numbers only; dynamic Any /
                // unions coerce through ToNumber at run time.
                match self.infer(env, x) {
                    Ty::Num => self.lower_expr(env, x, Some(&Ty::Num)),
                    t if numeric_void_union(&t) => self.lower_expr(env, x, None),
                    t if matches!(t, Ty::Any | Ty::Union(_))
                        || t0_dyn_operand_ty(&t)
                        || is_tagged_dyn(&t) =>
                    {
                        let v = self.lower_expr(env, x, None)?;
                        let v = self.box_dyn(v, &t)?;
                        let one = self.emit(Op::ConstNum(1.0), true);
                        Ok(self.emit(
                            Op::DynArith {
                                op: BinOp::Mul,
                                a: v,
                                b: one,
                            },
                            true,
                        ))
                    }
                    t => Err(format!(
                        "unary plus on {t:?} unsupported in sealed tier (D0 only)"
                    )),
                }
            }
            Expr::UnaryNot(x) => {
                // Batch PAH3 (sealed sweep D2): type-directed `!`.
                // Was: operand forced to Bool + generic Not, which
                // is wrong on every backend for Str/Obj/Arr
                // pointers (clif bxor keeps nonzero; RefVm/patch
                // zero-test never fires on a live pointer) and
                // poisons the `||` desugar. Bool: NOT_I. Num: LIR
                // Not on F64 is falsiness. Str: len==0. Obj/Arr:
                // false. Null/Void: true. Any/Union: clean Err.
                let pre = env.clone();
                match self.infer(&pre, x) {
                    Ty::Bool | Ty::Num => {
                        let want = if matches!(self.infer(&pre, x), Ty::Bool) {
                            Ty::Bool
                        } else {
                            Ty::Num
                        };
                        let v = self.lower_expr(env, x, Some(&want))?;
                        Ok(self.emit(Op::Not(v), true))
                    }
                    Ty::Str => {
                        let cv = self.lower_expr(env, x, Some(&Ty::Str))?;
                        let len = self.emit(Op::ArrayLen(cv), true);
                        let zero = self.emit(Op::ConstNum(0.0), true);
                        Ok(self.emit(Op::Cmp(CmpOp::Eq, len, zero), true))
                    }
                    Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_) => {
                        let _cv = self.lower_expr(env, x, None)?;
                        Ok(self.emit(Op::ConstBool(false), true))
                    }
                    Ty::Null | Ty::Void => {
                        let _cv = self.lower_expr(env, x, None)?;
                        Ok(self.emit(Op::ConstBool(true), true))
                    }
                    t if numeric_void_union(&t) => {
                        let v = self.lower_expr(env, x, None)?;
                        Ok(self.emit(Op::Not(v), true))
                    }
                    t => Err(format!("! on {t:?} unsupported in sealed tier")),
                }
            }
            Expr::IncDec {
                name,
                delta,
                prefix,
            } => {
                let (ty, old) =
                    env_get(env, name).ok_or_else(|| format!("unknown identifier {name}"))?;
                let old = self.read_ident(name, old);
                let one = self.emit(Op::ConstNum(delta.abs()), true);
                let binop = if *delta >= 0.0 {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                let nv = self.emit(Op::BinOp(binop, old, one), true);
                self.write_ident(env, name, ty, nv);
                Ok(if *prefix { nv } else { old })
            }
            Expr::BinOp(op, a, b) => self.lower_binop(env, *op, a, b),
            Expr::Spread(_) => {
                Err("spread expressions unsupported in sealed tier (D0 only)".into())
            }
            // Batch PU2: sealed member inc/dec (Num only; the sealed
            // tier never coerces). Obj and idx lower exactly once
            // (SSA ids reused for get/set) — matches D0 single-eval.
            Expr::IncDecMember {
                obj,
                key,
                delta,
                prefix,
            } => {
                let binop = if *delta >= 0.0 {
                    BinOp::Add
                } else {
                    BinOp::Sub
                };
                let one = self.emit(Op::ConstNum(delta.abs()), true);
                match key {
                    MemberKey::Index(idx) => {
                        let oty = self.infer(env, obj);
                        let Ty::Arr(elem) = oty else {
                            return Err(format!(
                                "member inc/dec on {oty:?} unsupported in sealed tier (Num arrays, D0 only)"
                            ));
                        };
                        if *elem != Ty::Num {
                            return Err(format!(
                                "member inc/dec on {elem:?} element unsupported in sealed tier (Num only, D0 only)"
                            ));
                        }
                        Self::check_static_index(idx)?;
                        let ov = self.lower_expr(env, obj, None)?;
                        let iv = self.lower_expr(env, idx, Some(&Ty::Num))?;
                        let old = self.emit(Op::ArrayGet { arr: ov, idx: iv }, true);
                        let nv = self.emit(Op::BinOp(binop, old, one), true);
                        self.emit(Op::ArraySet { arr: ov, idx: iv, val: nv }, false);
                        Ok(if *prefix { nv } else { old })
                    }
                    MemberKey::Field(f) => {
                        let oty = self.infer(env, obj);
                        let Ty::Obj(sid) = oty else {
                            return Err(format!(
                                "member inc/dec on {oty:?} unsupported in sealed tier (Obj Num fields, D0 only)"
                            ));
                        };
                        let off = self
                            .sb
                            .shape(sid)
                            .offset(f)
                            .ok_or_else(|| format!("no field {f}"))?
                            as u32;
                        let fty = self.sb.shape(sid).field_ty(f).unwrap_or(Ty::Any);
                        if fty != Ty::Num {
                            return Err(format!(
                                "member inc/dec on {fty:?} field unsupported in sealed tier (Num only, D0 only)"
                            ));
                        }
                        let ov = self.lower_expr(env, obj, None)?;
                        let old =
                            self.emit(Op::FieldGet { obj: ov, shape: sid, offset: off }, true);
                        let nv = self.emit(Op::BinOp(binop, old, one), true);
                        self.emit(
                            Op::FieldSet {
                                obj: ov,
                                shape: sid,
                                offset: off,
                                val: nv,
                            },
                            false,
                        );
                        Ok(if *prefix { nv } else { old })
                    }
                }
            }
            Expr::Delete(_) => Err("delete operator unsupported in sealed tier (D0 only)".into()),
            Expr::AssignVal(..) => {
                // `Error.stackTraceLimit = n` (statement form lowers here).
                if let Expr::AssignVal(t, v) = e
                    && let Expr::Member(o, f) = &**t
                    && f == "stackTraceLimit"
                    && (matches!(&**o, Expr::Ident(n) if n == "Error")
                        || matches!(&**o, Expr::Ident(n) if self.error_aliases.contains(n)))
                    && env_get(env, "Error").is_none()
                {
                    let vty = self.infer(env, v);
                    if vty != Ty::Num {
                        return Err(format!(
                            "Error.stackTraceLimit expects a number, got {vty:?}"
                        ));
                    }
                    let val = self.lower_expr(env, v, Some(&Ty::Num))?;
                    self.emit(Op::SetStackTraceLimit(val), false);
                    return Ok(self.emit(Op::ConstNum(0.0), true));
                }
                // Batch FW: converter-synthesized
                // `module.exports[.name] = ...` assignments are
                // D0-module-surface only; sealed tier ignores
                // them (no exports concept) without evaluating.
                let is_exports_assign = matches!(e, Expr::AssignVal(t, _)
                    if matches!(&**t, Expr::Member(o, _)
                        if matches!(&**o, Expr::Ident(m) if m == "module")
                            || matches!(&**o, Expr::Member(o2, f2)
                                if f2 == "exports"
                                    && matches!(&**o2, Expr::Ident(m) if m == "module"))));
                if is_exports_assign {
                    Ok(self.emit(Op::ConstNum(0.0), true))
                } else {
                    Err("assignment expressions unsupported in sealed tier (D0 only)".into())
                }
            }
            Expr::LogicalAssign { .. } => {
                Err("logical assignment expressions unsupported in sealed tier (D0 only)".into())
            }
            Expr::Typeof(inner) => {
                // JS evaluates the operand exactly once. Str is the one
                // type whose typeof is not fully static: at() can yield
                // the undefined sentinel at run time (PAH52).
                let ity = self.infer(env, inner);
                if ity == Ty::Str {
                    let v = self.lower_expr(env, inner, None)?;
                    return self.lower_typeof_str(v);
                }
                // PAH53/55: codePointAt is Num-typed but its OOB result is
                // the undefined sentinel (NaN on compiled tiers, Void at
                // T0). Lower once, then branch on the carried tag before
                // folding to the static "number".
                if ity == Ty::Num {
                    let v = self.lower_expr(env, inner, None)?;
                    if let Some(flag) = self.undef_flag(v) {
                        return self.lower_typeof_maybe_undef_num(flag);
                    }
                    return Ok(self.emit(Op::ConstStr("number".into()), true));
                }
                // PAH61: a numeric Void union is a bare F64 slot carrying
                // the marker or the Ptr sentinel; typeof branches on that.
                if let Ty::Union(ms) = &ity
                    && ms.contains(&Ty::Void)
                    && ms.iter().all(|m| matches!(m, Ty::Num | Ty::Void))
                {
                    let v = self.lower_expr(env, inner, None)?;
                    let flag = self.is_undef_value(v);
                    return self.lower_typeof_maybe_undef_num(flag);
                }
                // A `string | undefined` union: the undefined sentinel is
                // a Ptr, so typeof branches on pointer identity like Str.
                if str_void_union(&ity) {
                    let v = self.lower_expr(env, inner, None)?;
                    return self.lower_typeof_str(v);
                }
                // T0 oracle: a genuinely dynamic `any` value is classified
                // at run time by the interpreter.
                if ity == Ty::Any {
                    let v = self.lower_expr(env, inner, None)?;
                    return Ok(self.emit(Op::TypeOfDyn(v), true));
                }
                // PAH62: mixed scalar unions share the NaN-boxed dynamic
                // representation, so typeof decodes the runtime tag.
                if is_tagged_dyn(&ity) {
                    let v = self.lower_expr(env, inner, None)?;
                    return Ok(self.emit(Op::TypeOfDyn(v), true));
                }
                // A union carrying a function/collection value is classified
                // at run time too; boxing marks the sealed-LIR rejection.
                if dynamic_truthy_ty(&ity) || t0_dyn_operand_ty(&ity) {
                    let v = self.lower_expr(env, inner, None)?;
                    let v = self.box_dyn(v, &ity)?;
                    return Ok(self.emit(Op::TypeOfDyn(v), true));
                }
                // Other types are folded statically; keep the operand's
                // effects.
                let _ = self.lower_expr(env, inner, None)?;
                match ity {
                    Ty::Str => Ok(self.emit(Op::ConstStr("string".into()), true)),
                    Ty::Bool => Ok(self.emit(Op::ConstStr("boolean".into()), true)),
                    Ty::Obj(_) | Ty::Arr(_) => Ok(self.emit(Op::ConstStr("object".into()), true)),
                    Ty::Fn(_) => Ok(self.emit(Op::ConstStr("function".into()), true)),
                    Ty::Void => Ok(self.emit(Op::ConstStr("undefined".into()), true)),
                    Ty::Null => Ok(self.emit(Op::ConstStr("object".into()), true)),
                    Ty::Union(ms)
                        if ms
                            .iter()
                            .all(|m| matches!(m, Ty::Obj(_) | Ty::Arr(_) | Ty::Null)) =>
                    {
                        Ok(self.emit(Op::ConstStr("object".into()), true))
                    }
                    Ty::Union(ms) if ms.iter().all(|m| *m == Ty::Num) => {
                        Ok(self.emit(Op::ConstStr("number".into()), true))
                    }
                    Ty::Union(ms) if ms.iter().all(|m| *m == Ty::Str) => {
                        Ok(self.emit(Op::ConstStr("string".into()), true))
                    }
                    Ty::Union(ms) if ms.iter().all(|m| *m == Ty::Bool) => {
                        Ok(self.emit(Op::ConstStr("boolean".into()), true))
                    }
                    other => Err(format!("typeof on {:?} unsupported in sealed tier", other)),
                }
            }
            Expr::New(callee, args) => {
                let Expr::Ident(name) = &**callee else {
                    return Err("new expressions unsupported in sealed tier (D0 only)".into());
                };
                // T0-only Map/Set constructors (PAH57). A user binding of
                // the name takes precedence and keeps the D0-only path.
                if env_get(env, name).is_none() && !self.sigs.contains_key(name) {
                    if name == "Map" {
                        return self.lower_new_map(env, args);
                    }
                    if name == "Set" {
                        return self.lower_new_set(env, args);
                    }
                    if name == "WeakMap" {
                        return self.lower_new_weakmap(env, args);
                    }
                    if name == "WeakSet" {
                        return self.lower_new_weakset(env, args);
                    }
                }
                if !is_error_ctor(name) {
                    return Err("new expressions unsupported in sealed tier (D0 only)".into());
                }
                let error_loc = self.note_call_site(callee);
                let msg = match args.first() {
                    Some(a) => self.lower_expr(env, a, Some(&Ty::Str))?,
                    None => self.emit(Op::ConstStr(String::new()), true),
                };
                // `new Error(msg, {cause})`: the options object is static in
                // T0, so read its `cause` field when the shape has one.
                let cause_ty = self.error_cause_ty(env, args);
                let cause = match args.get(1) {
                    Some(opt) => {
                        let oty = self.infer(env, opt);
                        if let Ty::Obj(sid) = oty
                            && let Some(off) = self.sb.shape(sid).offset("cause")
                        {
                            let ov = self.lower_expr(env, opt, None)?;
                            self.emit(
                                Op::FieldGet {
                                    obj: ov,
                                    shape: sid,
                                    offset: off as u32,
                                },
                                true,
                            )
                        } else {
                            let _ = self.lower_expr(env, opt, None)?;
                            self.emit(Op::ConstUndef, true)
                        }
                    }
                    None => self.emit(Op::ConstUndef, true),
                };
                let shape = self.error_shape(cause_ty);
                let nm = self.emit(Op::ConstStr(name.clone()), true);
                // T0 captures the runtime call stack (function names and
                // source positions) at construction; the first line stays
                // `Name: message`.
                let stack = self.emit_with_loc(error_loc, Op::ErrorStack { name: nm, msg }, true);
                Ok(self.emit(
                    Op::ObjectNew {
                        shape,
                        values: vec![nm, msg, stack, cause],
                    },
                    true,
                ))
            }
            Expr::FnExpr {
                params,
                body,
                rest,
                defaults,
                source,
                ..
            } => self.lower_nested_fn(env, params, defaults, body, *rest, source.clone()),
            Expr::Ternary(c, t, f) => self.lower_ternary(env, c, t, f, expected),
            Expr::Logical { and, left, right } => {
                self.lower_logical(env, *and, left, right, expected)
            }
            Expr::Nullish { .. } => Err(
                "nullish coalescing unsupported in sealed tier (D0 only)".into(),
            ),
            Expr::OptionalChain { .. } => {
                Err("optional chaining unsupported in sealed tier (D0 only)".into())
            }
            Expr::Call(callee, args) => self.lower_call(env, callee, args),
            Expr::Member(obj, field) => {
                // Batch OJ: Math/Number numeric constants.
                if let Expr::Ident(root) = &**obj
                    && env_get(env, root).is_none()
                    && let Some(v) = builtin_const(root, field)
                {
                    return Ok(self.emit(Op::ConstNum(v), true));
                }
                if let Expr::Ident(root) = &**obj
                    && root == "Error"
                    && env_get(env, root).is_none()
                    && field == "stackTraceLimit"
                {
                    return Ok(self.emit(Op::GetStackTraceLimit, true));
                }
                if field == "length" {
                    // JS: arrays/strings have length; objects read their
                    // own length property (or undefined) — never the
                    // array header of an object pointer (Batch EL fix).
                    let oty = self.infer(env, obj);
                    if let Ty::Obj(sid) = oty {
                        let ov = self.lower_expr(env, obj, None)?;
                        return match self.sb.shape(sid).offset("length") {
                            Some(off) => Ok(self.emit(
                                Op::FieldGet {
                                    obj: ov,
                                    shape: sid,
                                    offset: off as u32,
                                },
                                true,
                            )),
                            None => Ok(self.emit(Op::ConstStr("undefined".into()), true)),
                        };
                    }
                    if matches!(oty, Ty::Any) {
                        let ov = self.lower_expr(env, obj, None)?;
                        return Ok(self.emit(
                            Op::FieldGetDyn {
                                obj: ov,
                                name: field.clone(),
                            },
                            true,
                        ));
                    }
                    let ov = self.lower_expr(env, obj, None)?;
                    return Ok(self.emit(Op::ArrayLen(ov), true));
                }
                if field == "size" && matches!(self.infer(env, obj), Ty::Map | Ty::Set) {
                    let ov = self.lower_expr(env, obj, None)?;
                    return Ok(self.emit(Op::CollSize(ov), true));
                }
                let oty = self.infer(env, obj);
                let ov = self.lower_expr(env, obj, None)?;
                match oty {
                    Ty::Obj(sid) => {
                        let off = self
                            .sb
                            .shape(sid)
                            .offset(field)
                            .ok_or_else(|| format!("no field {field}"))?
                            as u32;
                        let fty = self.sb.shape(sid).field_ty(field).unwrap_or(Ty::Any);
                        let id = self.emit(
                            Op::FieldGet {
                                obj: ov,
                                shape: sid,
                                offset: off,
                            },
                            true,
                        );
                        // PAH56: a bare F64 slot may carry the marker.
                        if f64_num_load(&fty) {
                            self.mark_undef(id);
                        }
                        Ok(id)
                    }
                    Ty::Any => Ok(self.emit(
                        Op::FieldGetDyn {
                            obj: ov,
                            name: field.clone(),
                        },
                        true,
                    )),
                    _ => Err(format!("field access .{field} on non-object")),
                }
            }
            Expr::Index(obj, idx) => {
                let oty = self.infer(env, obj);
                let ov = self.lower_expr(env, obj, None)?;
                // Batch PQ/D8: the numeric key stays a value until the
                // element access. Arrays canonicality-guard it in
                // T::ArrayGet (T0 reads a non-canonical key as a named
                // property); strings convert here for StrChar.
                if oty == Ty::Str {
                    let iv = self.lower_expr(env, idx, Some(&Ty::Num))?;
                    let ii = self.emit(Op::ToInt(iv), true);
                    return Ok(self.emit(Op::StrChar { src: ov, idx: ii }, true));
                }
                if any_like_ty(&oty) {
                    let key_ty = self.infer(env, idx);
                    if key_ty == Ty::Num {
                        Self::check_static_index(idx)?;
                        let iv = self.lower_expr(env, idx, Some(&Ty::Num))?;
                        return Ok(self.emit(
                            Op::DynIndex {
                                obj: ov,
                                idx: iv,
                            },
                            true,
                        ));
                    }
                    let kv = self.lower_expr(env, idx, None)?;
                    return Ok(self.emit(Op::IndexGetDyn { obj: ov, key: kv }, true));
                }
                if is_tagged_dyn(&oty) {
                    Self::check_static_index(idx)?;
                    let iv = self.lower_expr(env, idx, Some(&Ty::Num))?;
                    return Ok(self.emit(
                        Op::DynIndex {
                            obj: ov,
                            idx: iv,
                        },
                        true,
                    ));
                }
                Self::check_static_index(idx)?;
                let iv = self.lower_expr(env, idx, Some(&Ty::Num))?;
                match oty {
                    Ty::Arr(elem) => {
                        let id = self.emit(Op::ArrayGet { arr: ov, idx: iv }, true);
                        // PAH56: a bare F64 element slot may carry the marker.
                        if f64_num_load(&elem) {
                            self.mark_undef(id);
                        }
                        Ok(id)
                    }
                    _ => Err("indexing non-array in M1 subset".into()),
                }
            }
            Expr::ObjectLit(fields) => self.lower_object(env, fields, expected),
            Expr::ArrayLit(elems) => {
                // Batch PAB4 (S3): heterogeneous literals Err
                // explicitly — elem-0 typing printed pointer bits
                // as denormals and segfaulted join on Clif.
                if let Some(first) = elems.first() {
                    let ft = self.infer(env, first);
                    if elems.iter().any(|e| self.infer(env, e) != ft) {
                        let fits = match expected {
                            Some(Ty::Any) => true,
                            Some(Ty::Arr(t)) => elems
                                .iter()
                                .all(|e| ty_fits_declared(t, &self.infer(env, e))),
                            _ => false,
                        };
                        if !fits {
                            return Err(
                                "heterogeneous array literal elements unsupported in sealed tier"
                                    .into(),
                            );
                        }
                    }
                }
                let elem_ty = match expected {
                    Some(Ty::Arr(t)) => Some((**t).clone()),
                    Some(Ty::Any) => Some(Ty::Any),
                    _ => elems.first().map(|e| self.infer(env, e)),
                };
                let mut vals = Vec::new();
                for el in elems {
                    let ety = self.infer(env, el);
                    let v = self.lower_expr(env, el, elem_ty.as_ref())?;
                    // PAH56/62: bare F64 element slots hold the marker or a
                    // canonical NaN only; dynamic slots tag their value.
                    vals.push(match &elem_ty {
                        Some(t) if is_tagged_dyn(t) => self.box_dyn(v, &ety)?,
                        Some(t) if f64_slot(t) => self.slot_encode(v),
                        _ => v,
                    });
                }
                Ok(self.emit(Op::ArrayNew { values: vals }, true))
            }
            Expr::TypeCast(inner, tyexpr) => {
                let ty = self.resolve(tyexpr);
                if anagama_seal::is_json_parse(inner) {
                    let Ty::Obj(sid) = ty else {
                        return Err("JSON.parse cast target must be an object type".into());
                    };
                    let src = self.lower_expr(
                        env,
                        match &**inner {
                            Expr::Call(_, a) => &a[0],
                            _ => unreachable!(),
                        },
                        Some(&Ty::Str),
                    )?;
                    return Ok(self.emit(Op::JsonParse { shape: sid, src }, true));
                }
                let ity = self.infer(env, inner);
                let v = self.lower_expr(env, inner, Some(&ty))?;
                let v = if is_tagged_dyn(&ty) {
                    self.box_dyn(v, &ity)?
                } else {
                    v
                };
                let kind = match &ty {
                    Ty::Num => "number",
                    Ty::Str => "string",
                    Ty::Bool => "boolean",
                    Ty::Obj(_) | Ty::Arr(_) => "object",
                    _ => "any",
                };
                Ok(self.emit(
                    Op::Guard {
                        kind: kind.into(),
                        value: v,
                    },
                    true,
                ))
            }
        }
    }

    /// The T0 Error prototype surface: name/message plus the expressible
    /// `stack` and `cause` fields (identity is `Op::IsError`). The cause
    /// field keeps its static type so RtHeap-backed objects can round-trip
    /// it (`Any` slots are lossy in the migration slice).
    fn error_shape(&mut self, cause: Ty) -> u32 {
        self.sb.intern(
            "Error",
            vec![
                ("name".to_string(), Ty::Str),
                ("message".to_string(), Ty::Str),
                ("stack".to_string(), Ty::Str),
                ("cause".to_string(), cause),
            ],
        )
    }

    /// Static type of `new Error(msg, options).cause` from the options
    /// literal's own `cause` field (Any when the options shape is unknown).
    fn error_cause_ty(&mut self, env: &Env, args: &[Expr]) -> Ty {
        let Some(opt) = args.get(1) else {
            return Ty::Void;
        };
        if let Ty::Obj(sid) = self.infer(env, opt)
            && self.sb.shape(sid).offset("cause").is_some()
        {
            return self.sb.shape(sid).field_ty("cause").unwrap_or(Ty::Any);
        }
        Ty::Any
    }

    fn lower_object(
        &mut self,
        env: &mut Env,
        fields: &[(String, Expr)],
        expected: Option<&Ty>,
    ) -> Result<u32, String> {
        // First infer value types without emitting (object shape from inferred tys).
        let mut given: Vec<(String, Ty, Expr)> = Vec::new();
        for (n, e) in fields {
            given.push((n.clone(), self.infer(env, e), e.clone()));
        }
        // For cast-typed literals, infer via expected shape fields.
        let shape_id = match expected {
            Some(Ty::Obj(sid)) => *sid,
            _ => {
                let fs: Vec<(String, Ty)> = given
                    .iter()
                    .map(|(n, t, _)| (n.clone(), t.clone()))
                    .collect();
                self.sb.intern("obj", fs)
            }
        };
        let shape_fields = self.sb.shape(shape_id).fields.clone();
        let mut vals = Vec::new();
        for (fname, fty) in &shape_fields {
            match given.iter().find(|(n, _, _)| n == fname) {
                Some((_, t, e)) => {
                    let v = self.lower_expr(env, e, Some(fty))?;
                    // PAH56/62: bare F64 field slots hold the marker or a
                    // canonical NaN only; dynamic slots tag their value.
                    vals.push(if is_tagged_dyn(fty) {
                        self.box_dyn(v, t)?
                    } else if f64_slot(fty) {
                        self.slot_encode(v)
                    } else {
                        v
                    });
                }
                None => vals.push(self.default_const(fty)),
            }
        }
        // Extra literal fields absent from expected shape are an error (excess property).
        for (n, _, _) in &given {
            if !shape_fields.iter().any(|(f, _)| f == n) {
                return Err(format!("excess property {n}"));
            }
        }
        Ok(self.emit(
            Op::ObjectNew {
                shape: shape_id,
                values: vals,
            },
            true,
        ))
    }

    fn lower_binop(
        &mut self,
        env: &mut Env,
        mut op: BinOpKind,
        a: &Expr,
        b: &Expr,
    ) -> Result<u32, String> {
        let ta = self.infer(env, a);
        let tb = self.infer(env, b);
        if op == BinOpKind::Instanceof {
            // T0 has no prototype chain, but the builtin Error identity is
            // representable: an Error shape (all Error constructors share
            // it) answers true and everything else false. Other RHS values
            // still need D0's prototype machinery.
            if let Expr::Ident(n) = b
                && n == "Error"
                && env_get(env, n).is_none()
                && !self.sigs.contains_key(n)
            {
                let v = self.lower_expr(env, a, None)?;
                return Ok(self.emit(Op::IsError(v), true));
            }
            return Err(
                "instanceof unsupported in sealed tier except `x instanceof Error` \
                 (prototype machinery is D0-only, Batch FP)"
                    .into(),
            );
        }
        if op == BinOpKind::In {
            return Err("in operator unsupported in sealed tier (D0 only, Batch GI)".into());
        }
        if matches!(op, BinOpKind::LooseEq | BinOpKind::LooseNe) {
            let a_dyn = matches!(ta, Ty::Any | Ty::Union(_)) || t0_dyn_operand_ty(&ta);
            let b_dyn = matches!(tb, Ty::Any | Ty::Union(_)) || t0_dyn_operand_ty(&tb);
            if a_dyn || b_dyn {
                let x = self.lower_expr(env, a, None)?;
                let y = self.lower_expr(env, b, None)?;
                let x = self.box_dyn(x, &ta)?;
                let y = self.box_dyn(y, &tb)?;
                let eq = self.emit(Op::LooseEqDyn(x, y), true);
                return Ok(if op == BinOpKind::LooseEq {
                    eq
                } else {
                    self.emit(Op::Not(eq), true)
                });
            }
            if matches!((&ta, &tb), (Ty::Null, Ty::Void) | (Ty::Void, Ty::Null)) {
                let _ = self.lower_expr(env, a, None)?;
                let _ = self.lower_expr(env, b, None)?;
                return Ok(self.emit(Op::ConstBool(op == BinOpKind::LooseEq), true));
            }
            if ta == tb {
                op = if op == BinOpKind::LooseEq {
                    BinOpKind::Eq
                } else {
                    BinOpKind::Ne
                };
            } else {
                return Err(
                    "loose equality on concrete mixed operands unsupported in sealed tier (D0 only)"
                        .into(),
                );
            }
        }
        let cmp = match op {
            BinOpKind::Eq => Some(CmpOp::Eq),
            BinOpKind::Ne => Some(CmpOp::Ne),
            BinOpKind::Lt => Some(CmpOp::Lt),
            BinOpKind::Le => Some(CmpOp::Le),
            BinOpKind::Gt => Some(CmpOp::Gt),
            BinOpKind::Ge => Some(CmpOp::Ge),
            _ => None,
        };
        if let Some(c) = cmp {
            let any_rel_dyn =
                |t: &Ty| matches!(t, Ty::Any) || t0_dyn_operand_ty(t) || is_tagged_dyn(t);
            if matches!(
                op,
                BinOpKind::Lt | BinOpKind::Le | BinOpKind::Gt | BinOpKind::Ge
            ) && (any_rel_dyn(&ta) || any_rel_dyn(&tb))
            {
                // Relational comparison on a heterogeneous union carrying a
                // function/collection value: JS ToPrimitive/ToNumber.
                let x = self.lower_expr(env, a, None)?;
                let y = self.lower_expr(env, b, None)?;
                let x = self.box_dyn(x, &ta)?;
                let y = self.box_dyn(y, &tb)?;
                return Ok(self.emit(Op::DynCmp { op: c, a: x, b: y }, true));
            }
            if (op == BinOpKind::Eq || op == BinOpKind::Ne) && ta == Ty::Str && tb == Ty::Str {
                let x = self.lower_expr(env, a, Some(&Ty::Str))?;
                let y = self.lower_expr(env, b, Some(&Ty::Str))?;
                let eq = self.emit(Op::StrEq(x, y), true);
                return Ok(if op == BinOpKind::Eq {
                    eq
                } else {
                    self.emit(Op::Not(eq), true)
                });
            }
            if op == BinOpKind::Eq || op == BinOpKind::Ne {
                let a_obj = matches!(ta, Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_));
                let b_obj = matches!(tb, Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_));
                if a_obj && b_obj {
                    let x = self.lower_expr(env, a, None)?;
                    let y = self.lower_expr(env, b, None)?;
                    let eq = self.emit(Op::PtrEq(x, y), true);
                    return Ok(if op == BinOpKind::Eq {
                        eq
                    } else {
                        self.emit(Op::Not(eq), true)
                    });
                }
                if a_obj ^ b_obj {
                    let other = if a_obj { &tb } else { &ta };
                    if !matches!(other, Ty::Any | Ty::Union(_)) {
                        let _ = self.lower_expr(env, a, None)?;
                        let _ = self.lower_expr(env, b, None)?;
                        return Ok(self.emit(Op::ConstBool(op == BinOpKind::Ne), true));
                    }
                }
            }
            if (op == BinOpKind::Eq || op == BinOpKind::Ne)
                && (is_tagged_dyn(&ta)
                    || is_tagged_dyn(&tb)
                    || t0_dyn_operand_ty(&ta)
                    || t0_dyn_operand_ty(&tb))
            {
                // PAH62: mixed scalar unions / any compare through the
                // runtime tags (NaN-boxed strings, bools, null, numbers).
                let x = self.lower_expr(env, a, None)?;
                let y = self.lower_expr(env, b, None)?;
                let x = self.box_dyn(x, &ta)?;
                let y = self.box_dyn(y, &tb)?;
                let eq = self.emit(Op::EqDyn(x, y), true);
                return Ok(if op == BinOpKind::Eq {
                    eq
                } else {
                    self.emit(Op::Not(eq), true)
                });
            }
            if op == BinOpKind::Eq || op == BinOpKind::Ne {
                let a_null = ta == Ty::Null;
                let b_null = tb == Ty::Null;
                if a_null || b_null {
                    // Homogeneous object unions vs null: runtime PtrEq
                    // against the null operand (Ptr 0) discriminates.
                    let homog = |t: &Ty| match t {
                        Ty::Union(ms) => ms
                            .iter()
                            .all(|m| matches!(m, Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_) | Ty::Null)),
                        _ => false,
                    };
                    if homog(&ta) || homog(&tb) {
                        let x = self.lower_expr(env, a, None)?;
                        let y = self.lower_expr(env, b, None)?;
                        let eq = self.emit(Op::PtrEq(x, y), true);
                        return Ok(if op == BinOpKind::Eq {
                            eq
                        } else {
                            self.emit(Op::Not(eq), true)
                        });
                    }
                    if matches!(ta, Ty::Union(_)) || matches!(tb, Ty::Union(_)) {
                        return Err("null comparison on union unsupported in sealed tier".into());
                    }
                    let _ = self.lower_expr(env, a, None)?;
                    let _ = self.lower_expr(env, b, None)?;
                    let eq = a_null && b_null;
                    let v = if op == BinOpKind::Eq { eq } else { !eq };
                    return Ok(self.emit(Op::ConstBool(v), true));
                }
            }
            // PAH52: `str === undefined` compares against the undefined
            // Ptr sentinel (at() OOB); null keeps its own value 0.
            if (op == BinOpKind::Eq || op == BinOpKind::Ne)
                && ((ta == Ty::Str && is_undefined_ident(b))
                    || (tb == Ty::Str && is_undefined_ident(a)))
            {
                let x = self.lower_expr(env, a, None)?;
                let y = self.lower_expr(env, b, None)?;
                let eq = self.emit(Op::PtrEq(x, y), true);
                return Ok(if op == BinOpKind::Eq {
                    eq
                } else {
                    self.emit(Op::Not(eq), true)
                });
            }
            // PAH54/55: `num === undefined` is false in JS even for NaN,
            // except when the value carries the codePointAt sentinel tag
            // (NaN on compiled tiers, Void at T0). The tag may arrive via a
            // local, phi or return (PAH55), so lower the operand once and
            // consult the carried flag. This also keeps the untainted case
            // off the invalid f64-vs-ptr Cmp the Clif verifier rejects.
            if op == BinOpKind::Eq || op == BinOpKind::Ne {
                let cand = if is_undefined_ident(b) && !is_undefined_ident(a) {
                    Some(a)
                } else if is_undefined_ident(a) && !is_undefined_ident(b) {
                    Some(b)
                } else {
                    None
                };
                if let Some(e) = cand {
                    let ty = self.infer(env, e);
                    if ty == Ty::Num {
                        let v = self.lower_expr(env, e, Some(&Ty::Num))?;
                        if let Some(flag) = self.undef_flag(v) {
                            return Ok(if op == BinOpKind::Eq {
                                flag
                            } else {
                                self.emit(Op::Not(flag), true)
                            });
                        }
                        return Ok(self.emit(Op::ConstBool(op == BinOpKind::Ne), true));
                    }
                    if matches!(ty, Ty::Any | Ty::Union(_) | Ty::Void) {
                        let v = self.lower_expr(env, e, None)?;
                        let eq = self.is_undef_value(v);
                        return Ok(if op == BinOpKind::Eq {
                            eq
                        } else {
                            self.emit(Op::Not(eq), true)
                        });
                    }
                }
            }
            if (op == BinOpKind::Eq || op == BinOpKind::Ne) && (ta == Ty::Void || tb == Ty::Void) {
                // `undefined === undefined`, or a statically-void operand
                // against a concrete non-undefined value.
                let _ = self.lower_expr(env, a, None)?;
                let _ = self.lower_expr(env, b, None)?;
                let eq = ta == Ty::Void && tb == Ty::Void;
                return Ok(self.emit(
                    Op::ConstBool(if op == BinOpKind::Eq { eq } else { !eq }),
                    true,
                ));
            }
            if op == BinOpKind::Eq || op == BinOpKind::Ne {
                // string | undefined vs a string (or another str|undefined):
                // both are Ptr values, so value equality is StrEq.
                let a_sv = str_void_union(&ta);
                let b_sv = str_void_union(&tb);
                if (a_sv && (tb == Ty::Str || b_sv)) || (b_sv && ta == Ty::Str) {
                    let x = self.lower_expr(env, a, None)?;
                    let y = self.lower_expr(env, b, None)?;
                    let eq = self.emit(Op::StrEq(x, y), true);
                    return Ok(if op == BinOpKind::Eq {
                        eq
                    } else {
                        self.emit(Op::Not(eq), true)
                    });
                }
                // Scalar unions are disjoint from a concrete scalar of the
                // other class (=== is never true, without coercion).
                let a_num_void = numeric_void_union(&ta);
                let b_num_void = numeric_void_union(&tb);
                let disjoint_scalar = |u: &Ty, other: &Ty| {
                    let num_void = numeric_void_union(u);
                    let s_void = str_void_union(u);
                    match other {
                        Ty::Num | Ty::Void => s_void,
                        Ty::Str => num_void,
                        Ty::Bool | Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_) | Ty::Null => {
                            num_void || s_void
                        }
                        Ty::Any | Ty::Union(_) => false,
                        _ => false,
                    }
                };
                if disjoint_scalar(&ta, &tb) || disjoint_scalar(&tb, &ta) {
                    let _ = self.lower_expr(env, a, None)?;
                    let _ = self.lower_expr(env, b, None)?;
                    return Ok(self.emit(Op::ConstBool(op == BinOpKind::Ne), true));
                }
                // numeric | undefined vs number (or another numeric|undefined):
                // handled like possibly-undefined numbers via the marker tag.
                if matches!(ta, Ty::Union(_)) || matches!(tb, Ty::Union(_)) {
                    let a_nv = a_num_void;
                    let b_nv = b_num_void;
                    let other_num = |u_num_void: bool, other: &Ty| {
                        u_num_void && matches!(other, Ty::Num | Ty::Void)
                    };
                    if (a_nv && (other_num(true, &tb) || b_nv))
                        || (b_nv && matches!(ta, Ty::Num | Ty::Void))
                    {
                        let x = self.lower_expr(env, a, None)?;
                        let y = self.lower_expr(env, b, None)?;
                        if a_nv {
                            self.mark_undef(x);
                        }
                        if b_nv {
                            self.mark_undef(y);
                        }
                        let flag = |this: &mut Self, id: u32| match this.undef_flag(id) {
                            Some(f) => f,
                            None => this.emit(Op::ConstBool(false), true),
                        };
                        let fx = flag(self, x);
                        let fy = flag(self, y);
                        let num_eq = self.emit(Op::Cmp(CmpOp::Eq, x, y), true);
                        let yes = self.emit(Op::ConstBool(true), true);
                        let no = self.emit(Op::ConstBool(false), true);
                        let both = self.select_val(fx, fy, no, Ty::Bool);
                        let any = self.select_val(fx, yes, fy, Ty::Bool);
                        let not_any = self.emit(Op::Not(any), true);
                        let only_numbers = self.select_val(not_any, num_eq, no, Ty::Bool);
                        let eq = self.select_val(both, yes, only_numbers, Ty::Bool);
                        return Ok(if op == BinOpKind::Eq {
                            eq
                        } else {
                            self.emit(Op::Not(eq), true)
                        });
                    }
                    return Err(
                        "equality on union operands unsupported in sealed tier (no runtime tags)"
                            .into(),
                    );
                }
            } else if matches!(ta, Ty::Union(_)) || matches!(tb, Ty::Union(_)) {
                // Relational operators have no union tag either; numeric
                // number|undefined comparisons fall through to the numeric
                // path below (undefined is NaN/false), others stay Err.
                let num_ok = |t: &Ty| matches!(t, Ty::Num) || numeric_void_union(t);
                if !(num_ok(&ta) && num_ok(&tb)) {
                    return Err(format!(
                        "arithmetic/relational on non-number operands ({ta:?}, {tb:?}) unsupported in sealed tier"
                    ));
                }
            }
            let x = self.lower_expr(env, a, None)?;
            let y = self.lower_expr(env, b, None)?;
            // PAH56: `===` on possibly-undefined numbers must respect the
            // marker (undefined === undefined is true, NaN === NaN false).
            // eq = (fx && fy) || (!fx && !fy && num_eq), built from phis.
            if matches!(op, BinOpKind::Eq | BinOpKind::Ne)
                && (self.undef_vals.contains(&x) || self.undef_vals.contains(&y))
            {
                let flag = |this: &mut Self, id: u32| match this.undef_flag(id) {
                    Some(f) => f,
                    None => this.emit(Op::ConstBool(false), true),
                };
                let fx = flag(self, x);
                let fy = flag(self, y);
                let num_eq = self.emit(Op::Cmp(CmpOp::Eq, x, y), true);
                let yes = self.emit(Op::ConstBool(true), true);
                let no = self.emit(Op::ConstBool(false), true);
                // both: fx ? fy : false
                let both = self.select_val(fx, fy, no, Ty::Bool);
                // any: fx ? true : fy
                let any = self.select_val(fx, yes, fy, Ty::Bool);
                let not_any = self.emit(Op::Not(any), true);
                // only_numbers: !any && num_eq
                let only_numbers = self.select_val(not_any, num_eq, no, Ty::Bool);
                let eq = self.select_val(both, yes, only_numbers, Ty::Bool);
                return Ok(if op == BinOpKind::Eq {
                    eq
                } else {
                    self.emit(Op::Not(eq), true)
                });
            }
            return Ok(self.emit(Op::Cmp(c, x, y), true));
        }
        let numish_ty = |t: &Ty| matches!(t, Ty::Num | Ty::Any) || numeric_void_union(t);
        let dyn_any_ty = |t: &Ty| {
            matches!(t, Ty::Any | Ty::Union(_)) || t0_dyn_operand_ty(t) || is_tagged_dyn(t)
        };
        if matches!(
            op,
            BinOpKind::Add
                | BinOpKind::Sub
                | BinOpKind::Mul
                | BinOpKind::Div
                | BinOpKind::Rem
                | BinOpKind::Pow
                | BinOpKind::BitOr
                | BinOpKind::BitAnd
                | BinOpKind::BitXor
                | BinOpKind::Shl
                | BinOpKind::Shr
                | BinOpKind::UShr
        ) && (t0_dyn_operand_ty(&ta)
            || t0_dyn_operand_ty(&tb)
            || ((dyn_any_ty(&ta) || dyn_any_ty(&tb)) && !(numish_ty(&ta) && numish_ty(&tb))))
        {
            let bop = match op {
                BinOpKind::Add => BinOp::Add,
                BinOpKind::Sub => BinOp::Sub,
                BinOpKind::Mul => BinOp::Mul,
                BinOpKind::Div => BinOp::Div,
                BinOpKind::Rem => BinOp::Rem,
                BinOpKind::Pow => BinOp::Pow,
                BinOpKind::BitOr => BinOp::BitOr,
                BinOpKind::BitAnd => BinOp::BitAnd,
                BinOpKind::BitXor => BinOp::BitXor,
                BinOpKind::Shl => BinOp::Shl,
                BinOpKind::Shr => BinOp::Shr,
                BinOpKind::UShr => BinOp::UShr,
                _ => unreachable!(),
            };
            let x = self.lower_expr(env, a, None)?;
            let y = self.lower_expr(env, b, None)?;
            let x = self.box_dyn(x, &ta)?;
            let y = self.box_dyn(y, &tb)?;
            return Ok(self.emit(
                Op::DynArith {
                    op: bop,
                    a: x,
                    b: y,
                },
                true,
            ));
        }
        if op == BinOpKind::Add && (ta == Ty::Str || tb == Ty::Str) {
            if ta != Ty::Str || tb != Ty::Str {
                return Err("string + non-string unsupported in M1 subset".into());
            }
            let x = self.lower_expr(env, a, Some(&Ty::Str))?;
            let y = self.lower_expr(env, b, Some(&Ty::Str))?;
            return Ok(self.emit(Op::StrConcat(x, y), true));
        }
        // Representation-class check (Batch ES): mixing LIR classes
        // (e.g. f64 with i64) produces verifier-invalid code. The
        // sealed subset has no coercions, so require matching classes,
        // and numbers for arithmetic/relational ops.
        let concrete = |t: &Ty| !matches!(t, Ty::Any | Ty::Union(_));
        if ta != tb && concrete(&ta) && concrete(&tb) {
            return Err(format!(
                "mixed-type operands ({ta:?} vs {tb:?}) unsupported in sealed tier"
            ));
        }
        let numish = |t: &Ty| matches!(t, Ty::Num | Ty::Any) || numeric_void_union(t);
        if matches!(
            op,
            BinOpKind::Add
                | BinOpKind::Sub
                | BinOpKind::Mul
                | BinOpKind::Div
                | BinOpKind::Rem
                | BinOpKind::Pow
                | BinOpKind::Lt
                | BinOpKind::Le
                | BinOpKind::Gt
                | BinOpKind::Ge
        ) && !(numish(&ta) && numish(&tb))
        {
            return Err(format!(
                "arithmetic/relational on non-number operands ({ta:?}, {tb:?}) unsupported in sealed tier"
            ));
        }
        let x = self.lower_expr(env, a, Some(&Ty::Num))?;
        let y = self.lower_expr(env, b, Some(&Ty::Num))?;
        let bop = match op {
            BinOpKind::Add => BinOp::Add,
            BinOpKind::Sub => BinOp::Sub,
            BinOpKind::Mul => BinOp::Mul,
            BinOpKind::Div => BinOp::Div,
            BinOpKind::Rem => BinOp::Rem,
            BinOpKind::Pow => BinOp::Pow,
            BinOpKind::BitOr => BinOp::BitOr,
            BinOpKind::BitAnd => BinOp::BitAnd,
            BinOpKind::BitXor => BinOp::BitXor,
            BinOpKind::Shl => BinOp::Shl,
            BinOpKind::Shr => BinOp::Shr,
            BinOpKind::UShr => BinOp::UShr,
            _ => unreachable!(),
        };
        let r = self.emit(Op::BinOp(bop, x, y), true);
        // PAH56: arithmetic can propagate a NaN payload; normalize it so
        // the reserved undefined marker stays unreachable as a number.
        Ok(match bop {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem | BinOp::Pow => {
                self.canon_nan(r)
            }
            _ => r,
        })
    }

    /// PAH56: materialize a Bool phi choosing `tv` when `cond` is true and
    /// `fv` otherwise (used by `===` on possibly-undefined numbers).
    fn select_val(&mut self, cond: u32, tv: u32, fv: u32, ty: Ty) -> u32 {
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        let then_end = self.cur;
        self.cur = else_b;
        let else_end = self.cur;
        let (join_b, ids) = self.new_block(vec![ty]);
        self.cur = then_end;
        self.branch_cur(join_b, vec![tv]);
        self.cur = else_end;
        self.branch_cur(join_b, vec![fv]);
        self.cur = join_b;
        ids[0]
    }

    fn joined_vars(&self, pre: &Env, a: &Env, b: &Env) -> Vec<String> {
        let mut out = Vec::new();
        for (n, (_, id0)) in pre {
            let ia = env_get(a, n).map(|(_, i)| i);
            let ib = env_get(b, n).map(|(_, i)| i);
            if (ia != ib || ia != Some(*id0) || ib != Some(*id0)) && !out.contains(n) {
                out.push(n.clone());
            }
        }
        out
    }

    /// Batch PAB4 (S1) + PAH3 (sealed sweep D1): materialize a
    /// non-Bool condition to a Bool SSA for CondBranch (a raw Num
    /// F64 verifier-dumps at brif on Clif and reads as always-true
    /// on RefVm/patch; Str needs a length test). Num uses
    /// double-Not (LIR Not on F64 is Eq||NaN falsiness); Str uses
    /// length; Obj/Arr are always truthy; Null/Void falsy;
    /// Any/Union Err cleanly. Used by ternary, if, and while/for
    /// (do-while desugars to while in syntax).
    fn materialize_cond(&mut self, env: &mut Env, cond: &Expr) -> Result<u32, String> {
        let pre = env.clone();
        match self.infer(&pre, cond) {
            Ty::Bool => self.lower_expr(env, cond, Some(&Ty::Bool)),
            Ty::Num => {
                let cv = self.lower_expr(env, cond, Some(&Ty::Num))?;
                let falsy = self.emit(Op::Not(cv), true);
                Ok(self.emit(Op::Not(falsy), true))
            }
            Ty::Str => {
                let cv = self.lower_expr(env, cond, Some(&Ty::Str))?;
                let len = self.emit(Op::ArrayLen(cv), true);
                let zero = self.emit(Op::ConstNum(0.0), true);
                Ok(self.emit(Op::Cmp(CmpOp::Ne, len, zero), true))
            }
            Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_) => {
                let _cv = self.lower_expr(env, cond, None)?;
                Ok(self.emit(Op::ConstBool(true), true))
            }
            Ty::Null | Ty::Void => {
                let _cv = self.lower_expr(env, cond, None)?;
                Ok(self.emit(Op::ConstBool(false), true))
            }
            t if numeric_void_union(&t) => {
                let cv = self.lower_expr(env, cond, None)?;
                let falsy = self.emit(Op::Not(cv), true);
                Ok(self.emit(Op::Not(falsy), true))
            }
            t if dynamic_truthy_ty(&t) => {
                let cv = self.lower_expr(env, cond, None)?;
                Ok(self.emit(Op::TruthyDyn(cv), true))
            }
            t => Err(format!("condition on {t:?} unsupported in sealed tier")),
        }
    }

    /// PAH52: `typeof` on a Str value is `"undefined"` when the value is
    /// the at() out-of-range sentinel and `"string"` otherwise. Branch on
    /// pointer identity so in-range strings keep the static fast answer.
    fn lower_typeof_str(&mut self, v: u32) -> Result<u32, String> {
        let und = self.emit(Op::ConstUndef, true);
        let cond = self.emit(Op::PtrEq(v, und), true);
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        let und_s = self.emit(Op::ConstStr("undefined".into()), true);
        let then_end = self.cur;
        self.cur = else_b;
        let str_s = self.emit(Op::ConstStr("string".into()), true);
        let else_end = self.cur;
        let (join_b, ids) = self.new_block(vec![Ty::Str]);
        self.cur = then_end;
        self.branch_cur(join_b, vec![und_s]);
        self.cur = else_end;
        self.branch_cur(join_b, vec![str_s]);
        self.cur = join_b;
        Ok(ids[0])
    }

    /// PAH55: remember that `id` may be the undefined-num sentinel.
    fn mark_undef(&mut self, id: u32) {
        self.undef_vals.insert(id);
    }

    /// PAH55: a join result is tainted when any incoming value is.
    fn note_join_undef(&mut self, dst: u32, srcs: &[u32]) {
        if srcs.iter().any(|s| self.undef_vals.contains(s)) {
            self.undef_vals.insert(dst);
        }
    }

    /// PAH56: `ConstNum(undef_marker())` in the current block (fresh SSA
    /// value so every use is defined where it is used).
    fn marker_const(&mut self) -> u32 {
        self.emit(Op::ConstNum(anagama_tir::undef_marker()), true)
    }

    /// PAH61: runtime `undefined` test for a slot-typed value (`Any` or a
    /// scalar union). Both the reserved NaN marker and the Ptr `undefined`
    /// sentinel count; `SameBits` reinterprets either representation, so
    /// no F64-vs-Ptr compare reaches the backend verifier.
    fn is_undef_value(&mut self, v: u32) -> u32 {
        let marker = self.marker_const();
        let is_marker = self.emit(Op::SameBits(v, marker), true);
        let undef = self.emit(Op::ConstUndef, true);
        let is_sentinel = self.emit(Op::SameBits(v, undef), true);
        let yes = self.emit(Op::ConstBool(true), true);
        self.select_val(is_marker, yes, is_sentinel, Ty::Bool)
    }

    /// PAH56: ternary over two numeric SSA values as an explicit phi.
    fn select_num(&mut self, cond: u32, a: u32, b: u32) -> u32 {
        let (join_b, ids) = self.new_block(vec![Ty::Num]);
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        self.branch_cur(join_b, vec![a]);
        self.cur = else_b;
        self.branch_cur(join_b, vec![b]);
        self.cur = join_b;
        ids[0]
    }

    /// PAH56: replace any numeric NaN payload with the canonical quiet NaN
    /// (non-NaN values are returned byte-identically, and non-F64 words
    /// pass through untouched).
    fn norm_nan(&mut self, v: u32) -> u32 {
        self.emit(Op::CanonNan(v), true)
    }

    /// PAH56: encode a value that may be the codePointAt/return sentinel
    /// into the marker domain: `flag ? marker : normalize_nan(v)`. The
    /// result is safe to store in a bare F64 slot or to join: undefined is
    /// exactly the marker, every other NaN is canonical.
    fn encode_undef_num(&mut self, v: u32) -> u32 {
        let flag = self.is_undef_num_flag(v);
        let marker = self.marker_const();
        let norm = self.norm_nan(v);
        self.select_num(flag, marker, norm)
    }

    /// PAH56: encode a value before storing it in a bare F64 field/element
    /// slot. Tainted values store the marker when their flag is set;
    /// every other NaN payload is canonicalized so the marker stays unique.
    fn slot_encode(&mut self, v: u32) -> u32 {
        let norm = self.norm_nan(v);
        match self.undef_flag(v) {
            Some(flag) => {
                let marker = self.marker_const();
                self.select_num(flag, marker, norm)
            }
            None => norm,
        }
    }

    /// PAH62: box a concrete value into the NaN-tagged dynamic slot
    /// representation. Values already in a dynamic representation pass
    /// through unchanged; T0-only kinds are passed through for the T0
    /// interpreter and rejected by their own sealed-tier ops.
    fn box_dyn(&mut self, v: u32, from: &Ty) -> Result<u32, String> {
        let boxed =
            |this: &mut Self, kind: u8, v: u32| this.emit(Op::BoxDyn { kind, value: v }, true);
        match from {
            Ty::Any => Ok(v),
            Ty::Num => Ok(self.slot_encode(v)),
            Ty::Str => Ok(boxed(self, anagama_tir::DYN_KIND_STR, v)),
            Ty::Arr(_) => Ok(boxed(self, anagama_tir::DYN_KIND_ARR, v)),
            Ty::Obj(_) => Ok(boxed(self, anagama_tir::DYN_KIND_OBJ, v)),
            Ty::Bool => Ok(boxed(self, anagama_tir::DYN_KIND_BOOL, v)),
            Ty::Null => Ok(boxed(self, anagama_tir::DYN_KIND_NULL, v)),
            Ty::Void => Ok(boxed(self, anagama_tir::DYN_KIND_UNDEF, v)),
            Ty::Union(ms) => {
                if is_tagged_dyn(from) || numeric_void_union(from) {
                    Ok(v)
                } else if union_all(ms, |m| matches!(m, Ty::Num)) {
                    Ok(self.slot_encode(v))
                } else if union_all(ms, |m| matches!(m, Ty::Str)) {
                    Ok(boxed(self, anagama_tir::DYN_KIND_STR, v))
                } else if union_all(ms, |m| matches!(m, Ty::Bool)) {
                    Ok(boxed(self, anagama_tir::DYN_KIND_BOOL, v))
                } else if union_all(ms, |m| matches!(m, Ty::Void)) {
                    Ok(boxed(self, anagama_tir::DYN_KIND_UNDEF, v))
                } else if ms
                    .iter()
                    .any(|m| matches!(m, Ty::Any | Ty::Fn(_) | Ty::Map | Ty::Set | Ty::Iter(_)))
                {
                    // A union carrying `any` or a T0-only kind keeps the
                    // T0 dynamic value; the sealed LIR tier rejects the
                    // explicit T0-only box kind.
                    Ok(boxed(self, anagama_tir::DYN_KIND_ANY, v))
                } else {
                    Err(format!(
                        "value of type {from:?} cannot flow into a dynamic slot in sealed tier"
                    ))
                }
            }
            // T0-only values (functions, collections) keep T0's dynamic
            // behaviour; the sealed LIR tier rejects the explicit T0-only
            // box kind.
            Ty::Fn(_) | Ty::Map | Ty::Set | Ty::Iter(_) => {
                Ok(boxed(self, anagama_tir::DYN_KIND_ANY, v))
            }
        }
    }

    /// Box `v` only when the destination slot uses the tagged dynamic
    /// representation.
    fn coerce_dyn(&mut self, v: u32, from: &Ty, to: &Ty) -> Result<u32, String> {
        if is_tagged_dyn(to) {
            self.box_dyn(v, from)
        } else {
            Ok(v)
        }
    }

    /// PAH56: the runtime flag for the undefined marker carried in a
    /// tainted value. All tainted values are stored/joined in the encoded
    /// domain (undefined is exactly `undef_marker()`), so exact bit
    /// equality is the flag. Returns None for untainted values, keeping
    /// in-range numbers on the fast path.
    fn undef_flag(&mut self, id: u32) -> Option<u32> {
        if !self.undef_vals.contains(&id) {
            return None;
        }
        let m = self.marker_const();
        Some(self.emit(Op::SameBits(id, m), true))
    }

    /// PAH55: JS display text for a possibly-undefined number (shared by
    /// console.log, String() and template substitution).
    fn undef_num_to_str(&mut self, v: u32, flag: u32) -> u32 {
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond: flag,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        let und_s = self.emit(Op::ConstStr("undefined".into()), true);
        let then_end = self.cur;
        self.cur = else_b;
        let num_s = self.emit(Op::NumToStr(v), true);
        let else_end = self.cur;
        let (join_b, ids) = self.new_block(vec![Ty::Str]);
        self.cur = then_end;
        self.branch_cur(join_b, vec![und_s]);
        self.cur = else_end;
        self.branch_cur(join_b, vec![num_s]);
        self.cur = join_b;
        ids[0]
    }

    /// PAH61: null test for an `any`/dynamic slot. Dynamic null is a tagged
    /// word, so compare it through the dynamic equality op rather than the
    /// raw pointer representation used by statically typed nulls.
    fn is_null_value(&mut self, v: u32) -> u32 {
        let null = self.emit(Op::ConstNull, true);
        let dyn_null = self.emit(
            Op::BoxDyn {
                kind: anagama_tir::DYN_KIND_NULL,
                value: null,
            },
            true,
        );
        self.emit(Op::EqDyn(v, dyn_null), true)
    }

    /// PAH61: print one `console.log` argument. A tainted Num uses the
    /// marker flag; `Any`/union slots test the marker and the Ptr
    /// sentinel at run time so non-numeric pointers stay on the dynamic
    /// display path.
    fn emit_print_val(&mut self, v: u32, ty: &Ty, newline: bool) -> Result<(), String> {
        if let Some(flag) = self.undef_flag(v) {
            let s = self.undef_num_to_str(v, flag);
            self.emit(Op::Print { value: s, newline }, false);
            return Ok(());
        }
        if matches!(ty, Ty::Any | Ty::Union(_)) {
            let is_null = self.is_null_value(v);
            let (null_b, _) = self.new_block(vec![]);
            let (not_null_b, _) = self.new_block(vec![]);
            let (join_b, _) = self.new_block(vec![]);
            self.set_term(Terminator::CondBranch {
                cond: is_null,
                then: BranchTarget {
                    block: null_b,
                    args: vec![],
                },
                els: BranchTarget {
                    block: not_null_b,
                    args: vec![],
                },
            });
            self.cur = null_b;
            let null_s = self.emit(Op::ConstStr("null".into()), true);
            self.emit(
                Op::Print {
                    value: null_s,
                    newline,
                },
                false,
            );
            let null_end = self.cur;
            self.cur = not_null_b;
            let flag = self.is_undef_value(v);
            let (then_b, _) = self.new_block(vec![]);
            let (else_b, _) = self.new_block(vec![]);
            self.set_term(Terminator::CondBranch {
                cond: flag,
                then: BranchTarget {
                    block: then_b,
                    args: vec![],
                },
                els: BranchTarget {
                    block: else_b,
                    args: vec![],
                },
            });
            self.cur = then_b;
            let und = self.emit(Op::ConstStr("undefined".into()), true);
            self.emit(
                Op::Print {
                    value: und,
                    newline,
                },
                false,
            );
            let then_end = self.cur;
            self.cur = else_b;
            self.emit(Op::Print { value: v, newline }, false);
            let else_end = self.cur;
            self.cur = then_end;
            self.branch_cur(join_b, vec![]);
            self.cur = else_end;
            self.branch_cur(join_b, vec![]);
            self.cur = null_end;
            self.branch_cur(join_b, vec![]);
            self.cur = join_b;
            return Ok(());
        }
        self.emit(Op::Print { value: v, newline }, false);
        Ok(())
    }

    /// PAH61: `String(x)` display for an `any` value. The marker/sentinel
    /// renders as "undefined"; other values keep the existing display
    /// concat (so a runtime string still stringifies).
    fn str_display_any(&mut self, v: u32) -> u32 {
        let empty = self.emit(Op::ConstStr(String::new()), true);
        let non = self.emit(Op::StrConcat(v, empty), true);
        let flag = self.is_undef_value(v);
        let und = self.emit(Op::ConstStr("undefined".into()), true);
        self.select_val(flag, und, non, Ty::Str)
    }

    /// PAH56: runtime flag for the codePointAt undefined result. T0 keeps
    /// the real Void sentinel, the compiled tiers carry the reserved
    /// quiet-NaN payload; `UndefNumFlag` accepts both and rejects every
    /// other NaN (real NaNs are canonicalized by `CanonNan`).
    fn is_undef_num_flag(&mut self, v: u32) -> u32 {
        self.emit(Op::UndefNumFlag(v), true)
    }

    /// PAH56: NaN-normalize a numeric result so the reserved undefined
    /// payload cannot survive arithmetic or conversions.
    fn canon_nan(&mut self, v: u32) -> u32 {
        self.emit(Op::CanonNan(v), true)
    }

    /// PAH54/55: `typeof` on a Num that may be the codePointAt undefined
    /// sentinel. Branch on the already-materialized runtime flag instead of
    /// the static Num.
    fn lower_typeof_maybe_undef_num(&mut self, cond: u32) -> Result<u32, String> {
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        let und_s = self.emit(Op::ConstStr("undefined".into()), true);
        let then_end = self.cur;
        self.cur = else_b;
        let num_s = self.emit(Op::ConstStr("number".into()), true);
        let else_end = self.cur;
        let (join_b, ids) = self.new_block(vec![Ty::Str]);
        self.cur = then_end;
        self.branch_cur(join_b, vec![und_s]);
        self.cur = else_end;
        self.branch_cur(join_b, vec![num_s]);
        self.cur = join_b;
        Ok(ids[0])
    }

    fn lower_ternary(
        &mut self,
        env: &mut Env,
        c: &Expr,
        t: &Expr,
        f: &Expr,
        expected: Option<&Ty>,
    ) -> Result<u32, String> {
        let pre = env.clone();
        let cond = self.materialize_cond(env, c)?;
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        let mut env_t = pre.clone();
        let rt = self.infer(&pre, t);
        let rf = self.infer(&pre, f);
        // Untagged ternary join: param typed as one branch while the
        // other branch stores a different representation (e.g.
        // `0 && true`: f64 into an i64 join slot). RefVm would accept
        // the bits silently; Clif's verifier catches it. Explicit Err
        // for all differing branch types (Batch EL) — null/undefined
        // optional patterns included until a tagged join exists.
        // Null joins with Obj/Arr were probed NO-GO (Batch EM):
        // union values type as F64 in LIR while Obj/Null branches are
        // Ptr/i64, so the join produces verifier-invalid LIR; typing
        // the join as the non-null branch made `q === null` fold false
        // and `q.x` deref null (segfault). A tagged union is needed.
        // A branch typed as a union that already contains the other
        // branch (e.g. an optional parameter's `number | undefined`
        // against `number` after an undefined check) joins to that union
        // without runtime boxing.
        let subset_union = |a: &Ty, b: &Ty| match a {
            Ty::Union(ms) => ms.contains(b),
            _ => false,
        };
        let union_join = rt != rf && (subset_union(&rt, &rf) || subset_union(&rf, &rt));
        let dyn_join = rt != rf
            && !union_join
            && (expected.map(dynamic_join_ty).unwrap_or(false) || rt == Ty::Any || rf == Ty::Any);
        if rt != rf && !dyn_join && !union_join {
            return Err(format!(
                "ternary branches have different types ({rt:?} vs {rf:?}) (no runtime tags)"
            ));
        }
        let any_ty = Ty::Any;
        let branch_expected = if dyn_join {
            expected.or(Some(&any_ty))
        } else if union_join && expected.is_none() {
            None
        } else {
            expected
        };
        let mut vt = self.lower_expr(&mut env_t, t, branch_expected)?;
        if dyn_join {
            vt = self.box_dyn(vt, &rt)?;
        }
        let then_end = self.cur;
        self.cur = else_b;
        let mut env_f = pre.clone();
        let mut vf = self.lower_expr(&mut env_f, f, branch_expected)?;
        if dyn_join {
            vf = self.box_dyn(vf, &rf)?;
        }
        let else_end = self.cur;
        let jvars = self.joined_vars(&pre, &env_t, &env_f);
        let result_ty = if dyn_join {
            expected.cloned().unwrap_or(Ty::Any)
        } else if union_join {
            if matches!(rt, Ty::Union(_)) {
                rt.clone()
            } else {
                rf.clone()
            }
        } else {
            expected.cloned().unwrap_or(rt)
        };
        let mut param_tys: Vec<Ty> = jvars.iter().map(|n| env_get(&pre, n).unwrap().0).collect();
        param_tys.push(result_ty.clone());
        let (join_b, param_ids) = self.new_block(param_tys);
        // patch then-end
        let saved = self.cur;
        self.cur = then_end;
        let mut args: Vec<u32> = jvars
            .iter()
            .map(|n| env_get(&env_t, n).unwrap().1)
            .collect();
        args.push(vt);
        self.branch_cur(join_b, args);
        self.cur = else_end;
        let mut args: Vec<u32> = jvars
            .iter()
            .map(|n| env_get(&env_f, n).unwrap().1)
            .collect();
        args.push(vf);
        self.branch_cur(join_b, args);
        self.cur = join_b;
        for (i, n) in jvars.iter().enumerate() {
            let tv = env_get(&env_t, n).unwrap().1;
            let fv = env_get(&env_f, n).unwrap().1;
            self.note_join_undef(param_ids[i], &[tv, fv]);
            env_set(env, n, env_get(&pre, n).unwrap().0, param_ids[i]);
        }
        let _ = saved;
        let result = *param_ids.last().unwrap();
        self.note_join_undef(result, &[vt, vf]);
        Ok(result)
    }

    /// Value-based twin of `materialize_cond`: turns an already-lowered
    /// SSA value into a Bool for CondBranch without re-evaluating it.
    fn materialize_cond_val(&mut self, val: u32, ty: &Ty) -> Result<u32, String> {
        match ty {
            Ty::Bool => Ok(val),
            Ty::Num => {
                let falsy = self.emit(Op::Not(val), true);
                Ok(self.emit(Op::Not(falsy), true))
            }
            Ty::Str => {
                let len = self.emit(Op::ArrayLen(val), true);
                let zero = self.emit(Op::ConstNum(0.0), true);
                Ok(self.emit(Op::Cmp(CmpOp::Ne, len, zero), true))
            }
            Ty::Obj(_) | Ty::Arr(_) | Ty::Fn(_) => Ok(self.emit(Op::ConstBool(true), true)),
            Ty::Null | Ty::Void => Ok(self.emit(Op::ConstBool(false), true)),
            t if numeric_void_union(t) => {
                let falsy = self.emit(Op::Not(val), true);
                Ok(self.emit(Op::Not(falsy), true))
            }
            t if dynamic_truthy_ty(t) => Ok(self.emit(Op::TruthyDyn(val), true)),
            t => Err(format!(
                "logical operand of {t:?} unsupported in sealed tier"
            )),
        }
    }

    /// `&&`/`||` in the sealed tier: lower the left operand ONCE, branch
    /// on its truthiness, and join the kept left value with the right
    /// value as a block parameter. Differing operand types Err like the
    /// ternary join (no runtime tags).
    fn lower_logical(
        &mut self,
        env: &mut Env,
        and: bool,
        left: &Expr,
        right: &Expr,
        expected: Option<&Ty>,
    ) -> Result<u32, String> {
        let pre = env.clone();
        let lt = self.infer(&pre, left);
        let lv = self.lower_expr(env, left, None)?; // evaluated ONCE
        let cond = self.materialize_cond_val(lv, &lt)?;
        let rt = self.infer(&pre, right);
        let dyn_join = lt != rt
            && (expected.map(dynamic_join_ty).unwrap_or(false) || lt == Ty::Any || rt == Ty::Any);
        if lt != rt && !dyn_join {
            return Err(format!(
                "logical operands have different types ({lt:?} vs {rt:?}) (no runtime tags)"
            ));
        }
        let any_ty = Ty::Any;
        let branch_expected = if dyn_join {
            expected.or(Some(&any_ty))
        } else {
            expected
        };
        let lv_join = if dyn_join { self.box_dyn(lv, &lt)? } else { lv };
        let (rhs_b, _) = self.new_block(vec![]);
        let (short_b, _) = self.new_block(vec![]);
        let (then_b, else_b) = if and {
            (rhs_b, short_b)
        } else {
            (short_b, rhs_b)
        };
        self.set_term(Terminator::CondBranch {
            cond,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = rhs_b;
        let mut env_r = pre.clone();
        let mut rv = self.lower_expr(&mut env_r, right, branch_expected)?;
        if dyn_join {
            rv = self.box_dyn(rv, &rt)?;
        }
        let rhs_end = self.cur;
        self.cur = short_b;
        let env_s = pre.clone();
        let short_end = self.cur;
        let jvars = self.joined_vars(&pre, &env_r, &env_s);
        let result_ty = if dyn_join {
            expected.cloned().unwrap_or(Ty::Any)
        } else {
            expected.cloned().unwrap_or(lt)
        };
        let mut param_tys: Vec<Ty> = jvars.iter().map(|n| env_get(&pre, n).unwrap().0).collect();
        param_tys.push(result_ty.clone());
        let (join_b, param_ids) = self.new_block(param_tys);
        self.cur = rhs_end;
        let mut args: Vec<u32> = jvars
            .iter()
            .map(|n| env_get(&env_r, n).unwrap().1)
            .collect();
        args.push(rv);
        self.branch_cur(join_b, args);
        self.cur = short_end;
        let mut args: Vec<u32> = jvars
            .iter()
            .map(|n| env_get(&env_s, n).unwrap().1)
            .collect();
        args.push(lv_join); // kept operand, same SSA value
        self.branch_cur(join_b, args);
        self.cur = join_b;
        for (i, n) in jvars.iter().enumerate() {
            let rv2 = env_get(&env_r, n).unwrap().1;
            let sv = env_get(&env_s, n).unwrap().1;
            self.note_join_undef(param_ids[i], &[rv2, sv]);
            env_set(env, n, env_get(&pre, n).unwrap().0, param_ids[i]);
        }
        let result = *param_ids.last().unwrap();
        self.note_join_undef(result, &[rv, lv_join]);
        Ok(result)
    }

    /// T0-only `new Map(init)`. An array-literal initializer is folded to
    /// MapSet steps (its `[key, value]` pairs are heterogeneous arrays the
    /// sealed literal rule would reject); any other expression is consumed
    /// by the runtime `MapNew`.
    fn lower_new_map(&mut self, env: &mut Env, args: &[Expr]) -> Result<u32, String> {
        if args.len() > 1 {
            return Err("Map constructor expects at most 1 arg in sealed tier".into());
        }
        match args.first() {
            Some(Expr::ArrayLit(pairs)) => {
                let map = self.emit(Op::MapNew { init: None }, true);
                for p in pairs {
                    let Expr::ArrayLit(kv) = p else {
                        return Err(
                            "new Map array initializer elements must be [key, value] literals in sealed tier"
                                .into(),
                        );
                    };
                    if kv.len() != 2 {
                        return Err(
                            "new Map entry must have exactly 2 elements in sealed tier".into()
                        );
                    }
                    let key = self.lower_expr(env, &kv[0], None)?;
                    let val = self.lower_expr(env, &kv[1], None)?;
                    self.emit(Op::MapSet { map, key, val }, false);
                }
                Ok(map)
            }
            Some(a) => {
                let init = self.lower_expr(env, a, None)?;
                Ok(self.emit(Op::MapNew { init: Some(init) }, true))
            }
            None => Ok(self.emit(Op::MapNew { init: None }, true)),
        }
    }

    /// T0-only `new Set(init)`; the array-literal case folds to SetAdd.
    fn lower_new_set(&mut self, env: &mut Env, args: &[Expr]) -> Result<u32, String> {
        if args.len() > 1 {
            return Err("Set constructor expects at most 1 arg in sealed tier".into());
        }
        match args.first() {
            Some(Expr::ArrayLit(items)) => {
                let set = self.emit(Op::SetNew { init: None }, true);
                for item in items {
                    let val = self.lower_expr(env, item, None)?;
                    self.emit(Op::SetAdd { set, val }, false);
                }
                Ok(set)
            }
            Some(a) => {
                let init = self.lower_expr(env, a, None)?;
                Ok(self.emit(Op::SetNew { init: Some(init) }, true))
            }
            None => Ok(self.emit(Op::SetNew { init: None }, true)),
        }
    }

    /// T0-only `new WeakMap(init)`: like Map but without size/iteration.
    fn lower_new_weakmap(&mut self, env: &mut Env, args: &[Expr]) -> Result<u32, String> {
        if args.len() > 1 {
            return Err("WeakMap constructor expects at most 1 arg in sealed tier".into());
        }
        match args.first() {
            Some(Expr::ArrayLit(pairs)) => {
                let map = self.emit(Op::WeakMapNew { init: None }, true);
                for p in pairs {
                    let Expr::ArrayLit(kv) = p else {
                        return Err(
                            "new WeakMap array initializer elements must be [key, value] literals in sealed tier"
                                .into(),
                        );
                    };
                    if kv.len() != 2 {
                        return Err(
                            "new WeakMap entry must have exactly 2 elements in sealed tier".into(),
                        );
                    }
                    let key = self.lower_expr(env, &kv[0], None)?;
                    let val = self.lower_expr(env, &kv[1], None)?;
                    self.emit(Op::MapSet { map, key, val }, false);
                }
                Ok(map)
            }
            Some(a) => {
                let init = self.lower_expr(env, a, None)?;
                Ok(self.emit(Op::WeakMapNew { init: Some(init) }, true))
            }
            None => Ok(self.emit(Op::WeakMapNew { init: None }, true)),
        }
    }

    /// T0-only `new WeakSet(init)`.
    fn lower_new_weakset(&mut self, env: &mut Env, args: &[Expr]) -> Result<u32, String> {
        if args.len() > 1 {
            return Err("WeakSet constructor expects at most 1 arg in sealed tier".into());
        }
        match args.first() {
            Some(Expr::ArrayLit(items)) => {
                let set = self.emit(Op::WeakSetNew { init: None }, true);
                for item in items {
                    let val = self.lower_expr(env, item, None)?;
                    self.emit(Op::SetAdd { set, val }, false);
                }
                Ok(set)
            }
            Some(a) => {
                let init = self.lower_expr(env, a, None)?;
                Ok(self.emit(Op::WeakSetNew { init: Some(init) }, true))
            }
            None => Ok(self.emit(Op::WeakSetNew { init: None }, true)),
        }
    }

    /// T0-only Map/Set prototype subset: size is a member read, the rest
    /// are calls dispatched here after the receiver type is known.
    fn lower_collection_method(
        &mut self,
        env: &mut Env,
        obj: &Expr,
        m: &str,
        args: &[Expr],
    ) -> Result<u32, String> {
        let ty = self.infer(env, obj);
        let recv = self.lower_expr(env, obj, None)?;
        let arity = |args: &[Expr], n: usize, name: &str| -> Result<(), String> {
            if args.len() != n {
                return Err(format!("{name} expects {n} arg(s) in sealed tier"));
            }
            Ok(())
        };
        match ty {
            Ty::Map => match m {
                "get" => {
                    arity(args, 1, "Map.get")?;
                    let key = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(Op::MapGet { map: recv, key }, true))
                }
                "set" => {
                    arity(args, 2, "Map.set")?;
                    let key = self.lower_expr(env, &args[0], None)?;
                    let val = self.lower_expr(env, &args[1], None)?;
                    Ok(self.emit(
                        Op::MapSet {
                            map: recv,
                            key,
                            val,
                        },
                        true,
                    ))
                }
                "has" => {
                    arity(args, 1, "Map.has")?;
                    let key = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(Op::MapHas { map: recv, key }, true))
                }
                "delete" => {
                    arity(args, 1, "Map.delete")?;
                    let key = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(Op::MapDelete { map: recv, key }, true))
                }
                "keys" | "values" | "entries" => {
                    arity(args, 0, "Map iterator method")?;
                    let mode = match m {
                        "keys" => anagama_tir::COLL_ITER_KEYS,
                        "values" => anagama_tir::COLL_ITER_VALUES,
                        _ => anagama_tir::COLL_ITER_ENTRIES,
                    };
                    Ok(self.emit(Op::CollIter { coll: recv, mode }, true))
                }
                "clear" => {
                    arity(args, 0, "Map.clear")?;
                    Ok(self.emit(
                        Op::CollMethodDyn {
                            coll: recv,
                            method: "clear".into(),
                            args: Vec::new(),
                        },
                        true,
                    ))
                }
                "forEach" => {
                    arity(args, 1, "Map.forEach")?;
                    let cb = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(
                        Op::CollMethodDyn {
                            coll: recv,
                            method: "forEach".into(),
                            args: vec![cb],
                        },
                        true,
                    ))
                }
                _ => Err(format!("Map.{m} unsupported in sealed tier (T0 subset)")),
            },
            Ty::Set => match m {
                "add" => {
                    arity(args, 1, "Set.add")?;
                    let val = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(Op::SetAdd { set: recv, val }, true))
                }
                "has" => {
                    arity(args, 1, "Set.has")?;
                    let val = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(Op::SetHas { set: recv, val }, true))
                }
                "delete" => {
                    arity(args, 1, "Set.delete")?;
                    let val = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(Op::SetDelete { set: recv, val }, true))
                }
                "keys" | "values" | "entries" => {
                    arity(args, 0, "Set iterator method")?;
                    let mode = match m {
                        "entries" => anagama_tir::COLL_ITER_ENTRIES,
                        _ => anagama_tir::COLL_ITER_VALUES,
                    };
                    Ok(self.emit(Op::CollIter { coll: recv, mode }, true))
                }
                "clear" => {
                    arity(args, 0, "Set.clear")?;
                    Ok(self.emit(
                        Op::CollMethodDyn {
                            coll: recv,
                            method: "clear".into(),
                            args: Vec::new(),
                        },
                        true,
                    ))
                }
                "forEach" => {
                    arity(args, 1, "Set.forEach")?;
                    let cb = self.lower_expr(env, &args[0], None)?;
                    Ok(self.emit(
                        Op::CollMethodDyn {
                            coll: recv,
                            method: "forEach".into(),
                            args: vec![cb],
                        },
                        true,
                    ))
                }
                _ => Err(format!("Set.{m} unsupported in sealed tier (T0 subset)")),
            },
            _ => Err(format!("collection method .{m} on non-collection")),
        }
    }

    /// T0 `Function.prototype.call` / `apply` / `bind` on a function
    /// value or method. The receiver is the function value itself; the
    /// first call argument supplies `this` (undefined when omitted).
    fn lower_fn_protocol_call(
        &mut self,
        env: &mut Env,
        recv: &Expr,
        method: &str,
        args: &[Expr],
    ) -> Result<u32, String> {
        let f = self.lower_expr(env, recv, None)?;
        if method == "call" {
            let this = match args.first() {
                Some(a) => Some(self.lower_expr(env, a, None)?),
                None => None,
            };
            let mut vals = Vec::new();
            for a in args.iter().skip(1) {
                vals.push(self.lower_expr(env, a, None)?);
            }
            return Ok(self.emit(
                Op::CallValue {
                    func: f,
                    args: vals,
                    this,
                },
                true,
            ));
        }
        if method == "apply" {
            if args.len() > 2 {
                return Err("Function.apply expects 0..=2 args in sealed tier".into());
            }
            let this = match args.first() {
                Some(a) => Some(self.lower_expr(env, a, None)?),
                None => None,
            };
            let array = match args.get(1) {
                None => None,
                Some(a) => match self.infer(env, a) {
                    Ty::Null | Ty::Void => {
                        let _ = self.lower_expr(env, a, None)?;
                        None
                    }
                    Ty::Arr(_) | Ty::Any => Some(self.lower_expr(env, a, None)?),
                    other => {
                        return Err(format!(
                            "Function.apply argument list must be an array in sealed tier, got {other:?}"
                        ));
                    }
                },
            };
            return Ok(self.emit(
                Op::CallValueApply {
                    func: f,
                    array,
                    this,
                },
                true,
            ));
        }
        let this = match args.first() {
            Some(a) => Some(self.lower_expr(env, a, None)?),
            None => None,
        };
        let mut vals = Vec::new();
        for a in args.iter().skip(1) {
            vals.push(self.lower_expr(env, a, None)?);
        }
        Ok(self.emit(
            Op::BindFn {
                func: f,
                args: vals,
                this,
            },
            true,
        ))
    }

    fn lower_call(&mut self, env: &mut Env, callee: &Expr, args: &[Expr]) -> Result<u32, String> {
        let call_loc = self.note_call_site(callee);
        // Error.captureStackTrace(target[, ctor]) (T0): the target must be
        // a static object shape carrying a `stack` field.
        if let Expr::Member(obj, m) = callee
            && m == "captureStackTrace"
            && matches!(&**obj, Expr::Ident(n) if n == "Error")
            && env_get(env, "Error").is_none()
        {
            let Some(target) = args.first() else {
                return Err("Error.captureStackTrace expects a target object".into());
            };
            if args.len() > 2 {
                return Err("Error.captureStackTrace expects 1 or 2 args".into());
            }
            let Ty::Obj(sid) = self.infer(env, target) else {
                return Err(
                    "Error.captureStackTrace target must be a static object with a stack field"
                        .into(),
                );
            };
            let off = self
                .sb
                .shape(sid)
                .offset("stack")
                .ok_or("Error.captureStackTrace target has no stack field")?
                as u32;
            let tv = self.lower_expr(env, target, None)?;
            let ctor = match args.get(1) {
                Some(c) => Some(self.lower_expr(env, c, None)?),
                None => None,
            };
            return Ok(self.emit_with_loc(
                call_loc,
                Op::CaptureStackTrace {
                    target: tv,
                    shape: sid,
                    offset: off,
                    ctor,
                },
                true,
            ));
        }
        // PAH52: T0-native iterator ops (emitted by the
        // ForOfLowering::NativeProtocol desugar). A user binding of the
        // same name takes precedence and lowers as an ordinary call.
        if let Expr::Ident(name) = callee
            && env_get(env, name).is_none()
            && !self.sigs.contains_key(name)
            && matches!(
                name.as_str(),
                "__t0_iter_init" | "__t0_iter_step" | "__t0_iter_value" | "__t0_iter_close"
            )
        {
            let arg = match args {
                [a] => a,
                _ => return Err(format!("{name} expects 1 arg")),
            };
            let v = self.lower_expr(env, arg, None)?;
            return Ok(self.emit(
                match name.as_str() {
                    "__t0_iter_init" => Op::IterInit { coll: v },
                    "__t0_iter_step" => Op::IterStep { iter: v },
                    "__t0_iter_value" => Op::IterValue { iter: v },
                    _ => Op::IterClose { iter: v },
                },
                true,
            ));
        }
        // PAH60: dynamic array spread helper from the syntax desugar.
        // The runtime materializes the value's default iteration items.
        if let Expr::Ident(name) = callee
            && name == "__anagama_iter_array__"
            && env_get(env, name).is_none()
            && !self.sigs.contains_key(name)
        {
            let [a] = args else {
                return Err("__anagama_iter_array__ expects 1 arg".into());
            };
            let v = self.lower_expr(env, a, None)?;
            return Ok(self.emit(Op::IterToArray(v), true));
        }
        // console.log(...)
        if let Expr::Member(obj, m) = callee {
            // T0 Function.prototype surface: `.call`/`.apply`/`.bind` on a
            // function value or method (an `any` slot may hold one).
            if matches!(m.as_str(), "call" | "apply" | "bind")
                && is_callable_ty(&self.infer(env, obj))
            {
                return self.lower_fn_protocol_call(env, obj, m, args);
            }
            if matches!(self.infer(env, obj), Ty::Map | Ty::Set) {
                return self.lower_collection_method(env, obj, m, args);
            }
            if m == "log" && matches!(&**obj, Expr::Ident(n) if n == "console") {
                let n = args.len();
                if n == 0 {
                    // Node prints an empty line for console.log().
                    let empty = self.emit(Op::ConstStr(String::new()), true);
                    self.emit(
                        Op::Print {
                            value: empty,
                            newline: true,
                        },
                        false,
                    );
                }
                for (i, a) in args.iter().enumerate() {
                    // PAH54/55: codePointAt OOB prints undefined on every
                    // tier; select the text before the print so in-range
                    // numbers keep PRINT_NUM's exact formatting. The tag is
                    // carried through locals/phi/returns (PAH55).
                    let ty = self.infer(env, a);
                    let v = self.lower_expr(env, a, None)?;
                    self.emit_print_val(v, &ty, i + 1 == n)?;
                }
                return Ok(self.emit(Op::ConstNum(0.0), true));
            }
            if m == "parse" && matches!(&**obj, Expr::Ident(n) if n == "JSON") {
                return Err("bare JSON.parse without schema cast unsupported; add `as T`".into());
            }
            if matches!(&**obj, Expr::Ident(n) if n == "Math")
                && let Some(kind) = anagama_std::IntrinsicKind::from_math_name(m)
            {
                // Batch OJ: variadic Min/Max/Hypot fold pairwise
                // over 2-arg intrinsics (0 args: min=+inf,
                // max=-inf, hypot=0; 1 arg hypot = abs).
                if matches!(
                    kind,
                    anagama_std::IntrinsicKind::Min
                        | anagama_std::IntrinsicKind::Max
                        | anagama_std::IntrinsicKind::Hypot
                ) {
                    let mut vals = Vec::new();
                    for a in args {
                        let t = self.infer(env, a);
                        if t != Ty::Num {
                            return Err(format!("Math.{m} expects number args, got {t:?}"));
                        }
                        vals.push(self.lower_expr(env, a, Some(&Ty::Num))?);
                    }
                    let r = match vals.len() {
                        0 => self.emit(
                            Op::ConstNum(match kind {
                                anagama_std::IntrinsicKind::Min => f64::INFINITY,
                                anagama_std::IntrinsicKind::Max => f64::NEG_INFINITY,
                                _ => 0.0,
                            }),
                            true,
                        ),
                        1 if kind == anagama_std::IntrinsicKind::Hypot => self.emit(
                            Op::Intrinsic {
                                kind: anagama_std::IntrinsicKind::Abs.code(),
                                args: vals,
                            },
                            true,
                        ),
                        _ => {
                            let mut acc = vals[0];
                            for v in vals.into_iter().skip(1) {
                                acc = self.emit(
                                    Op::Intrinsic {
                                        kind: kind.code(),
                                        args: vec![acc, v],
                                    },
                                    true,
                                );
                            }
                            acc
                        }
                    };
                    return Ok(self.canon_nan(r));
                }
                if args.len() != kind.arity() {
                    return Err(format!("Math.{} expects {} args", m, kind.arity()));
                }
                let mut vals = Vec::new();
                for a in args {
                    // No coercion in the sealed subset: a non-numeric
                    // arg would place i64/ptr bits in an f64 host-call
                    // slot (verifier-invalid LIR, Batch ES).
                    let t = self.infer(env, a);
                    if t != Ty::Num {
                        return Err(format!("Math.{m} expects number args, got {t:?}"));
                    }
                    vals.push(self.lower_expr(env, a, Some(&Ty::Num))?);
                }
                let r = self.emit(
                    Op::Intrinsic {
                        kind: kind.code(),
                        args: vals,
                    },
                    true,
                );
                return Ok(self.canon_nan(r));
            }
            if m == "is" && matches!(&**obj, Expr::Ident(n) if n == "Object") {
                if args.len() != 2 {
                    return Err("Object.is expects 2 args".into());
                }
                let ta = self.infer(env, &args[0]);
                let tb = self.infer(env, &args[1]);
                let concrete = |t: &Ty| !matches!(t, Ty::Any | Ty::Union(_));
                if matches!((&ta, &tb), (Ty::Num, Ty::Num)) {
                    let x = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                    let y = self.lower_expr(env, &args[1], Some(&Ty::Num))?;
                    return Ok(self.emit(Op::ObjectIsNum(x, y), true));
                }
                if matches!((&ta, &tb), (Ty::Str, Ty::Str)) {
                    let x = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                    let y = self.lower_expr(env, &args[1], Some(&Ty::Str))?;
                    return Ok(self.emit(Op::StrEq(x, y), true));
                }
                if matches!(
                    (&ta, &tb),
                    (Ty::Obj(_), Ty::Obj(_)) | (Ty::Arr(_), Ty::Arr(_)) | (Ty::Fn(_), Ty::Fn(_))
                ) {
                    let x = self.lower_expr(env, &args[0], None)?;
                    let y = self.lower_expr(env, &args[1], None)?;
                    return Ok(self.emit(Op::PtrEq(x, y), true));
                }
                if matches!((&ta, &tb), (Ty::Bool, Ty::Bool)) {
                    let x = self.lower_expr(env, &args[0], Some(&Ty::Bool))?;
                    let y = self.lower_expr(env, &args[1], Some(&Ty::Bool))?;
                    return Ok(self.emit(Op::Cmp(CmpOp::Eq, x, y), true));
                }
                // PAH54: Object.is(codePointAt, undefined) uses the runtime
                // OOB tag, like === above. PAH61: `Any` and scalar union
                // slots test the marker and the Ptr undefined sentinel at
                // run time.
                let maybe_f64 = |t: &Ty| matches!(t, Ty::Num | Ty::Any | Ty::Union(_));
                let a_cp = maybe_f64(&ta) && is_undefined_ident(&args[1]);
                let b_cp = maybe_f64(&tb) && is_undefined_ident(&args[0]);
                if a_cp || b_cp {
                    let e = if a_cp { &args[0] } else { &args[1] };
                    if self.infer(env, e) == Ty::Num {
                        let v = self.lower_expr(env, e, Some(&Ty::Num))?;
                        return Ok(match self.undef_flag(v) {
                            Some(flag) => flag,
                            None => self.emit(Op::ConstBool(false), true),
                        });
                    }
                    let v = self.lower_expr(env, e, None)?;
                    return Ok(self.is_undef_value(v));
                }
                if concrete(&ta) && concrete(&tb) {
                    // Distinct concrete categories (incl. Null/Void
                    // crosses) are never SameValue.
                    let _ = self.lower_expr(env, &args[0], None)?;
                    let _ = self.lower_expr(env, &args[1], None)?;
                    if matches!((&ta, &tb), (Ty::Null, Ty::Null) | (Ty::Void, Ty::Void)) {
                        return Ok(self.emit(Op::ConstBool(true), true));
                    }
                    return Ok(self.emit(Op::ConstBool(false), true));
                }
                let dyn_repr = |t: &Ty| {
                    is_tagged_dyn(t)
                        || numeric_void_union(t)
                        || matches!(t, Ty::Union(ms) if union_all(ms, |m| matches!(m, Ty::Num | Ty::Str | Ty::Bool | Ty::Void)))
                };
                if dyn_repr(&ta) || dyn_repr(&tb) {
                    let x = self.lower_expr(env, &args[0], None)?;
                    let y = self.lower_expr(env, &args[1], None)?;
                    let x = self.box_dyn(x, &ta)?;
                    let y = self.box_dyn(y, &tb)?;
                    return Ok(self.emit(Op::SameValueDyn(x, y), true));
                }
                return Err("Object.is on union/any operands unsupported in sealed tier".into());
            }
            // Batch PAH48: Object integrity statics (T0 runtime
            // attribute side table; primitives follow the spec
            // query results at run time).
            if matches!(
                m.as_str(),
                "freeze" | "seal" | "preventExtensions" | "isFrozen" | "isSealed" | "isExtensible"
            ) && matches!(&**obj, Expr::Ident(n) if n == "Object")
            {
                if args.len() != 1 {
                    return Err(format!("Object.{m} expects 1 arg in sealed tier"));
                }
                let mode = match m.as_str() {
                    "freeze" => anagama_tir::OBJECT_INTEGRITY_FREEZE,
                    "isFrozen" => anagama_tir::OBJECT_INTEGRITY_IS_FROZEN,
                    "seal" => anagama_tir::OBJECT_INTEGRITY_SEAL,
                    "isSealed" => anagama_tir::OBJECT_INTEGRITY_IS_SEALED,
                    "preventExtensions" => anagama_tir::OBJECT_INTEGRITY_PREVENT_EXTENSIONS,
                    _ => anagama_tir::OBJECT_INTEGRITY_IS_EXTENSIBLE,
                };
                let v = self.lower_expr(env, &args[0], None)?;
                return Ok(self.emit(Op::ObjectIntegrity { mode, obj: v }, true));
            }
            // Batch PAH48: Object.defineProperties over a static
            // descriptor container; descriptors are interpreted at
            // run time by field name.
            if m == "defineProperties" && matches!(&**obj, Expr::Ident(n) if n == "Object") {
                if args.len() != 2 {
                    return Err("Object.defineProperties expects 2 args in sealed tier".into());
                }
                let Ty::Obj(sid) = self.infer(env, &args[1]) else {
                    return Err(
                        "Object.defineProperties descriptors must be an object with a static shape in sealed tier"
                            .into(),
                    );
                };
                let target = self.lower_expr(env, &args[0], None)?;
                let props = self.lower_expr(env, &args[1], None)?;
                return Ok(self.emit(
                    Op::ObjectDefineProperties {
                        target,
                        props,
                        shape: sid,
                    },
                    true,
                ));
            }
            // Batch PW: Object.keys/values/entries on a static
            // shape. Uniformity gates are load-bearing (sealed
            // ArrayLit/LIR ArrayNew type from element 0 only).
            if matches!(m.as_str(), "keys" | "values" | "entries")
                && matches!(&**obj, Expr::Ident(n) if n == "Object")
            {
                if args.len() != 1 {
                    return Err(format!("Object.{m} expects 1 arg in sealed tier"));
                }
                let mode = match m.as_str() {
                    "keys" => 0,
                    "values" => 1,
                    _ => 2,
                };
                let ot = self.infer(env, &args[0]);
                let Ty::Obj(sid) = ot.clone() else {
                    if matches!(
                        ot,
                        Ty::Any | Ty::Union(_) | Ty::Arr(_) | Ty::Map | Ty::Set | Ty::Str
                    ) || t0_dyn_operand_ty(&ot)
                        || is_tagged_dyn(&ot)
                    {
                        // Runtime enumeration over a dynamic receiver,
                        // including arrays/strings/collections and fields
                        // added through an `any` receiver.
                        let v = self.lower_expr(env, &args[0], None)?;
                        let v = self.box_dyn(v, &ot)?;
                        return Ok(self.emit(Op::ObjectKeysDyn { obj: v, mode }, true));
                    }
                    return Err(format!(
                        "Object.{m} on non-object/any/union operand unsupported in sealed tier (D0 only)"
                    ));
                };
                let fs = self.sb.shape(sid).fields.clone();
                match m.as_str() {
                    "values" if fs.len() > 1 && fs.iter().any(|(_, t)| *t != fs[0].1) => {
                        return Err(
                            "Object.values on mixed-kind fields unsupported in sealed tier".into(),
                        );
                    }
                    "entries" if fs.iter().any(|(_, t)| *t != Ty::Str) => {
                        return Err(
                            "Object.entries with non-string fields unsupported in sealed tier"
                                .into(),
                        );
                    }
                    _ => {}
                }
                let v = self.lower_expr(env, &args[0], None)?;
                return Ok(self.emit(
                    Op::ObjectKeys {
                        obj: v,
                        shape: sid,
                        mode,
                    },
                    true,
                ));
            }
            // Batch PU2: Array.isArray const-folds on the inferred
            // operand type (arg still lowers for effects). The
            // converter force-renames user `Array` bindings, so
            // Ident("Array") here is unambiguously the builtin.
            if m == "isArray" && matches!(&**obj, Expr::Ident(n) if n == "Array") {
                if args.len() != 1 {
                    return Err("Array.isArray expects 1 arg in sealed tier".into());
                }
                let t = self.infer(env, &args[0]);
                if matches!(t, Ty::Any | Ty::Union(_)) {
                    return Err(
                        "Array.isArray on any/union operand unsupported in sealed tier (D0 only)"
                            .into(),
                    );
                }
                let is_arr = matches!(t, Ty::Arr(_));
                let _ = self.lower_expr(env, &args[0], None)?;
                return Ok(self.emit(Op::ConstBool(is_arr), true));
            }
            // Batch OQ: Number.is* predicates (strict; the
            // sealed tier never coerces — Str/Bool args Err).
            if matches!(&**obj, Expr::Ident(n) if n == "Number")
                && let Some(pred) = anagama_tir::num_pred_code(m)
            {
                if args.len() != 1 {
                    return Err(format!("Number.{m} expects 1 arg"));
                }
                let t = self.infer(env, &args[0]);
                if t != Ty::Num {
                    return Err(format!(
                        "Number.{m} expects number args, got {t:?} (no coercion in sealed tier)"
                    ));
                }
                let v = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                return Ok(self.emit(Op::NumPred(v, pred), true));
            }
            // Batch OU: Number.parseInt/parseFloat.
            if matches!(&**obj, Expr::Ident(n) if n == "Number")
                && matches!(m.as_str(), "parseInt" | "parseFloat")
            {
                let mode = if m == "parseInt" { 2u8 } else { 1u8 };
                let max = if mode == 2 { 2 } else { 1 };
                if args.is_empty() || args.len() > max {
                    return Err(format!("Number.{m} bad arity"));
                }
                let st = self.infer(env, &args[0]);
                if st != Ty::Str {
                    return Err(format!("Number.{m} expects string args, got {st:?}"));
                }
                let src = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                let radix = if args.len() == 2 {
                    let rt = self.infer(env, &args[1]);
                    if rt != Ty::Num {
                        return Err(format!("Number.{m} expects number radix, got {rt:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                let r = self.emit(Op::ParseNum { mode, src, radix }, true);
                return Ok(self.canon_nan(r));
            }
            // Batch PQ: legacy sealed string transforms + slice.
            if matches!(m.as_str(), "trim" | "toUpperCase" | "toLowerCase")
                && self.infer(env, obj) == Ty::Str
            {
                if !args.is_empty() {
                    return Err(format!("String.{m} expects 0 args in sealed tier"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                return Ok(self.emit(
                    match m.as_str() {
                        "trim" => Op::StrTrim(rv),
                        "toUpperCase" => Op::StrUpper(rv),
                        _ => Op::StrLower(rv),
                    },
                    true,
                ));
            }
            if m == "slice" && self.infer(env, obj) == Ty::Str {
                if args.is_empty() || args.len() > 2 {
                    return Err("String.slice expects 1..=2 args in sealed tier".into());
                }
                let st = self.infer(env, &args[0]);
                if st != Ty::Num {
                    return Err(format!("String.slice expects number start, got {st:?}"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let sv = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                let ev = if args.len() == 2 {
                    let et = self.infer(env, &args[1]);
                    if et != Ty::Num {
                        return Err(format!("String.slice expects number end, got {et:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                return Ok(self.emit(
                    Op::StrSliceT {
                        src: rv,
                        start: Some(sv),
                        end: ev,
                    },
                    true,
                ));
            }
            // Batch PH: trimStart / trimEnd (Str receiver, 0 args).
            if matches!(m.as_str(), "trimStart" | "trimEnd") && self.infer(env, obj) == Ty::Str {
                if !args.is_empty() {
                    return Err(format!("String.{m} expects 0 args in sealed tier"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                return Ok(self.emit(
                    if m == "trimStart" {
                        Op::StrTrimStart(rv)
                    } else {
                        Op::StrTrimEnd(rv)
                    },
                    true,
                ));
            }
            // Batch PA: padStart / padEnd (Str receiver, Num target,
            // optional Str pad).
            if matches!(m.as_str(), "padStart" | "padEnd") && self.infer(env, obj) == Ty::Str {
                if args.is_empty() || args.len() > 2 {
                    return Err(format!("String.{m} expects 1..=2 args in sealed tier"));
                }
                let tt = self.infer(env, &args[0]);
                if tt != Ty::Num {
                    return Err(format!("String.{m} expects number target, got {tt:?}"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let tv = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                let pv = if args.len() == 2 {
                    let pt = self.infer(env, &args[1]);
                    if pt != Ty::Str {
                        return Err(format!("String.{m} expects string pad, got {pt:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Str))?)
                } else {
                    None
                };
                return Ok(self.emit(
                    Op::StrPad {
                        src: rv,
                        target: tv,
                        pad: pv,
                        start: m == "padStart",
                    },
                    true,
                ));
            }
            // Batch PI: replace / replaceAll (string needle only;
            // regex needles and function replacers are D0-only).
            if matches!(m.as_str(), "replace" | "replaceAll") && self.infer(env, obj) == Ty::Str {
                if args.len() != 2 {
                    return Err(format!("String.{m} expects 2 args in sealed tier"));
                }
                let nt = self.infer(env, &args[0]);
                if nt != Ty::Str {
                    return Err(format!(
                        "String.{m} expects string needle, got {nt:?} (regex needles are D0 only)"
                    ));
                }
                let rt = self.infer(env, &args[1]);
                if rt != Ty::Str {
                    return Err(format!(
                        "String.{m} expects string replacement, got {rt:?} (function replacers are D0 only)"
                    ));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let nv = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                let pv = self.lower_expr(env, &args[1], Some(&Ty::Str))?;
                return Ok(self.emit(
                    Op::StrReplace {
                        src: rv,
                        needle: nv,
                        repl: pv,
                        global: m == "replaceAll",
                    },
                    true,
                ));
            }
            // Batch PO2: split (string needle; the sealed subset
            // has no regex separator).
            if m == "split" && self.infer(env, obj) == Ty::Str {
                if args.is_empty() || args.len() > 2 {
                    return Err("String.split expects 1..=2 args in sealed tier".into());
                }
                let nt = self.infer(env, &args[0]);
                if nt != Ty::Str {
                    return Err(format!(
                        "String.split expects string separator, got {nt:?} (regex separators are D0 only)"
                    ));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let nv = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                let lv = if args.len() == 2 {
                    let lt = self.infer(env, &args[1]);
                    if lt != Ty::Num {
                        return Err(format!("String.split expects number limit, got {lt:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                return Ok(self.emit(
                    Op::StrSplit {
                        src: rv,
                        sep: nv,
                        limit: lv,
                    },
                    true,
                ));
            }
            // Batch PO: substring/substr (Num a, optional Num b), at
            // and codePointAt (1 Num arg; codePointAt reuses the
            // char-code op — BMP-exact, non-BMP is its correct value).
            if matches!(m.as_str(), "substring" | "substr") && self.infer(env, obj) == Ty::Str {
                if args.is_empty() || args.len() > 2 {
                    return Err(format!("String.{m} expects 1..=2 args in sealed tier"));
                }
                let at = self.infer(env, &args[0]);
                if at != Ty::Num {
                    return Err(format!("String.{m} expects number start, got {at:?}"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let av = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                let bv = if args.len() == 2 {
                    let bt = self.infer(env, &args[1]);
                    if bt != Ty::Num {
                        return Err(format!("String.{m} expects number second arg, got {bt:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                return Ok(self.emit(
                    Op::StrSubstring {
                        src: rv,
                        a: av,
                        b: bv,
                        substr: m == "substr",
                    },
                    true,
                ));
            }
            if matches!(m.as_str(), "at" | "codePointAt") && self.infer(env, obj) == Ty::Str {
                if args.len() != 1 {
                    return Err(format!("String.{m} expects 1 arg in sealed tier"));
                }
                let at = self.infer(env, &args[0]);
                if at != Ty::Num {
                    return Err(format!("String.{m} expects number arg, got {at:?}"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let nv = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                let id = self.emit(
                    if m == "at" {
                        Op::StrAt { src: rv, idx: nv }
                    } else {
                        Op::StrCharCode {
                            src: rv,
                            idx: nv,
                            mode: 2,
                        }
                    },
                    true,
                );
                // PAH55/56: codePointAt OOB may be the undefined sentinel;
                // encode it as the marker and tag the value so it survives
                // locals, phi, returns and bare F64 slots.
                if m == "codePointAt" {
                    let id = self.encode_undef_num(id);
                    self.mark_undef(id);
                    return Ok(id);
                }
                return Ok(id);
            }
            // Batch OW/PF: charCodeAt / repeat / charAt (Str receiver, 1 Num arg).
            if matches!(m.as_str(), "charCodeAt" | "repeat" | "charAt")
                && self.infer(env, obj) == Ty::Str
            {
                if args.len() != 1 {
                    return Err(format!("String.{m} expects 1 arg in sealed tier"));
                }
                let at = self.infer(env, &args[0]);
                if at != Ty::Num {
                    return Err(format!("String.{m} expects number arg, got {at:?}"));
                }
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let nv = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                let r = self.emit(
                    match m.as_str() {
                        "charCodeAt" => Op::StrCharCode {
                            src: rv,
                            idx: nv,
                            mode: 1,
                        },
                        "repeat" => Op::StrRepeat { src: rv, count: nv },
                        _ => Op::StrChar { src: rv, idx: nv },
                    },
                    true,
                );
                return Ok(if m == "charCodeAt" {
                    self.canon_nan(r)
                } else {
                    r
                });
            }
            // Batch OT: string search methods on Str receivers.
            if matches!(
                m.as_str(),
                "includes" | "indexOf" | "lastIndexOf" | "startsWith" | "endsWith"
            ) && self.infer(env, obj) == Ty::Str
            {
                // Batch PAC: includes accepts fromIndex like its
                // siblings (conversion routes via STR_INDEX_OF).
                if args.is_empty() || args.len() > 2 {
                    return Err(format!("String.{m} expects 1..=2 args in sealed tier"));
                }
                let nt = self.infer(env, &args[0]);
                if nt != Ty::Str {
                    return Err(format!("String.{m} expects string needle, got {nt:?}"));
                }
                let from = if args.len() == 2 {
                    let ft = self.infer(env, &args[1]);
                    if ft != Ty::Num {
                        return Err(format!("String.{m} expects number position, got {ft:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                let rv = self.lower_expr(env, obj, Some(&Ty::Str))?;
                let nv = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                return Ok(self.emit(
                    match m.as_str() {
                        "includes" => Op::StrIncludes {
                            recv: rv,
                            needle: nv,
                            from,
                        },
                        "indexOf" => Op::StrIndexOf {
                            recv: rv,
                            needle: nv,
                            from,
                        },
                        "lastIndexOf" => Op::StrLastIndexOf {
                            recv: rv,
                            needle: nv,
                            from,
                        },
                        "startsWith" => Op::StrStartsWith {
                            recv: rv,
                            needle: nv,
                            from,
                        },
                        _ => Op::StrEndsWith {
                            recv: rv,
                            needle: nv,
                            from,
                        },
                    },
                    true,
                ));
            }
            // PAH60: sealed array concat (dynamic spread desugar). Each
            // array argument spreads one level, as JS concat does.
            if m == "concat"
                && let Ty::Arr(_) = self.infer(env, obj)
            {
                let rv = self.lower_expr(env, obj, None)?;
                let mut items = Vec::new();
                for a in args {
                    items.push(self.lower_expr(env, a, None)?);
                }
                return Ok(self.emit(Op::ArrConcat { arr: rv, items }, true));
            }
            // Batch PAA: sealed array indexOf/includes/join (host
            // ops; exact-type gates like Str search — needle must
            // match the element type, mismatch Errs instead of
            // silently dropping needle evaluation).
            if matches!(m.as_str(), "indexOf" | "includes" | "join")
                && let Ty::Arr(elem) = self.infer(env, obj)
            {
                fn permitted(t: &Ty) -> bool {
                    match t {
                        Ty::Num | Ty::Bool | Ty::Str | Ty::Obj(_) => true,
                        Ty::Arr(inner) => permitted(inner),
                        _ => false,
                    }
                }
                if m != "join" && !permitted(&elem) {
                    return Err(format!(
                        "Array.{m} on unsupported element type {elem:?} in sealed tier"
                    ));
                }
                let arr_ty = Ty::Arr(elem.clone());
                let rv = self.lower_expr(env, obj, Some(&arr_ty))?;
                if m == "join" {
                    if args.len() > 1 {
                        return Err("Array.join expects 0..=1 args in sealed tier".into());
                    }
                    let sep = if args.len() == 1 {
                        let st = self.infer(env, &args[0]);
                        if st != Ty::Str {
                            return Err(format!("Array.join expects string separator, got {st:?}"));
                        }
                        Some(self.lower_expr(env, &args[0], Some(&Ty::Str))?)
                    } else {
                        None
                    };
                    return Ok(self.emit(Op::ArrJoin { arr: rv, sep }, true));
                }
                if args.is_empty() || args.len() > 2 {
                    return Err(format!("Array.{m} expects 1..=2 args in sealed tier"));
                }
                let nt = self.infer(env, &args[0]);
                let needle_ok =
                    nt == *elem || (matches!(*elem, Ty::Arr(_)) && matches!(nt, Ty::Arr(_)));
                if !needle_ok {
                    return Err(format!(
                        "Array.{m} expects needle of element type {elem:?}, got {nt:?}"
                    ));
                }
                let nv = self.lower_expr(env, &args[0], Some(&nt))?;
                let from = if args.len() == 2 {
                    let ft = self.infer(env, &args[1]);
                    if ft != Ty::Num {
                        return Err(format!("Array.{m} expects number fromIndex, got {ft:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                return Ok(self.emit(
                    if m == "indexOf" {
                        Op::ArrIndexOf {
                            arr: rv,
                            needle: nv,
                            from,
                        }
                    } else {
                        Op::ArrIncludes {
                            arr: rv,
                            needle: nv,
                            from,
                        }
                    },
                    true,
                ));
            }
            // PAH53: calling a function value stored in an object field
            // (T0 user iterator protocol: `iter.next()`,
            // `iterable[Symbol.iterator]()`). Any/Fn-typed fields are
            // treated as callable; anything else keeps the Err below.
            let oty = self.infer(env, obj);
            if let Ty::Obj(sid) = oty
                && self
                    .sb
                    .shape(sid)
                    .field_ty(m)
                    .map(|t| is_callable_ty(&t))
                    .unwrap_or(false)
            {
                let off = self.sb.shape(sid).offset(m).unwrap() as u32;
                let ov = self.lower_expr(env, obj, None)?;
                let fv = self.emit(
                    Op::FieldGet {
                        obj: ov,
                        shape: sid,
                        offset: off,
                    },
                    true,
                );
                let mut vals = Vec::new();
                for a in args {
                    vals.push(self.lower_expr(env, a, None)?);
                }
                return Ok(self.emit_with_loc(
                    call_loc,
                    Op::CallValue {
                        func: fv,
                        args: vals,
                        this: Some(ov),
                    },
                    true,
                ));
            }
            // A genuinely dynamic `any` receiver may hold an object with a
            // callable field (or a method). T0 looks the field up at run
            // time and calls the resulting function value with the receiver
            // as `this`.
            if matches!(self.infer(env, obj), Ty::Any)
                && !matches!(
                    m.as_str(),
                    "get"
                        | "set"
                        | "add"
                        | "has"
                        | "delete"
                        | "clear"
                        | "forEach"
                        | "keys"
                        | "values"
                        | "entries"
                )
            {
                let ov = self.lower_expr(env, obj, None)?;
                let fv = self.emit(
                    Op::FieldGetDyn {
                        obj: ov,
                        name: m.clone(),
                    },
                    true,
                );
                let mut vals = Vec::new();
                for a in args {
                    vals.push(self.lower_expr(env, a, None)?);
                }
                return Ok(self.emit_with_loc(
                    call_loc,
                    Op::CallValue {
                        func: fv,
                        args: vals,
                        this: Some(ov),
                    },
                    true,
                ));
            }
            // PAH60: a Map/Set that flowed through `any` keeps its method
            // surface; the runtime dispatches on the value kind. Last, so
            // builtin namespaces (Object.keys, ...) keep their own paths.
            if matches!(self.infer(env, obj), Ty::Any)
                && matches!(
                    m.as_str(),
                    "get"
                        | "set"
                        | "add"
                        | "has"
                        | "delete"
                        | "clear"
                        | "forEach"
                        | "keys"
                        | "values"
                        | "entries"
                )
            {
                let coll = self.lower_expr(env, obj, None)?;
                let mut vals = Vec::new();
                for a in args {
                    vals.push(self.lower_expr(env, a, None)?);
                }
                return Ok(self.emit(
                    Op::CollMethodDyn {
                        coll,
                        method: m.clone(),
                        args: vals,
                    },
                    true,
                ));
            }
            return Err(format!("method call .{m} unsupported in M1 subset"));
        }
        // A local binding holding a function value takes precedence over
        // globals and top-level functions of the same name.
        if let Expr::Ident(name) = callee
            && env_get(env, name).is_some()
        {
            let f = self.lower_expr(env, callee, None)?;
            let mut vals = Vec::new();
            for a in args {
                vals.push(self.lower_expr(env, a, None)?);
            }
            return Ok(self.emit_with_loc(
                call_loc,
                Op::CallValue {
                    func: f,
                    args: vals,
                    this: None,
                },
                true,
            ));
        }
        if let Expr::Ident(name) = callee {
            if !self.sigs.contains_key(name) {
                let host_kind = match name.as_str() {
                    "nowMs" => Some(anagama_host::HOST_NOW_MS),
                    "random" => Some(anagama_host::HOST_RANDOM),
                    "readTextFile" => Some(anagama_host::HOST_READ_FILE),
                    _ => None,
                };
                if let Some(kind) = host_kind {
                    let expect = if kind == anagama_host::HOST_READ_FILE {
                        1
                    } else {
                        0
                    };
                    if args.len() != expect {
                        return Err(format!("{name} expects {expect} args"));
                    }
                    let mut vals = Vec::new();
                    for a in args {
                        vals.push(self.lower_expr(env, a, Some(&Ty::Str))?);
                    }
                    return Ok(self.emit(Op::HostCall { kind, args: vals }, true));
                }
            }
            if name == "decodeInto" && !self.sigs.contains_key(name) && args.len() == 2 {
                let oty = self.infer(env, &args[1]);
                let Ty::Obj(sid) = oty else {
                    return Err("decodeInto destination must be an object-typed value".into());
                };
                let src = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                let dstv = self.lower_expr(env, &args[1], Some(&Ty::Obj(sid)))?;
                let _ = sid;
                return Ok(self.emit(
                    Op::JsonDecodeInto {
                        shape: sid,
                        src,
                        dst: dstv,
                    },
                    true,
                ));
            }
            // Batch OQ: global isNaN/isFinite (Num args only in
            // the sealed subset; JS coercion of Str/Bool is D0/D1).
            // Batch PA: sealed String(x) for Num/Bool (existing LIR ops).
            if name == "String" && !self.sigs.contains_key(name) && args.len() == 1 {
                let at = self.infer(env, &args[0]);
                return match at {
                    Ty::Num => {
                        let v = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                        // PAH55: String(codePointAt OOB) is "undefined".
                        Ok(match self.undef_flag(v) {
                            Some(flag) => self.undef_num_to_str(v, flag),
                            None => self.emit(Op::NumToStr(v), true),
                        })
                    }
                    t if numeric_void_union(&t) => {
                        let v = self.lower_expr(env, &args[0], None)?;
                        let flag = self.is_undef_value(v);
                        Ok(self.undef_num_to_str(v, flag))
                    }
                    Ty::Bool => {
                        let v = self.lower_expr(env, &args[0], Some(&Ty::Bool))?;
                        Ok(self.emit(Op::BoolToStr(v), true))
                    }
                    Ty::Str => self.lower_expr(env, &args[0], Some(&Ty::Str)),
                    // PAH60: Map/Set (and `any`) use the runtime display
                    // form (`[object Map]` / `[object Set]`). PAH61: an
                    // `any` marker prints "undefined".
                    Ty::Map | Ty::Set => {
                        let v = self.lower_expr(env, &args[0], None)?;
                        let empty = self.emit(Op::ConstStr(String::new()), true);
                        Ok(self.emit(Op::StrConcat(v, empty), true))
                    }
                    Ty::Any => {
                        let v = self.lower_expr(env, &args[0], None)?;
                        Ok(self.str_display_any(v))
                    }
                    _ => Err(format!(
                        "String({at:?}) unsupported in sealed tier (D0 only)"
                    )),
                };
            }
            // Batch OU: global Number()/parseInt/parseFloat.
            if matches!(name.as_str(), "Number" | "parseInt" | "parseFloat")
                && !self.sigs.contains_key(name)
            {
                if name == "Number" {
                    if args.len() > 1 {
                        return Err("Number expects 0..=1 args".into());
                    }
                    let Some(arg) = args.first() else {
                        return Ok(self.emit(Op::ConstNum(0.0), true));
                    };
                    // Batch PQ: Number(undefined) is NaN.
                    if matches!(arg, Expr::Ident(n) if n == "undefined") {
                        return Ok(self.emit(Op::ConstNum(f64::NAN), true));
                    }
                    let at = self.infer(env, arg);
                    return match at {
                        // Batch PQ: Number(null) = 0, Number(undefined) = NaN.
                        Ty::Null => {
                            let _ = self.lower_expr(env, arg, None)?;
                            Ok(self.emit(Op::ConstNum(0.0), true))
                        }
                        Ty::Num => self.lower_expr(env, arg, Some(&Ty::Num)),
                        Ty::Str => {
                            let src = self.lower_expr(env, arg, Some(&Ty::Str))?;
                            let r = self.emit(
                                Op::ParseNum {
                                    mode: 0,
                                    src,
                                    radix: None,
                                },
                                true,
                            );
                            Ok(self.canon_nan(r))
                        }
                        _ => Err(format!(
                            "Number({at:?}) unsupported in sealed tier (D0/D1 only)"
                        )),
                    };
                }
                let mode = if name == "parseInt" { 2u8 } else { 1u8 };
                let max = if mode == 2 { 2 } else { 1 };
                if args.is_empty() || args.len() > max {
                    return Err(format!("{name} bad arity"));
                }
                let st = self.infer(env, &args[0]);
                if st != Ty::Str {
                    return Err(format!("{name} expects string args, got {st:?}"));
                }
                let src = self.lower_expr(env, &args[0], Some(&Ty::Str))?;
                let radix = if args.len() == 2 {
                    let rt = self.infer(env, &args[1]);
                    if rt != Ty::Num {
                        return Err(format!("{name} expects number radix, got {rt:?}"));
                    }
                    Some(self.lower_expr(env, &args[1], Some(&Ty::Num))?)
                } else {
                    None
                };
                let r = self.emit(Op::ParseNum { mode, src, radix }, true);
                return Ok(self.canon_nan(r));
            }
            if matches!(name.as_str(), "isNaN" | "isFinite") && !self.sigs.contains_key(name) {
                if args.len() != 1 {
                    return Err(format!("{name} expects 1 arg"));
                }
                let t = self.infer(env, &args[0]);
                if t != Ty::Num {
                    return Err(format!(
                        "{name} expects number args, got {t:?} (sealed subset: no coercion)"
                    ));
                }
                let v = self.lower_expr(env, &args[0], Some(&Ty::Num))?;
                let pred = if name == "isNaN" {
                    anagama_tir::NUMPRED_IS_NAN
                } else {
                    anagama_tir::NUMPRED_IS_FINITE
                };
                return Ok(self.emit(Op::NumPred(v, pred), true));
            }
            let Some((ptys, ret)) = self.sigs.get(name).cloned() else {
                // A local holding a function value: call it dynamically.
                if env_get(env, name).is_some() {
                    let f = self.lower_expr(env, callee, None)?;
                    let mut vals = Vec::new();
                    for a in args {
                        vals.push(self.lower_expr(env, a, None)?);
                    }
                    return Ok(self.emit_with_loc(
                        call_loc,
                        Op::CallValue {
                            func: f,
                            args: vals,
                            this: None,
                        },
                        true,
                    ));
                }
                return Err(format!("call to unknown function {name}"));
            };
            // A plain call passes the callee's leading `__this_*` parameter
            // as undefined (the syntax binds `this` in ordinary functions).
            let has_this = self
                .syntax
                .function(name)
                .and_then(|f| f.params.first())
                .map(|(n, t)| n.starts_with("__this_") && t.is_none())
                .unwrap_or(false);
            let mut vals = Vec::new();
            if has_this {
                vals.push(self.emit(Op::ConstUndef, true));
            }
            for (i, a) in args.iter().enumerate() {
                let exp = ptys.get(i);
                let aty = self.infer(env, a);
                let mut v = self.lower_expr(env, a, exp)?;
                if let Some(e) = exp
                    && is_tagged_dyn(e)
                {
                    v = self.box_dyn(v, &aty)?;
                }
                // PAH61: a direct Num argument carrying the marker is
                // encoded at the call boundary; the callee's marked Param
                // (see undef_call_summary) decodes the same tag.
                if matches!(exp, Some(Ty::Num)) && self.undef_vals.contains(&v) {
                    v = self.encode_undef_num(v);
                }
                vals.push(v);
            }
            let id = self.emit_with_loc(
                call_loc,
                Op::Call {
                    func: name.clone(),
                    args: vals,
                },
                true,
            );
            // PAH55/56: a Num return from a function that may produce the
            // codePointAt sentinel is encoded as the marker at the call
            // boundary and tagged; consumers decode it by exact bits.
            if ret == Ty::Num && self.undef_fns.contains(name) {
                let id = self.encode_undef_num(id);
                self.mark_undef(id);
                return Ok(id);
            }
            return Ok(id);
        }
        // A callable expression (IIFE, a call returning a function, a
        // function held in an array): lower the callee to a value and
        // call dynamically. Member callees keep their own dispatch paths.
        if !matches!(callee, Expr::Member(..)) {
            let f = self.lower_expr(env, callee, None)?;
            let mut vals = Vec::new();
            for a in args {
                vals.push(self.lower_expr(env, a, None)?);
            }
            return Ok(self.emit_with_loc(
                call_loc,
                Op::CallValue {
                    func: f,
                    args: vals,
                    this: None,
                },
                true,
            ));
        }
        Err("unsupported callee".into())
    }

    /// Default-parameter prologue: for each parameter with a default, test
    /// whether the incoming value is `undefined` (the T0 missing-argument
    /// sentinel) and, only on that path, evaluate and bind the default.
    /// A default that names the parameter it belongs to or a later one is
    /// a TDZ ReferenceError in JS and is an explicit Err here.
    fn emit_param_defaults(
        &mut self,
        env: &mut Env,
        params: &[String],
        defaults: &[Option<Expr>],
    ) -> Result<(), String> {
        for (i, d) in defaults.iter().enumerate() {
            let Some(e) = d else { continue };
            let pname = &params[i];
            let mut referenced = Vec::new();
            free_expr(e, &mut Vec::new(), &mut referenced);
            if let Some(tdz) = referenced.iter().find(|r| params[i..].contains(r)) {
                return Err(format!(
                    "default for parameter {pname} references {tdz} before initialization (TDZ) unsupported in sealed tier"
                ));
            }
            let (pty, pid) = env_get(env, pname)
                .ok_or_else(|| format!("default for unknown parameter {pname}"))?;
            let captured = self.cells.contains_key(pname);
            let cur = if captured {
                let zero = self.emit(Op::ConstNum(0.0), true);
                self.emit(
                    Op::ArrayGet {
                        arr: pid,
                        idx: zero,
                    },
                    true,
                )
            } else {
                pid
            };
            let und = self.emit(Op::ConstUndef, true);
            let cond = self.emit(Op::PtrEq(cur, und), true);
            let pre = env.clone();
            let (then_b, _) = self.new_block(vec![]);
            let (else_b, _) = self.new_block(vec![]);
            self.set_term(Terminator::CondBranch {
                cond,
                then: BranchTarget {
                    block: then_b,
                    args: vec![],
                },
                els: BranchTarget {
                    block: else_b,
                    args: vec![],
                },
            });
            self.cur = then_b;
            let mut env_d = pre.clone();
            let dt = self.infer(&env_d, e);
            if dt != pty && pty != Ty::Any && dt != Ty::Any {
                return Err(format!(
                    "default for parameter {pname} has type {dt:?}, parameter type is {pty:?}"
                ));
            }
            let dval = self.lower_expr(&mut env_d, e, Some(&pty))?;
            let dval = self.coerce_dyn(dval, &dt, &pty)?;
            if env_d
                .iter()
                .any(|(n, v)| env_get(&pre, n).map(|(_, id)| id) != Some(v.1))
            {
                return Err(format!(
                    "default expression for parameter {pname} assigns a binding unsupported in sealed tier"
                ));
            }
            let then_end = self.cur;
            self.cur = else_b;
            let else_end = self.cur;
            let jty = if pty == Ty::Any { Ty::Any } else { pty.clone() };
            let (join_b, ids) = self.new_block(vec![jty.clone()]);
            self.cur = then_end;
            self.branch_cur(join_b, vec![dval]);
            self.cur = else_end;
            self.branch_cur(join_b, vec![cur]);
            self.cur = join_b;
            let merged = ids[0];
            self.note_join_undef(merged, &[dval, cur]);
            if captured {
                let zero = self.emit(Op::ConstNum(0.0), true);
                self.emit(
                    Op::ArraySet {
                        arr: pid,
                        idx: zero,
                        val: merged,
                    },
                    false,
                );
            } else {
                env_set(env, pname, jty, merged);
            }
        }
        Ok(())
    }

    /// Lower a function expression into a nested TIR function and return
    /// its fresh function value (`ClosureNew`). Outer locals free in the
    /// body are captured by reference: the enclosing function keeps them
    /// in one-element boxes and passes those boxes as trailing capture
    /// parameters.
    fn lower_nested_fn(
        &mut self,
        env: &mut Env,
        params: &[String],
        defaults: &[Option<Expr>],
        body: &[Stmt],
        rest: Option<usize>,
        source: Option<String>,
    ) -> Result<u32, String> {
        let seq = self.nested_seq.get();
        self.nested_seq.set(seq + 1);
        let name = format!("__nested_{seq}");
        let ret_summary = self.fn_ret_summary(env, params, defaults, body, None);
        // A parameter with a default takes the default's type (unannotated
        // function-value parameters stay Any otherwise).
        let mut param_tys: Vec<Ty> = Vec::new();
        let mut probe = env.clone();
        for (i, n) in params.iter().enumerate() {
            let mut ty = match defaults.get(i).and_then(|d| d.as_ref()) {
                Some(d) => self.infer(&probe, d),
                None => Ty::Any,
            };
            if rest == Some(i) && !matches!(ty, Ty::Arr(_)) {
                let elem = if ty == Ty::Any { Ty::Any } else { ty };
                ty = Ty::Arr(Box::new(elem));
            }
            env_set(&mut probe, n, ty.clone(), u32::MAX);
            param_tys.push(ty);
        }
        // Free variables of the body that name enclosing locals become
        // captures; top-level functions and builtins resolve on their own.
        let free = fn_expr_free_vars(params, defaults, body);
        let mut cap_names: Vec<(String, Ty)> = Vec::new();
        let mut cap_boxes: Vec<u32> = Vec::new();
        for cap in &free {
            if params.iter().any(|p| p == cap) {
                continue;
            }
            let Some((ty, id)) = env_get(env, cap) else {
                continue;
            };
            if !self.cells.contains_key(cap) {
                return Err(format!(
                    "capture of local {cap} unsupported in sealed function expressions"
                ));
            }
            let box_id = match self.slot_of(cap) {
                Some(slot) => self.emit(Op::SlotGet { slot }, true),
                None => id,
            };
            cap_names.push((cap.clone(), ty));
            cap_boxes.push(box_id);
        }
        let sub_captured = captured_by_nested(params, body);
        let sub_next_id = (params.len() + cap_names.len()) as u32;
        let mut sub = FnLower {
            syntax: self.syntax,
            resolved: self.resolved,
            sb: &mut *self.sb,
            sigs: self.sigs,
            blocks: vec![Block {
                params: vec![],
                param_ids: vec![],
                insts: vec![],
                term: Terminator::Return(None),
            }],
            cur: 0,
            next_id: sub_next_id,
            ret_ty: ret_summary.clone(),
            loops: Vec::new(),
            undef_vals: BTreeSet::new(),
            undef_fns: self.undef_fns,
            slots: 0,
            slot_stack: Vec::new(),
            handler_depth: 0,
            finally_sites: 0,
            pending_resumes: Vec::new(),
            lex_scopes: Vec::new(),
            captured: sub_captured,
            cells: BTreeMap::new(),
            preboxed: BTreeSet::new(),
            pending_fns: self.pending_fns.clone(),
            nested_seq: self.nested_seq.clone(),
            call_sites: std::collections::HashMap::new(),
            call_cursor: std::collections::HashMap::new(),
            error_aliases: BTreeSet::new(),
        };
        let mut env: Env = Vec::new();
        for (i, n) in params.iter().enumerate() {
            let id = i as u32;
            let ty = param_tys[i].clone();
            if sub.captured.contains(n) {
                let box_id = sub.emit(Op::ArrayNew { values: vec![id] }, true);
                sub.cells.insert(n.clone(), ty.clone());
                env.push((n.clone(), (ty, box_id)));
            } else {
                env.push((n.clone(), (ty, id)));
            }
        }
        let mut tir_params: Vec<(String, Ty)> = params
            .iter()
            .zip(param_tys.iter())
            .map(|(n, t)| (n.clone(), t.clone()))
            .collect();
        for (ci, (cap, ty)) in cap_names.iter().enumerate() {
            let id = (params.len() + ci) as u32;
            env.push((cap.clone(), (ty.clone(), id)));
            sub.cells.insert(cap.clone(), ty.clone());
            tir_params.push((format!("__cap_{cap}"), ty.clone()));
        }
        sub.emit_param_defaults(&mut env, params, defaults)?;
        sub.hoist_entry(&mut env, body)?;
        sub.lower_stmts(&mut env, body)?;
        if ret_summary != Ty::Void {
            let targets: Vec<usize> = sub
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| matches!(b.term, Terminator::Return(None)))
                .map(|(i, _)| i)
                .collect();
            for bi in targets {
                sub.cur = bi;
                let d = sub.default_const(&ret_summary);
                sub.blocks[bi].term = Terminator::Return(Some(d));
            }
        }
        let value_count = sub.next_id;
        let slots = sub.slots;
        let blocks = std::mem::take(&mut sub.blocks);
        let f = Function {
            name: name.clone(),
            params: tir_params,
            ret: ret_summary,
            blocks,
            value_count,
            slots,
            rest,
            source,
        };
        self.pending_fns.borrow_mut().push((name.clone(), f));
        Ok(self.emit(
            Op::ClosureNew {
                name,
                captures: cap_boxes,
            },
            true,
        ))
    }

    fn lower_stmts(&mut self, env: &mut Env, stmts: &[Stmt]) -> Result<Flow, String> {
        self.begin_lex();
        let mut flow = Flow::Falls;
        for s in stmts {
            match self.lower_stmt(env, s)? {
                Flow::Falls => {}
                Flow::Diverges => {
                    flow = Flow::Diverges;
                    break;
                }
            }
        }
        self.end_lex(env);
        Ok(flow)
    }

    fn lower_stmt(&mut self, env: &mut Env, s: &Stmt) -> Result<Flow, String> {
        match &s.kind {
            StmtKind::With { .. } => {
                Err("with statement unsupported in sealed tier (use D0)".into())
            }
            StmtKind::ForIn { .. } => {
                Err("for-in unsupported in sealed tier (use D0 or an index loop)".into())
            }
            StmtKind::SharedInit { .. } => {
                Err("async segment desugar is unsupported in sealed tier (use D0)".into())
            }
            // Nested function declarations are hoisted at function entry
            // by `hoist_entry`; the statement itself is a no-op.
            StmtKind::FnDecl { .. } => Ok(Flow::Falls),
            StmtKind::Labeled { .. } | StmtKind::LabeledBreak(_) | StmtKind::LabeledContinue(_) => {
                Err("labeled statements unsupported in sealed tier (use D0)".into())
            }
            StmtKind::VarDecl {
                name,
                ty,
                init,
                is_var,
            } => {
                // The converter rewrites `Error.stackTraceLimit = n` target
                // receivers into a `__tmp_obj_N` holding `Error`; keep a
                // marker instead of lowering the bare identifier.
                if let Expr::Ident(root) = init
                    && root == "Error"
                    && env_get(env, root).is_none()
                    && name.starts_with("__tmp_obj_")
                {
                    let id = self.emit(Op::ConstNum(0.0), true);
                    self.error_aliases.insert(name.clone());
                    env_set(env, name, Ty::Any, id);
                    return Ok(Flow::Falls);
                }
                let declared = ty.as_ref().map(|t| self.resolve(t));
                let init_ty = self.infer(env, init);
                let vty = match declared.clone() {
                    Some(Ty::Any) if matches!(init_ty, Ty::Fn(_)) => init_ty.clone(),
                    Some(t) => t,
                    None => init_ty.clone(),
                };
                // A binding captured by a nested closure lives in a
                // one-element box so both sides observe updates. The box is
                // published before the initializer runs so a named function
                // expression can capture its own binding, unless a box was
                // already allocated at function entry for hoisted closures.
                if self.captured.contains(name) {
                    if !is_var {
                        self.shadow_lex(env, name);
                    }
                    let reused = if self.preboxed.remove(name) && self.loops.is_empty() {
                        env_get(env, name)
                            .map(|(_, i)| i)
                            .filter(|_| self.cells.contains_key(name))
                    } else {
                        None
                    };
                    let box_id = match reused {
                        Some(b) => b,
                        None => {
                            let undef = self.emit(Op::ConstUndef, true);
                            let b = self.emit(
                                Op::ArrayNew {
                                    values: vec![undef],
                                },
                                true,
                            );
                            self.cells.insert(name.clone(), vty.clone());
                            if let Some(slot) = self.slot_of(name) {
                                self.emit(Op::SlotSet { slot, value: b }, false);
                            }
                            env_set(env, name, vty.clone(), b);
                            b
                        }
                    };
                    let v = self.lower_expr(env, init, Some(&vty))?;
                    let v = self.coerce_dyn(v, &init_ty, &vty)?;
                    let zero = self.emit(Op::ConstNum(0.0), true);
                    self.emit(
                        Op::ArraySet {
                            arr: box_id,
                            idx: zero,
                            val: v,
                        },
                        false,
                    );
                    self.cells.insert(name.clone(), vty.clone());
                    env_set(env, name, vty, box_id);
                    return Ok(Flow::Falls);
                }
                let v = self.lower_expr(env, init, Some(&vty))?;
                let v = self.coerce_dyn(v, &init_ty, &vty)?;
                // A lexical declaration that collides with a slot-backed
                // outer binding shadows it for the rest of the block
                // (catch-parameter shadowing is handled at the region).
                if !is_var {
                    self.shadow_lex(env, name);
                }
                self.cells.remove(name);
                if let Some(slot) = self.slot_of(name) {
                    self.emit(Op::SlotSet { slot, value: v }, false);
                }
                env_set(env, name, vty, v);
                Ok(Flow::Falls)
            }
            StmtKind::Assign { target, value } => {
                match target {
                    Expr::Member(obj, field)
                        if field == "stackTraceLimit"
                            && (matches!(&**obj, Expr::Ident(n) if n == "Error")
                                || matches!(&**obj, Expr::Ident(n) if self.error_aliases.contains(n)))
                            && env_get(env, "Error").is_none() =>
                    {
                        let vty = self.infer(env, value);
                        if vty != Ty::Num {
                            return Err(format!(
                                "Error.stackTraceLimit expects a number, got {vty:?}"
                            ));
                        }
                        let v = self.lower_expr(env, value, Some(&Ty::Num))?;
                        self.emit(Op::SetStackTraceLimit(v), false);
                        return Ok(Flow::Falls);
                    }
                    Expr::Ident(name) => {
                        let (ty, _) = env_get(env, name)
                            .ok_or_else(|| format!("assign to unknown {name}"))?;
                        let value_ty = self.infer(env, value);
                        let ty = if ty == Ty::Any && matches!(value_ty, Ty::Fn(_)) {
                            value_ty.clone()
                        } else {
                            ty
                        };
                        let v = self.lower_expr(env, value, Some(&ty))?;
                        let v = self.coerce_dyn(v, &value_ty, &ty)?;
                        self.write_ident(env, name, ty, v);
                    }
                    Expr::Member(obj, field) => {
                        let oty = self.infer(env, obj);
                        if any_like_ty(&oty) {
                            let ov = self.lower_expr(env, obj, None)?;
                            let value_ty = self.infer(env, value);
                            let v = self.lower_expr(env, value, None)?;
                            let v = self.box_dyn(v, &value_ty)?;
                            self.emit(
                                Op::FieldSetDyn {
                                    obj: ov,
                                    name: field.clone(),
                                    val: v,
                                },
                                false,
                            );
                            return Ok(Flow::Falls);
                        }
                        let Ty::Obj(sid) = oty else {
                            return Err("field assignment on non-object".into());
                        };
                        let off = self
                            .sb
                            .shape(sid)
                            .offset(field)
                            .ok_or_else(|| format!("no field {field}"))?
                            as u32;
                        let fty = self.sb.shape(sid).field_ty(field).unwrap_or(Ty::Any);
                        let value_ty = self.infer(env, value);
                        let ov = self.lower_expr(env, obj, None)?;
                        let v = self.lower_expr(env, value, Some(&fty))?;
                        // PAH56/62: keep a bare F64 field slot unambiguous.
                        let v = if is_tagged_dyn(&fty) {
                            self.box_dyn(v, &value_ty)?
                        } else if f64_slot(&fty) {
                            self.slot_encode(v)
                        } else {
                            v
                        };
                        self.emit(
                            Op::FieldSet {
                                obj: ov,
                                shape: sid,
                                offset: off,
                                val: v,
                            },
                            false,
                        );
                    }
                    Expr::Index(obj, idx) => {
                        let oty = self.infer(env, obj);
                        if any_like_ty(&oty) {
                            let ov = self.lower_expr(env, obj, None)?;
                            let kv = self.lower_expr(env, idx, None)?;
                            let value_ty = self.infer(env, value);
                            let v = self.lower_expr(env, value, None)?;
                            let v = self.box_dyn(v, &value_ty)?;
                            self.emit(
                                Op::IndexSetDyn {
                                    obj: ov,
                                    key: kv,
                                    val: v,
                                },
                                false,
                            );
                            return Ok(Flow::Falls);
                        }
                        let Ty::Arr(elem) = oty else {
                            return Err("index assignment on non-array".into());
                        };
                        Self::check_static_index(idx)?;
                        let value_ty = self.infer(env, value);
                        let ov = self.lower_expr(env, obj, None)?;
                        let iv = self.lower_expr(env, idx, Some(&Ty::Num))?;
                        let v = self.lower_expr(env, value, Some(&elem))?;
                        // PAH56/62: keep a bare F64 element slot unambiguous.
                        let v = if is_tagged_dyn(&elem) {
                            self.box_dyn(v, &value_ty)?
                        } else if f64_slot(&elem) {
                            self.slot_encode(v)
                        } else {
                            v
                        };
                        self.emit(
                            Op::ArraySet {
                                arr: ov,
                                idx: iv,
                                val: v,
                            },
                            false,
                        );
                    }
                    _ => return Err("unsupported assignment target".into()),
                }
                Ok(Flow::Falls)
            }
            StmtKind::ExprStmt(e) => {
                self.lower_expr(env, e, None)?;
                Ok(Flow::Falls)
            }
            StmtKind::Return(v) => {
                let rv = match v {
                    Some(e) => {
                        let ret_ty = self.ret_ty.clone();
                        let ety = self.infer(env, e);
                        let val = self.lower_expr(env, e, Some(&ret_ty))?;
                        let val = self.coerce_dyn(val, &ety, &ret_ty)?;
                        Some(val)
                    }
                    None => None,
                };
                self.set_term(Terminator::Return(rv));
                self.fresh_unreachable();
                Ok(Flow::Diverges)
            }
            StmtKind::Block(ss) => self.lower_stmts(env, ss),
            StmtKind::If { cond, then, els } => self.lower_if(env, cond, then, els),
            StmtKind::While { cond, body } => self.lower_while(env, cond, body, None, vec![]),
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                self.lower_stmt(env, init)?;
                // `let` loop heads captured by closures get a fresh binding
                // per iteration (JS per-iteration environment).
                fn let_names(s: &Stmt, out: &mut Vec<String>) {
                    match &s.kind {
                        StmtKind::VarDecl {
                            name,
                            is_var: false,
                            ..
                        } => out.push(name.clone()),
                        StmtKind::Block(ss) => {
                            for x in ss {
                                let_names(x, out);
                            }
                        }
                        _ => {}
                    }
                }
                let mut names = Vec::new();
                let_names(init, &mut names);
                let rebox: Vec<String> = names
                    .into_iter()
                    .filter(|n| self.captured.contains(n))
                    .collect();
                self.lower_while(env, cond, body, Some((**update).clone()), rebox)
            }
            StmtKind::Throw(e) => {
                let v = self.lower_expr(env, e, None)?;
                self.set_term(Terminator::Throw(Some(v)));
                self.fresh_unreachable();
                Ok(Flow::Diverges)
            }
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => {
                // Function-scoped vars declared anywhere in the region are
                // visible to the catch body (JS hoisting).
                self.hoist_vars(env, body);
                self.hoist_vars(env, catch_body);
                let pre = env.clone();
                let added = self.begin_region(env);
                let mark = self.pending_resumes.len();
                let (catch_b, _) = self.new_block(vec![]);
                self.emit(
                    Op::TryBegin {
                        catch: Some(catch_b),
                        finally: None,
                        site: 0,
                    },
                    false,
                );
                self.handler_depth += 1;
                let mut env_t = env.clone();
                let ft = self.lower_stmts(&mut env_t, body)?;
                self.handler_depth -= 1;
                let body_end = self.cur;
                let body_falls = matches!(ft, Flow::Falls);
                if body_falls {
                    self.emit(Op::TryEnd, false);
                }
                // Catch body: not protected by the handler it caught.
                self.cur = catch_b;
                let mut env_c = self.region_env(&pre);
                let shadow = self.shadow_slot(param.as_ref());
                let saved_cell = param
                    .as_ref()
                    .and_then(|p| self.cells.get(p).cloned().map(|t| (p.clone(), t)));
                if let Some((p, _)) = &saved_cell {
                    self.cells.remove(p);
                }
                if let Some(p) = param {
                    let mut ev = self.emit(Op::CatchValue, true);
                    if self.captured.contains(p) {
                        ev = self.emit(Op::ArrayNew { values: vec![ev] }, true);
                        self.cells.insert(p.clone(), Ty::Any);
                    }
                    env_set(&mut env_c, p, Ty::Any, ev);
                }
                let fc = self.lower_stmts(&mut env_c, catch_body)?;
                if shadow {
                    self.slot_stack.pop();
                }
                if let Some((p, t)) = saved_cell {
                    self.cells.insert(p, t);
                }
                let catch_falls = matches!(fc, Flow::Falls);
                let catch_end = self.cur;
                if !body_falls && !catch_falls {
                    self.gen_resumes(mark, &pre)?;
                    self.end_region(env, &added);
                    return Ok(Flow::Diverges);
                }
                let (after_b, _) = self.new_block(vec![]);
                if body_falls {
                    self.cur = body_end;
                    self.branch_cur(after_b, vec![]);
                }
                if catch_falls {
                    self.cur = catch_end;
                    self.branch_cur(after_b, vec![]);
                }
                self.cur = after_b;
                self.gen_resumes(mark, &pre)?;
                self.end_region(env, &added);
                Ok(Flow::Falls)
            }
            StmtKind::TryFinally { body, finalizer } => {
                self.hoist_vars(env, body);
                self.hoist_vars(env, finalizer);
                let pre = env.clone();
                let added = self.begin_region(env);
                let mark = self.pending_resumes.len();
                let site = self.finally_sites;
                self.finally_sites += 1;
                let (fin_b, _) = self.new_block(vec![]);
                self.emit(
                    Op::TryBegin {
                        catch: None,
                        finally: Some(fin_b),
                        site,
                    },
                    false,
                );
                self.handler_depth += 1;
                let mut env_t = env.clone();
                let ft = self.lower_stmts(&mut env_t, body)?;
                self.handler_depth -= 1;
                let body_falls = matches!(ft, Flow::Falls);
                if body_falls {
                    self.emit(Op::EnterFinally { site }, false);
                    self.branch_cur(fin_b, vec![]);
                }
                // Finalizer: entered normally or by an abrupt completion.
                self.cur = fin_b;
                let mut env_f = self.region_env(&pre);
                let ff = self.lower_stmts(&mut env_f, finalizer)?;
                let (after_b, _) = self.new_block(vec![]);
                if matches!(ff, Flow::Falls) {
                    self.set_term(Terminator::EndFinally {
                        site,
                        normal: after_b,
                    });
                }
                self.cur = after_b;
                self.gen_resumes(mark, &pre)?;
                self.end_region(env, &added);
                Ok(if body_falls && matches!(ff, Flow::Falls) {
                    Flow::Falls
                } else {
                    Flow::Diverges
                })
            }
            StmtKind::Break => {
                let Some(ctx) = self.loops.last().cloned() else {
                    return Err("break outside loop".into());
                };
                if self.handler_depth > ctx.handler_depth {
                    let (resume, _) = self.new_block(vec![]);
                    self.pending_resumes
                        .push((resume, ctx.exit, ctx.exit_vars.clone()));
                    self.set_term(Terminator::JumpFinally {
                        target: resume,
                        unwind_to: ctx.handler_depth,
                    });
                } else {
                    let mut args: Vec<u32> = Vec::new();
                    for n in &ctx.exit_vars {
                        let id = env_get(env, n).map(|(_, i)| i).unwrap_or(0);
                        if ctx.rebox.iter().any(|r| r == n) {
                            args.push(self.read_ident(n, id));
                        } else {
                            args.push(id);
                        }
                    }
                    self.branch_cur(ctx.exit, args);
                }
                self.fresh_unreachable();
                Ok(Flow::Diverges)
            }
            StmtKind::Continue => {
                let Some(ctx) = self.loops.last().cloned() else {
                    return Err("continue outside loop".into());
                };
                if let Some(up) = &ctx.update {
                    self.lower_stmt(env, up)?;
                }
                if self.handler_depth > ctx.handler_depth {
                    let (resume, _) = self.new_block(vec![]);
                    self.pending_resumes
                        .push((resume, ctx.header, ctx.header_vars.clone()));
                    self.set_term(Terminator::JumpFinally {
                        target: resume,
                        unwind_to: ctx.handler_depth,
                    });
                } else {
                    let mut args: Vec<u32> = Vec::new();
                    for n in &ctx.header_vars {
                        let id = env_get(env, n).map(|(_, i)| i).unwrap_or(0);
                        if ctx.rebox.iter().any(|r| r == n) {
                            args.push(self.read_ident(n, id));
                        } else {
                            args.push(id);
                        }
                    }
                    self.branch_cur(ctx.header, args);
                }
                self.fresh_unreachable();
                Ok(Flow::Diverges)
            }
        }
    }

    fn lower_if(
        &mut self,
        env: &mut Env,
        cond: &Expr,
        then: &[Stmt],
        els: &[Stmt],
    ) -> Result<Flow, String> {
        let pre = env.clone();
        // Batch PAH3 (D1): materialize Num/Str conditions.
        let c = self.materialize_cond(env, cond)?;
        let (then_b, _) = self.new_block(vec![]);
        let (else_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond: c,
            then: BranchTarget {
                block: then_b,
                args: vec![],
            },
            els: BranchTarget {
                block: else_b,
                args: vec![],
            },
        });
        self.cur = then_b;
        let mut env_t = pre.clone();
        let ft = self.lower_stmts(&mut env_t, then)?;
        let then_end = self.cur;
        let then_falls = matches!(ft, Flow::Falls);
        self.cur = else_b;
        let mut env_f = pre.clone();
        let ff = self.lower_stmts(&mut env_f, els)?;
        let else_falls = matches!(ff, Flow::Falls);
        let else_end = self.cur;
        if !then_falls && !else_falls {
            self.fresh_unreachable();
            return Ok(Flow::Diverges);
        }
        let jvars = if then_falls && else_falls {
            self.joined_vars(&pre, &env_t, &env_f)
        } else if then_falls {
            self.joined_vars(&pre, &env_t, &pre)
        } else {
            self.joined_vars(&pre, &pre, &env_f)
        };
        let param_tys: Vec<Ty> = jvars.iter().map(|n| env_get(&pre, n).unwrap().0).collect();
        let (join_b, param_ids) = self.new_block(param_tys);
        if then_falls {
            self.cur = then_end;
            let args: Vec<u32> = jvars
                .iter()
                .map(|n| env_get(&env_t, n).unwrap().1)
                .collect();
            self.branch_cur(join_b, args);
        }
        if else_falls {
            self.cur = else_end;
            let args: Vec<u32> = jvars
                .iter()
                .map(|n| env_get(&env_f, n).unwrap().1)
                .collect();
            self.branch_cur(join_b, args);
        }
        self.cur = join_b;
        for (i, n) in jvars.iter().enumerate() {
            let mut srcs = Vec::new();
            if then_falls {
                srcs.push(env_get(&env_t, n).unwrap().1);
            }
            if else_falls {
                srcs.push(env_get(&env_f, n).unwrap().1);
            }
            self.note_join_undef(param_ids[i], &srcs);
            env_set(env, n, env_get(&pre, n).unwrap().0, param_ids[i]);
        }
        Ok(Flow::Falls)
    }

    fn lower_while(
        &mut self,
        env: &mut Env,
        cond: &Expr,
        body: &[Stmt],
        update: Option<Stmt>,
        rebox: Vec<String>,
    ) -> Result<Flow, String> {
        let mut assigned = scan_assigned(body);
        if let Some(up) = &update {
            for n in scan_assigned(std::slice::from_ref(up)) {
                if !assigned.contains(&n) {
                    assigned.push(n);
                }
            }
        }
        for n in &rebox {
            if !assigned.contains(n) {
                assigned.push(n.clone());
            }
        }
        let pre = env.clone();
        let hvars: Vec<String> = assigned
            .into_iter()
            .filter(|n| env_get(&pre, n).is_some())
            .collect();
        let htys: Vec<Ty> = hvars.iter().map(|n| env_get(&pre, n).unwrap().0).collect();
        let (header_b, header_ids) = self.new_block(htys.clone());
        let (exit_b, exit_ids) = self.new_block(htys.clone());
        let mut entry_args: Vec<u32> = Vec::new();
        for n in &hvars {
            let id = env_get(&pre, n).unwrap().1;
            if rebox.iter().any(|r| r == n) {
                entry_args.push(self.read_ident(n, id));
            } else {
                entry_args.push(id);
            }
        }
        self.branch_cur(header_b, entry_args);
        // PAH55: the header phi inherits the entry value's tag.
        for (i, n) in hvars.iter().enumerate() {
            let id = env_get(&pre, n).unwrap().1;
            if self.undef_vals.contains(&id) {
                self.mark_undef(header_ids[i]);
            }
        }
        // header
        self.cur = header_b;
        let mut env_h = pre.clone();
        for (i, n) in hvars.iter().enumerate() {
            env_set(&mut env_h, n, htys[i].clone(), header_ids[i]);
        }
        // The header carries the unboxed values of per-iteration `let`
        // bindings; conditions read them directly, with no capture box yet.
        let saved_cells: Vec<(String, Ty)> = rebox
            .iter()
            .filter_map(|n| self.cells.remove(n).map(|t| (n.clone(), t)))
            .collect();
        // Batch PAH3 (D1): materialize Num/Str conditions.
        let cond_res = self.materialize_cond(&mut env_h, cond);
        for (n, t) in saved_cells {
            self.cells.insert(n, t);
        }
        let c = cond_res?;
        let (body_b, _) = self.new_block(vec![]);
        self.set_term(Terminator::CondBranch {
            cond: c,
            then: BranchTarget {
                block: body_b,
                args: vec![],
            },
            els: BranchTarget {
                block: exit_b,
                args: header_ids.clone(),
            },
        });
        // body
        self.cur = body_b;
        let mut env_b = env_h.clone();
        for (i, n) in hvars.iter().enumerate() {
            if rebox.iter().any(|r| r == n) {
                // Fresh per-iteration binding: box this iteration's value.
                let raw = header_ids[i];
                let box_id = self.emit(Op::ArrayNew { values: vec![raw] }, true);
                env_set(&mut env_b, n, htys[i].clone(), box_id);
                self.cells.insert(n.clone(), htys[i].clone());
            }
        }
        self.loops.push(LoopCtx {
            header: header_b,
            header_vars: hvars.clone(),
            exit: exit_b,
            exit_vars: hvars.clone(),
            update: update.clone(),
            rebox: rebox.clone(),
            handler_depth: self.handler_depth,
        });
        let flow = self.lower_stmts(&mut env_b, body)?;
        self.loops.pop();
        if matches!(flow, Flow::Falls) {
            // Per-iteration bindings: the update expression runs in a
            // fresh copy, so closures made in the body keep the value
            // they saw (JS `for (let ...)` semantics).
            if !rebox.is_empty() {
                for n in &rebox {
                    if let Some((ty, id)) = env_get(&env_b, n) {
                        let val = self.read_ident(n, id);
                        let box_id = self.emit(Op::ArrayNew { values: vec![val] }, true);
                        self.cells.insert(n.clone(), ty.clone());
                        env_set(&mut env_b, n, ty, box_id);
                    }
                }
            }
            if let Some(up) = &update {
                self.lower_stmt(&mut env_b, up)?;
            }
            let mut args: Vec<u32> = Vec::new();
            for n in &hvars {
                let id = env_get(&env_b, n).map(|(_, i)| i).unwrap_or(0);
                if rebox.iter().any(|r| r == n) {
                    args.push(self.read_ident(n, id));
                } else {
                    args.push(id);
                }
            }
            self.branch_cur(header_b, args);
            // PAH55: the back edge feeds the header phi; propagate its tag.
            for (i, n) in hvars.iter().enumerate() {
                if let Some((_, id)) = env_get(&env_b, n)
                    && self.undef_vals.contains(&id)
                {
                    self.mark_undef(header_ids[i]);
                }
            }
        }
        self.cur = exit_b;
        for (i, n) in hvars.iter().enumerate() {
            if self.undef_vals.contains(&header_ids[i]) {
                self.mark_undef(exit_ids[i]);
            }
            if rebox.iter().any(|r| r == n) {
                // Re-wrap the final value so a boxed name keeps its env
                // invariant after the loop.
                let box_id = self.emit(
                    Op::ArrayNew {
                        values: vec![exit_ids[i]],
                    },
                    true,
                );
                self.cells.insert(n.clone(), htys[i].clone());
                env_set(env, n, htys[i].clone(), box_id);
            } else {
                env_set(env, n, htys[i].clone(), exit_ids[i]);
            }
        }
        Ok(Flow::Falls)
    }
}

pub fn scan_assigned(stmts: &[Stmt]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    fn push(out: &mut Vec<String>, n: &str) {
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    fn expr(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::IncDec { name, .. } => push(out, name),
            Expr::BinOp(_, a, b) => {
                expr(a, out);
                expr(b, out);
            }
            Expr::Call(c, args) => {
                expr(c, out);
                for a in args {
                    expr(a, out);
                }
            }
            Expr::Member(o, _) => expr(o, out),
            Expr::TemplateString(inner) => expr(inner, out),
            Expr::Index(o, i) => {
                expr(o, out);
                expr(i, out);
            }
            Expr::Ternary(a, b, c) => {
                expr(a, out);
                expr(b, out);
                expr(c, out);
            }
            Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
                expr(left, out);
                expr(right, out);
            }
            Expr::OptionalChain { base, steps } => {
                expr(base, out);
                for st in steps {
                    match st {
                        anagama_syntax::ChainStep::Field { .. } => {}
                        anagama_syntax::ChainStep::Index { index, .. } => expr(index, out),
                        anagama_syntax::ChainStep::Call { args, .. } => {
                            for a in args {
                                expr(a, out);
                            }
                        }
                    }
                }
            }
            Expr::Sequence(es) => {
                for e in es {
                    expr(e, out);
                }
            }
            Expr::TypeCast(a, _) => expr(a, out),
            Expr::ObjectLit(fs) => {
                for (_, e) in fs {
                    expr(e, out);
                }
            }
            Expr::ArrayLit(es) => {
                for e in es {
                    expr(e, out);
                }
            }
            Expr::UnaryNeg(a) | Expr::UnaryNot(a) | Expr::UnaryPlus(a) => expr(a, out),
            _ => {}
        }
    }
    fn stmt(s: &Stmt, out: &mut Vec<String>) {
        match &s.kind {
            StmtKind::VarDecl { name, init, .. } => {
                push(out, name);
                expr(init, out);
            }
            StmtKind::Assign { target, value } => {
                if let Expr::Ident(n) = target {
                    push(out, n);
                }
                expr(value, out);
            }
            StmtKind::ExprStmt(e) | StmtKind::Return(Some(e)) => expr(e, out),
            StmtKind::If { cond, then, els } => {
                expr(cond, out);
                for x in then.iter().chain(els) {
                    stmt(x, out);
                }
            }
            StmtKind::While { cond, body } => {
                expr(cond, out);
                for x in body {
                    stmt(x, out);
                }
            }
            StmtKind::For {
                init, update, body, ..
            } => {
                stmt(init, out);
                stmt(update, out);
                for x in body {
                    stmt(x, out);
                }
            }
            StmtKind::Block(ss) => {
                for x in ss {
                    stmt(x, out);
                }
            }
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                for x in body.iter().chain(catch_body) {
                    stmt(x, out);
                }
            }
            StmtKind::TryFinally { body, finalizer } => {
                for x in body.iter().chain(finalizer) {
                    stmt(x, out);
                }
            }
            StmtKind::Throw(e) => expr(e, out),
            _ => {}
        }
    }
    for s in stmts {
        stmt(s, &mut out);
    }
    out
}

/// PAH55: syntactic summary walk for the codePointAt sentinel. Records
/// whether an expression tree mentions codePointAt and which functions it
/// calls (so the return summary closes over the call graph).
fn scan_undef_expr(e: &Expr, has_cp: &mut bool, calls: &mut BTreeSet<String>) {
    match e {
        Expr::WithRef { fallback, .. } => scan_undef_expr(fallback, has_cp, calls),
        Expr::WithUpdate { target, .. } => scan_undef_expr(target, has_cp, calls),
        Expr::Call(callee, args) => {
            if matches!(&**callee, Expr::Member(_, m) if m == "codePointAt") {
                *has_cp = true;
            }
            if let Expr::Ident(n) = &**callee {
                calls.insert(n.clone());
            }
            scan_undef_expr(callee, has_cp, calls);
            for a in args {
                scan_undef_expr(a, has_cp, calls);
            }
        }
        Expr::BinOp(_, a, b) => {
            scan_undef_expr(a, has_cp, calls);
            scan_undef_expr(b, has_cp, calls);
        }
        Expr::UnaryNeg(a)
        | Expr::UnaryPlus(a)
        | Expr::UnaryNot(a)
        | Expr::UnaryBitNot(a)
        | Expr::Spread(a)
        | Expr::Delete(a)
        | Expr::Await(a)
        | Expr::TemplateString(a)
        | Expr::Typeof(a)
        | Expr::Member(a, _)
        | Expr::TypeCast(a, _) => scan_undef_expr(a, has_cp, calls),
        Expr::IncDecMember { obj, key, .. } => {
            scan_undef_expr(obj, has_cp, calls);
            if let MemberKey::Index(i) = key {
                scan_undef_expr(i, has_cp, calls);
            }
        }
        Expr::New(callee, args) => {
            scan_undef_expr(callee, has_cp, calls);
            for a in args {
                scan_undef_expr(a, has_cp, calls);
            }
        }
        Expr::AssignVal(t, v)
        | Expr::LogicalAssign {
            target: t,
            value: v,
            ..
        } => {
            scan_undef_expr(t, has_cp, calls);
            scan_undef_expr(v, has_cp, calls);
        }
        Expr::Sequence(es) | Expr::ArrayLit(es) => {
            for x in es {
                scan_undef_expr(x, has_cp, calls);
            }
        }
        Expr::Index(o, i) => {
            scan_undef_expr(o, has_cp, calls);
            scan_undef_expr(i, has_cp, calls);
        }
        Expr::ObjectLit(fs) => {
            for (_, x) in fs {
                scan_undef_expr(x, has_cp, calls);
            }
        }
        Expr::Ternary(c, a, b) => {
            scan_undef_expr(c, has_cp, calls);
            scan_undef_expr(a, has_cp, calls);
            scan_undef_expr(b, has_cp, calls);
        }
        Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
            scan_undef_expr(left, has_cp, calls);
            scan_undef_expr(right, has_cp, calls);
        }
        Expr::OptionalChain { base, steps } => {
            scan_undef_expr(base, has_cp, calls);
            for st in steps {
                match st {
                    anagama_syntax::ChainStep::Field { .. } => {}
                    anagama_syntax::ChainStep::Index { index, .. } => {
                        scan_undef_expr(index, has_cp, calls)
                    }
                    anagama_syntax::ChainStep::Call { args, .. } => {
                        for a in args {
                            scan_undef_expr(a, has_cp, calls);
                        }
                    }
                }
            }
        }
        Expr::FnExpr { body, defaults, .. } => {
            for d in defaults.iter().flatten() {
                scan_undef_expr(d, has_cp, calls);
            }
            scan_undef_stmts(body, has_cp, calls);
        }
        Expr::GeneratorFnExpr(inner) | Expr::AsyncFnExpr(inner) => {
            scan_undef_expr(inner, has_cp, calls)
        }
        Expr::Yield { argument, .. } => {
            if let Some(a) = argument {
                scan_undef_expr(a, has_cp, calls);
            }
        }
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Ident(_)
        | Expr::IncDec { .. }
        | Expr::Hole
        | Expr::RegExp { .. } => {}
    }
}

fn scan_undef_stmts(stmts: &[Stmt], has_cp: &mut bool, calls: &mut BTreeSet<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::With { obj, body, .. } => {
                scan_undef_expr(obj, has_cp, calls);
                scan_undef_stmts(body, has_cp, calls);
            }
            StmtKind::VarDecl { init, .. } => scan_undef_expr(init, has_cp, calls),
            StmtKind::Assign { target, value } => {
                scan_undef_expr(target, has_cp, calls);
                scan_undef_expr(value, has_cp, calls);
            }
            StmtKind::SharedInit { value, .. } => scan_undef_expr(value, has_cp, calls),
            StmtKind::ExprStmt(e) | StmtKind::Throw(e) => scan_undef_expr(e, has_cp, calls),
            StmtKind::Return(Some(e)) => scan_undef_expr(e, has_cp, calls),
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            StmtKind::If { cond, then, els } => {
                scan_undef_expr(cond, has_cp, calls);
                scan_undef_stmts(then, has_cp, calls);
                scan_undef_stmts(els, has_cp, calls);
            }
            StmtKind::While { cond, body } => {
                scan_undef_expr(cond, has_cp, calls);
                scan_undef_stmts(body, has_cp, calls);
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                scan_undef_stmts(std::slice::from_ref(init), has_cp, calls);
                scan_undef_expr(cond, has_cp, calls);
                scan_undef_stmts(std::slice::from_ref(update), has_cp, calls);
                scan_undef_stmts(body, has_cp, calls);
            }
            StmtKind::ForIn { coll, body, .. } => {
                scan_undef_expr(coll, has_cp, calls);
                scan_undef_stmts(body, has_cp, calls);
            }
            StmtKind::Block(ss) => scan_undef_stmts(ss, has_cp, calls),
            StmtKind::Labeled { body, .. } => {
                scan_undef_stmts(std::slice::from_ref(body), has_cp, calls)
            }
            StmtKind::LabeledBreak(_) | StmtKind::LabeledContinue(_) => {}
            StmtKind::FnDecl { body, defaults, .. } => {
                for d in defaults.iter().flatten() {
                    scan_undef_expr(d, has_cp, calls);
                }
                scan_undef_stmts(body, has_cp, calls);
            }
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                scan_undef_stmts(body, has_cp, calls);
                scan_undef_stmts(catch_body, has_cp, calls);
            }
            StmtKind::TryFinally { body, finalizer } => {
                scan_undef_stmts(body, has_cp, calls);
                scan_undef_stmts(finalizer, has_cp, calls);
            }
        }
    }
}

/// PAH55: functions whose Num return may carry the codePointAt sentinel,
/// closed transitively over calls.
fn undef_return_fns(syntax: &SyntaxModule) -> BTreeSet<String> {
    let mut direct = BTreeSet::new();
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for f in &syntax.functions {
        let mut has = false;
        let mut calls = BTreeSet::new();
        scan_undef_stmts(&f.body, &mut has, &mut calls);
        if has {
            direct.insert(f.name.clone());
        }
        edges.insert(f.name.clone(), calls);
    }
    let mut set = direct;
    loop {
        let mut changed = false;
        for (f, calls) in &edges {
            if !set.contains(f) && calls.iter().any(|c| set.contains(c)) {
                set.insert(f.clone());
                changed = true;
            }
        }
        if !changed {
            return set;
        }
    }
}

/// PAH61: syntactic taint test for a direct call argument. Conservative:
/// a member/index read may load the marker from a bare F64 slot.
fn expr_maybe_undef(e: &Expr, fns: &BTreeSet<String>, names: &BTreeSet<String>) -> bool {
    match e {
        Expr::Call(callee, args) => {
            if matches!(&**callee, Expr::Member(_, m) if m == "codePointAt") {
                return true;
            }
            if let Expr::Ident(n) = &**callee
                && fns.contains(n)
            {
                return true;
            }
            args.iter().any(|a| expr_maybe_undef(a, fns, names))
        }
        Expr::Ident(n) => names.contains(n),
        Expr::Member(..) | Expr::Index(..) => true,
        Expr::Ternary(_, a, b) => {
            expr_maybe_undef(a, fns, names) || expr_maybe_undef(b, fns, names)
        }
        Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
            expr_maybe_undef(left, fns, names) || expr_maybe_undef(right, fns, names)
        }
        Expr::OptionalChain { base, .. } => expr_maybe_undef(base, fns, names),
        Expr::TypeCast(a, _) => expr_maybe_undef(a, fns, names),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn taint_scan_expr(
    e: &Expr,
    sigs: &BTreeMap<String, (Vec<Ty>, Ty)>,
    fns: &BTreeSet<String>,
    names: &mut BTreeSet<String>,
    param_fns: &mut BTreeSet<String>,
    changed: &mut bool,
) {
    match e {
        Expr::WithRef { fallback, .. } => {
            taint_scan_expr(fallback, sigs, fns, names, param_fns, changed)
        }
        Expr::WithUpdate { target, .. } => {
            taint_scan_expr(target, sigs, fns, names, param_fns, changed)
        }
        Expr::Call(callee, args) => {
            if let Expr::Ident(g) = &**callee
                && let Some((ptys, _)) = sigs.get(g)
                && args.iter().enumerate().any(|(i, a)| {
                    matches!(ptys.get(i), Some(Ty::Num)) && expr_maybe_undef(a, fns, names)
                })
                && param_fns.insert(g.clone())
            {
                *changed = true;
            }
            taint_scan_expr(callee, sigs, fns, names, param_fns, changed);
            for a in args {
                taint_scan_expr(a, sigs, fns, names, param_fns, changed);
            }
        }
        Expr::AssignVal(t, v)
        | Expr::LogicalAssign {
            target: t,
            value: v,
            ..
        } => {
            if let Expr::Ident(n) = &**t
                && expr_maybe_undef(v, fns, names)
                && names.insert(n.clone())
            {
                *changed = true;
            }
            taint_scan_expr(t, sigs, fns, names, param_fns, changed);
            taint_scan_expr(v, sigs, fns, names, param_fns, changed);
        }
        Expr::BinOp(_, a, b) => {
            taint_scan_expr(a, sigs, fns, names, param_fns, changed);
            taint_scan_expr(b, sigs, fns, names, param_fns, changed);
        }
        Expr::UnaryNeg(a)
        | Expr::UnaryPlus(a)
        | Expr::UnaryNot(a)
        | Expr::UnaryBitNot(a)
        | Expr::Spread(a)
        | Expr::Delete(a)
        | Expr::Await(a)
        | Expr::TemplateString(a)
        | Expr::Typeof(a)
        | Expr::Member(a, _)
        | Expr::TypeCast(a, _) => taint_scan_expr(a, sigs, fns, names, param_fns, changed),
        Expr::IncDecMember { obj, key, .. } => {
            taint_scan_expr(obj, sigs, fns, names, param_fns, changed);
            if let MemberKey::Index(i) = key {
                taint_scan_expr(i, sigs, fns, names, param_fns, changed);
            }
        }
        Expr::New(callee, args) => {
            taint_scan_expr(callee, sigs, fns, names, param_fns, changed);
            for a in args {
                taint_scan_expr(a, sigs, fns, names, param_fns, changed);
            }
        }
        Expr::Sequence(es) | Expr::ArrayLit(es) => {
            for x in es {
                taint_scan_expr(x, sigs, fns, names, param_fns, changed);
            }
        }
        Expr::Index(o, i) => {
            taint_scan_expr(o, sigs, fns, names, param_fns, changed);
            taint_scan_expr(i, sigs, fns, names, param_fns, changed);
        }
        Expr::ObjectLit(fs) => {
            for (_, x) in fs {
                taint_scan_expr(x, sigs, fns, names, param_fns, changed);
            }
        }
        Expr::Ternary(c, a, b) => {
            taint_scan_expr(c, sigs, fns, names, param_fns, changed);
            taint_scan_expr(a, sigs, fns, names, param_fns, changed);
            taint_scan_expr(b, sigs, fns, names, param_fns, changed);
        }
        Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
            taint_scan_expr(left, sigs, fns, names, param_fns, changed);
            taint_scan_expr(right, sigs, fns, names, param_fns, changed);
        }
        Expr::OptionalChain { base, steps } => {
            taint_scan_expr(base, sigs, fns, names, param_fns, changed);
            for st in steps {
                match st {
                    anagama_syntax::ChainStep::Field { .. } => {}
                    anagama_syntax::ChainStep::Index { index, .. } => {
                        taint_scan_expr(index, sigs, fns, names, param_fns, changed)
                    }
                    anagama_syntax::ChainStep::Call { args, .. } => {
                        for a in args {
                            taint_scan_expr(a, sigs, fns, names, param_fns, changed);
                        }
                    }
                }
            }
        }
        Expr::FnExpr { body, defaults, .. } => {
            for d in defaults.iter().flatten() {
                taint_scan_expr(d, sigs, fns, names, param_fns, changed);
            }
            taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
        }
        Expr::GeneratorFnExpr(inner) | Expr::AsyncFnExpr(inner) => {
            taint_scan_expr(inner, sigs, fns, names, param_fns, changed)
        }
        Expr::Yield { argument, .. } => {
            if let Some(a) = argument {
                taint_scan_expr(a, sigs, fns, names, param_fns, changed);
            }
        }
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Ident(_)
        | Expr::IncDec { .. }
        | Expr::Hole
        | Expr::RegExp { .. } => {}
    }
}

fn taint_scan_stmts(
    stmts: &[Stmt],
    sigs: &BTreeMap<String, (Vec<Ty>, Ty)>,
    fns: &BTreeSet<String>,
    names: &mut BTreeSet<String>,
    param_fns: &mut BTreeSet<String>,
    changed: &mut bool,
) {
    for s in stmts {
        match &s.kind {
            StmtKind::With { obj, body, .. } => {
                taint_scan_expr(obj, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
            }
            StmtKind::VarDecl { name, init, .. } => {
                if expr_maybe_undef(init, fns, names) && names.insert(name.clone()) {
                    *changed = true;
                }
                taint_scan_expr(init, sigs, fns, names, param_fns, changed);
            }
            StmtKind::Assign { target, value } => {
                if let Expr::Ident(n) = target
                    && expr_maybe_undef(value, fns, names)
                    && names.insert(n.clone())
                {
                    *changed = true;
                }
                taint_scan_expr(target, sigs, fns, names, param_fns, changed);
                taint_scan_expr(value, sigs, fns, names, param_fns, changed);
            }
            StmtKind::SharedInit { name, value } => {
                if expr_maybe_undef(value, fns, names) && names.insert(name.clone()) {
                    *changed = true;
                }
                taint_scan_expr(value, sigs, fns, names, param_fns, changed);
            }
            StmtKind::ExprStmt(e) | StmtKind::Throw(e) => {
                taint_scan_expr(e, sigs, fns, names, param_fns, changed)
            }
            StmtKind::Return(Some(e)) => taint_scan_expr(e, sigs, fns, names, param_fns, changed),
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            StmtKind::If { cond, then, els } => {
                taint_scan_expr(cond, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(then, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(els, sigs, fns, names, param_fns, changed);
            }
            StmtKind::While { cond, body } => {
                taint_scan_expr(cond, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                taint_scan_stmts(
                    std::slice::from_ref(init.as_ref()),
                    sigs,
                    fns,
                    names,
                    param_fns,
                    changed,
                );
                taint_scan_expr(cond, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(
                    std::slice::from_ref(update.as_ref()),
                    sigs,
                    fns,
                    names,
                    param_fns,
                    changed,
                );
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
            }
            StmtKind::ForIn { coll, body, .. } => {
                taint_scan_expr(coll, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
            }
            StmtKind::Block(ss) => taint_scan_stmts(ss, sigs, fns, names, param_fns, changed),
            StmtKind::Labeled { body, .. } => taint_scan_stmts(
                std::slice::from_ref(body.as_ref()),
                sigs,
                fns,
                names,
                param_fns,
                changed,
            ),
            StmtKind::LabeledBreak(_) | StmtKind::LabeledContinue(_) => {}
            StmtKind::FnDecl { body, defaults, .. } => {
                for d in defaults.iter().flatten() {
                    taint_scan_expr(d, sigs, fns, names, param_fns, changed);
                }
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
            }
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(catch_body, sigs, fns, names, param_fns, changed);
            }
            StmtKind::TryFinally { body, finalizer } => {
                taint_scan_stmts(body, sigs, fns, names, param_fns, changed);
                taint_scan_stmts(finalizer, sigs, fns, names, param_fns, changed);
            }
        }
    }
}

/// PAH61: functions whose `Num` parameters may receive the codePointAt
/// marker from a direct call argument, plus the return-fn set widened
/// so those functions' call results carry the tag. `names` over-
/// approximates tainted locals/parameters across the module.
fn undef_call_summary(
    syntax: &SyntaxModule,
    sigs: &BTreeMap<String, (Vec<Ty>, Ty)>,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut fns = undef_return_fns(syntax);
    let mut param_fns: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut changed = false;
        for f in &syntax.functions {
            taint_scan_stmts(
                &f.body,
                sigs,
                &fns,
                &mut names,
                &mut param_fns,
                &mut changed,
            );
        }
        taint_scan_stmts(
            &syntax.toplevel,
            sigs,
            &fns,
            &mut names,
            &mut param_fns,
            &mut changed,
        );
        for f in &syntax.functions {
            if !param_fns.contains(&f.name) {
                continue;
            }
            if !fns.contains(&f.name) {
                fns.insert(f.name.clone());
                changed = true;
            }
            if let Some((ptys, _)) = sigs.get(&f.name) {
                let this_off = usize::from(
                    f.params
                        .first()
                        .map(|(n, t)| n.starts_with("__this_") && t.is_none())
                        .unwrap_or(false),
                );
                for (i, (n, _)) in f.params.iter().enumerate().skip(this_off) {
                    if matches!(ptys.get(i - this_off), Some(Ty::Num)) && names.insert(n.clone()) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            return (fns, param_fns);
        }
    }
}

pub fn lower_module(
    syntax: &SyntaxModule,
    resolved: &anagama_types::ResolvedTypes,
) -> Result<TirModule, Vec<String>> {
    let mut sb = ShapeBuilder::new();
    // Signatures from resolved dump first (ADR-31: consume RESOLVED types only),
    // falling back per-function to explicit syntax annotations when absent.
    let mut sigs: BTreeMap<String, (Vec<Ty>, Ty)> = BTreeMap::new();
    for f in &syntax.functions {
        if f.generator {
            return Err(vec![
                "generator functions unsupported in sealed tier (D0 only)".to_string(),
            ]);
        }
        let (mut ptys, ret) = match resolved.functions.get(&f.name) {
            Some(sig) => {
                let ptys: Vec<Ty> = sig
                    .params
                    .iter()
                    .map(|p| resolve_str(&mut sb, syntax, p, 0))
                    .collect();
                (ptys, resolve_str(&mut sb, syntax, &sig.ret, 0))
            }
            None => {
                let ptys: Vec<Ty> = f
                    .params
                    .iter()
                    .map(|(_, t)| {
                        t.as_ref()
                            .map(|x| resolve_ty(&mut sb, syntax, resolved, x, 0))
                            .unwrap_or(Ty::Any)
                    })
                    .collect();
                let ret = f
                    .ret
                    .as_ref()
                    .map(|x| resolve_ty(&mut sb, syntax, resolved, x, 0))
                    .unwrap_or(Ty::Any);
                (ptys, ret)
            }
        };
        let has_this = f
            .params
            .first()
            .map(|(n, t)| n.starts_with("__this_") && t.is_none())
            .unwrap_or(false);
        if has_this && ptys.len() < f.params.len() {
            ptys.insert(0, Ty::Any);
        }
        while ptys.len() < f.params.len() {
            ptys.push(Ty::Any);
        }
        if let Some(ri) = f.rest
            && let Some(t) = ptys.get_mut(ri)
            && !matches!(t, Ty::Arr(_))
        {
            let elem = if *t == Ty::Any { Ty::Any } else { t.clone() };
            *t = Ty::Arr(Box::new(elem));
        }
        if has_this && !ptys.is_empty() {
            ptys.remove(0);
        }
        sigs.insert(f.name.clone(), (ptys, ret));
    }
    sigs.insert("main".into(), (vec![], Ty::Void));
    let (undef_fns, undef_param_fns) = undef_call_summary(syntax, &sigs);
    // T0 oracle: refine an `any`-declared function return when the body
    // syntactically summarises to one concrete type (e.g. a factory that
    // returns an arrow), so calls through that value keep a usable type.
    loop {
        let mut changed = false;
        for f in &syntax.functions {
            let Some((ptys, ret)) = sigs.get(&f.name).cloned() else {
                continue;
            };
            if ret != Ty::Any {
                continue;
            }
            let mut ptys_full = ptys.clone();
            if f.params
                .first()
                .map(|(n, t)| n.starts_with("__this_") && t.is_none())
                .unwrap_or(false)
            {
                ptys_full.insert(0, Ty::Any);
            }
            let summary = top_fn_ret_summary(
                syntax,
                resolved,
                &mut sb,
                &sigs,
                &undef_fns,
                &f.name,
                &ptys_full,
                &f.defaults,
                &f.body,
            );
            if summary != Ty::Any && summary != Ty::Void {
                sigs.insert(f.name.clone(), (ptys, summary));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut errors: Vec<String> = Vec::new();
    let mut functions: Vec<Function> = Vec::new();
    // Nested function bodies generated while lowering function
    // expressions (closure-conversion slice).
    let pending_fns: std::rc::Rc<std::cell::RefCell<Vec<(String, Function)>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let nested_seq: std::rc::Rc<std::cell::Cell<u32>> = std::rc::Rc::new(std::cell::Cell::new(0));
    for f in &syntax.functions {
        let (params, ret) = sigs[&f.name].clone();
        match lower_function(
            syntax,
            resolved,
            &mut sb,
            &sigs,
            &undef_fns,
            &undef_param_fns,
            &f.name,
            &f.body,
            &params,
            ret.clone(),
            &pending_fns,
            &nested_seq,
        ) {
            Ok(fn_) => functions.push(fn_),
            Err(e) => errors.push(format!("{}: {e}", f.name)),
        }
    }
    if !syntax.toplevel.is_empty() || true {
        match lower_function(
            syntax,
            resolved,
            &mut sb,
            &sigs,
            &undef_fns,
            &undef_param_fns,
            "main",
            &syntax.toplevel,
            &[],
            Ty::Void,
            &pending_fns,
            &nested_seq,
        ) {
            Ok(mut mf) => {
                // main only included if there is top-level code or no functions declare it.
                if mf.blocks.iter().any(|b| !b.insts.is_empty()) || functions.is_empty() {
                    functions.push(std::mem::replace(
                        &mut mf,
                        Function {
                            name: "main".into(),
                            params: vec![],
                            ret: Ty::Void,
                            blocks: vec![],
                            value_count: 0,
                            slots: 0,
                            rest: None,
                            source: None,
                        },
                    ));
                }
            }
            Err(e) => errors.push(format!("main: {e}")),
        }
    }
    // Drain nested function bodies (lowering one may enqueue more).
    while let Some((_, f)) = pending_fns.borrow_mut().pop() {
        functions.push(f);
    }
    if errors.is_empty() {
        Ok(TirModule {
            shapes: sb.shapes,
            functions,
            file: syntax.module_path.clone(),
            is_module: syntax.is_module,
        })
    } else {
        Err(errors)
    }
}

/// `var`-declared names in a function body (function-scoped, hoisted).
fn collect_var_names(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::VarDecl {
                name, is_var: true, ..
            } => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            StmtKind::If { then, els, .. } => {
                collect_var_names(then, out);
                collect_var_names(els, out);
            }
            StmtKind::While { body, .. } => collect_var_names(body, out),
            StmtKind::For {
                init, update, body, ..
            } => {
                collect_var_names(std::slice::from_ref(init.as_ref()), out);
                collect_var_names(std::slice::from_ref(update.as_ref()), out);
                collect_var_names(body, out);
            }
            StmtKind::ForIn {
                name, is_var, body, ..
            } => {
                if *is_var && !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
                collect_var_names(body, out);
            }
            StmtKind::Block(ss) => collect_var_names(ss, out),
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                collect_var_names(body, out);
                collect_var_names(catch_body, out);
            }
            StmtKind::TryFinally { body, finalizer } => {
                collect_var_names(body, out);
                collect_var_names(finalizer, out);
            }
            StmtKind::Labeled { body, .. } => {
                collect_var_names(std::slice::from_ref(body.as_ref()), out)
            }
            _ => {}
        }
    }
}

/// Does this statement complete by returning (or throwing) on every path?
fn stmt_always_returns(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Return(_) | StmtKind::Throw(_) => true,
        StmtKind::Block(ss) => stmts_always_return(ss),
        StmtKind::If { then, els, .. } => {
            !els.is_empty() && stmts_always_return(then) && stmts_always_return(els)
        }
        StmtKind::Labeled { body, .. } => stmt_always_returns(body),
        StmtKind::TryCatch {
            body, catch_body, ..
        } => stmts_always_return(body) && stmts_always_return(catch_body),
        StmtKind::TryFinally { body, finalizer } => {
            stmts_always_return(body) || stmts_always_return(finalizer)
        }
        _ => false,
    }
}

fn stmts_always_return(ss: &[Stmt]) -> bool {
    ss.iter().any(stmt_always_returns)
}

/// Every name bound in a function body (any declaration kind; nested
/// function bodies are separate scopes and are skipped).
fn collect_bound_names(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::VarDecl { name, .. } => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            StmtKind::FnDecl { name, .. } => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            StmtKind::ForIn { name, body, .. } => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
                collect_bound_names(body, out);
            }
            StmtKind::If { then, els, .. } => {
                collect_bound_names(then, out);
                collect_bound_names(els, out);
            }
            StmtKind::While { body, .. } => collect_bound_names(body, out),
            StmtKind::For {
                init, update, body, ..
            } => {
                collect_bound_names(std::slice::from_ref(init.as_ref()), out);
                collect_bound_names(std::slice::from_ref(update.as_ref()), out);
                collect_bound_names(body, out);
            }
            StmtKind::Block(ss) => collect_bound_names(ss, out),
            StmtKind::Labeled { body, .. } => {
                collect_bound_names(std::slice::from_ref(body.as_ref()), out)
            }
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => {
                collect_bound_names(body, out);
                if let Some(p) = param
                    && !out.iter().any(|n| n == p)
                {
                    out.push(p.clone());
                }
                collect_bound_names(catch_body, out);
            }
            StmtKind::TryFinally { body, finalizer } => {
                collect_bound_names(body, out);
                collect_bound_names(finalizer, out);
            }
            _ => {}
        }
    }
}

/// Every `VarDecl` name in a function body (any declaration kind), not
/// descending into nested function expressions.
fn collect_var_decl_all(stmts: &[Stmt], out: &mut Vec<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::VarDecl { name, .. } => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
            }
            StmtKind::If { then, els, .. } => {
                collect_var_decl_all(then, out);
                collect_var_decl_all(els, out);
            }
            StmtKind::While { body, .. } => collect_var_decl_all(body, out),
            StmtKind::For {
                init, update, body, ..
            } => {
                collect_var_decl_all(std::slice::from_ref(init.as_ref()), out);
                collect_var_decl_all(std::slice::from_ref(update.as_ref()), out);
                collect_var_decl_all(body, out);
            }
            StmtKind::ForIn { name, body, .. } => {
                if !out.iter().any(|n| n == name) {
                    out.push(name.clone());
                }
                collect_var_decl_all(body, out);
            }
            StmtKind::Block(ss) => collect_var_decl_all(ss, out),
            StmtKind::Labeled { body, .. } => {
                collect_var_decl_all(std::slice::from_ref(body.as_ref()), out)
            }
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                collect_var_decl_all(body, out);
                collect_var_decl_all(catch_body, out);
            }
            StmtKind::TryFinally { body, finalizer } => {
                collect_var_decl_all(body, out);
                collect_var_decl_all(finalizer, out);
            }
            _ => {}
        }
    }
}

/// All nested `FnDecl` statements in a function body (hoisted).
fn collect_fn_decls(stmts: &[Stmt], out: &mut Vec<Stmt>) {
    for s in stmts {
        match &s.kind {
            StmtKind::FnDecl { .. } => out.push(s.clone()),
            StmtKind::If { then, els, .. } => {
                collect_fn_decls(then, out);
                collect_fn_decls(els, out);
            }
            StmtKind::While { body, .. } => collect_fn_decls(body, out),
            StmtKind::For {
                init, update, body, ..
            } => {
                collect_fn_decls(std::slice::from_ref(init.as_ref()), out);
                collect_fn_decls(std::slice::from_ref(update.as_ref()), out);
                collect_fn_decls(body, out);
            }
            StmtKind::ForIn { body, .. } => collect_fn_decls(body, out),
            StmtKind::Block(ss) => collect_fn_decls(ss, out),
            StmtKind::Labeled { body, .. } => {
                collect_fn_decls(std::slice::from_ref(body.as_ref()), out)
            }
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                collect_fn_decls(body, out);
                collect_fn_decls(catch_body, out);
            }
            StmtKind::TryFinally { body, finalizer } => {
                collect_fn_decls(body, out);
                collect_fn_decls(finalizer, out);
            }
            _ => {}
        }
    }
}

fn free_name(name: &str, bound: &[String], free: &mut Vec<String>) {
    if !bound.iter().any(|b| b == name) && !free.iter().any(|f| f == name) {
        free.push(name.to_string());
    }
}

/// Free identifiers of an expression; nested function expressions
/// contribute their own transitive free list.
fn free_expr(e: &Expr, bound: &mut Vec<String>, free: &mut Vec<String>) {
    match e {
        Expr::WithRef { obj, fallback, .. } => {
            free_name(obj, bound, free);
            free_expr(fallback, bound, free);
        }
        Expr::WithUpdate { target, .. } => free_expr(target, bound, free),
        Expr::Ident(n) => free_name(n, bound, free),
        Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Hole
        | Expr::RegExp { .. } => {}
        Expr::BinOp(_, a, b) => {
            free_expr(a, bound, free);
            free_expr(b, bound, free);
        }
        Expr::UnaryNeg(a)
        | Expr::UnaryPlus(a)
        | Expr::UnaryNot(a)
        | Expr::UnaryBitNot(a)
        | Expr::Typeof(a)
        | Expr::TypeCast(a, _)
        | Expr::TemplateString(a)
        | Expr::Spread(a)
        | Expr::Delete(a)
        | Expr::Await(a) => free_expr(a, bound, free),
        Expr::IncDec { name, .. } => free_name(name, bound, free),
        Expr::IncDecMember { obj, key, .. } => {
            free_expr(obj, bound, free);
            if let MemberKey::Index(i) = key {
                free_expr(i, bound, free);
            }
        }
        Expr::Call(c, args) | Expr::New(c, args) => {
            free_expr(c, bound, free);
            for a in args {
                free_expr(a, bound, free);
            }
        }
        Expr::Member(o, _) => free_expr(o, bound, free),
        Expr::Index(o, i) => {
            free_expr(o, bound, free);
            free_expr(i, bound, free);
        }
        Expr::ObjectLit(fs) => {
            for (_, v) in fs {
                free_expr(v, bound, free);
            }
        }
        Expr::ArrayLit(es) | Expr::Sequence(es) => {
            for e in es {
                free_expr(e, bound, free);
            }
        }
        Expr::Ternary(a, b, c) => {
            free_expr(a, bound, free);
            free_expr(b, bound, free);
            free_expr(c, bound, free);
        }
        Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
            free_expr(left, bound, free);
            free_expr(right, bound, free);
        }
        Expr::OptionalChain { base, steps } => {
            free_expr(base, bound, free);
            for st in steps {
                match st {
                    anagama_syntax::ChainStep::Field { .. } => {}
                    anagama_syntax::ChainStep::Index { index, .. } => free_expr(index, bound, free),
                    anagama_syntax::ChainStep::Call { args, .. } => {
                        for a in args {
                            free_expr(a, bound, free);
                        }
                    }
                }
            }
        }
        Expr::LogicalAssign { target, value, .. } | Expr::AssignVal(target, value) => {
            free_expr(target, bound, free);
            free_expr(value, bound, free);
        }
        Expr::Yield { argument, .. } => {
            if let Some(a) = argument {
                free_expr(a, bound, free);
            }
        }
        Expr::FnExpr {
            params,
            body,
            defaults,
            ..
        } => {
            for n in fn_expr_free_vars(params, defaults, body) {
                free_name(&n, bound, free);
            }
        }
        Expr::GeneratorFnExpr(inner) | Expr::AsyncFnExpr(inner) => free_expr(inner, bound, free),
    }
}

fn free_stmts(stmts: &[Stmt], bound: &mut Vec<String>, free: &mut Vec<String>) {
    for s in stmts {
        match &s.kind {
            StmtKind::With { obj, name, body } => {
                free_expr(obj, bound, free);
                let n = bound.len();
                bound.push(name.clone());
                free_stmts(body, bound, free);
                bound.truncate(n);
            }
            StmtKind::VarDecl { name, init, .. } => {
                free_expr(init, bound, free);
                if !bound.iter().any(|b| b == name) {
                    bound.push(name.clone());
                }
            }
            StmtKind::Assign { target, value } => {
                free_expr(value, bound, free);
                free_expr(target, bound, free);
            }
            StmtKind::ExprStmt(e) | StmtKind::Return(Some(e)) => free_expr(e, bound, free),
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            StmtKind::LabeledBreak(_) | StmtKind::LabeledContinue(_) => {}
            StmtKind::If { cond, then, els } => {
                free_expr(cond, bound, free);
                free_stmts(then, bound, free);
                free_stmts(els, bound, free);
            }
            StmtKind::While { cond, body } => {
                free_expr(cond, bound, free);
                free_stmts(body, bound, free);
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                free_stmts(std::slice::from_ref(init.as_ref()), bound, free);
                free_expr(cond, bound, free);
                free_stmts(body, bound, free);
                free_stmts(std::slice::from_ref(update.as_ref()), bound, free);
            }
            StmtKind::ForIn {
                name, coll, body, ..
            } => {
                free_expr(coll, bound, free);
                if !bound.iter().any(|b| b == name) {
                    bound.push(name.clone());
                }
                free_stmts(body, bound, free);
            }
            StmtKind::Block(ss) => free_stmts(ss, bound, free),
            StmtKind::Labeled { body, .. } => {
                free_stmts(std::slice::from_ref(body.as_ref()), bound, free)
            }
            StmtKind::FnDecl {
                name,
                params,
                body,
                defaults,
                ..
            } => {
                let mut inner_bound = params.clone();
                let mut inner_free = Vec::new();
                for d in defaults.iter().flatten() {
                    free_expr(d, &mut inner_bound, &mut inner_free);
                }
                free_stmts(body, &mut inner_bound, &mut inner_free);
                for n in inner_free {
                    free_name(&n, bound, free);
                }
                if !bound.iter().any(|b| b == name) {
                    bound.push(name.clone());
                }
            }
            StmtKind::Throw(e) => free_expr(e, bound, free),
            StmtKind::SharedInit { name, value } => {
                free_expr(value, bound, free);
                free_name(name, bound, free);
            }
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => {
                free_stmts(body, bound, free);
                let depth = bound.len();
                if let Some(p) = param {
                    bound.push(p.clone());
                }
                free_stmts(catch_body, bound, free);
                bound.truncate(depth);
            }
            StmtKind::TryFinally { body, finalizer } => {
                free_stmts(body, bound, free);
                free_stmts(finalizer, bound, free);
            }
        }
    }
}

/// Free variables of a function expression body (parameters bound; `var`
/// declarations hoisted to function scope).
fn fn_expr_free_vars(params: &[String], defaults: &[Option<Expr>], body: &[Stmt]) -> Vec<String> {
    let mut bound: Vec<String> = params.to_vec();
    let mut free: Vec<String> = Vec::new();
    for d in defaults.iter().flatten() {
        free_expr(d, &mut bound, &mut free);
    }
    let mut vars = Vec::new();
    collect_var_names(body, &mut vars);
    for v in vars {
        if !bound.iter().any(|b| b == &v) {
            bound.push(v);
        }
    }
    free_stmts(body, &mut bound, &mut free);
    free
}

/// Names bound in this function (parameters or local declarations) that
/// a nested function expression captures.
fn captured_by_nested(params: &[String], body: &[Stmt]) -> BTreeSet<String> {
    let mut own: Vec<String> = params.to_vec();
    collect_bound_names(body, &mut own);
    let mut caps: BTreeSet<String> = BTreeSet::new();
    fn scan_expr(e: &Expr, own: &[String], caps: &mut BTreeSet<String>) {
        match e {
            Expr::FnExpr {
                params,
                body,
                defaults,
                ..
            } => {
                for n in fn_expr_free_vars(params, defaults, body) {
                    if own.iter().any(|o| o == &n) {
                        caps.insert(n);
                    }
                }
            }
            Expr::GeneratorFnExpr(inner) | Expr::AsyncFnExpr(inner) => scan_expr(inner, own, caps),
            Expr::BinOp(_, a, b) => {
                scan_expr(a, own, caps);
                scan_expr(b, own, caps);
            }
            Expr::UnaryNeg(a)
            | Expr::UnaryPlus(a)
            | Expr::UnaryNot(a)
            | Expr::UnaryBitNot(a)
            | Expr::Typeof(a)
            | Expr::TypeCast(a, _)
            | Expr::TemplateString(a)
            | Expr::Spread(a)
            | Expr::Delete(a)
            | Expr::Await(a) => scan_expr(a, own, caps),
            Expr::IncDecMember { obj, key, .. } => {
                scan_expr(obj, own, caps);
                if let MemberKey::Index(i) = key {
                    scan_expr(i, own, caps);
                }
            }
            Expr::Call(c, args) | Expr::New(c, args) => {
                scan_expr(c, own, caps);
                for a in args {
                    scan_expr(a, own, caps);
                }
            }
            Expr::Member(o, _) => scan_expr(o, own, caps),
            Expr::Index(o, i) => {
                scan_expr(o, own, caps);
                scan_expr(i, own, caps);
            }
            Expr::ObjectLit(fs) => {
                for (_, v) in fs {
                    scan_expr(v, own, caps);
                }
            }
            Expr::ArrayLit(es) | Expr::Sequence(es) => {
                for e in es {
                    scan_expr(e, own, caps);
                }
            }
            Expr::Ternary(a, b, c) => {
                scan_expr(a, own, caps);
                scan_expr(b, own, caps);
                scan_expr(c, own, caps);
            }
            Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
                scan_expr(left, own, caps);
                scan_expr(right, own, caps);
            }
            Expr::OptionalChain { base, steps } => {
                scan_expr(base, own, caps);
                for st in steps {
                    match st {
                        anagama_syntax::ChainStep::Field { .. } => {}
                        anagama_syntax::ChainStep::Index { index, .. } => {
                            scan_expr(index, own, caps)
                        }
                        anagama_syntax::ChainStep::Call { args, .. } => {
                            for a in args {
                                scan_expr(a, own, caps);
                            }
                        }
                    }
                }
            }
            Expr::LogicalAssign { target, value, .. } | Expr::AssignVal(target, value) => {
                scan_expr(target, own, caps);
                scan_expr(value, own, caps);
            }
            Expr::Yield {
                argument: Some(a), ..
            } => scan_expr(a, own, caps),
            Expr::WithRef { obj, fallback, .. } => {
                if !own.iter().any(|o| o == obj) {
                    caps.insert(obj.clone());
                }
                scan_expr(fallback, own, caps);
            }
            Expr::WithUpdate { target, .. } => scan_expr(target, own, caps),
            _ => {}
        }
    }
    fn scan_stmts(stmts: &[Stmt], own: &[String], caps: &mut BTreeSet<String>) {
        for s in stmts {
            match &s.kind {
                StmtKind::With { obj, body, .. } => {
                    scan_expr(obj, own, caps);
                    scan_stmts(body, own, caps);
                }
                StmtKind::VarDecl { init, .. } => scan_expr(init, own, caps),
                StmtKind::Assign { target, value } => {
                    scan_expr(target, own, caps);
                    scan_expr(value, own, caps);
                }
                StmtKind::ExprStmt(e) | StmtKind::Return(Some(e)) | StmtKind::Throw(e) => {
                    scan_expr(e, own, caps)
                }
                StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
                StmtKind::LabeledBreak(_) | StmtKind::LabeledContinue(_) => {}
                StmtKind::If { cond, then, els } => {
                    scan_expr(cond, own, caps);
                    scan_stmts(then, own, caps);
                    scan_stmts(els, own, caps);
                }
                StmtKind::While { cond, body } => {
                    scan_expr(cond, own, caps);
                    scan_stmts(body, own, caps);
                }
                StmtKind::For {
                    init,
                    cond,
                    update,
                    body,
                } => {
                    scan_stmts(std::slice::from_ref(init.as_ref()), own, caps);
                    scan_expr(cond, own, caps);
                    scan_stmts(body, own, caps);
                    scan_stmts(std::slice::from_ref(update.as_ref()), own, caps);
                }
                StmtKind::ForIn { coll, body, .. } => {
                    scan_expr(coll, own, caps);
                    scan_stmts(body, own, caps);
                }
                StmtKind::Block(ss) => scan_stmts(ss, own, caps),
                StmtKind::Labeled { body, .. } => {
                    scan_stmts(std::slice::from_ref(body.as_ref()), own, caps)
                }
                StmtKind::TryCatch {
                    body, catch_body, ..
                } => {
                    scan_stmts(body, own, caps);
                    scan_stmts(catch_body, own, caps);
                }
                StmtKind::TryFinally { body, finalizer } => {
                    scan_stmts(body, own, caps);
                    scan_stmts(finalizer, own, caps);
                }
                StmtKind::SharedInit { value, .. } => scan_expr(value, own, caps),
                StmtKind::FnDecl {
                    params,
                    body,
                    defaults,
                    ..
                } => {
                    for n in fn_expr_free_vars(params, defaults, body) {
                        if own.iter().any(|o| o == &n) {
                            caps.insert(n);
                        }
                    }
                }
            }
        }
    }
    scan_stmts(body, &own, &mut caps);
    caps
}

/// Syntactic return summary for a top-level function when its declared
/// type is `any`: infer the body with the declared parameter types.
#[allow(clippy::too_many_arguments)]
fn top_fn_ret_summary(
    syntax: &SyntaxModule,
    resolved: &anagama_types::ResolvedTypes,
    sb: &mut ShapeBuilder,
    sigs: &BTreeMap<String, (Vec<Ty>, Ty)>,
    undef_fns: &BTreeSet<String>,
    name: &str,
    param_tys: &[Ty],
    defaults: &[Option<Expr>],
    body: &[Stmt],
) -> Ty {
    let param_names: Vec<String> = syntax
        .function(name)
        .map(|f| f.params.iter().map(|(n, _)| n.clone()).collect())
        .unwrap_or_default();
    let pending_fns = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let nested_seq = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut lower = FnLower {
        syntax,
        resolved,
        sb,
        sigs,
        blocks: vec![Block {
            params: vec![],
            param_ids: vec![],
            insts: vec![],
            term: Terminator::Return(None),
        }],
        cur: 0,
        next_id: param_names.len() as u32,
        ret_ty: Ty::Any,
        loops: Vec::new(),
        undef_vals: BTreeSet::new(),
        undef_fns,
        slots: 0,
        slot_stack: Vec::new(),
        handler_depth: 0,
        finally_sites: 0,
        pending_resumes: Vec::new(),
        lex_scopes: Vec::new(),
        captured: BTreeSet::new(),
        cells: BTreeMap::new(),
        preboxed: BTreeSet::new(),
        pending_fns,
        nested_seq,
        call_sites: std::collections::HashMap::new(),
        call_cursor: std::collections::HashMap::new(),
        error_aliases: BTreeSet::new(),
    };
    let outer: Env = Vec::new();
    lower.fn_ret_summary(&outer, &param_names, defaults, body, Some(param_tys))
}

#[allow(clippy::too_many_arguments)]
fn lower_function(
    syntax: &SyntaxModule,
    resolved: &anagama_types::ResolvedTypes,
    sb: &mut ShapeBuilder,
    sigs: &BTreeMap<String, (Vec<Ty>, Ty)>,
    undef_fns: &BTreeSet<String>,
    undef_param_fns: &BTreeSet<String>,
    name: &str,
    body: &[Stmt],
    param_tys: &[Ty],
    ret_ty: Ty,
    pending_fns: &std::rc::Rc<std::cell::RefCell<Vec<(String, Function)>>>,
    nested_seq: &std::rc::Rc<std::cell::Cell<u32>>,
) -> Result<Function, String> {
    let param_names: Vec<String> = if name == "main" {
        vec![]
    } else {
        syntax
            .function(name)
            .map(|f| f.params.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default()
    };
    let mut lower = FnLower {
        syntax,
        resolved,
        sb,
        sigs,
        blocks: vec![Block {
            params: vec![],
            param_ids: vec![],
            insts: vec![],
            term: Terminator::Return(None),
        }],
        cur: 0,
        next_id: param_tys.len() as u32,
        ret_ty: ret_ty.clone(),
        loops: Vec::new(),
        undef_vals: BTreeSet::new(),
        undef_fns,
        slots: 0,
        slot_stack: Vec::new(),
        handler_depth: 0,
        finally_sites: 0,
        pending_resumes: Vec::new(),
        lex_scopes: Vec::new(),
        captured: captured_by_nested(&param_names, body),
        cells: BTreeMap::new(),
        preboxed: BTreeSet::new(),
        pending_fns: pending_fns.clone(),
        nested_seq: nested_seq.clone(),
        call_sites: {
            let span_name = if name == "main" {
                "__anagama_toplevel__"
            } else {
                name
            };
            let mut m: std::collections::HashMap<String, Vec<anagama_syntax::SourceLoc>> =
                std::collections::HashMap::new();
            for (caller, label, loc) in &syntax.source_spans.calls {
                if caller == span_name {
                    m.entry(label.clone()).or_default().push(*loc);
                }
            }
            m
        },
        call_cursor: std::collections::HashMap::new(),
        error_aliases: BTreeSet::new(),
    };
    let rest = if name == "main" {
        None
    } else {
        syntax.function(name).and_then(|f| f.rest)
    };
    let mut ptys: Vec<Ty> = param_tys.to_vec();
    if syntax
        .function(name)
        .and_then(|f| f.params.first())
        .map(|(n, t)| n.starts_with("__this_") && t.is_none())
        .unwrap_or(false)
    {
        ptys.insert(0, Ty::Any);
    }
    while ptys.len() < param_names.len() {
        ptys.push(Ty::Any);
    }
    lower.next_id = ptys.len() as u32;
    if let Some(ri) = rest
        && let Some(t) = ptys.get_mut(ri)
        && !matches!(t, Ty::Arr(_))
    {
        let elem = if *t == Ty::Any { Ty::Any } else { t.clone() };
        *t = Ty::Arr(Box::new(elem));
    }
    let mut env: Env = Vec::new();
    for (i, (n, ty)) in param_names.iter().zip(ptys.iter()).enumerate() {
        let id = i as u32;
        if lower.captured.contains(n) {
            let box_id = lower.emit(Op::ArrayNew { values: vec![id] }, true);
            lower.cells.insert(n.clone(), ty.clone());
            env.push((n.clone(), (ty.clone(), box_id)));
        } else {
            env.push((n.clone(), (ty.clone(), id)));
        }
    }
    // PAH61: a Num parameter that a direct call passes a marked value
    // into carries the same undefined tag inside the callee.
    if undef_param_fns.contains(name) {
        for (i, ty) in ptys.iter().enumerate() {
            if *ty == Ty::Num {
                lower.mark_undef(i as u32);
            }
        }
    }
    let defaults: Vec<Option<Expr>> = if name == "main" {
        Vec::new()
    } else {
        syntax
            .function(name)
            .map(|f| f.defaults.clone())
            .unwrap_or_default()
    };
    lower.emit_param_defaults(&mut env, &param_names, &defaults)?;
    lower.hoist_entry(&mut env, body)?;
    lower.lower_stmts(&mut env, body)?;
    // Epilogue: every placeholder Return(None) in a non-void function (fallthrough
    // and unreachable tails) becomes a default return; verifier requires it.
    if ret_ty != Ty::Void {
        let targets: Vec<usize> = lower
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b.term, Terminator::Return(None)))
            .map(|(i, _)| i)
            .collect();
        for bi in targets {
            lower.cur = bi;
            let d = lower.default_const(&ret_ty.clone());
            lower.blocks[bi].term = Terminator::Return(Some(d));
        }
    }
    let value_count = lower.next_id;
    Ok(Function {
        name: name.to_string(),
        params: param_names.into_iter().zip(ptys.iter().cloned()).collect(),
        ret: ret_ty,
        blocks: lower.blocks,
        value_count,
        slots: lower.slots,
        rest,
        source: syntax.function(name).and_then(|f| f.source.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn lower(src: &str) -> TirModule {
        let out = anagama_syntax::parse_source(src);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let resolved = anagama_types::from_syntax(&out.module, "test");
        let m = lower_module(&out.module, &resolved).unwrap_or_else(|e| panic!("{e:?}"));
        anagama_tir::validate(&m).unwrap_or_else(|e| panic!("validate: {e:?}\n{}", m.to_text()));
        m
    }
    #[test]
    fn fib_lowers() {
        let m = lower(
            "export function fib(n: number): number { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\nconsole.log(fib(10));\n",
        );
        assert!(m.function("fib").is_some());
        assert!(m.function("main").is_some());
        assert!(m.to_text().contains("Call"));
    }
    #[test]
    fn any_null_return_fallthrough_uses_const_null() {
        let m = lower("function side(): any { return null; }\nconsole.log(side());\n");
        let f = m.function("side").unwrap();
        assert_eq!(f.ret, Ty::Null);
        let op = |id: u32| {
            f.blocks
                .iter()
                .flat_map(|b| b.insts.iter())
                .find(|i| i.dst == Some(id))
                .map(|i| &i.op)
                .unwrap()
        };
        let returns: Vec<_> = f
            .blocks
            .iter()
            .filter_map(|b| match &b.term {
                Terminator::Return(Some(id)) => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(returns.len(), 2);
        for id in returns {
            assert!(matches!(op(id), Op::ConstNull), "{:?}", op(id));
        }
    }

    #[test]
    fn deep_binop_chain_lowers_on_test_thread() {
        // 500-term binop chain (just under the syntax converter
        // guard): sealed lowering recurses over the converted
        // tree without aborting, and the TIR validates (Batch EA
        // small-stack probe). The recursion depth is close to the
        // default libtest stack, so the work runs on an explicit
        // 32 MiB thread to be independent of the environment's
        // stack limit (pre-existing overflow at 8 MiB).
        let handle = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let src = format!(
                    "export function f(): number {{ return {}; }}\n",
                    "1+".repeat(500) + "1"
                );
                let out = anagama_syntax::parse_source(&src);
                assert!(out.errors.is_empty(), "{:?}", out.errors);
                let resolved = anagama_types::from_syntax(&out.module, "test");
                let m = lower_module(&out.module, &resolved).unwrap();
                anagama_tir::validate(&m).unwrap();
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn obj_and_union_lower() {
        let m = lower(
            "export type U = {kind: string, v: number} | {kind: string, w: number};\nexport function get(u: U): number { if (u.kind === \"a\") { return u.v; } return u.w; }\nconsole.log(get({kind: \"a\", v: 3}));\n",
        );
        assert!(!m.shapes.is_empty());
    }

    #[test]
    fn map_set_lower_to_t0_ops() {
        let m = lower(
            "const m = new Map([[\"a\", 1]]);\n\
             m.set(\"b\", 2);\n\
             console.log(m.size);\n\
             console.log(m.get(\"a\"));\n\
             console.log(m.has(\"b\"));\n\
             m.delete(\"a\");\n\
             const s = new Set([1, 2]);\n\
             s.add(3);\n\
             console.log(s.size);\n\
             console.log(s.has(2));\n\
             s.delete(1);\n",
        );
        let text = m.to_text();
        for op in [
            "MapNew",
            "MapSet",
            "MapGet",
            "MapHas",
            "MapDelete",
            "SetNew",
            "SetAdd",
            "SetHas",
            "SetDelete",
            "CollSize",
        ] {
            assert!(text.contains(op), "missing {op} in\n{text}");
        }
    }

    #[test]
    fn map_set_methods_on_annotated_binding() {
        // The annotation resolves to the same T0 collection tag, so
        // methods dispatch without an initializer to infer from.
        let m = lower(
            "export function f(m: Map<string, number>): number { m.set(\"x\", 1); return m.get(\"x\") as number; }\nconsole.log(f(new Map()));\n",
        );
        assert!(m.to_text().contains("MapSet"));
    }

    #[test]
    fn parse_ty_str_function_type_edges() {
        let fn_num = TyExpr::Fn(Box::new(TyExpr::Num));
        assert_eq!(parse_ty_str("(x: number) => number"), fn_num);
        assert_eq!(parse_ty_str("new (x: number) => number"), fn_num);
        assert_eq!(parse_ty_str("{ (x: number): number }"), fn_num);
        assert_eq!(parse_ty_str("{ new (x: number): number }"), fn_num);
        let union = TyExpr::Union(vec![fn_num.clone(), TyExpr::Named("null".into())]);
        assert_eq!(parse_ty_str("((x: number) => number) | null"), union);
        assert_eq!(parse_ty_str(&union.to_string()), union);
    }

    #[test]
    fn dynamic_function_values_lower_to_t0_ops() {
        // Any-typed function values flow through locals, params, object
        // fields, array elements, returns and indirect calls using the
        // T0 dynamic access/truthiness ops.
        let m = lower(
            "function top(x: number): number { return x + 1; }\n\
             const tf: any = top;\n\
             function apply(cb: any, v: number): any { if (cb) { return cb(v); } return v; }\n\
             const o: any = {};\n\
             o.f = (x: number): number => x + 2;\n\
             const k: string = \"f\";\n\
             console.log(apply(o.f, 1), o[k](2), tf(3));\n\
             const a: any = [1, (x: number): number => x + 4];\n\
             a[1] = (x: number): number => x + 5;\n\
             const u: any | null = (x: number): number => x + 6;\n\
             const flag: boolean = true;\n\
             const t: any = flag ? (x: number): number => x + 7 : 5;\n\
             console.log(a[1](1), u(2), t(3));\n",
        );
        let text = m.to_text();
        for op in [
            "FnRef",
            "ClosureNew",
            "CallValue",
            "FieldGetDyn",
            "FieldSetDyn",
            "IndexGetDyn",
            "IndexSetDyn",
            "TruthyDyn",
        ] {
            assert!(text.contains(op), "missing {op} in\n{text}");
        }
    }

    #[test]
    fn dynamic_function_arith_typeof_and_keys_lower() {
        let m = lower(
            "type NF = ((x: number) => number) | number;\n\
             const flag: boolean = true;\n\
             const u: NF = flag ? (x: number): number => x + 1 : 9;\n\
             console.log(u + 1, u > 5, typeof u, u === null);\n\
             function run(cb?: (x: number) => number): string { return typeof cb; }\n\
             console.log(run());\n\
             const o: any = { b: 1 };\n\
             o.a = 2;\n\
             console.log(Object.keys(o).join(\",\"));\n",
        );
        let text = m.to_text();
        for op in ["DynArith", "DynCmp", "TypeOfDyn", "ObjectKeysDyn"] {
            assert!(text.contains(op), "missing {op} in\n{text}");
        }
    }

    #[test]
    fn dynamic_loose_equality_and_collection_keys_lower() {
        let m = lower(
            "const a: any = 1;\n\
             const b: any = \"1\";\n\
             console.log(a == b, a != b);\n\
             const xs = [10, 20];\n\
             console.log(Object.keys(xs).join(\",\"), Object.values(xs).length);\n\
             const s: any = \"hi\";\n\
             console.log(s + 1, +s);\n",
        );
        let text = m.to_text();
        for op in ["LooseEqDyn", "ObjectKeysDyn", "DynArith"] {
            assert!(text.contains(op), "missing {op} in\n{text}");
        }
    }

    #[test]
    fn map_set_dynamic_dispatch_and_spread_lower() {
        // A Map reached through an `any` slot dispatches its methods on
        // the runtime value, and `[...x]` materializes through
        // IterToArray + ArrConcat.
        let m = lower(
            "const box = new Map();\n\
             box.set(\"m\", new Map());\n\
             const m = box.get(\"m\");\n\
             m.set(\"a\", 1);\n\
             console.log(m.size);\n\
             const s = new Set([1, 2]);\n\
             const a = [...s];\n\
             console.log(a.length);\n",
        );
        let text = m.to_text();
        for op in ["CollMethodDyn", "IterToArray", "ArrConcat"] {
            assert!(text.contains(op), "missing {op} in\n{text}");
        }
    }
}
