//! `anagama-lower-dyn`: D0 skeleton (Q1 row 3 decision, ADR-50) — a bytecode
//! interpreter for the *untyped* numeric/control/string/object subset.
//! This is the D-tier semantic oracle in embryo: stack-machine bytecode
//! over tagged values (reusing anagama-interp's `Value`), direct names only.
//! NOT full ES semantics: no prototypes, getters, closures, `this`, or
//! JSON (explicit errors, never silent wrong answers).

pub mod d1;

use anagama_interp::Value;
use anagama_syntax::{BinOpKind, Expr, Stmt, StmtKind, SyntaxModule};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq)]
pub enum ByteInst {
    ConstNum(f64),
    ConstBool(bool),
    ConstStr(String),
    ConstVoid,
    /// Batch PAF: array-literal elision hole.
    ConstHole,
    ConstNull,
    LoadLocal(u32),
    StoreLocal(u32),
    /// Declaration store (VarDecl/ForIn key/catch param/FnDecl):
    /// initializes a TDZ slot without the TDZ-write check.
    StoreLocalDecl(u32),
    Dup,
    Dup2,
    Pop,
    BinOp(BinOpKind),
    Neg,
    Not,
    Jump(u32),
    JumpIfFalse(u32),
    Call {
        func: u32,
        argc: u32,
    },
    /// Memoized zero-capture closure creation for top-level
    /// function references-as-values (Batch FO): the same
    /// template always yields the same ClosureVal, preserving
    /// identity and shared `.prototype` across loads. Distinct
    /// from MakeClosure (per-execution freshness for nested
    /// declarations / factory-produced functions).
    MakeClosureMemo {
        func: u32,
    },
    MakeClosure {
        func: u32,
        ncaptures: u32,
    },
    CallValue {
        argc: u32,
    },
    /// Direct call with spreads: stack = seg0, arr1, seg1, ..., arrk,
    /// segk where counts[i] = len(seg_i) (len = spreads+1).
    CallSpread {
        func: u32,
        counts: Vec<u32>,
    },
    /// Value call with spreads (callee below the arg block).
    CallValueSpread {
        counts: Vec<u32>,
    },
    /// `new fv(args)`: stack = fv, args..., obj (ObjectNew on top).
    NewCallValue {
        argc: u32,
    },
    /// Method call callee.member(args): stack = recv, fv, args...
    CallValueThis {
        argc: u32,
    },
    /// Method call with spreads (recv below fv below arg block).
    CallValueThisSpread {
        counts: Vec<u32>,
    },
    /// console.log with spreads (same stack layout as CallSpread).
    PrintSpread {
        counts: Vec<u32>,
    },
    /// TDZ read of a later/self parameter from a default (Node
    /// ReferenceError class).
    TdzThrow,
    Intrinsic(u8),
    /// Batch OQ numeric predicate: 0-3 strict Number.*
    /// (mirrors anagama-tir NUMPRED_*), 4/5 coercing global
    /// isNaN/isFinite. D0 delegates to the existing sentinels.
    NumPred(u8),
    /// Batch PU2: Array.isArray(x) -> Bool (FF30 sentinel).
    ArrayIsArray,
    /// Batch OU: parse/conversion of a string value.
    /// mode 0 ToNumber, 1 parseFloat, 2 parseInt; has_radix
    /// means a radix value sits under the source on the stack.
    ParseNum {
        mode: u8,
        has_radix: bool,
    },
    HostIo(u8),
    ArrCallSpread {
        method: String,
        counts: Vec<u32>,
    },
    StrCallSpread {
        method: String,
        counts: Vec<u32>,
    },
    IntrinsicSpread {
        code: u8,
        counts: Vec<u32>,
    },
    HostIoSpread {
        kind: u8,
        counts: Vec<u32>,
    },
    /// JSON.stringify pop -> serialized string (or Void at top level);
    /// indent is the per-level unit (empty = compact) for a literal
    /// space; `space` means the raw space value was pushed instead and
    /// the gap is derived at runtime (json_gap).
    JsonStringify {
        indent: String,
        has_replacer: bool,
        space: bool,
    },
    /// JSON.parse pop Str -> Value (SyntaxError-class Err on bad input).
    JsonParse,
    /// JSON.parse with a static cast shape (Batch FD): D0 parses
    /// dynamically (ignores the shape); D1 emits JSON_PARSE with
    /// the interned dyn shape id.
    JsonParseShape {
        shape: u32,
    },
    /// Object.keys(0)/values(1)/entries(2) — pop obj -> Arr.
    ObjectKeys {
        mode: u8,
    },
    /// Object.is(a, b) SameValue -> Bool.
    ObjectIs,
    SetupTry {
        catch_pc: u32,
    },
    EndTry,
    Throw,
    Return,
    Print {
        argc: u32,
    },
    ArrayNew {
        len: u32,
    },
    ArrayGet,
    ArraySet,
    ArrayLen,
    /// `.length` member access: Arr/Str -> length; Obj -> own
    /// "length" field (missing reads undefined, as in JS).
    MemberLength,
    /// Integer-to-string materialization for for-in key bindings.
    IntToStr,
    /// JS ToNumber (unary plus, Batch FR): Num identity, Bool 1/0,
    /// Str parsed (trim, empty=0, hex/Infinity), Null 0, else NaN.
    ToNumber,
    /// JS ToString(x) via Value::to_display (the `String()` builtin).
    ToString,
    /// Batch PAH: template substitution (string-hint ToString;
    /// Symbol operands throw — distinct from ToString builtin).
    ToStringHint,
    /// Jump if popped value is undefined (Void) — default-param prologue.
    JumpIfUndefined(u32),
    /// Jump if popped value is nullish (Void/Tdz) — logical assign.
    JumpIfNullish(u32),
    /// Swap top two stack values.
    Swap,
    /// Pop value, push JS typeof string.
    Typeof,
    /// Push the cell itself (for closure capture of a cell local).
    LoadCell(u32),
    LoadGlobal(u32),
    /// LoadGlobal that degrades TDZ to Void (closure capture loads:
    /// creation must not throw for a TDZ binding).
    LoadGlobalCapture(u32),
    StoreGlobal(u32),
    /// Replace locals[i] with a fresh cell (per-iteration loop-body
    /// bindings: closures from prior iterations keep their cell).
    ReboxLocal(u32),
    /// Fresh cell carrying locals[i]'s current value (per-iteration
    /// loop-variable bindings: the next iteration's env copies the
    /// previous value, closures keep their iteration's cell).
    ReboxLocalKeep(u32),
    /// Patch locals[target]'s closure capture[capture] to
    /// locals[value_local] (FnDecl self/mutual recursion after
    /// hoisted creation).
    BindCapture {
        target: u32,
        capture: u32,
        value_local: u32,
    },
    /// Pops coll, then idx; pushes the idx-th enumerable key as a
    /// string (array/string: the index; object: the idx-th field
    /// name in shape order). For-in key materialization.
    ForInKey,
    /// Length for for-in bounds: array/string length, object field
    /// count (distinct from ArrayLen so `obj.length` stays a field
    /// read, not a field count).
    CollLen,
    /// Direct string-method call on a receiver (toUpperCase, toLowerCase,
    /// trim, includes, slice). Receiver is below the args on the stack.
    /// Object receivers fall back to calling the same-named field.
    StrCall {
        method: String,
        argc: u32,
    },
    /// Direct array-method call (push/pop/join/indexOf); receiver below
    /// args on the stack. Object receivers fall back to the same-named
    /// closure field; String receivers support indexOf only.
    ArrCall {
        method: String,
        argc: u32,
    },
    ObjectNew {
        shape: u32,
    },
    FieldGet(String),
    FieldSet(String),
    FieldSetKeep(String),
    DeleteField(String),
    DeleteIndex,
    ArraySetKeep,
    FieldSetDup(String),
    ArraySetDup,
    /// Direct `eval(src)` (Batch FO): evaluates the string as an
    /// expression (fallback: statements) in a fresh frame seeded
    /// with same-named caller locals/globals (reads; writes to
    /// seeded copies do not write back — documented subset).
    Eval,
    /// `require(spec)` (Batch FR): loads a CJS/relative module
    /// via the host, executes it with isolated globals, pushes
    /// its `module.exports`.
    Require,
    /// Push current `module.exports` top (Batch FR).
    LoadExports,
    /// Pop value into current `module.exports` top (Batch FR).
    StoreExports,
    /// RegExp literal (Batch FT): validated + boxed as an Arr
    /// tagged __anagama_regex with [pattern, flags] elems.
    MakeRegExp {
        pattern: String,
        flags: String,
    },
    /// Method dispatch for exec/test on regex receivers (Batch
    /// FT); Obj receivers fall back to field-method calls.
    /// Stack: [recv, args...].
    BuiltinMethod {
        method: String,
        argc: u32,
    },
    /// Push a builtin global singleton (Batch FR): kind 0 =
    /// Number (sentinel fn), 1 = Math ( sentinel-fn fields obj).
    LoadBuiltin {
        kind: u8,
    },
    /// Push the builtin `Object` constructor singleton (Batch
    /// FP, instanceof RHS only): a sentinel-func Fn whose
    /// prototype is the shared Object.prototype anchor.
    BuiltinObject,
    /// `Function(params..., body)` / `new Function(...)` (Batch
    /// FO): runtime-compiles a function from string parts.
    FunctionCtor {
        argc: u32,
    },
}

#[derive(Debug, Clone)]
pub struct DynFn {
    pub name: String,
    pub params: Vec<String>,
    pub locals: Vec<String>,
    /// Parallel to locals: true = boxed cell local (live capture).
    pub cell_locals: Vec<bool>,
    /// Index of the rest parameter in locals, if any.
    pub rest_index: Option<usize>,
    /// 1 when locals[0] is the implicit `this` slot (constructor
    /// templates whose body references `this`); params includes it.
    pub this_offset: usize,
    /// Arrow templates cannot be used with `new`.
    pub non_constructible: bool,
    /// Strict-mode function code: plain calls keep `this` as
    /// undefined (null/undefined from call/apply are not coerced to
    /// the global object).
    pub strict: bool,
    /// Home module exports cell (Batch GE): set for templates
    /// of required modules so `exports`/`module.exports`
    /// resolve against the defining module, not the caller.
    pub home_exports: Option<usize>,
    pub code: Vec<ByteInst>,
}

#[derive(Debug, Clone)]
pub struct DynModule {
    pub functions: Vec<DynFn>,
    /// Field kinds for JSON.parse cast shapes by dyn shape id
    /// (Batch FD; D0 ignores, D1 seeds Obj field kinds).
    pub(crate) shape_kinds: std::collections::HashMap<u32, Vec<crate::d1::Kind>>,
    /// Top-level declared names shared as globals (VarDecl + FnDecl
    /// at module top level, post-rename).
    pub globals: Vec<String>,
    /// Parallel to `globals`: true for `var`-declared globals
    /// (hoisted-undefined init instead of TDZ, Batch GV).
    pub globals_var: Vec<bool>,
    /// Interned field-name lists (hidden-class shapes); object values
    /// carry the shape id in `Value::Obj.shape`.
    pub shapes: Vec<Vec<String>>,
}

impl DynModule {
    pub fn function(&self, name: &str) -> Option<&DynFn> {
        self.functions.iter().find(|f| f.name == name)
    }
}

/// Mapped `arguments` aliasing (sloppy simple parameter lists): the
/// arguments object's indexed elements alias the named parameters in
/// both directions. `id` is the arguments array allocation identity,
/// `slot` the frame local holding it, `base` the first parameter local,
/// and `active` records indices whose mapping still holds (`delete
/// arguments[i]` breaks it permanently).
struct MappedArgs {
    id: u64,
    slot: usize,
    base: usize,
    count: usize,
    active: Vec<bool>,
}

/// Array allocation id behind a local (peels a captured cell).
fn local_arr_id(v: &Value) -> Option<u64> {
    match v {
        Value::Arr(a) => Some(a.borrow().id),
        Value::Cell(c) => match &*c.borrow() {
            Value::Arr(a) => Some(a.borrow().id),
            _ => None,
        },
        _ => None,
    }
}

/// The array value behind a local (peels a captured cell).
fn local_arr(v: &Value) -> Option<Rc<RefCell<anagama_interp::ArrVal>>> {
    match v {
        Value::Arr(a) => Some(a.clone()),
        Value::Cell(c) => match &*c.borrow() {
            Value::Arr(a) => Some(a.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Read a local slot, unboxing a captured cell.
fn local_read(locals: &[Value], i: usize, cells: &[bool]) -> Value {
    let v = locals.get(i).cloned().unwrap_or(Value::Void);
    if cells.get(i).copied().unwrap_or(false) {
        match v {
            Value::Cell(c) => c.borrow().clone(),
            other => other,
        }
    } else {
        v
    }
}

/// Write a local slot, unboxing a captured cell.
fn local_write(locals: &mut [Value], i: usize, cells: &[bool], v: Value) {
    if let Some(slot) = locals.get_mut(i) {
        if cells.get(i).copied().unwrap_or(false) {
            if let Value::Cell(c) = slot {
                *c.borrow_mut() = v;
            } else {
                *slot = v;
            }
        } else {
            *slot = v;
        }
    }
}

struct Lower {
    fn_index: HashMap<String, u32>,
    shapes: Vec<Vec<String>>,
    shape_kinds: std::collections::HashMap<u32, Vec<crate::d1::Kind>>,
    templates: Rc<RefCell<Vec<(u32, DynFn)>>>,
    next_template: Rc<Cell<u32>>,
    code: Vec<ByteInst>,
    locals: Vec<String>,
    /// Local names captured by nested closures (boxed as cells).
    cell_names: Vec<String>,
    /// Global name -> DynVm.globals index (top-level declarations).
    global_index: std::collections::HashMap<String, u32>,
    /// Names declared in THIS frame (excl. globals): globals resolve
    /// to LoadGlobal only when not frame-declared.
    declared: Vec<String>,
    tmp_seq: u32,
    /// FnDecl names hoisted by the innermost enclosing stmts()
    /// call (Batch GV): stmt() skips re-emitting those so a
    /// declaration has exactly one closure identity.
    hoisted_here: Vec<String>,
    loops: Vec<LoopCtx>,
    pending_labels: Vec<String>,
    errors: Vec<String>,
    try_depth: usize,
}

struct LoopCtx {
    #[allow(dead_code)]
    start: usize,
    try_depth: usize,
    breaks: Vec<usize>,
    continues: Vec<usize>,
    /// Labels attached to this context (loop or labeled block).
    labels: Vec<String>,
    /// false for labeled blocks (continue to them is an error;
    /// unlabeled break/continue skip them).
    is_loop: bool,
}

impl Lower {
    fn emit(&mut self, inst: ByteInst) -> usize {
        self.code.push(inst);
        self.code.len() - 1
    }
    fn global_slot(&self, name: &str) -> Option<u32> {
        if self.declared.iter().any(|d| d == name) {
            None
        } else {
            self.global_index.get(name).copied()
        }
    }
    fn local(&mut self, name: &str) -> u32 {
        if let Some(i) = self.locals.iter().position(|n| n == name) {
            return i as u32;
        }
        self.locals.push(name.to_string());
        (self.locals.len() - 1) as u32
    }
    /// Collect `var`-declared names in a function body (Batch LM):
    /// descended statement lists only (nested fns excluded).
    fn collect_var_names(stmts: &[Stmt], out: &mut Vec<String>) {
        for s in stmts {
            match &s.kind {
                StmtKind::VarDecl {
                    name, is_var: true, ..
                } => {
                    if !out.contains(name) {
                        out.push(name.clone());
                    }
                }
                StmtKind::If { then, els, .. } => {
                    Self::collect_var_names(then, out);
                    Self::collect_var_names(els, out);
                }
                StmtKind::While { body, .. } => Self::collect_var_names(body, out),
                StmtKind::For {
                    init, update, body, ..
                } => {
                    Self::collect_var_names(std::slice::from_ref(init.as_ref()), out);
                    Self::collect_var_names(std::slice::from_ref(update.as_ref()), out);
                    Self::collect_var_names(body, out);
                }
                StmtKind::ForIn { body, .. } => Self::collect_var_names(body, out),
                StmtKind::Block(inner) => Self::collect_var_names(inner, out),
                StmtKind::TryCatch {
                    body, catch_body, ..
                } => {
                    Self::collect_var_names(body, out);
                    Self::collect_var_names(catch_body, out);
                }
                StmtKind::Labeled { body, .. } => {
                    Self::collect_var_names(std::slice::from_ref(body.as_ref()), out)
                }
                _ => {}
            }
        }
    }

    /// Emit `var` undefined-inits at fn entry (Batch LM),
    /// skipping params/captures/globals already handled.
    fn emit_var_inits(&mut self, body: &[Stmt], skip: &[String]) {
        let mut names: Vec<String> = Vec::new();
        Self::collect_var_names(body, &mut names);
        for name in names {
            if skip.contains(&name) || self.global_slot(&name).is_some() {
                continue;
            }
            let i = self.local(&name);
            self.emit(ByteInst::ConstVoid);
            self.emit(ByteInst::StoreLocalDecl(i));
        }
    }

    fn collect_locals(stmts: &[Stmt], locals: &mut Vec<String>) {
        for s in stmts {
            match &s.kind {
                StmtKind::VarDecl { name, .. } => {
                    if !locals.contains(name) {
                        locals.push(name.clone());
                    }
                }
                StmtKind::If { then, els, .. } => {
                    Self::collect_locals(then, locals);
                    Self::collect_locals(els, locals);
                }
                StmtKind::While { body, .. } => Self::collect_locals(body, locals),
                StmtKind::For { init, body, .. } => {
                    Self::collect_locals(std::slice::from_ref(init.as_ref()), locals);
                    Self::collect_locals(body, locals);
                }
                StmtKind::ForIn { name, body, .. } => {
                    if !locals.contains(name) {
                        locals.push(name.clone());
                    }
                    Self::collect_locals(body, locals);
                }
                StmtKind::Block(ss) => Self::collect_locals(ss, locals),
                StmtKind::Labeled { body, .. } => {
                    Self::collect_locals(std::slice::from_ref(body.as_ref()), locals)
                }
                StmtKind::FnDecl { name, body, .. } => {
                    if !locals.contains(name) {
                        locals.push(name.clone());
                    }
                    Self::collect_locals(body, locals);
                }
                _ => {}
            }
        }
    }
    /// Default-parameter prologue: for each param with a default,
    /// if the slot is still undefined, evaluate and store. A default
    /// referencing itself or a later param is a TDZ error (Node
    /// ReferenceError): emit TdzThrow on that path instead.
    fn emit_defaults(
        &mut self,
        defaults: &[Option<Expr>],
        param_names: &[String],
        this_offset: usize,
    ) {
        for (i, d) in defaults.iter().enumerate() {
            if let Some(e) = d {
                let li = (i + this_offset) as u32;
                self.emit(ByteInst::LoadLocal(li));
                let jf = self.emit(ByteInst::JumpIfUndefined(u32::MAX));
                let j = self.emit(ByteInst::Jump(u32::MAX));
                let def_start = self.code.len() as u32;
                self.code[jf] = ByteInst::JumpIfUndefined(def_start);
                let probe = Stmt {
                    id: 0,
                    kind: StmtKind::ExprStmt(e.clone()),
                };
                let free = free_vars(
                    &[probe],
                    &param_names[..i.min(param_names.len())],
                    &self.fn_index,
                );
                let tdz = free
                    .iter()
                    .any(|n| param_names[i.min(param_names.len())..].contains(n));
                if tdz {
                    self.emit(ByteInst::TdzThrow);
                } else {
                    self.expr(e);
                    self.emit(ByteInst::StoreLocal(li));
                }
                let end = self.code.len() as u32;
                self.code[j] = ByteInst::Jump(end);
                let _ = li;
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn closure_expr(
        &mut self,
        params: &[String],
        body: &[Stmt],
        rest: Option<usize>,
        defaults: &[Option<Expr>],
        arrow: bool,
        strict: bool,
        self_name: Option<&str>,
    ) -> Vec<String> {
        let mut captures = fn_free_vars(body, params, defaults, &self.fn_index);
        let _ = self_name;
        let has_this = !arrow && captures.iter().any(|c| c == "this");
        if has_this {
            captures.retain(|c| c != "this");
        }
        let this_offset = if has_this { 1 } else { 0 };
        let tmpl_params: Vec<String> = if has_this {
            let mut v = vec!["this".to_string()];
            v.extend(params.iter().cloned());
            v
        } else {
            params.to_vec()
        };
        let template_idx = self.next_template.get();
        self.next_template.set(template_idx + 1);
        let mut sub_locals: Vec<String> = tmpl_params.clone();
        sub_locals.extend(captures.iter().cloned());
        Lower::collect_locals(body, &mut sub_locals);
        // Template cell locals: names captured by closures nested in
        // the template, plus captures arriving as cells from here.
        let mut sub_cells = captured_names(body, &self.fn_index);
        for cap in &captures {
            if self.cell_names.contains(cap) && !sub_cells.contains(cap) {
                sub_cells.push(cap.clone());
            }
        }
        let mut sub = Lower {
            hoisted_here: Vec::new(),
            fn_index: self.fn_index.clone(),
            shapes: self.shapes.clone(),
            shape_kinds: self.shape_kinds.clone(),
            templates: self.templates.clone(),
            next_template: self.next_template.clone(),
            code: Vec::new(),
            locals: sub_locals.clone(),
            cell_names: sub_cells,
            global_index: self.global_index.clone(),
            tmp_seq: self.tmp_seq,
            // Params always count as frame-declared even when
            // their name matches a global (Batch HE: a for-of
            // local's scope pops before a later arrow param of
            // the same name converts, so the param keeps the
            // plain name and must shadow the global here).
            declared: {
                let mut d: Vec<String> = tmpl_params.clone();
                for n in &sub_locals {
                    if !self.global_index.contains_key(n) && !d.contains(n) {
                        d.push(n.clone());
                    }
                }
                d
            },
            loops: Vec::new(),
            pending_labels: Vec::new(),
            errors: Vec::new(),
            try_depth: 0,
        };
        // Batch LM: var inits before defaults (hoisted reads
        // yield undefined); params/captures excluded.
        let mut skip: Vec<String> = tmpl_params.clone();
        skip.extend(captures.iter().cloned());
        sub.emit_var_inits(body, &skip);
        sub.emit_defaults(defaults, params, this_offset);
        sub.stmts(body);
        sub.emit(ByteInst::ConstVoid);
        sub.emit(ByteInst::Return);
        self.shapes = sub.shapes.clone();
        self.shape_kinds = sub.shape_kinds.clone();
        self.errors.extend(sub.errors.iter().cloned());
        let tmpl = DynFn {
            // Batch GV: source name for fn.name semantics
            // (converter __sN shadow suffixes stripped).
            name: self_name
                .map(|n| {
                    let base = match n.rfind("__s") {
                        Some(i)
                            if !n[i + 3..].is_empty()
                                && n[i + 3..].chars().all(|c| c.is_ascii_digit()) =>
                        {
                            &n[..i]
                        }
                        _ => n,
                    };
                    base.to_string()
                })
                .unwrap_or_else(|| format!("__closure_{template_idx}")),
            params: tmpl_params.clone(),
            locals: sub.locals.clone(),
            cell_locals: sub
                .locals
                .iter()
                .map(|n| sub.cell_names.contains(n))
                .collect(),
            rest_index: rest.map(|r| r + this_offset),
            this_offset,
            non_constructible: arrow,
            strict,
            home_exports: None,
            code: sub.code,
        };
        self.templates.borrow_mut().push((template_idx, tmpl));
        for cap in &captures {
            if let Some(gi) = self.global_slot(cap) {
                self.emit(ByteInst::LoadGlobalCapture(gi));
                continue;
            }
            let i = self.local(cap);
            if self.cell_names.contains(cap) {
                self.emit(ByteInst::LoadCell(i));
            } else {
                self.emit(ByteInst::LoadLocal(i));
            }
        }
        self.emit(ByteInst::MakeClosure {
            func: template_idx,
            ncaptures: captures.len() as u32,
        });
        captures
    }

    fn emit_load_ident(&mut self, n: &str) {
        if let Some(gi) = self.global_slot(n) {
            self.emit(ByteInst::LoadGlobal(gi));
        } else {
            let i = self.local(n);
            self.emit(ByteInst::LoadLocal(i));
        }
    }
    fn emit_store_ident(&mut self, n: &str) {
        if let Some(gi) = self.global_slot(n) {
            self.emit(ByteInst::StoreGlobal(gi));
        } else {
            if !self.locals.iter().any(|x| x == n) {
                self.errors
                    .push(format!("D0: assignment to undeclared name {n} (strict)"));
            }
            let i = self.local(n);
            self.emit(ByteInst::StoreLocal(i));
        }
    }
    fn emit_spread_args(&mut self, args: &[Expr]) {
        for a in args {
            match a {
                Expr::Spread(inner) => self.expr(inner),
                other => self.expr(other),
            }
        }
    }
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Num(n) => {
                self.emit(ByteInst::ConstNum(*n));
            }
            Expr::Str(s) => {
                self.emit(ByteInst::ConstStr(s.clone()));
            }
            Expr::Bool(b) => {
                self.emit(ByteInst::ConstBool(*b));
            }
            Expr::Ident(n) => {
                // `null` cannot be declared in JS: never a local
                // (Batch FT arrow-frame fix).
                if n == "null" {
                    self.emit(ByteInst::ConstNull);
                } else if let Some(gi) = self.global_slot(n) {
                    self.emit(ByteInst::LoadGlobal(gi));
                } else if n == "__anagama_iter_array__" {
                    // Batch NK: array-literal spread conversion.
                    self.emit(ByteInst::LoadBuiltin { kind: 42 });
                } else if n.starts_with("__anagama_accessor") {
                    // Batch HY: generated accessor-field tagger.
                    self.emit(ByteInst::LoadBuiltin { kind: 33 });
                } else if n == "Number"
                    || n == "Math"
                    || n == "Array"
                    || n == "isFinite"
                    || n == "isNaN"
                    || n == "parseFloat"
                    || n == "parseInt"
                    || n == "encodeURIComponent"
                    || n == "decodeURIComponent"
                    || n == "encodeURI"
                    || n == "decodeURI"
                    || n == "String"
                    || n == "Object"
                    || n == "Error"
                    || n == "TypeError"
                    || n == "RangeError"
                    || n == "SyntaxError"
                    || n == "ReferenceError"
                    || n == "URIError"
                    || n == "Boolean"
                    || n == "process"
                    || n == "Promise"
                    || n == "queueMicrotask"
                    || n == "crypto"
                    || n == "structuredClone"
                    || n == "Uint8Array"
                    || n == "setTimeout"
                    || n == "setImmediate"
                    || n == "clearImmediate"
                    || n == "clearTimeout"
                    || n == "setInterval"
                    || n == "clearInterval"
                    || n == "RegExp"
                    || n == "Buffer"
                    || n == "Map"
                    || n == "Set"
                    || n == "WeakMap"
                    || n == "WeakSet"
                    || n == "WeakRef"
                    || n == "FinalizationRegistry"
                    || n == "Function"
                    || n == "Date"
                    || n == "Reflect"
                    || n == "global"
                    || n == "globalThis"
                    || n == "Symbol"
                    || n == "ArrayBuffer"
                {
                    // Batch FR/FT builtin globals (user
                    // declarations were renamed away in the
                    // converter).
                    self.emit(ByteInst::LoadBuiltin {
                        kind: match n.as_str() {
                            "Number" => 0,
                            "Math" => 1,
                            "Array" => 2,
                            "isFinite" => 3,
                            "parseFloat" => 5,
                            "parseInt" => 6,
                            "encodeURIComponent" => 7,
                            "decodeURIComponent" => 8,
                            "encodeURI" => 9,
                            "decodeURI" => 10,
                            "String" => 11,
                            "Object" => 12,
                            "Error" => 13,
                            "TypeError" => 14,
                            "RangeError" => 15,
                            "SyntaxError" => 16,
                            "ReferenceError" => 17,
                            "URIError" => 18,
                            "process" => 19,
                            "Buffer" => 20,
                            "RegExp" => 24,
                            "Map" => 25,
                            "Set" => 26,
                            "WeakMap" => 27,
                            "WeakSet" => 28,
                            "Function" => 29,
                            "Date" => 30,
                            "Reflect" => 31,
                            "global" | "globalThis" => 32,
                            "Symbol" => 34,
                            "ArrayBuffer" => 35,
                            "Promise" => 22,
                            "queueMicrotask" => 23,
                            "crypto" => 43,
                            "structuredClone" => 44,
                            "Uint8Array" => 45,
                            "WeakRef" => 46,
                            "FinalizationRegistry" => 47,
                            "setTimeout" => 36,
                            "setImmediate" => 40,
                            "clearImmediate" => 41,
                            "clearTimeout" => 37,
                            "setInterval" => 38,
                            "clearInterval" => 39,
                            "Boolean" => 21,
                            _ => 4,
                        },
                    });
                } else if n == "exports" {
                    // CJS `exports` alias for module.exports
                    // (Batch GB; user decls renamed in converter).
                    self.emit(ByteInst::LoadExports);
                } else if n == "module" {
                    // Batch IC/LL: bare `module` ident (freeModule
                    // detection idiom) loads a {exports} wrapper
                    // around the current exports value instead of
                    // a TDZ local slot; `module.exports` member
                    // paths keep their special-casing. The wrapper
                    // makes `module.exports === exports` hold, as
                    // in CJS.
                    self.emit(ByteInst::LoadExports);
                    let names = vec!["exports".to_string()];
                    let shape = match self.shapes.iter().position(|s| *s == names) {
                        Some(i) => i as u32,
                        None => {
                            self.shapes.push(names);
                            (self.shapes.len() - 1) as u32
                        }
                    };
                    self.emit(ByteInst::ObjectNew { shape });
                } else if n == "Infinity" {
                    self.emit(ByteInst::ConstNum(f64::INFINITY));
                } else if n == "NaN" {
                    self.emit(ByteInst::ConstNum(f64::NAN));
                } else if n == "undefined" {
                    // Global undefined binding (user decls were
                    // renamed to undefined__user in the converter;
                    // plain `undefined` also arises from no-init
                    // declarator desugars, Batch GL).
                    self.emit(ByteInst::ConstVoid);
                } else if self.locals.iter().any(|x| x == n) {
                    let i = self.local(n);
                    self.emit(ByteInst::LoadLocal(i));
                } else if let Some(idx) = self.fn_index.get(n).copied() {
                    // Top-level function referenced as a value:
                    // memoized singleton (identity + prototype).
                    self.emit(ByteInst::MakeClosureMemo { func: idx });
                } else {
                    let i = self.local(n);
                    self.emit(ByteInst::LoadLocal(i));
                }
            }
            Expr::Hole => {
                self.emit(ByteInst::ConstHole);
            }
            Expr::Await(_) => {
                self.errors
                    .push("D0: await outside straight-line async desugar unsupported".into());
                self.emit(ByteInst::ConstVoid);
            }
            Expr::Sequence(exprs) => {
                // Batch FT: evaluate all but the last for effect.
                let n = exprs.len();
                for (i, e) in exprs.iter().enumerate() {
                    self.expr(e);
                    if i + 1 < n {
                        self.emit(ByteInst::Pop);
                    }
                }
                if n == 0 {
                    self.emit(ByteInst::ConstVoid);
                }
            }
            Expr::RegExp { pattern, flags } => {
                self.emit(ByteInst::MakeRegExp {
                    pattern: pattern.clone(),
                    flags: flags.clone(),
                });
            }
            Expr::BinOp(op, a, b) => {
                // Batch FP: `x instanceof Object` with no user
                // Object binding uses the builtin singleton.
                let object_rhs = *op == anagama_syntax::BinOpKind::Instanceof
                    && matches!(&**b, Expr::Ident(n) if n == "Object")
                    && self.global_slot("Object").is_none()
                    && !self.locals.iter().any(|x| x == "Object")
                    && !self.fn_index.contains_key("Object");
                self.expr(a);
                if object_rhs {
                    self.emit(ByteInst::BuiltinObject);
                } else {
                    self.expr(b);
                }
                self.emit(ByteInst::BinOp(*op));
            }
            Expr::UnaryPlus(x) => {
                self.expr(x);
                self.emit(ByteInst::ToNumber);
            }
            Expr::UnaryNeg(x) => {
                self.expr(x);
                self.emit(ByteInst::Neg);
            }
            Expr::UnaryNot(x) => {
                self.expr(x);
                self.emit(ByteInst::Not);
            }
            Expr::Typeof(inner) => {
                // typeof on a bare pseudo-global/builtin name is
                // static: the converter keeps the load for names it
                // considers defined (require, module, Math, ...),
                // but most have no Ident lowering and would THROW a
                // TDZ ReferenceError at the load (require in UMD
                // guards). Locals/globals still load (real TDZ
                // semantics); everything else answers statically.
                if let Expr::Ident(n) = &**inner
                    && !self.locals.iter().any(|x| x == n)
                    && self.global_slot(n).is_none()
                {
                    let s = match n.as_str() {
                        "module" | "exports" | "Math" | "JSON" | "console" | "process"
                        | "global" | "globalThis" | "crypto" | "Reflect" | "null" => "object",
                        "undefined" => "undefined",
                        "NaN" | "Infinity" => "number",
                        _ => "function",
                    };
                    self.emit(ByteInst::ConstStr(s.to_string()));
                    return;
                }
                self.expr(inner);
                self.emit(ByteInst::Typeof);
            }
            Expr::TemplateString(inner) => {
                self.expr(inner);
                self.emit(ByteInst::ToStringHint);
            }
            Expr::LogicalAssign { target, op, value } => {
                use anagama_syntax::LogAssignOp;
                match &**target {
                    Expr::Ident(n) => {
                        self.emit_load_ident(n);
                        self.emit(ByteInst::Dup);
                        match op {
                            LogAssignOp::And => {
                                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                                self.emit(ByteInst::Pop);
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit_store_ident(n);
                                let end = self.code.len() as u32;
                                self.code[jf] = ByteInst::JumpIfFalse(end);
                            }
                            LogAssignOp::Or => {
                                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                                let j = self.emit(ByteInst::Jump(u32::MAX));
                                let store_at = self.code.len() as u32;
                                self.code[jf] = ByteInst::JumpIfFalse(store_at);
                                self.emit(ByteInst::Pop);
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit_store_ident(n);
                                let end = self.code.len() as u32;
                                self.code[j] = ByteInst::Jump(end);
                            }
                            LogAssignOp::Nullish => {
                                let jf = self.emit(ByteInst::JumpIfNullish(u32::MAX));
                                let j = self.emit(ByteInst::Jump(u32::MAX));
                                let store_at = self.code.len() as u32;
                                self.code[jf] = ByteInst::JumpIfNullish(store_at);
                                self.emit(ByteInst::Pop);
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit_store_ident(n);
                                let end = self.code.len() as u32;
                                self.code[j] = ByteInst::Jump(end);
                            }
                        }
                    }
                    Expr::Member(obj, f) => {
                        let tmp = format!("__logtmp_o_{}", self.tmp_seq);
                        self.tmp_seq += 1;
                        self.expr(obj);
                        let ti = self.local(&tmp);
                        self.emit(ByteInst::StoreLocalDecl(ti));
                        self.emit(ByteInst::LoadLocal(ti));
                        self.emit(ByteInst::Dup);
                        if f == "length" {
                            self.emit(ByteInst::MemberLength);
                        } else {
                            self.emit(ByteInst::FieldGet(f.clone()));
                        }
                        // stack: [obj, cur]
                        match op {
                            LogAssignOp::And => {
                                self.emit(ByteInst::Dup);
                                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                                self.emit(ByteInst::Pop);
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit(ByteInst::FieldSetKeep(f.clone()));
                                let jend = self.emit(ByteInst::Jump(u32::MAX));
                                let falsy_at = self.code.len() as u32;
                                self.code[jf] = ByteInst::JumpIfFalse(falsy_at);
                                // falsy land: [obj, cur] -> Swap, Pop -> [cur]
                                self.emit(ByteInst::Swap);
                                self.emit(ByteInst::Pop);
                                let end = self.code.len() as u32;
                                self.code[jend] = ByteInst::Jump(end);
                            }
                            LogAssignOp::Or | LogAssignOp::Nullish => {
                                self.emit(ByteInst::Dup);
                                let (jf_idx, store_at_placeholder) = match op {
                                    LogAssignOp::Or => {
                                        let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                                        (jf, true)
                                    }
                                    _ => {
                                        let jf = self.emit(ByteInst::JumpIfNullish(u32::MAX));
                                        (jf, true)
                                    }
                                };
                                let _ = store_at_placeholder;
                                let j = self.emit(ByteInst::Jump(u32::MAX));
                                let store_at = self.code.len() as u32;
                                if matches!(op, LogAssignOp::Or) {
                                    self.code[jf_idx] = ByteInst::JumpIfFalse(store_at);
                                } else {
                                    self.code[jf_idx] = ByteInst::JumpIfNullish(store_at);
                                }
                                self.emit(ByteInst::Pop);
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit(ByteInst::FieldSetKeep(f.clone()));
                                let jend = self.emit(ByteInst::Jump(u32::MAX));
                                let swap_at = self.code.len() as u32;
                                self.code[j] = ByteInst::Jump(swap_at);
                                self.emit(ByteInst::Swap);
                                self.emit(ByteInst::Pop);
                                let end = self.code.len() as u32;
                                self.code[jend] = ByteInst::Jump(end);
                            }
                        }
                    }
                    Expr::Index(obj, idx) => {
                        let tmp_o = format!("__logtmp_o_{}", self.tmp_seq);
                        self.tmp_seq += 1;
                        let tmp_i = format!("__logtmp_i_{}", self.tmp_seq);
                        self.tmp_seq += 1;
                        self.expr(obj);
                        let toi = self.local(&tmp_o);
                        self.emit(ByteInst::StoreLocalDecl(toi));
                        self.expr(idx);
                        let tii = self.local(&tmp_i);
                        self.emit(ByteInst::StoreLocalDecl(tii));
                        self.emit(ByteInst::LoadLocal(toi));
                        self.emit(ByteInst::LoadLocal(tii));
                        self.emit(ByteInst::ArrayGet);
                        match op {
                            LogAssignOp::And => {
                                self.emit(ByteInst::Dup);
                                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                                self.emit(ByteInst::Pop);
                                self.emit(ByteInst::LoadLocal(toi));
                                self.emit(ByteInst::LoadLocal(tii));
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit(ByteInst::ArraySetKeep);
                                let end = self.code.len() as u32;
                                self.code[jf] = ByteInst::JumpIfFalse(end);
                            }
                            LogAssignOp::Or | LogAssignOp::Nullish => {
                                self.emit(ByteInst::Dup);
                                let jf = match op {
                                    LogAssignOp::Or => self.emit(ByteInst::JumpIfFalse(u32::MAX)),
                                    _ => self.emit(ByteInst::JumpIfNullish(u32::MAX)),
                                };
                                let j = self.emit(ByteInst::Jump(u32::MAX));
                                let store_at = self.code.len() as u32;
                                self.code[jf] = if matches!(op, LogAssignOp::Or) {
                                    ByteInst::JumpIfFalse(store_at)
                                } else {
                                    ByteInst::JumpIfNullish(store_at)
                                };
                                self.emit(ByteInst::Pop);
                                self.emit(ByteInst::LoadLocal(toi));
                                self.emit(ByteInst::LoadLocal(tii));
                                self.expr(value);
                                self.emit(ByteInst::Dup);
                                self.emit(ByteInst::ArraySetKeep);
                                let end = self.code.len() as u32;
                                self.code[j] = ByteInst::Jump(end);
                            }
                        }
                    }
                    other => {
                        let _ = other;
                        self.errors
                            .push("D0: logical assignment target unsupported".into());
                        self.emit(ByteInst::ConstVoid);
                    }
                }
            }
            Expr::AssignVal(target, value) => match &**target {
                Expr::Ident(n) => {
                    self.expr(value);
                    if let Some(gi) = self.global_slot(n) {
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::StoreGlobal(gi));
                    } else {
                        if !self.locals.iter().any(|x| x == n) {
                            self.errors
                                .push(format!("D0: assignment to undeclared name {n} (strict)"));
                        }
                        self.emit(ByteInst::Dup);
                        let i = self.local(n);
                        self.emit(ByteInst::StoreLocal(i));
                    }
                }
                Expr::Member(obj, f) => {
                    // Batch FR: `module.exports = v` (unshadowed
                    // `module`) stores into the exports slot.
                    let is_exports = f == "exports"
                        && matches!(&**obj, Expr::Ident(m) if m == "module")
                        && self.global_slot("module").is_none()
                        && !self.fn_index.contains_key("module");
                    if is_exports {
                        self.expr(value);
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::StoreExports);
                    } else {
                        self.expr(obj);
                        self.expr(value);
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::FieldSetKeep(f.clone()));
                    }
                }
                Expr::Index(obj, idx) => {
                    self.expr(obj);
                    self.expr(idx);
                    self.expr(value);
                    self.emit(ByteInst::Dup);
                    self.emit(ByteInst::ArraySetKeep);
                }
                other => {
                    let _ = other;
                    self.errors
                        .push("D0: assignment-expression target unsupported".into());
                    self.emit(ByteInst::ConstVoid);
                }
            },
            Expr::Delete(inner) => match &**inner {
                Expr::Member(obj, f) => {
                    self.expr(obj);
                    self.emit(ByteInst::DeleteField(f.clone()));
                }
                Expr::Index(obj, idx) => {
                    self.expr(obj);
                    self.expr(idx);
                    self.emit(ByteInst::DeleteIndex);
                }
                _ => {
                    self.errors
                        .push("D0: delete of non-member target unsupported".into());
                    self.emit(ByteInst::ConstBool(true));
                }
            },
            Expr::IncDecMember {
                obj,
                key,
                delta,
                prefix,
            } => {
                self.expr(obj);
                match key {
                    anagama_syntax::MemberKey::Field(f) if f == "length" => {
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::MemberLength);
                        // ++/-- apply ToNumeric to the old value.
                        self.emit(ByteInst::ToNumber);
                        if *prefix {
                            self.emit(ByteInst::ConstNum(*delta));
                            self.emit(ByteInst::BinOp(BinOpKind::Add));
                            self.emit(ByteInst::FieldSetDup("length".to_string()));
                        } else {
                            self.emit(ByteInst::Dup);
                            self.emit(ByteInst::ConstNum(*delta));
                            self.emit(ByteInst::BinOp(BinOpKind::Add));
                            self.emit(ByteInst::FieldSetKeep("length".to_string()));
                        }
                    }
                    anagama_syntax::MemberKey::Field(f) => {
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::FieldGet(f.clone()));
                        // ++/-- apply ToNumeric to the old value.
                        self.emit(ByteInst::ToNumber);
                        if *prefix {
                            self.emit(ByteInst::ConstNum(*delta));
                            self.emit(ByteInst::BinOp(BinOpKind::Add));
                            self.emit(ByteInst::FieldSetDup(f.clone()));
                        } else {
                            self.emit(ByteInst::Dup);
                            self.emit(ByteInst::ConstNum(*delta));
                            self.emit(ByteInst::BinOp(BinOpKind::Add));
                            self.emit(ByteInst::FieldSetKeep(f.clone()));
                        }
                    }
                    anagama_syntax::MemberKey::Index(idx) => {
                        self.expr(idx);
                        self.emit(ByteInst::Dup2);
                        self.emit(ByteInst::ArrayGet);
                        // ++/-- apply ToNumeric to the old value.
                        self.emit(ByteInst::ToNumber);
                        if *prefix {
                            // [obj, idx, old] -> [obj, idx, new]; Dup-store.
                            self.emit(ByteInst::ConstNum(*delta));
                            self.emit(ByteInst::BinOp(BinOpKind::Add));
                            self.emit(ByteInst::ArraySetDup);
                        } else {
                            // [obj, idx, old] -> Dup/Add -> [obj, idx, old, new].
                            self.emit(ByteInst::Dup);
                            self.emit(ByteInst::ConstNum(*delta));
                            self.emit(ByteInst::BinOp(BinOpKind::Add));
                            self.emit(ByteInst::ArraySetKeep);
                        }
                    }
                }
            }
            Expr::IncDec {
                name: n,
                delta,
                prefix,
            } => {
                if self.global_slot(n).is_none() && !self.locals.iter().any(|x| x == n) {
                    self.errors
                        .push(format!("D0: increment of undeclared name {n} (strict)"));
                }
                if let Some(gi) = self.global_slot(n) {
                    self.emit(ByteInst::LoadGlobal(gi));
                    // ++/-- apply ToNumeric to the old value.
                    self.emit(ByteInst::ToNumber);
                    if *prefix {
                        self.emit(ByteInst::ConstNum(*delta));
                        self.emit(ByteInst::BinOp(BinOpKind::Add));
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::StoreGlobal(gi));
                    } else {
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::ConstNum(*delta));
                        self.emit(ByteInst::BinOp(BinOpKind::Add));
                        self.emit(ByteInst::StoreGlobal(gi));
                    }
                } else {
                    let i = self.local(n);
                    self.emit(ByteInst::LoadLocal(i));
                    // ++/-- apply ToNumeric to the old value.
                    self.emit(ByteInst::ToNumber);
                    if *prefix {
                        self.emit(ByteInst::ConstNum(*delta));
                        self.emit(ByteInst::BinOp(BinOpKind::Add));
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::StoreLocal(i));
                    } else {
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::ConstNum(*delta));
                        self.emit(ByteInst::BinOp(BinOpKind::Add));
                        self.emit(ByteInst::StoreLocal(i));
                    }
                }
            }
            Expr::Call(callee, args) => {
                // Segment counts around spreads (None = no spread).
                let spread_counts: Option<Vec<u32>> = {
                    let mut counts = Vec::new();
                    let mut cur = 0u32;
                    let mut any = false;
                    for a in args.iter() {
                        if matches!(a, Expr::Spread(_)) {
                            any = true;
                            counts.push(cur);
                            cur = 0;
                        } else {
                            cur += 1;
                        }
                    }
                    if any {
                        counts.push(cur);
                        Some(counts)
                    } else {
                        None
                    }
                };
                // Internal tagged-template object builder: cooked array
                // in, cooked array with `.raw` = raw array out.
                if let Expr::Ident(n) = &**callee
                    && n == "__anagama_template_object__"
                    && spread_counts.is_none()
                    && args.len() == 2
                {
                    self.expr(&args[0]);
                    self.emit(ByteInst::Dup);
                    self.expr(&args[1]);
                    self.emit(ByteInst::FieldSetKeep("raw".to_string()));
                    return;
                }
                if let Expr::Member(obj, m) = &**callee {
                    if m == "log" && matches!(&**obj, Expr::Ident(n) if n == "console") {
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::PrintSpread {
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::Print {
                                    argc: args.len() as u32,
                                });
                            }
                        }
                        self.emit(ByteInst::ConstVoid);
                        return;
                    }
                    if matches!(&**obj, Expr::Ident(n) if n == "Math")
                        && let Some(kind) = anagama_std::IntrinsicKind::from_math_name(m)
                        // Batch NF: the fixed-arity Intrinsic
                        // fast path only matches JS arity;
                        // variadic max/min (and 0-arg calls)
                        // fall through to the sentinel dispatch.
                        && (spread_counts.is_some() || args.len() == kind.arity())
                    {
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::IntrinsicSpread {
                                    code: kind.code(),
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::Intrinsic(kind.code()));
                            }
                        }
                        return;
                    }
                    // Batch OU: Number.parseInt/parseFloat.
                    if matches!(&**obj, Expr::Ident(n) if n == "Number")
                        && spread_counts.is_none()
                        && matches!(m.as_str(), "parseInt" | "parseFloat")
                        && (1..=2).contains(&args.len())
                    {
                        let mode = if m == "parseInt" { 2u8 } else { 1u8 };
                        self.expr(&args[0]);
                        let has_radix = mode == 2 && args.len() == 2;
                        if has_radix {
                            self.expr(&args[1]);
                        }
                        self.emit(ByteInst::ParseNum { mode, has_radix });
                        return;
                    }
                    // Batch OQ: Number.is* predicates.
                    if matches!(&**obj, Expr::Ident(n) if n == "Number")
                        && spread_counts.is_none()
                        && args.len() == 1
                        && let Some(pred) = number_pred_code(m)
                    {
                        self.expr(&args[0]);
                        self.emit(ByteInst::NumPred(pred));
                        return;
                    }
                    if matches!(
                        m.as_str(),
                        "push"
                            | "pop"
                            | "join"
                            | "indexOf"
                            | "concat"
                            | "flat"
                            | "flatMap"
                            | "some"
                            | "every"
                            | "reduce"
                            | "reduceRight"
                            | "find"
                            | "findIndex"
                            | "findLast"
                            | "findLastIndex"
                            | "map"
                            | "sort"
                            | "forEach"
                            | "filter"
                            | "with"
                            | "toSorted"
                            | "toReversed"
                            | "toSpliced"
                    ) {
                        self.expr(obj);
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::ArrCallSpread {
                                    method: m.clone(),
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::ArrCall {
                                    method: m.clone(),
                                    argc: args.len() as u32,
                                });
                            }
                        }
                        return;
                    }
                    if matches!(
                        m.as_str(),
                        "toUpperCase"
                            | "toLowerCase"
                            | "toLocaleUpperCase"
                            | "toLocaleLowerCase"
                            | "trim"
                            | "trimStart"
                            | "trimEnd"
                            | "includes"
                            | "startsWith"
                            | "endsWith"
                            | "slice"
                            | "charAt"
                            | "substring"
                            | "replace"
                            | "replaceAll"
                            | "match"
                            | "matchAll"
                            | "search"
                            | "split"
                            | "charCodeAt"
                            | "lastIndexOf"
                            | "substr"
                            | "repeat"
                            | "codePointAt"
                            | "at"
                            | "padStart"
                            | "padEnd"
                    ) {
                        self.expr(obj);
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::StrCallSpread {
                                    method: m.clone(),
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::StrCall {
                                    method: m.clone(),
                                    argc: args.len() as u32,
                                });
                            }
                        }
                        return;
                    }
                    if spread_counts.is_some() {
                        self.errors
                            .push("D0: spread in JSON.parse calls unsupported".into());
                        self.emit(ByteInst::ConstVoid);
                        return;
                    }
                    if m == "stringify" && matches!(&**obj, Expr::Ident(n) if n == "JSON") {
                        if args.is_empty() || args.len() > 3 || spread_counts.is_some() {
                            self.errors
                                .push("D0: JSON.stringify arity/spread unsupported".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        let has_replacer = args.len() >= 2;
                        // Literal spaces keep the precomputed gap; any
                        // other value is evaluated and converted at
                        // runtime by the spec's gap step (json_gap).
                        let (indent, space) = match args.get(2) {
                            None => (String::new(), false),
                            Some(Expr::Num(n)) => (" ".repeat((*n as usize).min(10)), false),
                            Some(Expr::Str(s)) => (s.chars().take(10).collect(), false),
                            Some(Expr::Ident(n)) if n == "undefined" => (String::new(), false),
                            Some(_) => (String::new(), true),
                        };
                        self.expr(&args[0]);
                        if has_replacer {
                            self.expr(&args[1]);
                        }
                        if space {
                            self.expr(&args[2]);
                        }
                        self.emit(ByteInst::JsonStringify {
                            indent,
                            has_replacer,
                            space,
                        });
                        return;
                    }
                    // Batch PU2: Array.isArray intercept (arity 1,
                    // no spread; other arities fall through to the
                    // generic sentinel path, preserving D0 semantics).
                    if m == "isArray"
                        && matches!(&**obj, Expr::Ident(n) if n == "Array")
                        && spread_counts.is_none()
                        && args.len() == 1
                    {
                        self.expr(&args[0]);
                        self.emit(ByteInst::ArrayIsArray);
                        return;
                    }
                    // Batch PW: Object.keys/values/entries intercept
                    // (arity 1, no spread; other arities fall through
                    // to the generic sentinel path — PU2 precedent).
                    if matches!(m.as_str(), "keys" | "values" | "entries")
                        && matches!(&**obj, Expr::Ident(n) if n == "Object")
                        && spread_counts.is_none()
                        && args.len() == 1
                    {
                        let mode = match m.as_str() {
                            "keys" => 0,
                            "values" => 1,
                            _ => 2,
                        };
                        self.expr(&args[0]);
                        self.emit(ByteInst::ObjectKeys { mode });
                        return;
                    }
                    if m == "is" && matches!(&**obj, Expr::Ident(n) if n == "Object") {
                        if args.len() != 2 || spread_counts.is_some() {
                            self.errors
                                .push("D0: Object.is arity/spread unsupported".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        self.expr(&args[0]);
                        self.expr(&args[1]);
                        self.emit(ByteInst::ObjectIs);
                        return;
                    }
                    if m == "parse" && matches!(&**obj, Expr::Ident(n) if n == "JSON") {
                        if args.len() != 1 {
                            self.errors.push("D0: JSON.parse arity unsupported".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        self.expr(&args[0]);
                        self.emit(ByteInst::JsonParse);
                        return;
                    }
                }
                if let Expr::Ident(name) = &**callee
                    && !self.locals.iter().any(|x| x == name)
                    && !self.fn_index.contains_key(name)
                {
                    let hk = match name.as_str() {
                        "nowMs" => Some(anagama_host::HOST_NOW_MS),
                        "random" => Some(anagama_host::HOST_RANDOM),
                        "readTextFile" => Some(anagama_host::HOST_READ_FILE),
                        _ => None,
                    };
                    if let Some(kind) = hk {
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::HostIoSpread {
                                    kind,
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::HostIo(kind));
                            }
                        }
                        return;
                    }
                    if spread_counts.is_some() {
                        self.errors
                            .push("D0: spread in String() calls unsupported".into());
                        self.emit(ByteInst::ConstVoid);
                        return;
                    }
                    // Batch OU: Number()/parseInt/parseFloat.
                    if spread_counts.is_none()
                        && matches!(name.as_str(), "Number" | "parseInt" | "parseFloat")
                    {
                        if name == "Number" && args.is_empty() {
                            self.emit(ByteInst::ConstNum(0.0));
                            return;
                        }
                        let mode = match name.as_str() {
                            "Number" => 0u8,
                            "parseFloat" => 1,
                            _ => 2,
                        };
                        self.expr(&args[0]);
                        let has_radix = mode == 2 && args.len() == 2;
                        if has_radix {
                            self.expr(&args[1]);
                        }
                        self.emit(ByteInst::ParseNum { mode, has_radix });
                        return;
                    }
                    // Batch OQ: coercing global predicates.
                    if spread_counts.is_none()
                        && args.len() == 1
                        && matches!(name.as_str(), "isNaN" | "isFinite")
                    {
                        self.expr(&args[0]);
                        self.emit(ByteInst::NumPred(if name == "isNaN" { 4 } else { 5 }));
                        return;
                    }
                    if name == "String" {
                        // JS String(): no args -> "", else ToString
                        // of the first argument.
                        if let Some(a) = args.first() {
                            self.expr(a);
                            self.emit(ByteInst::ToString);
                        } else {
                            self.emit(ByteInst::ConstStr(String::new()));
                        }
                        return;
                    }
                }
                if let Expr::Ident(name) = &**callee {
                    if self.locals.iter().any(|x| x == name) {
                        self.expr(callee);
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::CallValueSpread {
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::CallValue {
                                    argc: args.len() as u32,
                                });
                            }
                        }
                        return;
                    }
                    if let Some(idx) = self.fn_index.get(name).copied() {
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::CallSpread {
                                    func: idx,
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::Call {
                                    func: idx,
                                    argc: args.len() as u32,
                                });
                            }
                        }
                        return;
                    }
                    // Batch FO wedge: direct eval / Function ctor
                    // (only when not shadowed by a local or a
                    // declared function — both checked above).
                    if name == "eval" {
                        if spread_counts.is_some() || args.len() != 1 {
                            self.errors
                                .push("D0: eval requires exactly one argument".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        self.expr(&args[0]);
                        self.emit(ByteInst::Eval);
                        return;
                    }
                    if name == "Function" {
                        if spread_counts.is_some() {
                            self.errors
                                .push("D0: spread in Function constructor unsupported".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        for a in args {
                            self.expr(a);
                        }
                        self.emit(ByteInst::FunctionCtor {
                            argc: args.len() as u32,
                        });
                        return;
                    }
                    if name == "require" {
                        if spread_counts.is_some() || args.len() != 1 {
                            self.errors
                                .push("D0: require requires exactly one argument".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        self.expr(&args[0]);
                        self.emit(ByteInst::Require);
                        return;
                    }
                    // Batch FV: builtin global calls (Number,
                    // isFinite, parseFloat, ...) and calls through
                    // global variables holding functions.
                    if matches!(
                        name.as_str(),
                        "Number"
                            | "Array"
                            | "isFinite"
                            | "isNaN"
                            | "parseFloat"
                            | "parseInt"
                            | "encodeURIComponent"
                            | "decodeURIComponent"
                            | "encodeURI"
                            | "decodeURI"
                            | "String"
                            | "Object"
                            | "Error"
                            | "TypeError"
                            | "RangeError"
                            | "SyntaxError"
                            | "ReferenceError"
                            | "URIError"
                            | "Boolean"
                            | "Promise"
                            | "Map"
                            | "Set"
                            | "WeakMap"
                            | "WeakSet"
                            | "WeakRef"
                            | "FinalizationRegistry"
                            | "queueMicrotask"
                            | "crypto"
                            | "structuredClone"
                            | "Uint8Array"
                            | "__anagama_iter_array__"
                            | "setTimeout"
                            | "setImmediate"
                            | "clearImmediate"
                            | "clearTimeout"
                            | "setInterval"
                            | "clearInterval"
                            | "RegExp"
                            | "Symbol"
                            | "ArrayBuffer"
                    ) || name.starts_with("__anagama_accessor")
                        || self.global_slot(name).is_some()
                    {
                        self.expr(callee);
                        match &spread_counts {
                            Some(counts) => {
                                self.emit_spread_args(args);
                                self.emit(ByteInst::CallValueSpread {
                                    counts: counts.clone(),
                                });
                            }
                            None => {
                                for a in args {
                                    self.expr(a);
                                }
                                self.emit(ByteInst::CallValue {
                                    argc: args.len() as u32,
                                });
                            }
                        }
                        return;
                    }
                    self.errors
                        .push(format!("D0 skeleton: call to unknown function {name}"));
                    self.emit(ByteInst::ConstVoid);
                    return;
                }
                // Generic callee expression: evaluate to a function value, call it.
                // Member callees keep the receiver for `this` binding:
                // obj, Dup, FieldGet -> stack [recv, fv, args...].
                let member_field = match &**callee {
                    Expr::Member(obj, field) => Some((obj.as_ref(), field.clone())),
                    _ => None,
                };
                if let Some((obj, field)) = member_field {
                    // Batch FT: `re.exec(s)` / `re.test(s)` (and
                    // user objects with exec/test methods, via
                    // the BuiltinMethod Obj fallback).
                    if field == "exec" || field == "test" {
                        if spread_counts.is_some() {
                            self.errors
                                .push("D0: spread in exec/test calls unsupported".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        self.expr(obj);
                        for a in args {
                            self.expr(a);
                        }
                        self.emit(ByteInst::BuiltinMethod {
                            method: field.clone(),
                            argc: args.len() as u32,
                        });
                        return;
                    }
                    // Batch FR: `module.exports(...)` calls the
                    // exports value (no `this` fidelity — recorded).
                    if field == "exports"
                        && matches!(obj, Expr::Ident(m) if m == "module")
                        && self.global_slot("module").is_none()
                        && !self.fn_index.contains_key("module")
                    {
                        if spread_counts.is_some() {
                            self.errors
                                .push("D0: spread in module.exports call unsupported".into());
                            self.emit(ByteInst::ConstVoid);
                            return;
                        }
                        self.emit(ByteInst::LoadExports);
                        for a in args {
                            self.expr(a);
                        }
                        self.emit(ByteInst::CallValue {
                            argc: args.len() as u32,
                        });
                        return;
                    }
                    self.expr(obj);
                    self.emit(ByteInst::Dup);
                    self.emit(ByteInst::FieldGet(field));
                    match &spread_counts {
                        Some(counts) => {
                            self.emit_spread_args(args);
                            self.emit(ByteInst::CallValueThisSpread {
                                counts: counts.clone(),
                            });
                        }
                        None => {
                            for a in args {
                                self.expr(a);
                            }
                            self.emit(ByteInst::CallValueThis {
                                argc: args.len() as u32,
                            });
                        }
                    }
                    return;
                }
                // Batch PAB3: computed member callees `o[k](...)`
                // keep the receiver for `this` (mirrors the dot
                // Member shape above: obj, Dup, ArrayGet).
                if let Expr::Index(obj2, idx2) = &**callee {
                    self.expr(obj2);
                    self.emit(ByteInst::Dup);
                    self.expr(idx2);
                    self.emit(ByteInst::ArrayGet);
                    match &spread_counts {
                        Some(counts) => {
                            self.emit_spread_args(args);
                            self.emit(ByteInst::CallValueThisSpread {
                                counts: counts.clone(),
                            });
                        }
                        None => {
                            for a in args {
                                self.expr(a);
                            }
                            self.emit(ByteInst::CallValueThis {
                                argc: args.len() as u32,
                            });
                        }
                    }
                    return;
                }
                self.expr(callee);
                match &spread_counts {
                    Some(counts) => {
                        self.emit_spread_args(args);
                        self.emit(ByteInst::CallValueSpread {
                            counts: counts.clone(),
                        });
                    }
                    None => {
                        for a in args {
                            self.expr(a);
                        }
                        self.emit(ByteInst::CallValue {
                            argc: args.len() as u32,
                        });
                    }
                }
            }
            Expr::New(callee, args) => {
                // Batch FO: `new Function(params..., body)` when
                // Function is not shadowed locally or by a decl.
                if let Expr::Ident(fname) = &**callee
                    && fname == "Function"
                    && !self.locals.iter().any(|x| x == fname)
                    && !self.fn_index.contains_key(fname)
                    && !args.iter().any(|a| matches!(a, Expr::Spread(_)))
                {
                    for a in args {
                        self.expr(a);
                    }
                    self.emit(ByteInst::FunctionCtor {
                        argc: args.len() as u32,
                    });
                    return;
                }
                if args.iter().any(|a| matches!(a, Expr::Spread(_))) {
                    self.errors
                        .push("D0: spread in new expressions unsupported".into());
                    self.emit(ByteInst::ConstVoid);
                    return;
                }
                self.expr(callee);
                for a in args {
                    self.expr(a);
                }
                let empty_idx = match self.shapes.iter().position(|s| s.is_empty()) {
                    Some(i) => i,
                    None => {
                        self.shapes.push(Vec::new());
                        self.shapes.len() - 1
                    }
                };
                self.emit(ByteInst::ObjectNew {
                    shape: empty_idx as u32,
                });
                self.emit(ByteInst::NewCallValue {
                    argc: args.len() as u32,
                });
            }
            Expr::Member(obj, field) => {
                // Batch FR: unshadowed `module.exports` reads the
                // exports slot.
                if field == "exports"
                    && matches!(&**obj, Expr::Ident(m) if m == "module")
                    && self.global_slot("module").is_none()
                    && !self.fn_index.contains_key("module")
                {
                    self.emit(ByteInst::LoadExports);
                    return;
                }
                self.expr(obj);
                if field == "length" {
                    self.emit(ByteInst::MemberLength);
                } else {
                    self.emit(ByteInst::FieldGet(field.clone()));
                }
            }
            Expr::Index(obj, idx) => {
                self.expr(obj);
                self.expr(idx);
                self.emit(ByteInst::ArrayGet);
            }
            Expr::ObjectLit(fields) => {
                for (_, v) in fields {
                    self.expr(v);
                }
                let names: Vec<String> = fields.iter().map(|(k, _)| k.clone()).collect();
                let shape = match self.shapes.iter().position(|s| *s == names) {
                    Some(i) => i as u32,
                    None => {
                        self.shapes.push(names);
                        (self.shapes.len() - 1) as u32
                    }
                };
                self.emit(ByteInst::ObjectNew { shape });
            }
            Expr::ArrayLit(es) => {
                for e in es {
                    self.expr(e);
                }
                self.emit(ByteInst::ArrayNew {
                    len: es.len() as u32,
                });
            }
            Expr::Spread(_) => {
                self.errors
                    .push("D0: spread outside call arguments unsupported".into());
                self.emit(ByteInst::ConstVoid);
            }
            Expr::FnExpr {
                params,
                body,
                rest,
                defaults,
                arrow,
                strict,
            } => {
                self.closure_expr(params, body, *rest, defaults, *arrow, *strict, None);
            }
            Expr::TypeCast(inner, ty) => {
                // Schema'd JSON.parse (Batch FD): `JSON.parse(s) as
                // {a: number, ...}` with all-scalar fields interns a
                // dyn shape and emits JsonParseShape; D0 ignores the
                // shape, D1 seeds field kinds from it.
                let cast_shape = match (&**inner, ty) {
                    (Expr::Call(callee, args), anagama_syntax::TyExpr::Obj(fields))
                        if args.len() == 1
                            && matches!(&**callee, Expr::Member(o, m) if m == "parse" && matches!(&**o, Expr::Ident(n) if n == "JSON")) =>
                    {
                        let mut kinds: Vec<crate::d1::Kind> = Vec::new();
                        let mut ok = true;
                        for (_, fty) in fields {
                            match fty {
                                anagama_syntax::TyExpr::Num => kinds.push(crate::d1::Kind::Num),
                                anagama_syntax::TyExpr::Bool => kinds.push(crate::d1::Kind::Bool),
                                anagama_syntax::TyExpr::Str
                                | anagama_syntax::TyExpr::Literal(_) => {
                                    kinds.push(crate::d1::Kind::Str)
                                }
                                _ => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if ok {
                            let names: Vec<String> =
                                fields.iter().map(|(n, _)| n.clone()).collect();
                            let sid = match self.shapes.iter().position(|s| *s == names) {
                                Some(i) => i as u32,
                                None => {
                                    self.shapes.push(names);
                                    (self.shapes.len() - 1) as u32
                                }
                            };
                            match self.shape_kinds.get(&sid) {
                                Some(prev) if *prev != kinds => {
                                    self.errors.push(format!(
                                        "D0: JSON.parse cast shape kind conflict at shape {sid}"
                                    ));
                                    None
                                }
                                _ => {
                                    self.shape_kinds.insert(sid, kinds);
                                    Some(sid)
                                }
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match cast_shape {
                    Some(sid) => {
                        if let Expr::Call(_, args) = &**inner {
                            self.expr(&args[0]);
                        }
                        self.emit(ByteInst::JsonParseShape { shape: sid });
                    }
                    None => self.expr(inner),
                }
            }
            Expr::Ternary(c, a, b) => {
                self.expr(c);
                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                self.expr(a);
                let j = self.emit(ByteInst::Jump(u32::MAX));
                let else_start = self.code.len() as u32;
                self.code[jf] = ByteInst::JumpIfFalse(else_start);
                self.expr(b);
                let end = self.code.len() as u32;
                self.code[j] = ByteInst::Jump(end);
            }
            // `&&`/`||` with single evaluation of the left operand:
            //   left; Dup; [Not for ||]; JumpIfFalse end; Pop; right; end:
            // JumpIfFalse pops the duplicate, so exactly one value is on
            // the stack on every path (the kept left value or right).
            Expr::Logical { and, left, right } => {
                self.expr(left);
                self.emit(ByteInst::Dup);
                if !*and {
                    self.emit(ByteInst::Not); // only to get a JumpIfFalse-friendly bool
                }
                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                self.emit(ByteInst::Pop);
                self.expr(right);
                let end = self.code.len() as u32;
                self.code[jf] = ByteInst::JumpIfFalse(end);
            }
        }
    }
    /// Emit per-iteration re-boxing for cell locals declared
    /// directly in a loop body (JS let/const-per-iteration for
    /// body bindings; the loop variable itself stays shared —
    /// pinned divergence, see STATUS Batch BE).
    fn rebox_body_declared(&mut self, body: &[Stmt]) {
        fn collect(ss: &[Stmt], out: &mut Vec<String>) {
            for s in ss {
                match &s.kind {
                    StmtKind::VarDecl { name, .. } | StmtKind::FnDecl { name, .. } => {
                        if !out.contains(name) {
                            out.push(name.clone());
                        }
                    }
                    StmtKind::Block(inner) => collect(inner, out),
                    StmtKind::If { then, els, .. } => {
                        collect(then, out);
                        collect(els, out);
                    }
                    StmtKind::TryCatch {
                        body, catch_body, ..
                    } => {
                        collect(body, out);
                        collect(catch_body, out);
                    }
                    StmtKind::Labeled { body, .. } => {
                        collect(std::slice::from_ref(body.as_ref()), out)
                    }
                    _ => {}
                }
            }
        }
        let mut names = Vec::new();
        collect(body, &mut names);
        for name in &names {
            if self.cell_names.contains(name) {
                let i = self.local(name);
                self.emit(ByteInst::ReboxLocal(i));
            }
        }
    }
    fn stmts(&mut self, ss: &[Stmt]) {
        // Hoist direct nested function declarations to block entry
        // (JS semantics): emit closure creation + store for each
        // FnDecl before any other statement in this list.
        let mut hoisted: Vec<(String, u32, Vec<String>)> = Vec::new();
        for s in ss {
            if let StmtKind::FnDecl {
                name,
                params,
                body,
                rest,
                defaults,
                strict,
            } = &s.kind
            {
                let captures =
                    self.closure_expr(params, body, *rest, defaults, false, *strict, Some(name));
                let i = self.local(name);
                // Batch PO fix: a block-scoped FnDecl at toplevel is
                // global-backed (collect_globals recurses into blocks);
                // store to BOTH the local (BindCapture bookkeeping)
                // and the global slot (loads resolve via global_slot).
                if let Some(gi) = self.global_slot(name) {
                    self.emit(ByteInst::Dup);
                    self.emit(ByteInst::StoreLocalDecl(i));
                    self.emit(ByteInst::StoreGlobal(gi));
                } else {
                    self.emit(ByteInst::StoreLocalDecl(i));
                }
                hoisted.push((name.clone(), i, captures));
            }
        }
        // Second pass: bind self/mutual captures now that every
        // hoisted closure is stored in its local.
        for (_, target_local, captures) in &hoisted {
            for (ci, capname) in captures.iter().enumerate() {
                if let Some((_, src_local, _)) = hoisted.iter().find(|(n, _, _)| n == capname) {
                    self.emit(ByteInst::BindCapture {
                        target: *target_local,
                        capture: ci as u32,
                        value_local: *src_local,
                    });
                }
            }
        }
        let saved_hoisted = std::mem::replace(
            &mut self.hoisted_here,
            hoisted.iter().map(|(n, _, _)| n.clone()).collect(),
        );
        for s in ss {
            self.stmt(s);
        }
        self.hoisted_here = saved_hoisted;
    }
    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::VarDecl { name, init, .. } => {
                self.expr(init);
                if let Some(gi) = self.global_slot(name) {
                    self.emit(ByteInst::StoreGlobal(gi));
                } else {
                    let i = self.local(name);
                    self.emit(ByteInst::StoreLocalDecl(i));
                }
            }
            StmtKind::FnDecl { .. } => {
                // Batch GV: already hoisted by stmts() — skip the
                // re-emit so the declaration keeps one identity
                // (setPrototypeOf/proto links target the hoisted
                // closure, not a second copy).
                if let StmtKind::FnDecl { name, .. } = &s.kind
                    && self.hoisted_here.contains(name)
                {
                    return;
                }
                // Normally already emitted by the stmts() hoist pass.
                // Re-emitting here covers single-statement contexts
                // that bypass stmts() (e.g. a labeled FnDecl body):
                // a fresh closure store at the declaration point is
                // semantically harmless (same template shape).
                if let StmtKind::FnDecl {
                    name,
                    params,
                    body,
                    rest,
                    defaults,
                    strict,
                } = &s.kind
                {
                    let captures = self.closure_expr(
                        params,
                        body,
                        *rest,
                        defaults,
                        false,
                        *strict,
                        Some(name),
                    );
                    let i = self.local(name);
                    if let Some(gi) = self.global_slot(name) {
                        self.emit(ByteInst::Dup);
                        self.emit(ByteInst::StoreLocalDecl(i));
                        self.emit(ByteInst::StoreGlobal(gi));
                    } else {
                        self.emit(ByteInst::StoreLocalDecl(i));
                    }
                    if let Some(cap) = captures.iter().position(|c| c == name) {
                        self.emit(ByteInst::BindCapture {
                            target: i,
                            capture: cap as u32,
                            value_local: i,
                        });
                    }
                }
            }
            StmtKind::Assign { target, value } => match target {
                Expr::Ident(n) => {
                    self.expr(value);
                    if let Some(gi) = self.global_slot(n) {
                        self.emit(ByteInst::StoreGlobal(gi));
                    } else {
                        if !self.locals.iter().any(|x| x == n) {
                            self.errors
                                .push(format!("D0: assignment to undeclared name {n} (strict)"));
                        }
                        let i = self.local(n);
                        self.emit(ByteInst::StoreLocal(i));
                    }
                }
                Expr::Member(obj, field) => {
                    // Batch FR: statement `module.exports = v`.
                    if field == "exports"
                        && matches!(&**obj, Expr::Ident(m) if m == "module")
                        && self.global_slot("module").is_none()
                        && !self.fn_index.contains_key("module")
                    {
                        self.expr(value);
                        self.emit(ByteInst::StoreExports);
                    } else {
                        self.expr(obj);
                        self.expr(value);
                        self.emit(ByteInst::FieldSet(field.clone()));
                    }
                }
                Expr::Index(obj, idx) => {
                    self.expr(obj);
                    self.expr(idx);
                    self.expr(value);
                    self.emit(ByteInst::ArraySet);
                }
                _ => self
                    .errors
                    .push("D0 skeleton: unsupported assignment target".into()),
            },
            StmtKind::ExprStmt(e) => {
                self.expr(e);
                self.emit(ByteInst::Pop);
            }
            StmtKind::Return(v) => {
                match v {
                    Some(e) => self.expr(e),
                    None => {
                        self.emit(ByteInst::ConstVoid);
                    }
                }
                self.emit(ByteInst::Return);
            }
            StmtKind::If { cond, then, els } => {
                self.expr(cond);
                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                self.stmts(then);
                if els.is_empty() {
                    let end = self.code.len() as u32;
                    self.code[jf] = ByteInst::JumpIfFalse(end);
                } else {
                    let j = self.emit(ByteInst::Jump(u32::MAX));
                    let else_start = self.code.len() as u32;
                    self.code[jf] = ByteInst::JumpIfFalse(else_start);
                    self.stmts(els);
                    let end = self.code.len() as u32;
                    self.code[j] = ByteInst::Jump(end);
                }
            }
            StmtKind::While { cond, body } => {
                let start = self.code.len();
                self.loops.push(LoopCtx {
                    start,
                    try_depth: self.try_depth,
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    labels: std::mem::take(&mut self.pending_labels),
                    is_loop: true,
                });
                self.expr(cond);
                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                self.rebox_body_declared(body);
                self.stmts(body);
                self.emit(ByteInst::Jump(start as u32));
                let end = self.code.len() as u32;
                self.code[jf] = ByteInst::JumpIfFalse(end);
                let ctx = self.loops.pop().unwrap();
                for b in ctx.breaks {
                    self.code[b] = ByteInst::Jump(end);
                }
                for c in ctx.continues {
                    self.code[c] = ByteInst::Jump(start as u32);
                }
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                self.stmt(init);
                // Per-iteration loop-variable binding (when the init
                // declares a captured local): fresh cell carrying the
                // current value at iteration entry (below) and again
                // before the update (next iteration's env).
                let loop_var_cell = match &init.kind {
                    StmtKind::VarDecl { name, .. } if self.cell_names.contains(name) => {
                        Some(self.local(name))
                    }
                    _ => None,
                };
                if let Some(i) = loop_var_cell {
                    self.emit(ByteInst::ReboxLocalKeep(i));
                }
                let start = self.code.len();
                self.loops.push(LoopCtx {
                    start,
                    try_depth: self.try_depth,
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    labels: std::mem::take(&mut self.pending_labels),
                    is_loop: true,
                });
                self.expr(cond);
                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                self.rebox_body_declared(body);
                self.stmts(body);
                let cont_target = self.code.len();
                if let Some(i) = loop_var_cell {
                    self.emit(ByteInst::ReboxLocalKeep(i));
                }
                self.stmt(update);
                self.emit(ByteInst::Jump(start as u32));
                let end = self.code.len() as u32;
                self.code[jf] = ByteInst::JumpIfFalse(end);
                let ctx = self.loops.pop().unwrap();
                for b in ctx.breaks {
                    self.code[b] = ByteInst::Jump(end);
                }
                for c in ctx.continues {
                    self.code[c] = ByteInst::Jump(cont_target as u32);
                }
            }
            StmtKind::ForIn { name, coll, body } => {
                // Desugar: $coll = coll; $idx = 0;
                // for (; $idx < $coll.length; $idx++) { const name = String($idx); body }
                // (keys are strings in JS; IntToStr materializes them)
                let uid = self.code.len();
                let coll_name = format!("__forin_coll_{uid}");
                let idx_name = format!("__forin_idx_{uid}");
                self.expr(coll);
                let ci = self.local(&coll_name);
                self.emit(ByteInst::StoreLocalDecl(ci));
                self.emit(ByteInst::ConstNum(0.0));
                let ii = self.local(&idx_name);
                self.emit(ByteInst::StoreLocalDecl(ii));
                let start = self.code.len();
                self.loops.push(LoopCtx {
                    start,
                    try_depth: self.try_depth,
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    labels: std::mem::take(&mut self.pending_labels),
                    is_loop: true,
                });
                self.emit(ByteInst::LoadLocal(ii));
                self.emit(ByteInst::LoadLocal(ci));
                self.emit(ByteInst::CollLen);
                self.emit(ByteInst::BinOp(BinOpKind::Lt));
                let jf = self.emit(ByteInst::JumpIfFalse(u32::MAX));
                self.emit(ByteInst::LoadLocal(ci));
                self.emit(ByteInst::LoadLocal(ii));
                self.emit(ByteInst::ForInKey);
                let vi = self.local(name);
                if self.cell_names.contains(name) {
                    self.emit(ByteInst::ReboxLocal(vi));
                }
                self.emit(ByteInst::StoreLocalDecl(vi));
                self.stmts(body);
                let cont_target = self.code.len();
                self.emit(ByteInst::LoadLocal(ii));
                self.emit(ByteInst::ConstNum(1.0));
                self.emit(ByteInst::BinOp(BinOpKind::Add));
                self.emit(ByteInst::StoreLocal(ii));
                self.emit(ByteInst::Jump(start as u32));
                let end = self.code.len() as u32;
                self.code[jf] = ByteInst::JumpIfFalse(end);
                let ctx = self.loops.pop().unwrap();
                for b in ctx.breaks {
                    self.code[b] = ByteInst::Jump(end);
                }
                for c in ctx.continues {
                    self.code[c] = ByteInst::Jump(cont_target as u32);
                }
            }
            StmtKind::Labeled { label, body } => {
                match &body.kind {
                    // Labels on a directly-enclosed loop attach to the
                    // loop context (pending_labels drained there).
                    StmtKind::While { .. } | StmtKind::For { .. } | StmtKind::ForIn { .. } => {
                        self.pending_labels.push(label.clone());
                        self.stmt(body);
                    }
                    // Any other statement: a labeled block context.
                    // `break label` jumps to its end; unlabeled jumps
                    // skip it; `continue label` is an error.
                    _ => {
                        self.loops.push(LoopCtx {
                            start: usize::MAX,
                            try_depth: self.try_depth,
                            breaks: Vec::new(),
                            continues: Vec::new(),
                            labels: vec![label.clone()],
                            is_loop: false,
                        });
                        self.stmt(body);
                        let end = self.code.len() as u32;
                        let ctx = self.loops.pop().unwrap();
                        for b in ctx.breaks {
                            self.code[b] = ByteInst::Jump(end);
                        }
                    }
                }
            }
            StmtKind::Block(ss) => self.stmts(ss),
            StmtKind::Throw(e) => {
                self.expr(e);
                self.emit(ByteInst::Throw);
            }
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => {
                let setup = self.emit(ByteInst::SetupTry { catch_pc: u32::MAX });
                self.try_depth += 1;
                self.stmts(body);
                self.try_depth -= 1;
                self.emit(ByteInst::EndTry);
                let jmp = self.emit(ByteInst::Jump(u32::MAX));
                let catch_start = self.code.len() as u32;
                self.code[setup] = ByteInst::SetupTry {
                    catch_pc: catch_start,
                };
                if let Some(pname) = param {
                    let i = self.local(pname);
                    self.emit(ByteInst::StoreLocalDecl(i));
                } else {
                    self.emit(ByteInst::Pop);
                }
                self.stmts(catch_body);
                let end = self.code.len() as u32;
                self.code[jmp] = ByteInst::Jump(end);
            }
            StmtKind::Break | StmtKind::LabeledBreak(_) => {
                let label = match &s.kind {
                    StmtKind::LabeledBreak(l) => Some(l.clone()),
                    _ => None,
                };
                // Innermost matching context: unlabeled -> innermost
                // loop; labeled -> innermost context carrying the
                // label (shadowing = first match from the top).
                let target = self.loops.iter().rposition(|ctx| match &label {
                    Some(l) => ctx.labels.contains(l),
                    None => ctx.is_loop,
                });
                if let Some(i) = target
                    && self.try_depth > self.loops[i].try_depth
                {
                    self.errors
                        .push("D0 skeleton: break across try boundary unsupported".into());
                }
                let j = self.emit(ByteInst::Jump(u32::MAX));
                match target {
                    Some(i) => self.loops[i].breaks.push(j),
                    None => match &label {
                        Some(l) => self.errors.push(format!("D0: break to unknown label {l}")),
                        None => self.errors.push("D0 skeleton: break outside loop".into()),
                    },
                }
            }
            StmtKind::Continue | StmtKind::LabeledContinue(_) => {
                let label = match &s.kind {
                    StmtKind::LabeledContinue(l) => Some(l.clone()),
                    _ => None,
                };
                let target = self.loops.iter().rposition(|ctx| match &label {
                    Some(l) => ctx.labels.contains(l),
                    None => ctx.is_loop,
                });
                if let Some(i) = target
                    && !self.loops[i].is_loop
                {
                    self.errors.push(format!(
                        "D0: continue to non-loop label {}",
                        label.as_deref().unwrap_or("")
                    ));
                }
                if let Some(i) = target
                    && self.try_depth > self.loops[i].try_depth
                {
                    self.errors
                        .push("D0 skeleton: continue across try boundary unsupported".into());
                }
                let j = self.emit(ByteInst::Jump(u32::MAX));
                match target {
                    Some(i) if self.loops[i].is_loop => self.loops[i].continues.push(j),
                    _ => match &label {
                        Some(l) if target.is_none() => self
                            .errors
                            .push(format!("D0: continue to unknown label {l}")),
                        _ => {
                            if target.is_none() {
                                self.errors
                                    .push("D0 skeleton: continue outside loop".into())
                            }
                        }
                    },
                }
            }
        }
    }
}

pub fn lower_dyn(module: &SyntaxModule) -> Result<DynModule, Vec<String>> {
    let mut fn_index: HashMap<String, u32> = HashMap::new();
    for (i, f) in module.functions.iter().enumerate() {
        fn_index.insert(f.name.clone(), i as u32);
        // Batch IR: converter forced-renames user declarations
        // of builtin names (`function isFinite(){}` ->
        // references resolve to `isFinite__user`), but
        // module.functions keeps the raw name; alias it so
        // references hit MakeClosureMemo instead of a TDZ local.
        const FORCED: &[&str] = &[
            "undefined",
            "Infinity",
            "NaN",
            "module",
            "Number",
            "Math",
            "Array",
            "isFinite",
            "isNaN",
            "parseFloat",
            "parseInt",
            "encodeURIComponent",
            "decodeURIComponent",
            "encodeURI",
            "decodeURI",
            "String",
            "Object",
            "Error",
            "TypeError",
            "RangeError",
            "SyntaxError",
            "ReferenceError",
            "URIError",
            "Boolean",
            "process",
            "Buffer",
            "RegExp",
            "Promise",
            "Map",
            "Set",
            "WeakMap",
            "WeakSet",
            "WeakRef",
            "FinalizationRegistry",
            "Function",
            "Date",
            "Reflect",
            "global",
            "globalThis",
            "queueMicrotask",
            "crypto",
            "structuredClone",
            "Uint8Array",
            "setTimeout",
            "setImmediate",
            "clearImmediate",
            "clearTimeout",
            "setInterval",
            "clearInterval",
            "exports",
        ];
        if FORCED.contains(&f.name.as_str()) {
            fn_index.insert(format!("{}__user", f.name), i as u32);
        }
    }
    if !module.toplevel.is_empty() {
        // Batch NX (agent5 S3): synthetic entry renamed so a
        // user function named `main` no longer collides.
        fn_index.insert("__anagama_toplevel__".into(), module.functions.len() as u32);
    }
    let mut errors = Vec::new();
    // Global bindings: top-level VarDecl/FnDecl names (post-rename).
    let mut globals: Vec<String> = Vec::new();
    let mut globals_var: Vec<bool> = Vec::new();
    // Batch GV: walk nested top-level blocks too (conditional
    // `var` declarations at module scope are module globals).
    fn collect_globals(
        ss: &[anagama_syntax::Stmt],
        globals: &mut Vec<String>,
        globals_var: &mut Vec<bool>,
    ) {
        for s in ss {
            let (n, is_var) = match &s.kind {
                StmtKind::VarDecl { name, is_var, .. } => (Some(name.clone()), *is_var),
                StmtKind::FnDecl { name, .. } => (Some(name.clone()), false),
                _ => (None, false),
            };
            if let Some(n) = n
                && !globals.contains(&n)
            {
                globals.push(n);
                globals_var.push(is_var);
                continue;
            }
            match &s.kind {
                StmtKind::Block(inner) => collect_globals(inner, globals, globals_var),
                StmtKind::If { then, els, .. } => {
                    collect_globals(then, globals, globals_var);
                    collect_globals(els, globals, globals_var);
                }
                StmtKind::While { body, .. } => collect_globals(body, globals, globals_var),
                StmtKind::For { init, body, .. } => {
                    collect_globals(std::slice::from_ref(init.as_ref()), globals, globals_var);
                    collect_globals(body, globals, globals_var);
                }
                StmtKind::ForIn { body, .. } => collect_globals(body, globals, globals_var),
                StmtKind::TryCatch {
                    body, catch_body, ..
                } => {
                    collect_globals(body, globals, globals_var);
                    collect_globals(catch_body, globals, globals_var);
                }
                StmtKind::Labeled { body, .. } => {
                    collect_globals(std::slice::from_ref(body.as_ref()), globals, globals_var)
                }
                _ => {}
            }
        }
    }
    collect_globals(&module.toplevel, &mut globals, &mut globals_var);
    let global_index: std::collections::HashMap<String, u32> = globals
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), i as u32))
        .collect();
    let mut functions = Vec::new();
    let mut all_shapes: Vec<Vec<String>> = Vec::new();
    let mut all_shape_kinds: std::collections::HashMap<u32, Vec<crate::d1::Kind>> =
        std::collections::HashMap::new();
    let templates: Rc<RefCell<Vec<(u32, DynFn)>>> = Rc::new(RefCell::new(Vec::new()));
    let next_template: Rc<Cell<u32>> = Rc::new(Cell::new(fn_index.len() as u32));
    let mut lower_one = |name: &str,
                         params: Vec<String>,
                         rest_index: Option<usize>,
                         defaults: Vec<Option<Expr>>,
                         body: &[Stmt],
                         strict: bool,
                         fn_index: &HashMap<String, u32>|
     -> DynFn {
        let has_this = fn_free_vars(body, &params, &defaults, fn_index)
            .iter()
            .any(|c| c == "this");
        let this_offset = if has_this { 1 } else { 0 };
        let tmpl_params: Vec<String> = if has_this {
            let mut v = vec!["this".to_string()];
            v.extend(params.iter().cloned());
            v
        } else {
            params.clone()
        };
        let mut locals: Vec<String> = tmpl_params.clone();
        Lower::collect_locals(body, &mut locals);
        let cell_names = captured_names(body, fn_index);
        // Params are frame-declared even when global-named
        // (Batch HE param-shadow fix; main's params are empty
        // so toplevel behavior is unchanged).
        let declared: Vec<String> = {
            let mut d: Vec<String> = tmpl_params.clone();
            for n in &locals {
                if !global_index.contains_key(n) && !d.contains(n) {
                    d.push(n.clone());
                }
            }
            d
        };
        let mut lo = Lower {
            hoisted_here: Vec::new(),
            fn_index: fn_index.clone(),
            shapes: all_shapes.clone(),
            shape_kinds: all_shape_kinds.clone(),
            templates: templates.clone(),
            next_template: next_template.clone(),
            code: Vec::new(),
            locals,
            cell_names,
            global_index: global_index.clone(),
            tmp_seq: 0,
            declared,
            loops: Vec::new(),
            pending_labels: Vec::new(),
            errors: Vec::new(),
            try_depth: 0,
        };
        // Batch LM: var inits before defaults.
        lo.emit_var_inits(body, &tmpl_params);
        lo.emit_defaults(&defaults, &params, this_offset);
        lo.stmts(body);
        all_shapes = lo.shapes.clone();
        all_shape_kinds = lo.shape_kinds.clone();
        errors.extend(lo.errors.iter().cloned());
        lo.emit(ByteInst::ConstVoid);
        lo.emit(ByteInst::Return);
        DynFn {
            name: name.to_string(),
            params: tmpl_params,
            rest_index: rest_index.map(|r| r + this_offset),
            this_offset,
            non_constructible: false,
            strict,
            home_exports: None,
            locals: lo.locals.clone(),
            cell_locals: lo
                .locals
                .iter()
                .map(|n| lo.cell_names.contains(n))
                .collect(),
            code: lo.code,
        }
    };
    for f in &module.functions {
        let params: Vec<String> = f.params.iter().map(|(n, _)| n.clone()).collect();
        functions.push(lower_one(
            &f.name,
            params,
            f.rest,
            f.defaults.clone(),
            &f.body,
            f.strict,
            &fn_index,
        ));
    }
    if !module.toplevel.is_empty() {
        functions.push(lower_one(
            "__anagama_toplevel__",
            vec![],
            None,
            vec![],
            &module.toplevel,
            module.strict,
            &fn_index,
        ));
    }
    // Closure templates reserve indices starting at fn_index.len() (the
    // position right after the named functions + main); append them in
    // index order so MakeClosure.func resolves. (Push order differs for
    // closures nested inside closures, hence the sort.)
    {
        let mut tmpls: Vec<(u32, DynFn)> = templates.borrow_mut().drain(..).collect();
        tmpls.sort_by_key(|(i, _)| *i);
        functions.extend(tmpls.into_iter().map(|(_, f)| f));
    }
    if errors.is_empty() {
        Ok(DynModule {
            functions,
            globals,
            globals_var,
            shapes: all_shapes,
            shape_kinds: all_shape_kinds,
        })
    } else {
        Err(errors)
    }
}

fn free_vars(body: &[Stmt], params: &[String], fn_index: &HashMap<String, u32>) -> Vec<String> {
    let mut bound: Vec<String> = params.to_vec();
    let mut free: Vec<String> = Vec::new();
    fn use_name(
        name: &str,
        bound: &[String],
        free: &mut Vec<String>,
        fn_index: &HashMap<String, u32>,
    ) {
        if bound.iter().any(|b| b == name) {
            return;
        }
        // Batch PAH3: require/eval/Function are pseudo-globals
        // lowered by name in the converter; capturing them as
        // arrow free vars shadowed the by-name paths with TDZ
        // locals (require(...) in arrows was a ReferenceError).
        if fn_index.contains_key(name)
            || matches!(name, "console" | "JSON" | "require" | "eval" | "Function")
        {
            return;
        }
        if !free.iter().any(|f| f == name) {
            free.push(name.to_string());
        }
    }
    fn walk_expr(
        e: &Expr,
        bound: &mut Vec<String>,
        free: &mut Vec<String>,
        fn_index: &HashMap<String, u32>,
    ) {
        match e {
            Expr::Ident(n) => use_name(n, bound, free, fn_index),
            Expr::BinOp(_, a, b) => {
                walk_expr(a, bound, free, fn_index);
                walk_expr(b, bound, free, fn_index);
            }
            Expr::UnaryNeg(a) | Expr::UnaryNot(a) | Expr::UnaryPlus(a) | Expr::TypeCast(a, _) => {
                walk_expr(a, bound, free, fn_index)
            }
            Expr::IncDec { name, .. } => use_name(name, bound, free, fn_index),
            Expr::Delete(e) => walk_expr(e, bound, free, fn_index),
            Expr::Typeof(e) | Expr::TemplateString(e) => walk_expr(e, bound, free, fn_index),
            Expr::LogicalAssign { target, value, .. } => {
                walk_expr(target, bound, free, fn_index);
                walk_expr(value, bound, free, fn_index);
            }
            Expr::AssignVal(t, v) => {
                walk_expr(t, bound, free, fn_index);
                walk_expr(v, bound, free, fn_index);
            }
            Expr::IncDecMember { obj, key, .. } => {
                walk_expr(obj, bound, free, fn_index);
                if let anagama_syntax::MemberKey::Index(idx) = key {
                    walk_expr(idx, bound, free, fn_index);
                }
            }
            Expr::Call(c, args) => {
                walk_expr(c, bound, free, fn_index);
                for a in args {
                    walk_expr(a, bound, free, fn_index);
                }
            }
            Expr::Member(o, _) => walk_expr(o, bound, free, fn_index),
            Expr::Index(o, i) => {
                walk_expr(o, bound, free, fn_index);
                walk_expr(i, bound, free, fn_index);
            }
            Expr::ObjectLit(fs) => {
                for (_, v) in fs {
                    walk_expr(v, bound, free, fn_index);
                }
            }
            Expr::ArrayLit(es) => {
                for e in es {
                    walk_expr(e, bound, free, fn_index);
                }
            }
            Expr::Ternary(a, b, c) => {
                walk_expr(a, bound, free, fn_index);
                walk_expr(b, bound, free, fn_index);
                walk_expr(c, bound, free, fn_index);
            }
            Expr::Logical { left, right, .. } => {
                walk_expr(left, bound, free, fn_index);
                walk_expr(right, bound, free, fn_index);
            }
            Expr::Sequence(es) => {
                for e in es {
                    walk_expr(e, bound, free, fn_index);
                }
            }
            Expr::Spread(e) => walk_expr(e, bound, free, fn_index),
            Expr::New(c, args) => {
                walk_expr(c, bound, free, fn_index);
                for a in args {
                    walk_expr(a, bound, free, fn_index);
                }
            }
            Expr::FnExpr {
                params,
                body,
                defaults,
                ..
            } => {
                let inner = fn_free_vars(body, params, defaults, fn_index);
                for n in inner {
                    use_name(&n, bound, free, fn_index);
                }
            }
            _ => {}
        }
    }
    fn walk_stmts(
        stmts: &[Stmt],
        bound: &mut Vec<String>,
        free: &mut Vec<String>,
        fn_index: &HashMap<String, u32>,
    ) {
        for s in stmts {
            match &s.kind {
                StmtKind::VarDecl { name, init, .. } => {
                    walk_expr(init, bound, free, fn_index);
                    if !bound.contains(name) {
                        bound.push(name.clone());
                    }
                }
                StmtKind::FnDecl {
                    name,
                    params,
                    body,
                    defaults,
                    ..
                } => {
                    // Params bound inside; the decl name itself is
                    // NOT bound for the body walk, so recursion reads
                    // it as a capture (snapshot semantics record the
                    // limitation: self-recursion via the decl name
                    // captures the hoisted closure value).
                    let mut inner: Vec<String> = params.clone();
                    for d in defaults.iter().flatten() {
                        walk_expr(d, &mut inner, free, fn_index);
                    }
                    walk_stmts(body, &mut inner, free, fn_index);
                    if !bound.contains(name) {
                        bound.push(name.clone());
                    }
                }
                StmtKind::Assign { target, value } => {
                    walk_expr(value, bound, free, fn_index);
                    match target {
                        Expr::Ident(n) => use_name(n, bound, free, fn_index),
                        Expr::Member(o, _) => walk_expr(o, bound, free, fn_index),
                        Expr::Index(o, i) => {
                            walk_expr(o, bound, free, fn_index);
                            walk_expr(i, bound, free, fn_index);
                        }
                        _ => {}
                    }
                }
                StmtKind::ExprStmt(e) | StmtKind::Return(Some(e)) => {
                    walk_expr(e, bound, free, fn_index)
                }
                StmtKind::If { cond, then, els } => {
                    walk_expr(cond, bound, free, fn_index);
                    walk_stmts(then, bound, free, fn_index);
                    walk_stmts(els, bound, free, fn_index);
                }
                StmtKind::While { cond, body } => {
                    walk_expr(cond, bound, free, fn_index);
                    walk_stmts(body, bound, free, fn_index);
                }
                StmtKind::Labeled { body, .. } => {
                    walk_stmts(std::slice::from_ref(body.as_ref()), bound, free, fn_index)
                }
                StmtKind::ForIn { name, coll, body } => {
                    walk_expr(coll, bound, free, fn_index);
                    bound.push(name.clone());
                    walk_stmts(body, bound, free, fn_index);
                }
                StmtKind::For {
                    init,
                    cond,
                    update,
                    body,
                } => {
                    walk_stmts(std::slice::from_ref(init.as_ref()), bound, free, fn_index);
                    walk_expr(cond, bound, free, fn_index);
                    walk_stmts(body, bound, free, fn_index);
                    walk_stmts(std::slice::from_ref(update.as_ref()), bound, free, fn_index);
                }
                StmtKind::Block(ss) => walk_stmts(ss, bound, free, fn_index),
                StmtKind::Throw(e) => walk_expr(e, bound, free, fn_index),
                StmtKind::TryCatch {
                    body,
                    param,
                    catch_body,
                } => {
                    walk_stmts(body, bound, free, fn_index);
                    if let Some(p) = param {
                        bound.push(p.clone());
                    }
                    walk_stmts(catch_body, bound, free, fn_index);
                }
                _ => {}
            }
        }
    }
    // `var` bindings are function-scoped and hoisted, so bind them
    // before walking: a read before the declaration is the hoisted
    // undefined local, not a capture of an enclosing binding (that
    // bogus capture also made emit_var_inits skip its undefined seed).
    Lower::collect_var_names(body, &mut bound);
    walk_stmts(body, &mut bound, &mut free, fn_index);
    free
}

/// Free vars of a function body plus its parameter defaults
/// (defaults can capture enclosing locals too).
fn fn_free_vars(
    body: &[Stmt],
    params: &[String],
    defaults: &[Option<Expr>],
    fn_index: &HashMap<String, u32>,
) -> Vec<String> {
    let mut out = free_vars(body, params, fn_index);
    for d in defaults.iter().flatten() {
        let probe = Stmt {
            id: 0,
            kind: StmtKind::ExprStmt(d.clone()),
        };
        for n in free_vars(&[probe], params, fn_index) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// Names captured by nested closures declared anywhere in `body`
/// (without descending into those closures' bodies — their own
/// free_vars already capture transitive needs). These locals are
/// boxed as cells so captures see live bindings.
fn captured_names(body: &[Stmt], fn_index: &HashMap<String, u32>) -> Vec<String> {
    fn add(acc: &mut Vec<String>, names: &[String]) {
        for n in names {
            if !acc.contains(n) {
                acc.push(n.clone());
            }
        }
    }
    fn walk_expr(e: &Expr, acc: &mut Vec<String>, fn_index: &HashMap<String, u32>) {
        match e {
            Expr::Spread(e) => walk_expr(e, acc, fn_index),
            Expr::Delete(e) => walk_expr(e, acc, fn_index),
            Expr::Typeof(e) | Expr::TemplateString(e) => walk_expr(e, acc, fn_index),
            Expr::LogicalAssign { target, value, .. } => {
                walk_expr(target, acc, fn_index);
                walk_expr(value, acc, fn_index);
            }
            Expr::AssignVal(t, v) => {
                walk_expr(t, acc, fn_index);
                walk_expr(v, acc, fn_index);
            }
            Expr::IncDecMember { obj, key, .. } => {
                walk_expr(obj, acc, fn_index);
                if let anagama_syntax::MemberKey::Index(idx) = key {
                    walk_expr(idx, acc, fn_index);
                }
            }
            Expr::New(c, args) => {
                walk_expr(c, acc, fn_index);
                for a in args {
                    walk_expr(a, acc, fn_index);
                }
            }
            Expr::FnExpr {
                params,
                body,
                defaults,
                ..
            } => {
                let f = fn_free_vars(body, params, defaults, fn_index);
                add(acc, &f);
            }
            Expr::BinOp(_, a, b) => {
                walk_expr(a, acc, fn_index);
                walk_expr(b, acc, fn_index);
            }
            Expr::UnaryNeg(a) | Expr::UnaryNot(a) | Expr::UnaryPlus(a) | Expr::TypeCast(a, _) => {
                walk_expr(a, acc, fn_index)
            }
            Expr::Call(c, args) => {
                walk_expr(c, acc, fn_index);
                for a in args {
                    walk_expr(a, acc, fn_index);
                }
            }
            Expr::Member(o, _) => walk_expr(o, acc, fn_index),
            Expr::Index(o, i) => {
                walk_expr(o, acc, fn_index);
                walk_expr(i, acc, fn_index);
            }
            Expr::ObjectLit(fs) => {
                for (_, v) in fs {
                    walk_expr(v, acc, fn_index);
                }
            }
            Expr::ArrayLit(es) => {
                for e in es {
                    walk_expr(e, acc, fn_index);
                }
            }
            Expr::Ternary(a, b, c) => {
                walk_expr(a, acc, fn_index);
                walk_expr(b, acc, fn_index);
                walk_expr(c, acc, fn_index);
            }
            Expr::Logical { left, right, .. } => {
                walk_expr(left, acc, fn_index);
                walk_expr(right, acc, fn_index);
            }
            Expr::Sequence(es) => {
                for e in es {
                    walk_expr(e, acc, fn_index);
                }
            }
            _ => {}
        }
    }
    fn walk_stmts(stmts: &[Stmt], acc: &mut Vec<String>, fn_index: &HashMap<String, u32>) {
        for s in stmts {
            match &s.kind {
                StmtKind::VarDecl { init, .. } => walk_expr(init, acc, fn_index),
                StmtKind::FnDecl {
                    params,
                    body,
                    defaults,
                    ..
                } => {
                    let f = fn_free_vars(body, params, defaults, fn_index);
                    add(acc, &f);
                }
                StmtKind::Assign { target, value } => {
                    walk_expr(value, acc, fn_index);
                    match target {
                        Expr::Member(o, _) => walk_expr(o, acc, fn_index),
                        Expr::Index(o, i) => {
                            walk_expr(o, acc, fn_index);
                            walk_expr(i, acc, fn_index);
                        }
                        _ => {}
                    }
                }
                StmtKind::ExprStmt(e) | StmtKind::Return(Some(e)) => walk_expr(e, acc, fn_index),
                StmtKind::If { cond, then, els } => {
                    walk_expr(cond, acc, fn_index);
                    walk_stmts(then, acc, fn_index);
                    walk_stmts(els, acc, fn_index);
                }
                StmtKind::While { cond, body } => {
                    walk_expr(cond, acc, fn_index);
                    walk_stmts(body, acc, fn_index);
                }
                StmtKind::Labeled { body, .. } => {
                    walk_stmts(std::slice::from_ref(body.as_ref()), acc, fn_index)
                }
                StmtKind::ForIn { coll, body, .. } => {
                    walk_expr(coll, acc, fn_index);
                    walk_stmts(body, acc, fn_index);
                }
                StmtKind::For {
                    init,
                    cond,
                    update,
                    body,
                } => {
                    walk_stmts(std::slice::from_ref(init.as_ref()), acc, fn_index);
                    walk_expr(cond, acc, fn_index);
                    walk_stmts(body, acc, fn_index);
                    walk_stmts(std::slice::from_ref(update.as_ref()), acc, fn_index);
                }
                StmtKind::Block(ss) => walk_stmts(ss, acc, fn_index),
                StmtKind::Throw(e) => walk_expr(e, acc, fn_index),
                StmtKind::TryCatch {
                    body, catch_body, ..
                } => {
                    walk_stmts(body, acc, fn_index);
                    walk_stmts(catch_body, acc, fn_index);
                }
                _ => {}
            }
        }
    }
    let mut acc = Vec::new();
    walk_stmts(body, &mut acc, fn_index);
    acc
}

// ---------------- D0 interpreter ----------------

/// Max D0 call depth. The DynVm recurses in Rust per JS call
/// (several Rust frames per level), so this bound must stay well
/// under the smallest native stacks in use: at 4096 the process
/// aborted with a stack overflow before the guard fired
/// (measured Batch DV: release main thread overflowed between
/// depth 3200-4000, debug main thread 1200-1600, and a libtest
/// thread already overflowed at 512). 128 keeps worst-case
/// native use small on every embedding; deeper recursion Errs
/// explicitly (Node allows ~10^4 frames — recorded divergence;
/// explicit-stack frames are the structural fix, deferred).
pub const MAX_CALL_DEPTH: usize = 128;

/// Weak key token (Batch NZ, agent5 design Stage 1):
/// a non-owning Rc weak pointer to the key allocation.
/// Identity is upgrade + ptr_eq (never raw addresses).
#[derive(Debug, Clone)]
enum WeakKey {
    // Batch OS: shape rides along so WeakRef.deref() can
    // reconstruct an Obj with its ORIGINAL shape allocation
    // (identity via fields ptr_eq needs the same shape Rc for
    // dyn_eq to hold).
    Obj {
        fields: std::rc::Weak<std::cell::RefCell<Vec<Value>>>,
        shape: std::rc::Weak<std::cell::Cell<u32>>,
    },
    Arr(std::rc::Weak<std::cell::RefCell<anagama_interp::ArrVal>>),
    Fn(std::rc::Weak<anagama_interp::ClosureVal>),
    ObjRt {
        heap: std::rc::Weak<std::cell::RefCell<anagama_rt::RtHeap>>,
        rref: anagama_rt::CageRef,
        // Strong shape cell: metadata only, keeps no object alive.
        shape: Rc<std::cell::Cell<u32>>,
    },
}

/// Batch OS: WeakRef state (holder hidden id -> record).
#[derive(Debug, Clone)]
struct WeakRefState {
    token: WeakKey,
    created_seq: u64,
}

/// Batch OS: one FinalizationRegistry registration.
#[derive(Debug, Clone)]
struct FrReg {
    target: WeakKey,
    held: Value,
    token: Value,
}

/// Batch OS: FinalizationRegistry state.
#[derive(Debug, Clone)]
struct FrState {
    cb: Value,
    regs: Vec<FrReg>,
}

/// Identity for the Batch OR mark pass: allocation identity
/// (Rc ptr) per value kind; ObjRt adds the cage reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, std::hash::Hash)]
enum MarkId {
    Obj(usize),
    Arr(usize),
    Fn(usize),
    Cell(usize),
    ObjRt(usize, anagama_rt::CageRef),
}

#[derive(Debug, Clone)]
struct WeakEntry {
    key: WeakKey,
    value: Value,
}

/// Batch NO: synchronous desugar-executor nesting budget for
/// the seg0 trampoline (agent3 design option b). Past this,
/// async seg0 execution defers to a microtask job instead of
/// cascading synchronously through nested Promise executors.
pub const MAX_SYNC_EXECUTOR_NESTING: usize = 32;
/// Near the hard depth cliff, defer earlier (margin in frames).
pub const EXECUTOR_DEPTH_MARGIN: usize = 16;

/// Map/Set iterator-object state (A3). The iterator itself is an
/// empty-shaped `Value::Obj` (so `Object.keys` is `[]` and
/// `JSON.stringify` is `"{}"`); its cursor lives here, keyed by
/// allocation identity (`obj_key`).
struct IterState {
    /// Strong reference to the iterator object. It pins the fields
    /// allocation (whose address is the `obj_key`) and is the
    /// identity witness checked on every lookup (ABA guard).
    owner: Value,
    items: Vec<Value>,
    index: usize,
}

/// D0 sweep-v3: property attributes recorded by Object.defineProperty
/// (and Reflect.defineProperty) for the documented subset: plain object
/// fields, function props and array element/named descriptors. Entries
/// exist only when at least one attribute is non-default, so ordinary
/// properties cost nothing. Accessor properties reuse the tagged-pair
/// value representation and keep `writable` true internally so the
/// setter path still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PropAttrs {
    writable: bool,
    enumerable: bool,
    configurable: bool,
}

impl PropAttrs {
    const DATA: PropAttrs = PropAttrs {
        writable: true,
        enumerable: true,
        configurable: true,
    };
}

pub struct DynVm<'m> {
    pub module: &'m DynModule,
    host: Option<Box<dyn anagama_host::Host>>,
    pub output: Vec<String>,
    depth: usize,
    depth_limit: usize,
    /// Synchronous Promise-executor nesting on the current
    /// native stack (Batch NO seg0 trampoline budget count).
    executor_depth: usize,
    /// Batch PAG: OrdinaryToPrimitive recursion bound.
    prim_depth: usize,
    /// Runtime shape table (cloned from the module; FieldSet may append
    /// fields — D0 skeleton transition model, see docs/test262-d0-decision.md).
    shapes: RefCell<Vec<Vec<String>>>,
    globals: Vec<Value>,
    /// Runtime-compiled functions (eval / Function ctor, Batch
    /// FO): indices continue after `module.functions`.
    extra_fns: Vec<DynFn>,
    /// Instance -> prototype-object links (Batch FO), keyed by
    /// the instance's fields allocation identity.
    proto_links: std::collections::HashMap<usize, Value>,
    /// Zero-capture closure memo (Batch FO): top-level function
    /// loads re-execute MakeClosure per reference in this
    /// skeleton; memoizing by template index preserves function
    /// identity (`F === F`, shared `.prototype`/props). Known
    /// divergence: zero-capture factory-produced closures share
    /// identity across outer calls.
    closure_cache0: std::collections::HashMap<u32, Value>,
    /// Batch PAB2: canonical sentinel singletons for synthesized
    /// Object.prototype methods (identity === must hold across
    /// reads; see sentinel_cached).
    sentinel_singletons: std::collections::HashMap<u32, Value>,
    /// Base directory for require() resolution (Batch FR).
    base_dir: std::path::PathBuf,
    /// module.exports cell indices (Batch FR/GE; require pushes
    /// a frame). Indices into `exports_cells` (DynFn stays Send).
    exports_stack: Vec<usize>,
    exports_cells: Vec<Rc<RefCell<Value>>>,
    /// Exports cell index of the currently executing template's
    /// home module (Batch GE), saved/restored per call.
    active_exports: Option<usize>,
    /// Microtask + nextTick queues (Batch GQ scheduler).
    microtasks: std::collections::VecDeque<Job>,
    next_ticks: std::collections::VecDeque<Job>,
    /// Pending timers (Batch MP): virtual-clock macrotasks
    /// fired by drain_jobs after microtasks drain.
    timers: Vec<TimerState>,
    next_timer_id: u64,
    next_timer_seq: u64,
    timer_clock: i64,
    /// Promise states by monotonic promise id (Batch GQ;
    /// address keys collide after temporary promises die).
    promises: std::collections::HashMap<usize, PromiseState>,
    next_promise_id: usize,
    /// Promise.all accumulators: derived key -> (remaining, results).
    promise_all: std::collections::HashMap<usize, (usize, Vec<Value>)>,
    /// Promise.allSettled accumulators: derived key ->
    /// (remaining, settled result objects).
    promise_all_settled: std::collections::HashMap<usize, (usize, Vec<Value>)>,
    /// Promise.any accumulators: derived key ->
    /// (remaining rejections, rejection reasons by index).
    promise_any: std::collections::HashMap<usize, (usize, Vec<Value>)>,
    /// Stream states by instance key (Batch GR).
    stream_states: std::collections::HashMap<usize, StreamState>,
    /// crypto Hash states (Batch GJ): instance key -> (algo, buffered bytes).
    hash_states: std::collections::HashMap<usize, (String, Vec<u8>)>,
    /// Requiring-module directory stack (Batch GE): relative
    /// require() resolves against the innermost loaded module.
    dir_stack: Vec<std::path::PathBuf>,
    /// EventEmitter listener table (Batch GA): instance key ->
    /// (type, original fn, callback fn, once) entries.
    emitter_listeners: std::collections::HashMap<usize, Vec<(String, Value, Value, bool)>>,
    /// Resolved path -> exports memo (Batch FR).
    require_cache: std::collections::HashMap<String, Value>,
    /// Map/Set states by monotonic collection id (Batch HE;
    /// SameValueZero key equality, insertion order preserved).
    map_states: std::collections::HashMap<usize, Vec<(Value, Value)>>,
    set_states: std::collections::HashMap<usize, Vec<Value>>,
    next_map_id: usize,
    next_set_id: usize,
    /// Map/Set iterator objects by allocation identity (A3).
    iter_states: std::collections::HashMap<usize, IterState>,
    /// Null-prototype marker (Batch HZ): Object.create(null)
    /// instances link here so implicit Object.prototype
    /// fallbacks (constructor/hasOwnProperty) do not apply.
    null_proto: Option<Value>,
    /// WeakMap/WeakSet states (Batches LK/NZ): weak-key side
    /// tables keyed by hidden ids. Keys are Rc::Weak tokens
    /// (pruned when the last external strong ref drops);
    /// values stay strong while the key lives. Ephemeron
    /// value->key chains and cyclic keys remain retained
    /// (recorded subset — needs traced marking, agent5 design).
    weakmap_states: std::collections::HashMap<usize, Vec<WeakEntry>>,
    weakset_states: std::collections::HashMap<usize, Vec<WeakKey>>,
    next_weakmap_id: usize,
    next_weakset_id: usize,
    /// Batch OR: weak ops since the last quiescent mark-prune
    /// (amortization counter for the drain checkpoint).
    weak_ops_since_prune: usize,
    /// Batch OS: WeakRef / FinalizationRegistry states.
    weakrefs: std::collections::HashMap<usize, WeakRefState>,
    fr_states: std::collections::HashMap<usize, FrState>,
    next_weakref_id: usize,
    next_fr_id: usize,
    /// Batch OS: prune sequence + last marked set (deref basis).
    prune_seq: u64,
    last_marked: std::collections::HashSet<MarkId>,
    /// Symbol.for global registry (Batch LH): key -> symbol value.
    symbol_registry: std::collections::HashMap<String, Value>,
    /// Shared Object.prototype anchor (Batch FP): every
    /// constructor prototype created via ensure_proto chains here.
    object_proto: Option<Value>,
    /// D0 sweep-v3: explicit property attributes ((allocation key,
    /// property name) -> attrs); absent means the all-true default.
    prop_attrs: std::collections::HashMap<(usize, String), PropAttrs>,
}

/// Date decomposition tuple (Batch JJ): (year, month0, day,
/// weekday0Sun, hour, minute, second, millis).
type DateParts = (i64, u32, u32, u32, u32, u32, u32, u32);

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Num(n) => *n != 0.0 && !n.is_nan(),
        Value::Str(s) => !s.is_empty(),
        Value::Void | Value::Null | Value::Hole => false,
        _ => true,
    }
}

/// Pop after-args, the spread array/string, and before-args;
/// return the flattened argv in order.
fn expand_spread_counts(
    vm: &DynVm,
    stack: &mut Vec<Value>,
    counts: &[u32],
) -> Result<Vec<Value>, String> {
    // Pop segments/arrays from the top in reverse order.
    let mut parts_rev: Vec<Vec<Value>> = Vec::new();
    for (idx, seg_n) in counts.iter().enumerate().rev() {
        let mut seg = Vec::new();
        for _ in 0..*seg_n {
            seg.push(stack.pop().ok_or("D0 stack underflow")?);
        }
        seg.reverse();
        parts_rev.push(seg);
        if idx > 0 {
            let arr = stack.pop().ok_or("D0 stack underflow")?;
            let elems: Vec<Value> = match vm.iterable_elems(&arr) {
                Ok(es) => es,
                Err(DynFlow::Error(s)) => return Err(s),
                Err(DynFlow::Throw(tv)) => return Err(tv.to_display()),
            };
            parts_rev.push(elems);
        }
    }
    parts_rev.reverse();
    Ok(parts_rev.concat())
}

/// JS replacement $-expansion for one regex match
/// (Batch NP): $$, $&, $n/$nn, $`, $', $<name>.
/// Unknown $-sequences stay literal, as in JS.
fn expand_regex_repl(
    tmpl: &str,
    caps: &regex::Captures<'_>,
    s: &str,
    m_start: usize,
    m_end: usize,
) -> Result<String, String> {
    let mut out = String::new();
    let mut it = tmpl.chars().peekable();
    while let Some(c) = it.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('$') => out.push('$'),
            Some('&') => out.push_str(caps.get(0).map(|m| m.as_str()).unwrap_or("")),
            Some('`') => out.push_str(&s[..m_start]),
            Some('\'') => out.push_str(&s[m_end..]),
            Some(d) if d.is_ascii_digit() => {
                // Batch NP fix: $n with n <= group count expands
                // to the group (empty when unmatched); only
                // out-of-range references stay literal.
                let ngroups = caps.len() - 1;
                let mut idx = (d as u32 - '0' as u32) as usize;
                if let Some(&n2) = it.peek()
                    && n2.is_ascii_digit()
                {
                    let two = idx * 10 + (n2 as u32 - '0' as u32) as usize;
                    if two >= 1 && two <= ngroups {
                        idx = two;
                        it.next();
                    }
                }
                if idx == 0 {
                    out.push_str(caps.get(0).map(|m| m.as_str()).unwrap_or(""));
                } else if idx <= ngroups {
                    out.push_str(caps.get(idx).map(|g| g.as_str()).unwrap_or(""));
                } else {
                    out.push('$');
                    out.push(d);
                }
            }
            Some('<') => {
                let mut name = String::new();
                let mut closed = false;
                for c2 in it.by_ref() {
                    if c2 == '>' {
                        closed = true;
                        break;
                    }
                    name.push(c2);
                }
                if closed {
                    match caps.name(&name) {
                        Some(g) => out.push_str(g.as_str()),
                        None => return Err("D0 string replace: unsupported $-pattern".into()),
                    }
                } else {
                    out.push_str("$<");
                    out.push_str(&name);
                }
            }
            Some(other) => {
                out.push('$');
                out.push(other);
            }
            None => out.push('$'),
        }
    }
    Ok(out)
}

/// Canonical array-index key partition (Batch NK):
/// integer-like field names first (ascending numeric),
/// then the rest in insertion order (stable sort).
fn ordered_field_indices(names: &[String]) -> Vec<usize> {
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

/// Identity key for JSON cycle detection (Batch NK).
fn json_value_identity(v: &Value) -> Option<usize> {
    match v {
        Value::Obj { fields, .. } => Some(Rc::as_ptr(fields) as usize),
        Value::Arr(a) => Some(Rc::as_ptr(a) as usize),
        Value::Fn(cl) => Some(Rc::as_ptr(cl) as usize),
        Value::Cell(c) => json_value_identity(&c.borrow().clone()),
        _ => None,
    }
}

fn json_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// JS ToNumber subset (Batch FR): strings are trimmed, empty
/// parses to 0, hex/Infinity literals handled, garbage is NaN
/// (never Err — matches JS coercion for the scalar cases).
/// JS parseFloat subset (Batch FV): longest valid decimal
/// prefix after leading whitespace/sign; NaN when none.
fn parse_float_js(v: &Value) -> f64 {
    let s = match v {
        Value::Str(s) => s.clone(),
        other => other.to_display(),
    };
    let t = s.trim_start();
    let mut end = 0usize;
    let b = t.as_bytes();
    if end < b.len() && (b[end] == b'+' || b[end] == b'-') {
        end += 1;
    }
    if t[end..].starts_with("Infinity") {
        return if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let mut seen_digit = false;
    while end < b.len() && b[end].is_ascii_digit() {
        end += 1;
        seen_digit = true;
    }
    if end < b.len() && b[end] == b'.' {
        let mut j = end + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
            seen_digit = true;
        }
        if seen_digit {
            end = j;
        }
    }
    if !seen_digit {
        return f64::NAN;
    }
    if end < b.len() && (b[end] == b'e' || b[end] == b'E') {
        let mut j = end + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let mut exp_digits = false;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
            exp_digits = true;
        }
        if exp_digits {
            end = j;
        }
    }
    t[..end].parse::<f64>().unwrap_or(f64::NAN)
}

/// JS parseInt subset (Batch FV): radix 2..36 (0 = auto/hex).
fn parse_int_js(v: &Value, radix_f: f64) -> f64 {
    let s = match v {
        Value::Str(s) => s.clone(),
        other => other.to_display(),
    };
    let mut t = s.trim_start();
    let mut neg = false;
    if let Some(r) = t.strip_prefix('-') {
        neg = true;
        t = r;
    } else if let Some(r) = t.strip_prefix('+') {
        t = r;
    }
    let mut radix = radix_f.trunc() as i64;
    if radix == 0 {
        if t.starts_with("0x") || t.starts_with("0X") {
            radix = 16;
            t = &t[2..];
        } else {
            radix = 10;
        }
    } else if !(2..=36).contains(&radix) {
        return f64::NAN;
    } else if radix == 16 && (t.starts_with("0x") || t.starts_with("0X")) {
        t = &t[2..];
    }
    let mut val: f64 = 0.0;
    let mut any = false;
    for ch in t.chars() {
        let d = match ch.to_digit(radix as u32) {
            Some(d) => d as f64,
            None => break,
        };
        val = val * radix as f64 + d;
        any = true;
    }
    if !any {
        return f64::NAN;
    }
    if neg { -val } else { val }
}

/// POSIX path normalize subset (Batch GA): lexical ./.. resolution.
fn posix_normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let is_abs = p.starts_with('/');
    let trailing = p.len() > 1 && p.ends_with('/');
    let mut segs: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if matches!(segs.last(), Some(&"..")) || segs.is_empty() {
                    if !is_abs {
                        segs.push("..");
                    }
                } else {
                    segs.pop();
                }
            }
            other => segs.push(other),
        }
    }
    let mut out = if is_abs {
        format!("/{}", segs.join("/"))
    } else {
        segs.join("/")
    };
    if out.is_empty() {
        out = if is_abs {
            "/".to_string()
        } else {
            ".".to_string()
        };
    }
    if trailing && out != "/" && !out.ends_with('/') {
        out.push('/');
    }
    out
}

fn path_arg(argv: &[Value], i: usize) -> Result<String, String> {
    match argv.get(i) {
        Some(Value::Str(s)) => Ok(s.clone()),
        Some(other) => Err(format!(
            "TypeError: Path must be a string. Received {}",
            other.kind_name()
        )),
        None => Err("TypeError: Path must be a string. Received undefined".into()),
    }
}

/// Encode a string to bytes per Buffer encoding (Batch GI).
fn encode_bytes(s: &str, enc: &str) -> Result<Vec<u8>, String> {
    match enc {
        "utf8" | "utf-8" => Ok(s.as_bytes().to_vec()),
        "latin1" | "binary" => Ok(s.chars().map(|c| c as u32 as u8).collect()),
        "ascii" => Ok(s.bytes().map(|b| b & 0x7F).collect()),
        "hex" => {
            let b = s.as_bytes();
            let mut out = Vec::new();
            let mut i = 0;
            while i + 1 < b.len() {
                let h = std::str::from_utf8(&b[i..i + 2])
                    .map_err(|_| "TypeError: invalid hex".to_string())?;
                out.push(
                    u8::from_str_radix(h, 16).map_err(|_| "TypeError: invalid hex".to_string())?,
                );
                i += 2;
            }
            if i < b.len() {
                return Err("TypeError: invalid hex".into());
            }
            Ok(out)
        }
        "base64" => base64_decode(s),
        "utf16le" => {
            let mut out = Vec::new();
            for u in s.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
        other => Err(format!("TypeError: Unknown encoding: {other}")),
    }
}

/// Decode bytes to a string per Buffer encoding (Batch GI).
fn decode_bytes(bytes: &[u8], enc: &str) -> Result<String, String> {
    match enc {
        "utf8" | "utf-8" => Ok(String::from_utf8_lossy(bytes).to_string()),
        "latin1" | "binary" => Ok(bytes.iter().map(|b| *b as char).collect()),
        "ascii" => Ok(bytes.iter().map(|b| (b & 0x7F) as char).collect()),
        "hex" => Ok(bytes.iter().map(|b| format!("{b:02x}")).collect()),
        "base64" => Ok(base64_encode(bytes)),
        "utf16le" => {
            let mut units: Vec<u16> = Vec::new();
            let mut i = 0;
            while i + 1 < bytes.len() {
                units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
                i += 2;
            }
            Ok(String::from_utf16_lossy(&units))
        }
        other => Err(format!("TypeError: Unknown encoding: {other}")),
    }
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(B64_ALPHABET[(b[0] >> 2) as usize] as char);
        out.push(B64_ALPHABET[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(b[2] & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut vals: Vec<u8> = Vec::new();
    for c in s.chars() {
        if c == '=' {
            break;
        }
        if c.is_whitespace() {
            continue;
        }
        let v = match c {
            'A'..='Z' => c as u8 - b'A',
            'a'..='z' => c as u8 - b'a' + 26,
            '0'..='9' => c as u8 - b'0' + 52,
            '+' => 62,
            '/' => 63,
            '-' => 62,
            '_' => 63,
            _ => return Err("TypeError: invalid base64".into()),
        };
        vals.push(v);
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        let mut buf = [0u8; 4];
        for (i, v) in chunk.iter().enumerate() {
            buf[i] = *v;
        }
        out.push((buf[0] << 2) | (buf[1] >> 4));
        if chunk.len() > 2 {
            out.push(((buf[1] & 15) << 4) | (buf[2] >> 2));
        }
        if chunk.len() > 3 {
            out.push(((buf[2] & 3) << 6) | buf[3]);
        }
    }
    Ok(out)
}

/// Buffer.from argument conversion (Batch GI).
/// JS ToUint8 (Batch NT): truncate then wrap mod 256
/// (NaN/Infinity -> 0). Replaces saturating `as u8` casts.
fn to_uint8(v: &Value) -> u8 {
    let n = to_number_js(v);
    if !n.is_finite() {
        0
    } else {
        (((n.trunc() % 256.0) + 256.0) % 256.0) as u8
    }
}

fn buffer_from_arg(arg: Option<&Value>) -> Result<Vec<u8>, String> {
    match arg {
        Some(Value::Str(s)) => Ok(s.as_bytes().to_vec()),
        Some(Value::Arr(a)) => Ok(a.borrow().elems.iter().map(to_uint8).collect()),
        Some(other) => match DynVm::byte_bytes(other) {
            Some(b) => Ok(b),
            None => Err("TypeError: Buffer.from argument must be string/array/Buffer".into()),
        },
        None => Err("TypeError: Buffer.from argument required".into()),
    }
}

/// MD5 (Batch GJ): standard construction; K from sin table.
fn md5_hash(data: &[u8]) -> Vec<u8> {
    const S: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    let mut k = [0u32; 64];
    for (i, kv) in k.iter_mut().enumerate() {
        *kv = (((i + 1) as f64).sin().abs() * 4294967296.0) as u32;
    }
    let bitlen = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0): (u32, u32, u32, u32) =
        (0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476);
    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i / 16][i % 4]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = Vec::new();
    for v in [a0, b0, c0, d0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// SHA-1 (Batch GJ).
fn sha1_hash(data: &[u8]) -> Vec<u8> {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bitlen = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let mut wi = 16;
        while wi < 80 {
            w[wi] = (w[wi - 3] ^ w[wi - 8] ^ w[wi - 14] ^ w[wi - 16]).rotate_left(1);
            wi += 1;
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        let mut i = 0usize;
        while i < 80 {
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5A827999u32),
                1 => (b ^ c ^ d, 0x6ED9EBA1),
                2 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
            i += 1;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = Vec::new();
    for v in h {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

/// SHA-256 (Batch GJ).
fn sha256_hash(data: &[u8]) -> Vec<u8> {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bitlen = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = Vec::new();
    for v in h {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

fn hash_bytes(algo: &str, data: &[u8]) -> Vec<u8> {
    match algo {
        "md5" => md5_hash(data),
        "sha1" => sha1_hash(data),
        "sha256" => sha256_hash(data),
        _ => Vec::new(),
    }
}

/// Number.prototype.toString(radix) subset (Batch GJ).
fn num_to_string_radix(n: f64, radix: u32) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if radix == 10 {
        return anagama_interp::js_num_to_string(n);
    }
    if !(2..=36).contains(&radix) {
        return "NaN".to_string();
    }
    if n == 0.0 {
        return "0".to_string();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let neg = n < 0.0;
    let v = n.abs();
    let mut ip = v.trunc() as u64;
    let mut frac = v - ip as f64;
    let mut int_digits: Vec<u8> = Vec::new();
    if ip == 0 {
        int_digits.push(b'0');
    }
    while ip > 0 {
        int_digits.push(digits[(ip % radix as u64) as usize]);
        ip /= radix as u64;
    }
    int_digits.reverse();
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&int_digits).unwrap_or("0"));
    if frac > 0.0 {
        out.push('.');
        for _ in 0..16 {
            frac *= radix as f64;
            let d = frac.trunc() as usize;
            if d >= radix as usize {
                break;
            }
            out.push(digits[d] as char);
            frac -= d as f64;
            if frac == 0.0 {
                break;
            }
        }
    }
    out
}

fn arg_display(argv: &[Value]) -> String {
    // Batch OP fix: an explicit undefined/Void argument displays
    // as "undefined" (JS ToString); only String()/util.format()
    // with NO argument at all are "" (handled at their arms).
    match argv.first() {
        None | Some(Value::Void) => "undefined".to_string(),
        Some(v) => match symbol_desc(v) {
            Some(desc) => format!("Symbol({desc})"),
            None => v.to_display(),
        },
    }
}

/// encodeURI/encodeURIComponent subset (Batch FX): percent-encode
/// UTF-8 bytes outside the unescaped set (component: URI-component
/// set; otherwise the encodeURI reserved set is also kept).
fn encode_uri_js(s: &str, component: bool) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
            || (!component
                && matches!(
                    b,
                    b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                ));
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// decodeURI/decodeURIComponent subset (Batch FX): decode %XX
/// byte sequences as UTF-8; decodeURI preserves escapes for
/// reserved characters. Malformed input is a URIError Err.
fn decode_uri_js(s: &str, component: bool) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("URIError: URI malformed".into());
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| "URIError: URI malformed".to_string())?;
            let byte =
                u8::from_str_radix(hex, 16).map_err(|_| "URIError: URI malformed".to_string())?;
            let reserved = byte.is_ascii()
                && matches!(
                    byte as char,
                    ';' | '/' | '?' | ':' | '@' | '&' | '=' | '+' | '$' | ',' | '#'
                );
            if !component && reserved {
                out.extend_from_slice(&bytes[i..i + 3]);
            } else {
                out.push(byte);
            }
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "URIError: URI malformed".to_string())
}

/// JS Array.prototype.toString subset (Batch MV): elems
/// joined with ",", null/undefined rendered empty, nested
/// arrays recursed. Object elems use the display form
/// (custom toString ignored — recorded subset).
/// Batch PAC: JS join element rendering (Null/Void/Tdz -> "",
/// nested Arr recurses with ","; Cell unwraps). Shared by
/// arr_join_js (comma) and the join method arm (custom sep) —
/// fixes Null rendering as "null" in direct .join().
fn arr_join_elem(v: &Value, _sep: &str) -> String {
    match v {
        Value::Null | Value::Void | Value::Tdz | Value::Hole => String::new(),
        Value::Arr(inner) => inner
            .borrow()
            .elems
            .iter()
            .map(|e| arr_join_elem(e, ","))
            .collect::<Vec<_>>()
            .join(","),
        Value::Cell(c) => arr_join_elem(&c.borrow().clone(), _sep),
        other => other.to_display(),
    }
}

fn arr_join_js(a: &Rc<std::cell::RefCell<anagama_interp::ArrVal>>) -> String {
    a.borrow()
        .elems
        .iter()
        .map(|e| arr_join_elem(e, ","))
        .collect::<Vec<_>>()
        .join(",")
}

/// JS ToPrimitive (default hint) subset (Batch MV): arrays
/// and plain objects become their string forms; everything
/// else passes through. Custom toString/valueOf methods are
/// not invoked here (recorded subset, as before).
fn prim_value(v: &Value) -> Value {
    // Batch PAF: holes normalize to undefined at coercion reads.
    if matches!(v, Value::Hole) {
        return Value::Void;
    }
    match v {
        Value::Cell(c) => prim_value(&c.borrow().clone()),
        Value::Arr(a) => Value::Str(arr_join_js(a)),
        Value::Obj { .. } | Value::ObjRt { .. } => Value::Str("[object Object]".to_string()),
        Value::Fn(_) => Value::Str(v.to_display()),
        other => other.clone(),
    }
}

fn prim_display(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        other => other.to_display(),
    }
}

fn to_number_js(v: &Value) -> f64 {
    match v {
        Value::Num(n) => *n,
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Null => 0.0,
        Value::Void | Value::Tdz | Value::Hole => f64::NAN,
        Value::Cell(c) => to_number_js(&c.borrow().clone()),
        Value::Str(s) => {
            let t = s.trim();
            if t.is_empty() {
                return 0.0;
            }
            // Batch PAD: 0x/0b/0o integer literals via f64
            // accumulation (no i64 overflow on huge hex).
            let radix = if t.starts_with("0x") || t.starts_with("0X") {
                Some((&t[2..], 16))
            } else if t.starts_with("0b") || t.starts_with("0B") {
                Some((&t[2..], 2))
            } else if t.starts_with("0o") || t.starts_with("0O") {
                Some((&t[2..], 8))
            } else {
                None
            };
            if let Some((digits, radix)) = radix {
                if digits.is_empty() {
                    return f64::NAN;
                }
                let mut acc = 0.0f64;
                for c in digits.chars() {
                    match c.to_digit(radix) {
                        Some(d) => acc = acc * radix as f64 + d as f64,
                        None => return f64::NAN,
                    }
                }
                return acc;
            }
            if t == "Infinity" || t == "+Infinity" {
                return f64::INFINITY;
            }
            if t == "-Infinity" {
                return f64::NEG_INFINITY;
            }
            t.parse::<f64>().unwrap_or(f64::NAN)
        }
        Value::Arr(a) => to_number_js(&Value::Str(arr_join_js(a))),
        _ => f64::NAN,
    }
}

fn as_num(v: &Value) -> Result<f64, String> {
    match v {
        Value::Num(n) => Ok(*n),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        _ => Err(format!("expected number, got {}", v.kind_name())),
    }
}

/// Direct-call string methods (ByteInst::StrCall on a Str receiver).
/// JS semantics for the ASCII/common cases; arity/type errors are Errs.
fn arr_method_value(
    a: &std::rc::Rc<std::cell::RefCell<anagama_interp::ArrVal>>,
    method: &str,
    args: &[Value],
) -> Result<Value, String> {
    match method {
        "push" => {
            // JS push is variadic: push(...items) appends all.
            let mut b = a.borrow_mut();
            for v in args {
                b.elems.push(v.clone());
            }
            Ok(Value::Num(b.elems.len() as f64))
        }
        "pop" => {
            if !args.is_empty() {
                return Err("D0 array pop bad arity".into());
            }
            // Batch PAF: popping a hole yields undefined.
            Ok(match a.borrow_mut().elems.pop() {
                Some(Value::Hole) | None => Value::Void,
                Some(v) => v,
            })
        }
        "join" => {
            if args.len() > 1 {
                return Err("D0 array join bad arity".into());
            }
            // JS: undefined separator means the default ",";
            // any other value is ToString-coerced.
            let sep = match args.first() {
                None | Some(Value::Void) => ",".to_string(),
                Some(v) => v.to_display(),
            };
            // Batch PAC: JS element rendering via the shared
            // helper (Null -> "", nested recursion with ",").
            let parts: Vec<String> = a
                .borrow()
                .elems
                .iter()
                .map(|v| arr_join_elem(v, &sep))
                .collect();
            Ok(Value::Str(parts.join(&sep)))
        }
        "indexOf" => {
            if !(1..=2).contains(&args.len()) {
                return Err("D0 array indexOf bad arity".into());
            }
            let from = if args.len() > 1 {
                let f = to_number_js(&args[1]) as i64;
                let len = a.borrow().elems.len() as i64;
                if f < 0 {
                    (len + f).max(0) as usize
                } else {
                    f as usize
                }
            } else {
                0
            };
            // Batch PAF: indexOf skips holes (includes does not).
            let pos = a
                .borrow()
                .elems
                .iter()
                .skip(from)
                .position(|v| !matches!(v, Value::Hole) && dyn_eq(v, &args[0]))
                .map(|i| i + from);
            Ok(Value::Num(match pos {
                Some(i) => i as f64,
                None => -1.0,
            }))
        }
        "lastIndexOf" => {
            // Batch PAH8: Array.prototype.lastIndexOf (was routed to
            // the string path and fatal for array receivers).
            // fromIndex follows ToIntegerOrInfinity (NaN -> 0, so
            // k = min(0, len-1) = 0; unlike String.lastIndexOf where
            // NaN means +inf), holes skipped, strict equality.
            if !(1..=2).contains(&args.len()) {
                return Err("D0 array lastIndexOf bad arity".into());
            }
            let len = a.borrow().elems.len() as i64;
            let n = if args.len() > 1 {
                let f = to_number_js(&args[1]);
                if f.is_nan() { 0.0 } else { f }
            } else {
                f64::INFINITY
            };
            let start = if n >= 0.0 {
                n.min((len - 1) as f64)
            } else {
                len as f64 + n
            };
            let mut k = start as i64;
            while k >= 0 {
                let found = a
                    .borrow()
                    .elems
                    .get(k as usize)
                    .map(|v| !matches!(v, Value::Hole) && dyn_eq(v, &args[0]))
                    .unwrap_or(false);
                if found {
                    return Ok(Value::Num(k as f64));
                }
                k -= 1;
            }
            Ok(Value::Num(-1.0))
        }
        "with" => {
            // Array.prototype.with (Batch NF): immutable copy
            // with one element replaced.
            if args.len() != 2 {
                return Err("D0 array with bad arity".into());
            }
            let len = a.borrow().elems.len() as i64;
            let raw = to_number_js(&args[0]);
            let idx = if raw.is_nan() { 0 } else { raw.trunc() as i64 };
            let rel = if idx < 0 { len + idx } else { idx };
            if rel < 0 || rel >= len {
                return Err("RangeError: Invalid index".into());
            }
            // Batch PAF2: with() materializes holes (dense copy).
            let mut elems: Vec<Value> = a
                .borrow()
                .elems
                .iter()
                .map(|v| {
                    if matches!(v, Value::Hole) {
                        Value::Void
                    } else {
                        v.clone()
                    }
                })
                .collect();
            elems[rel as usize] = args[1].clone();
            Ok(Value::Arr(Rc::new(RefCell::new(
                anagama_interp::ArrVal::new(elems),
            ))))
        }
        "at" => {
            // Batch IK: Array.prototype.at (negative from end).
            if args.len() > 1 {
                return Err("D0 array at bad arity".into());
            }
            let b = a.borrow();
            let len = b.elems.len() as i64;
            let raw = args.first().map(to_number_js).unwrap_or(0.0);
            let idx = if raw.is_nan() { 0 } else { raw.trunc() as i64 };
            let i = if idx < 0 { len + idx } else { idx };
            if i < 0 || i >= len {
                return Ok(Value::Void);
            }
            // Batch PAF: at() on a hole yields undefined.
            match &b.elems[i as usize] {
                Value::Hole => Ok(Value::Void),
                v => Ok(v.clone()),
            }
        }
        "includes" => {
            // Batch IH: optional fromIndex (negative counts back).
            if args.len() > 2 {
                return Err("D0 array includes bad arity".into());
            }
            let from = if args.len() > 1 {
                let f = to_number_js(&args[1]) as i64;
                let len = a.borrow().elems.len() as i64;
                if f < 0 {
                    (len + f).max(0) as usize
                } else {
                    f as usize
                }
            } else {
                0
            };
            // SameValueZero: NaN matches NaN (unlike indexOf).
            // Batch PAF: holes read as undefined here (spec).
            let found = a.borrow().elems.iter().skip(from).any(|v| {
                let v = if matches!(v, Value::Hole) {
                    &Value::Void
                } else {
                    v
                };
                matches!((v, &args[0]), (Value::Num(x), Value::Num(y)) if x.is_nan() && y.is_nan())
                    || dyn_eq(v, &args[0])
            });
            Ok(Value::Bool(found))
        }
        "concat" => {
            let mut out: Vec<Value> = a.borrow().elems.clone();
            for arg in args {
                match arg {
                    Value::Arr(other) => out.extend(other.borrow().elems.iter().cloned()),
                    v => out.push(v.clone()),
                }
            }
            Ok(Value::Arr(std::rc::Rc::new(std::cell::RefCell::new(
                anagama_interp::ArrVal::new(out),
            ))))
        }
        "flat" => {
            if args.len() > 1 {
                return Err("D0 array flat bad arity".into());
            }
            let depth = match args.first() {
                None => 1i64,
                Some(v) => as_num(v)? as i64,
            };
            fn flatten_into(out: &mut Vec<Value>, elems: &[Value], depth: i64) {
                for v in elems {
                    match v {
                        // Batch PAF2: holes drop at visited levels
                        // (un-flattened inner arrays keep theirs).
                        Value::Hole => {}
                        Value::Arr(inner) if depth > 0 => {
                            flatten_into(out, &inner.borrow().elems.clone(), depth - 1)
                        }
                        _ => out.push(v.clone()),
                    }
                }
            }
            let mut out = Vec::new();
            flatten_into(&mut out, &a.borrow().elems.clone(), depth);
            Ok(Value::Arr(std::rc::Rc::new(std::cell::RefCell::new(
                anagama_interp::ArrVal::new(out),
            ))))
        }
        "splice" => {
            // splice(start, deleteCount?, ...items) -> removed[].
            let mut b = a.borrow_mut();
            let len = b.elems.len() as i64;
            let start = match args.first() {
                None => 0,
                Some(v) => {
                    let s = to_number_js(v) as i64;
                    if s < 0 { (len + s).max(0) } else { s.min(len) }
                }
            } as usize;
            let delete_count = match args.get(1) {
                None => {
                    if args.is_empty() {
                        0
                    } else {
                        len as usize - start
                    }
                }
                Some(v) => (to_number_js(v) as i64).clamp(0, len - start as i64) as usize,
            };
            let items: Vec<Value> = args.iter().skip(2).cloned().collect();
            let removed: Vec<Value> = b.elems.splice(start..start + delete_count, items).collect();
            Ok(Value::Arr(std::rc::Rc::new(std::cell::RefCell::new(
                anagama_interp::ArrVal::new(removed),
            ))))
        }
        "slice" => {
            if args.len() > 2 {
                return Err("D0 array slice bad arity".into());
            }
            let b = a.borrow();
            let len = b.elems.len() as i64;
            let norm = |v: &Value, default: i64| -> usize {
                // JS: an explicit undefined argument uses the default
                // (0 for start, len for end); previously NaN as i64 = 0
                // made slice(1, undefined) empty.
                if matches!(v, Value::Void) {
                    return default.clamp(0, len) as usize;
                }
                let n = to_number_js(v) as i64;
                if n < 0 {
                    (len + n).max(0) as usize
                } else {
                    n.min(len) as usize
                }
            };
            let start = args.first().map(|v| norm(v, 0)).unwrap_or(0);
            let end = args.get(1).map(|v| norm(v, len)).unwrap_or(len as usize);
            let out: Vec<Value> = if start >= end {
                Vec::new()
            } else {
                b.elems[start..end].to_vec()
            };
            Ok(Value::Arr(std::rc::Rc::new(std::cell::RefCell::new(
                anagama_interp::ArrVal::new(out),
            ))))
        }
        "shift" => {
            if !args.is_empty() {
                return Err("D0 array shift bad arity".into());
            }
            let mut b = a.borrow_mut();
            if b.elems.is_empty() {
                Ok(Value::Void)
            } else {
                // Batch PAF: shifting a hole yields undefined.
                match b.elems.remove(0) {
                    Value::Hole => Ok(Value::Void),
                    v => Ok(v),
                }
            }
        }
        "unshift" => {
            let mut b = a.borrow_mut();
            for (i, v) in args.iter().enumerate() {
                b.elems.insert(i, v.clone());
            }
            Ok(Value::Num(b.elems.len() as f64))
        }
        "reverse" => {
            if !args.is_empty() {
                return Err("D0 array reverse bad arity".into());
            }
            a.borrow_mut().elems.reverse();
            Ok(Value::Arr(a.clone()))
        }
        other => Err(format!("D0 unsupported array method {other}")),
    }
}

/// Batch OQ: strict Number.* predicate codes (mirror
/// anagama-tir NUMPRED_*; lower-dyn has no tir dependency).
fn number_pred_code(name: &str) -> Option<u8> {
    match name {
        "isNaN" => Some(0),
        "isFinite" => Some(1),
        "isInteger" => Some(2),
        "isSafeInteger" => Some(3),
        _ => None,
    }
}

/// Batch PAH19: String.prototype methods that also exist as
/// first-class values in D0 (mirrors the StrCall lowering list).
/// Reads produce a FE30 sentinel carrying the name; dispatch applies
/// it to the receiver.
fn is_str_method_name(n: &str) -> bool {
    matches!(
        n,
        "toUpperCase"
            | "toLowerCase"
            | "toLocaleUpperCase"
            | "toLocaleLowerCase"
            | "trim"
            | "trimStart"
            | "trimEnd"
            | "includes"
            | "startsWith"
            | "endsWith"
            | "slice"
            | "charAt"
            | "substring"
            | "replace"
            | "replaceAll"
            | "match"
            | "matchAll"
            | "search"
            | "split"
            | "charCodeAt"
            | "lastIndexOf"
            | "substr"
            | "repeat"
            | "codePointAt"
            | "at"
            | "padStart"
            | "padEnd"
    )
}

fn str_method_value(s: &str, method: &str, args: &[Value]) -> Result<Value, String> {
    // Batch FT: String.match(regex) + explicit Err for regex
    // replace/search patterns (no silent display coercion).
    if method == "match" {
        let Some((pattern, flags)) = DynVm::regex_of(args.first().unwrap_or(&Value::Void)) else {
            return Err("TypeError: String.match arg must be a RegExp (subset)".into());
        };
        return DynVm::regex_exec_value(&pattern, &flags, s, flags.contains('g'), 0, false)
            .map(|(v, _)| v);
    }
    // Batch JA: String.matchAll(regex) -> Arr of match-result
    // Arrs (iterator-object subset, like Map keys): global flag
    // required; empty matches advance one char.
    if method == "matchAll" {
        let Some((pattern, flags)) = DynVm::regex_of(args.first().unwrap_or(&Value::Void)) else {
            return Err("TypeError: String.matchAll arg must be a RegExp (subset)".into());
        };
        if !flags.contains('g') {
            return Err(
                "TypeError: String.prototype.matchAll called with a non-global RegExp argument"
                    .into(),
            );
        }
        let mut out: Vec<Value> = Vec::new();
        let mut start = 0usize;
        loop {
            if start > s.len() {
                break;
            }
            let (m, next) = DynVm::regex_exec_value(&pattern, &flags, s, true, start, true)?;
            if matches!(m, Value::Null) {
                break;
            }
            out.push(m);
            if next <= start {
                match s[next..].chars().next() {
                    Some(c) => start = next + c.len_utf8(),
                    None => break,
                }
            } else {
                start = next;
            }
        }
        return Ok(Value::Arr(std::rc::Rc::new(std::cell::RefCell::new(
            anagama_interp::ArrVal::new(out),
        ))));
    }
    // Batch JG: String.search(regexp|pattern-string) -> index.
    if method == "search" {
        let (pattern, flags) = match args.first() {
            Some(v) => match DynVm::regex_of(v) {
                Some(rf) => rf,
                None => (v.to_display(), String::new()),
            },
            None => (String::new(), String::new()),
        };
        let (m, _) = DynVm::regex_exec_value(&pattern, &flags, s, false, 0, true)?;
        return Ok(match &m {
            Value::Null => Value::Num(-1.0),
            Value::Arr(a) => a.borrow().prop("index").unwrap_or(Value::Num(0.0)),
            _ => Value::Num(-1.0),
        });
    }
    if matches!(method, "replace")
        && args
            .first()
            .map(|a| DynVm::regex_of(a).is_some())
            .unwrap_or(false)
    {
        return Err(format!(
            "D0 string method {method} with RegExp pattern unsupported (subset)"
        ));
    }
    let arity = |want: std::ops::RangeInclusive<usize>| -> Result<(), String> {
        if want.contains(&args.len()) {
            Ok(())
        } else {
            Err(format!(
                "D0 string method {method} bad arity {}",
                args.len()
            ))
        }
    };
    let arg_str = |i: usize| -> Result<String, String> {
        match &args[i] {
            Value::Str(v) => Ok(v.clone()),
            other => Err(format!(
                "D0 string method {method} arg must be string, got {}",
                other.kind_name()
            )),
        }
    };
    let arg_num = |i: usize| -> Result<f64, String> { as_num(&args[i]) };
    Ok(match method {
        "toUpperCase" => {
            arity(0..=0)?;
            Value::Str(s.to_uppercase())
        }
        "toLowerCase" => {
            arity(0..=0)?;
            Value::Str(s.to_lowercase())
        }
        // Locale variants: the locale argument is ignored
        // (recorded subset) - default-locale behavior matches
        // toUpperCase/toLowerCase for the corpus cases.
        "toLocaleUpperCase" => {
            arity(0..=1)?;
            Value::Str(s.to_uppercase())
        }
        "toLocaleLowerCase" => {
            arity(0..=1)?;
            Value::Str(s.to_lowercase())
        }
        "trim" => {
            arity(0..=0)?;
            Value::Str(s.trim().to_string())
        }
        "trimStart" => {
            arity(0..=0)?;
            Value::Str(s.trim_start().to_string())
        }
        "trimEnd" => {
            arity(0..=0)?;
            Value::Str(s.trim_end().to_string())
        }
        "includes" => {
            // Batch IH: optional fromIndex (char-indexed subset;
            // negative clamps to 0 per String.prototype.includes).
            arity(1..=2)?;
            let needle = arg_str(0)?;
            let from = if args.len() > 1 {
                // JS String.includes clamps negative positions to
                // 0 (unlike Array.includes' count-from-end).
                let f = arg_num(1)?.trunc() as i64;
                if f < 0 { 0 } else { f as usize }
            } else {
                0
            };
            let hay: String = s.chars().skip(from).collect();
            Value::Bool(hay.contains(&needle))
        }
        "startsWith" => {
            // Batch ON: char-indexed like includes (JS clamps
            // negative positions to 0, beyond-end to len).
            arity(1..=2)?;
            let needle = arg_str(0)?;
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i64;
            let from = if args.len() > 1 {
                (arg_num(1)?.trunc() as i64).clamp(0, len) as usize
            } else {
                0
            };
            let hay: String = chars[from..].iter().collect();
            Value::Bool(hay.starts_with(&needle))
        }
        "endsWith" => {
            arity(1..=2)?;
            let needle = arg_str(0)?;
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i64;
            let end = if args.len() > 1 {
                (arg_num(1)?.trunc() as i64).clamp(0, len) as usize
            } else {
                chars.len()
            };
            let hay: String = chars[..end].iter().collect();
            Value::Bool(hay.ends_with(&needle))
        }
        "slice" => {
            arity(1..=2)?;
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i64;
            let norm = |mut v: f64| -> usize {
                if v.is_nan() {
                    v = 0.0;
                }
                let v = v.trunc() as i64;
                let v = if v < 0 { len + v } else { v };
                v.clamp(0, len) as usize
            };
            // JS: explicit undefined start -> 0, end -> len
            // (arg_num rejects Void; to_number_js gives NaN -> norm 0
            // for start but end must stay len).
            let start = norm(args.first().map(to_number_js).unwrap_or(0.0));
            let end = match args.get(1) {
                None | Some(Value::Void) => len as usize,
                Some(v) => norm(to_number_js(v)),
            };
            if start >= end {
                Value::Str(String::new())
            } else {
                Value::Str(chars[start..end].iter().collect())
            }
        }
        "codePointAt" => {
            // Batch IE: UTF-16 code-unit indexing with
            // surrogate-pair combination.
            arity(0..=1)?;
            let pos = args.first().map(to_number_js).unwrap_or(0.0).trunc();
            if pos < 0.0 {
                return Ok(Value::Void);
            }
            let units: Vec<u16> = s.encode_utf16().collect();
            let i = pos as usize;
            if i >= units.len() {
                return Ok(Value::Void);
            }
            let u = units[i];
            let cp = if (0xD800..=0xDBFF).contains(&u)
                && i + 1 < units.len()
                && (0xDC00..=0xDFFF).contains(&units[i + 1])
            {
                0x10000u32 + (((u as u32) - 0xD800) << 10) + ((units[i + 1] as u32) - 0xDC00)
            } else {
                u as u32
            };
            Value::Num(cp as f64)
        }
        "padStart" | "padEnd" => {
            // Batch IX: pad to target length (char-indexed
            // subset; default pad is a single space).
            arity(1..=2)?;
            let raw = arg_num(0)?;
            let target = if raw.is_nan() { 0.0 } else { raw.trunc() };
            let cur = s.chars().count() as f64;
            if target <= cur {
                return Ok(Value::Str(s.to_string()));
            }
            let pad = if args.len() > 1 {
                arg_str(1)?
            } else {
                " ".to_string()
            };
            if pad.is_empty() {
                return Ok(Value::Str(s.to_string()));
            }
            let need = (target - cur) as usize;
            let mut fill: String = String::new();
            while fill.chars().count() < need {
                fill.push_str(&pad);
            }
            let fill: String = fill.chars().take(need).collect();
            if method == "padStart" {
                Value::Str(format!("{fill}{s}"))
            } else {
                Value::Str(format!("{s}{fill}"))
            }
        }
        "repeat" => {
            // Batch HT: String.prototype.repeat(count).
            arity(0..=1)?;
            let n = args.first().map(to_number_js).unwrap_or(0.0);
            let count = if n.is_nan() { 0.0 } else { n.trunc() };
            if count < 0.0 || !count.is_finite() || count > 1_000_000.0 {
                return Err("RangeError: Invalid count value".into());
            }
            Value::Str(s.repeat(count as usize))
        }
        "at" => {
            // Batch IK: String.prototype.at (char-indexed subset).
            arity(0..=1)?;
            let raw = args.first().map(to_number_js).unwrap_or(0.0);
            let len = s.chars().count() as i64;
            let idx = if raw.is_nan() { 0 } else { raw.trunc() as i64 };
            let i = if idx < 0 { len + idx } else { idx };
            if i < 0 || i >= len {
                return Ok(Value::Void);
            }
            let ch = s
                .chars()
                .nth(i as usize)
                .map(|c| Value::Str(c.to_string()))
                .unwrap_or(Value::Void);
            return Ok(ch);
        }
        "charAt" => {
            arity(0..=1)?;
            let i = args.first().map(to_number_js).unwrap_or(0.0).trunc();
            let ch = if i < 0.0 {
                String::new()
            } else {
                s.chars()
                    .nth(i as usize)
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            };
            Value::Str(ch)
        }
        "substring" => {
            arity(1..=2)?;
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i64;
            let norm = |v: f64| -> usize {
                if v.is_nan() {
                    0
                } else {
                    (v.trunc() as i64).clamp(0, len) as usize
                }
            };
            let mut a = norm(arg_num(0)?);
            let mut b = if args.len() > 1 {
                norm(arg_num(1)?)
            } else {
                len as usize
            };
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            Value::Str(chars[a..b].iter().collect())
        }
        "split" => {
            // Batch FX: string-separator split (regex separator
            // is an explicit Err via the regex_of check below in
            // replace/search style: here regex sep Errs).
            let sep = match args.first() {
                None => {
                    return Ok(Value::Arr(Rc::new(RefCell::new(
                        anagama_interp::ArrVal::new(vec![Value::Str(s.to_string())]),
                    ))));
                }
                Some(Value::Str(x)) => x.clone(),
                // JS: separator undefined -> [S]; anything else is
                // ToString'd (number-precision passes a number).
                Some(Value::Void) => {
                    return Ok(Value::Arr(Rc::new(RefCell::new(
                        anagama_interp::ArrVal::new(vec![Value::Str(s.to_string())]),
                    ))));
                }
                Some(other @ (Value::Num(_) | Value::Bool(_) | Value::Null)) => other.to_display(),
                // RegExp/object separators use the regex split algorithm:
                // explicit Err, never a silent ToString.
                Some(other) => {
                    return Err(format!(
                        "D0 string split separator unsupported: {}",
                        other.kind_name()
                    ));
                }
            };
            // Batch PO2: honor the limit via the canonical helper
            // (undefined limit = unbounded; NaN -> 0 -> []).
            let limit: i64 = match args.get(1) {
                None => -1,
                Some(Value::Void) => -1,
                Some(v) => to_number_js(v) as i64,
            };
            let parts: Vec<Value> = anagama_interp::str_split(s, &sep, limit)
                .into_iter()
                .map(Value::Str)
                .collect();
            Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(parts))))
        }
        "charCodeAt" => {
            // Batch NF: ToIntegerOrInfinity; out of range is
            // NaN (a saturating cast read char 0 for -1).
            let raw = args.first().map(to_number_js).unwrap_or(0.0);
            let i = if raw.is_nan() { 0 } else { raw.trunc() as i64 };
            let len = s.chars().count() as i64;
            if i < 0 || i >= len {
                Value::Num(f64::NAN)
            } else {
                match s.chars().nth(i as usize) {
                    Some(c) => Value::Num(c as u32 as f64),
                    None => Value::Num(f64::NAN),
                }
            }
        }
        "lastIndexOf" => {
            // Batch ON fix: honor the position argument (was
            // ignored — plain rfind). JS: last occurrence whose
            // start is <= pos (default len); NaN pos -> 0;
            // empty needle -> clamped pos. Char-indexed subset.
            arity(1..=2)?;
            let needle = arg_str(0)?;
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i64;
            let pos_f = if args.len() > 1 {
                arg_num(1)?
            } else {
                len as f64
            };
            // Batch PAH16: NaN pos means +inf for lastIndexOf
            // (spec), i.e. search from the end (was 0).
            let pos = if pos_f.is_nan() {
                len as usize
            } else {
                (pos_f.trunc() as i64).clamp(0, len) as usize
            };
            if needle.is_empty() {
                return Ok(Value::Num(pos as f64));
            }
            let ndl: Vec<char> = needle.chars().collect();
            if ndl.len() > chars.len() {
                return Ok(Value::Num(-1.0));
            }
            let max_start = pos.min(chars.len() - ndl.len());
            let found = (0..=max_start)
                .rev()
                .find(|&i| chars[i..i + ndl.len()] == ndl[..]);
            match found {
                Some(i) => Value::Num(i as f64),
                None => Value::Num(-1.0),
            }
        }
        "substr" => {
            // Legacy substr(start, length): start may be negative.
            let start_f = args.first().map(to_number_js).unwrap_or(0.0);
            let len_chars = s.chars().count() as i64;
            let mut start = start_f as i64;
            if start < 0 {
                start = (len_chars + start).max(0);
            }
            // JS: an explicit undefined length means "to the end".
            let take = match args.get(1) {
                None | Some(Value::Void) => len_chars,
                Some(v) => (to_number_js(v) as i64).max(0),
            };
            let out: String = s.chars().skip(start as usize).take(take as usize).collect();
            Value::Str(out)
        }
        "replace" => {
            // Batch PI: delegate to the canonical helper (JS-literal
            // fallthrough for unknown $-patterns, superseding the
            // old Err). Regex needles intercept before this fn.
            arity(2..=2)?;
            let needle = arg_str(0)?;
            let repl = arg_str(1)?;
            Value::Str(anagama_interp::str_replace(s, &needle, &repl, false))
        }
        "replaceAll" => {
            arity(2..=2)?;
            let needle = arg_str(0)?;
            let repl = arg_str(1)?;
            Value::Str(anagama_interp::str_replace(s, &needle, &repl, true))
        }
        other => return Err(format!("D0 unsupported string method {other}")),
    })
}

/// SameValue (Object.is): NaN equals NaN; +0 and -0 differ.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => {
            (x.is_nan() && y.is_nan())
                || ((*x == *y) && (*x != 0.0 || x.is_sign_positive() == y.is_sign_positive()))
        }
        _ => dyn_eq(a, b),
    }
}

/// SameValueZero (Map/Set keys): NaN equals NaN, +0 equals -0.
fn same_value_zero(a: &Value, b: &Value) -> bool {
    if let (Value::Num(x), Value::Num(y)) = (a, b)
        && x.is_nan()
        && y.is_nan()
    {
        return true;
    }
    dyn_eq(a, b)
}

/// Symbol value constructor (Batch LB): tagged Arr with
/// [description, unique-id] elems; identity via Rc.
/// Symbol value with optional description (Batch LE): None
/// creates the no-description form (description reads undefined).
fn make_symbol_value_opt(desc: Option<&str>) -> Value {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let first = match desc {
        Some(d) => Value::Str(d.to_string()),
        None => Value::Void,
    };
    let mut av = anagama_interp::ArrVal::new(vec![first, Value::Num(id as f64)]);
    av.set_prop("__anagama_symbol", Value::Bool(true));
    Value::Arr(Rc::new(RefCell::new(av)))
}

/// Symbol description text (Batch LE) for display/toString.
fn symbol_desc(v: &Value) -> Option<String> {
    let Value::Arr(a) = v else {
        return None;
    };
    let b = a.borrow();
    if !matches!(b.prop("__anagama_symbol"), Some(Value::Bool(true))) {
        return None;
    }
    match b.elems.first() {
        Some(Value::Str(s)) => Some(s.clone()),
        _ => Some(String::new()),
    }
}

fn make_symbol_value(desc: &str) -> Value {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut av =
        anagama_interp::ArrVal::new(vec![Value::Str(desc.to_string()), Value::Num(id as f64)]);
    av.set_prop("__anagama_symbol", Value::Bool(true));
    Value::Arr(Rc::new(RefCell::new(av)))
}

/// Synthesized shape/prop key for a symbol value (Batch LB).
/// Batch PAG: OrdinaryToPrimitive hint.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PrimHint {
    Number,
    String,
    Default,
}

/// Batch PAE: direct-symbol test (Cell-unwrapped tag check),
/// mirroring prim_value's unwrap discipline.
fn symbol_direct(v: &Value) -> bool {
    match v {
        Value::Cell(c) => symbol_direct(&c.borrow().clone()),
        _ => symbol_desc(v).is_some(),
    }
}

/// Batch PAE: contains a symbol anywhere (direct or nested in
/// Arr/Cell) — used by the coercion throw guards.
fn symbol_contains(v: &Value) -> bool {
    match v {
        Value::Cell(c) => symbol_contains(&c.borrow().clone()),
        Value::Arr(a) => symbol_desc(v).is_some() || a.borrow().elems.iter().any(symbol_contains),
        _ => false,
    }
}

/// Batch PAE: nested (non-direct) symbol presence.
fn symbol_nested(v: &Value) -> bool {
    symbol_contains(v) && !symbol_direct(v)
}

/// Batch PAE: would prim_value(v) land in the string domain?
/// (symbol-safe: never calls prim_value itself).
fn symbol_prim_is_str(v: &Value) -> bool {
    match v {
        Value::Cell(c) => symbol_prim_is_str(&c.borrow().clone()),
        Value::Str(_) | Value::Arr(_) | Value::Obj { .. } | Value::ObjRt { .. } | Value::Fn(_) => {
            true
        }
        _ => false,
    }
}

fn symbol_key(v: &Value) -> Option<String> {
    let Value::Arr(a) = v else {
        return None;
    };
    let b = a.borrow();
    if !matches!(b.prop("__anagama_symbol"), Some(Value::Bool(true))) {
        return None;
    }
    match b.elems.get(1) {
        Some(Value::Num(n)) => Some(format!("__sym_{}", *n as u64)),
        _ => None,
    }
}

/// Accessor field parts (Batch HY): (getter, setter) when the
/// value is an Arr tagged __anagama_accessor.
fn accessor_parts(v: &Value) -> Option<(Value, Value)> {
    let Value::Arr(a) = v else {
        return None;
    };
    let b = a.borrow();
    if !matches!(b.prop("__anagama_accessor"), Some(Value::Bool(true))) {
        return None;
    }
    Some((
        b.elems.first().cloned().unwrap_or(Value::Void),
        b.elems.get(1).cloned().unwrap_or(Value::Void),
    ))
}

fn dyn_eq(a: &Value, b: &Value) -> bool {
    // Strict equality incl. reference identity for aggregates (indexOf).
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Void, Value::Void) => true,
        (Value::Null, Value::Null) => true,
        (Value::Arr(a), Value::Arr(b)) => Rc::ptr_eq(a, b),
        (
            Value::Obj {
                shape: s1,
                fields: f1,
            },
            Value::Obj {
                shape: s2,
                fields: f2,
            },
        ) => Rc::ptr_eq(s1, s2) && Rc::ptr_eq(f1, f2),
        (
            Value::ObjRt {
                heap: h1, rref: r1, ..
            },
            Value::ObjRt {
                heap: h2, rref: r2, ..
            },
        ) => Rc::ptr_eq(h1, h2) && r1 == r2,
        (Value::Fn(a), Value::Fn(b)) => Rc::ptr_eq(a, b),
        (Value::Cell(a), Value::Cell(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

/// JS loose equality subset (Batch FT): null==undefined,
/// number<->string via ToNumber, bool via ToNumber, object vs
/// string via display form, same-kind via strict dyn_eq.
fn loose_eq(a: &Value, b: &Value) -> bool {
    fn is_undef(v: &Value) -> bool {
        matches!(v, Value::Void | Value::Null)
    }
    if is_undef(a) || is_undef(b) {
        return is_undef(a) && is_undef(b);
    }
    // Batch MV: object-vs-primitive compares via ToPrimitive
    // (`[3] == 3`, `[1,2] == "1,2"`); object-vs-object stays
    // reference equality below.
    let a_obj = matches!(a, Value::Arr(_) | Value::Obj { .. } | Value::ObjRt { .. });
    let b_obj = matches!(b, Value::Arr(_) | Value::Obj { .. } | Value::ObjRt { .. });
    if a_obj != b_obj {
        // Batch PAE (G8): a direct symbol never loosely equals a
        // primitive (kills the "s,12" join false-positive).
        if symbol_desc(a).is_some() || symbol_desc(b).is_some() {
            return false;
        }
        let pa = prim_value(a);
        let pb = prim_value(b);
        return match (&pa, &pb) {
            (Value::Str(s), Value::Str(t)) => s == t,
            _ => to_number_js(&pa) == to_number_js(&pb),
        };
    }
    match (a, b) {
        (Value::Str(_), Value::Num(_))
        | (Value::Num(_), Value::Str(_))
        | (Value::Bool(_), _)
        | (_, Value::Bool(_)) => to_number_js(a) == to_number_js(b),
        (Value::Str(s), Value::Obj { .. } | Value::ObjRt { .. })
        | (Value::Obj { .. } | Value::ObjRt { .. }, Value::Str(s)) => {
            a.to_display() == *s || b.to_display() == *s
        }
        _ => dyn_eq(a, b),
    }
}

fn binop(op: BinOpKind, x: Value, y: Value) -> Result<Value, String> {
    use BinOpKind as B;
    let cmp = |r: bool| Value::Bool(r);
    Ok(match op {
        B::Add => {
            // Batch MV: JS ToPrimitive first — if either
            // primitive is a string, concatenate; arrays and
            // plain objects stringify (`3 + [3]` is "33").
            let px = prim_value(&x);
            let py = prim_value(&y);
            if matches!(px, Value::Str(_)) || matches!(py, Value::Str(_)) {
                Value::Str(format!("{}{}", prim_display(&px), prim_display(&py)))
            } else {
                // Batch LP: JS ToNumber coercion (undefined -> NaN,
                // numeric strings parse, bool/null convert).
                Value::Num(to_number_js(&x) + to_number_js(&y))
            }
        }
        B::Sub => Value::Num(to_number_js(&x) - to_number_js(&y)),
        B::Mul => Value::Num(to_number_js(&x) * to_number_js(&y)),
        B::Div => Value::Num(to_number_js(&x) / to_number_js(&y)),
        B::Rem => Value::Num(to_number_js(&x) % to_number_js(&y)),
        B::Pow => Value::Num(to_number_js(&x).powf(to_number_js(&y))),
        B::Instanceof => return Err("instanceof is handled by the VM (proto links)".into()),
        B::In => return Err("in is handled by the VM (shape lookup)".into()),
        B::LooseEq => Value::Bool(loose_eq(&x, &y)),
        B::LooseNe => Value::Bool(!loose_eq(&x, &y)),
        B::BitOr => {
            Value::Num((anagama_interp::to_int32_js(&x) | anagama_interp::to_int32_js(&y)) as f64)
        }
        B::BitAnd => {
            Value::Num((anagama_interp::to_int32_js(&x) & anagama_interp::to_int32_js(&y)) as f64)
        }
        B::BitXor => {
            Value::Num((anagama_interp::to_int32_js(&x) ^ anagama_interp::to_int32_js(&y)) as f64)
        }
        B::Shl => Value::Num(
            (anagama_interp::to_int32_js(&x) << (anagama_interp::to_int32_js(&y) as u32 & 31))
                as f64,
        ),
        B::Shr => Value::Num(
            (anagama_interp::to_int32_js(&x) >> (anagama_interp::to_int32_js(&y) as u32 & 31))
                as f64,
        ),
        B::UShr => Value::Num(
            ((anagama_interp::to_int32_js(&x) as u32)
                >> (anagama_interp::to_int32_js(&y) as u32 & 31)) as f64,
        ),
        B::Eq | B::Ne => {
            let eq = match (&x, &y) {
                (Value::Num(a), Value::Num(b)) => a == b,
                (Value::Str(a), Value::Str(b)) => a == b,
                (Value::Bool(a), Value::Bool(b)) => a == b,
                (Value::Void, Value::Void) => true,
                (Value::Null, Value::Null) => true,
                (Value::Arr(a), Value::Arr(b)) => Rc::ptr_eq(a, b),
                (
                    Value::Obj {
                        shape: s1,
                        fields: f1,
                    },
                    Value::Obj {
                        shape: s2,
                        fields: f2,
                    },
                ) => Rc::ptr_eq(s1, s2) && Rc::ptr_eq(f1, f2),
                (
                    Value::ObjRt {
                        heap: h1, rref: r1, ..
                    },
                    Value::ObjRt {
                        heap: h2, rref: r2, ..
                    },
                ) => Rc::ptr_eq(h1, h2) && r1 == r2,
                (Value::Fn(a), Value::Fn(b)) => Rc::ptr_eq(a, b),
                (Value::Cell(a), Value::Cell(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            cmp(if op == B::Eq { eq } else { !eq })
        }
        B::Lt | B::Le | B::Gt | B::Ge => {
            // Batch MV: ToPrimitive both sides; string-vs-
            // string compares lexically, else numerically.
            let px = prim_value(&x);
            let py = prim_value(&y);
            let r = match (&px, &py) {
                (Value::Str(a), Value::Str(b)) => match op {
                    B::Lt => a < b,
                    B::Le => a <= b,
                    B::Gt => a > b,
                    _ => a >= b,
                },
                _ => {
                    let (m, n) = (to_number_js(&px), to_number_js(&py));
                    match op {
                        B::Lt => m < n,
                        B::Le => m <= n,
                        B::Gt => m > n,
                        _ => m >= n,
                    }
                }
            };
            cmp(r)
        }
    })
}

/// Scheduler job (Batch GQ microtask/nextTick queues).
#[derive(Debug, Clone)]
enum Job {
    Call(Value, Vec<Value>),
    Reaction {
        derived_key: usize,
        cb: Value,
        arg: Value,
        fulfilled: bool,
    },
    AllStep {
        derived_key: usize,
        index: usize,
        value: Value,
        fulfilled: bool,
    },
    RaceStep {
        derived_key: usize,
        value: Value,
        fulfilled: bool,
    },
    AllSettledStep {
        derived_key: usize,
        index: usize,
        value: Value,
        fulfilled: bool,
    },
    AnyStep {
        derived_key: usize,
        index: usize,
        value: Value,
        fulfilled: bool,
    },
    StreamPump {
        key: usize,
    },
    /// Batch PAH23: NewPromiseResolveThenableJob (thenable assimilation).
    Thenable {
        key: usize,
        thenable: Value,
        then: Value,
    },
    /// Batch OS: FinalizationRegistry callback (microtask tail).
    Finalize {
        cb: Value,
        held: Value,
    },
    /// Deferred Promise executor (Batch NO seg0 trampoline).
    PromiseExecutor {
        key: usize,
        exec: Value,
        resolve: Value,
        reject: Value,
    },
}

#[derive(Debug, Clone)]
struct TimerState {
    id: u64,
    due: i64,
    seq: u64,
    interval: Option<i64>,
    cb: Value,
    args: Vec<Value>,
    /// Batch ND: immediates sort before timers at equal due.
    immediate: bool,
}

#[derive(Debug, Clone)]
struct StreamState {
    obj: Value,
    chunks: std::collections::VecDeque<Value>,
    flowing: bool,
    ended: bool,
    ended_emitted: bool,
    dest: Option<Value>,
}

#[derive(Debug, Clone)]
struct PromiseReaction {
    derived_key: usize,
    on_fulfilled: Value,
    on_rejected: Value,
}

#[derive(Debug, Clone)]
struct PromiseState {
    status: u8, // 0 pending, 1 fulfilled, 2 rejected
    value: Value,
    reactions: Vec<PromiseReaction>,
}

/// Internal control flow: thrown values unwind to the nearest handler;
/// plain errors (type errors, fuel) are fatal to the D0 run.
#[derive(Debug)]
pub enum DynFlow {
    Throw(Value),
    Error(String),
}
impl From<String> for DynFlow {
    fn from(s: String) -> Self {
        DynFlow::Error(s)
    }
}
impl From<&str> for DynFlow {
    fn from(s: &str) -> Self {
        DynFlow::Error(s.to_string())
    }
}

fn unwind(
    handlers: &mut Vec<(usize, usize)>,
    stack: &mut Vec<Value>,
    pc: &mut usize,
    v: Value,
) -> Result<(), DynFlow> {
    match handlers.pop() {
        Some((catch_pc, slen)) => {
            stack.truncate(slen);
            stack.push(v);
            *pc = catch_pc;
            Ok(())
        }
        None => Err(DynFlow::Throw(v)),
    }
}

/// Depth bound used by on_big_stack (256MB native stack:
/// ~6KB/level worst-case debug frames leave ample headroom).
pub const BIG_STACK_DEPTH_LIMIT: usize = 20_000;
pub const BIG_STACK_SIZE: usize = 256 * 1024 * 1024;

/// Run `f` with a fresh DynVm on a thread with a large native
/// stack and a raised call-depth limit. The VM is created
/// inside the thread (DynVm is !Send due to Rc interiors, so a
/// live VM cannot move across threads; DynModule refs are
/// shared). CLI entry points use this so ordinary deep
/// recursion (thousands of frames) works in D0; library
/// callers on caller-managed threads keep MAX_CALL_DEPTH.
pub fn on_big_stack<R, F>(module: &DynModule, f: F) -> R
where
    F: FnOnce(DynVm<'_>) -> R + Send,
    R: Send,
{
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(BIG_STACK_SIZE)
            .spawn_scoped(scope, move || {
                let vm = DynVm::new(module).with_depth_limit(BIG_STACK_DEPTH_LIMIT);
                f(vm)
            })
            .expect("spawn big-stack thread")
            .join()
            .expect("big-stack thread panicked")
    })
}

impl<'m> DynVm<'m> {
    pub fn new(module: &'m DynModule) -> Self {
        let mut vm = Self {
            module,
            output: Vec::new(),
            depth: 0,
            depth_limit: MAX_CALL_DEPTH,
            executor_depth: 0,
            prim_depth: 0,
            host: None,
            shapes: RefCell::new(module.shapes.clone()),
            globals: (0..module.globals.len())
                .map(|i| {
                    if module.globals_var.get(i).copied().unwrap_or(false) {
                        Value::Void
                    } else {
                        Value::Tdz
                    }
                })
                .collect(),
            extra_fns: Vec::new(),
            proto_links: std::collections::HashMap::new(),
            closure_cache0: std::collections::HashMap::new(),
            sentinel_singletons: std::collections::HashMap::new(),
            object_proto: None,
            prop_attrs: std::collections::HashMap::new(),
            null_proto: None,
            symbol_registry: std::collections::HashMap::new(),
            weakmap_states: std::collections::HashMap::new(),
            weakset_states: std::collections::HashMap::new(),
            next_weakmap_id: 1,
            next_weakset_id: 1,
            weak_ops_since_prune: 0,
            weakrefs: std::collections::HashMap::new(),
            fr_states: std::collections::HashMap::new(),
            next_weakref_id: 1,
            next_fr_id: 1,
            prune_seq: 0,
            last_marked: std::collections::HashSet::new(),
            base_dir: std::path::PathBuf::from("."),
            exports_stack: Vec::new(),
            exports_cells: Vec::new(),
            active_exports: None,
            require_cache: std::collections::HashMap::new(),
            emitter_listeners: std::collections::HashMap::new(),
            dir_stack: Vec::new(),
            hash_states: std::collections::HashMap::new(),
            stream_states: std::collections::HashMap::new(),
            microtasks: std::collections::VecDeque::new(),
            next_ticks: std::collections::VecDeque::new(),
            timers: Vec::new(),
            next_timer_id: 1,
            next_timer_seq: 1,
            timer_clock: 0,
            promises: std::collections::HashMap::new(),
            next_promise_id: 1,
            promise_all: std::collections::HashMap::new(),
            promise_all_settled: std::collections::HashMap::new(),
            promise_any: std::collections::HashMap::new(),
            map_states: std::collections::HashMap::new(),
            set_states: std::collections::HashMap::new(),
            next_map_id: 1,
            next_set_id: 1,
            iter_states: std::collections::HashMap::new(),
        };
        // CJS default exports is an empty object (Batch FR).
        let o = vm.empty_obj();
        vm.exports_cells.push(Rc::new(RefCell::new(o)));
        vm.exports_stack.push(0);
        vm
    }

    /// Override the call-depth bound (default MAX_CALL_DEPTH).
    /// Only raise this on threads with proportionally large
    /// stacks (see on_big_stack); the VM recurses natively.
    pub fn with_depth_limit(mut self, limit: usize) -> Self {
        self.depth_limit = limit;
        self
    }

    pub fn with_host(mut self, host: Box<dyn anagama_host::Host>) -> Self {
        self.host = Some(host);
        self
    }

    /// Directory relative require() specs resolve against (Batch FR).
    pub fn with_base_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.base_dir = dir;
        self
    }

    /// ECMA-262 JSON.stringify gap: only Number/String wrapper objects
    /// unwrap (a plain object is no indent), numeric space is
    /// ToIntegerOrInfinity-clamped to 0..=10, string space is cut to its
    /// first 10 chars. Everything else yields the empty gap.
    fn json_gap(&self, space: &Value) -> String {
        let space = match space {
            Value::Cell(c) => return self.json_gap(&c.borrow()),
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                if names.len() == 1 && names[0] == "__anagama_number" {
                    match fields.borrow().first() {
                        Some(Value::Num(n)) => Value::Num(*n),
                        _ => return String::new(),
                    }
                } else {
                    // String wrapper: index fields 0..n-1 plus length.
                    let core: Vec<usize> = (0..names.len())
                        .filter(|&i| !names[i].starts_with("__sym_"))
                        .collect();
                    let cn = core.len();
                    let is_str_wrapper = cn >= 1
                        && names[core[cn - 1]] == "length"
                        && (0..cn - 1).all(|j| names[core[j]] == j.to_string());
                    if !is_str_wrapper {
                        return String::new();
                    }
                    let s: String = (0..cn - 1)
                        .map(|j| {
                            fields
                                .borrow()
                                .get(core[j])
                                .map(|v| v.to_display())
                                .unwrap_or_default()
                        })
                        .collect();
                    Value::Str(s)
                }
            }
            v => v.clone(),
        };
        match space {
            Value::Num(n) => {
                // ToIntegerOrInfinity: NaN -> 0, truncate toward zero.
                let n = if n.is_nan() { 0.0 } else { n.trunc() };
                if n < 1.0 {
                    String::new()
                } else {
                    " ".repeat(n.min(10.0) as usize)
                }
            }
            Value::Str(s) => s.chars().take(10).collect(),
            _ => String::new(),
        }
    }
    fn json_stringify_top(
        &mut self,
        v: &Value,
        indent: &str,
        replacer: &Value,
    ) -> Result<Value, DynFlow> {
        // Holder for the root call is a synthetic {"": v} object.
        let holder_names = vec!["".to_string()];
        let shape_id = {
            let mut shapes = self.shapes.borrow_mut();
            match shapes.iter().position(|s| *s == holder_names) {
                Some(i) => i as u32,
                None => {
                    shapes.push(holder_names);
                    (shapes.len() - 1) as u32
                }
            }
        };
        let holder = Value::Obj {
            shape: Rc::new(std::cell::Cell::new(shape_id)),
            fields: Rc::new(RefCell::new(vec![v.clone()])),
        };
        let mut ancestors: Vec<usize> = Vec::new();
        match self.json_ser_prop(&holder, "", v, replacer, 0, indent, &mut ancestors) {
            Ok(Some(s)) => Ok(Value::Str(s)),
            Ok(None) => Ok(Value::Void),
            Err(e) => Err(e),
        }
    }
    fn circular_json_err(&mut self) -> DynFlow {
        DynFlow::Throw(self.make_error(
            0xFFFF_FF91,
            &[Value::Str(
                "Converting circular structure to JSON".to_string(),
            )],
        ))
    }
    #[allow(clippy::too_many_arguments)]
    fn json_ser_prop(
        &mut self,
        holder: &Value,
        key: &str,
        val: &Value,
        replacer: &Value,
        depth: usize,
        indent: &str,
        ancestors: &mut Vec<usize>,
    ) -> Result<Option<String>, DynFlow> {
        // Batch NK: toJSON hook first (spec order), then the
        // function replacer, then serialize.
        let mut val = val.clone();
        if matches!(val, Value::Obj { .. } | Value::Arr(_) | Value::Fn(_)) {
            let tj = self.field_get_value(&val, "toJSON");
            if matches!(tj, Value::Fn(_)) {
                val = self.call_json_hook(&tj, &val, vec![Value::Str(key.to_string())])?;
            }
        }
        let val = if let Value::Fn(_) = replacer {
            self.call_json_replacer(replacer, holder, key, &val)?
        } else {
            val
        };
        self.json_ser(&val, replacer, depth, indent, ancestors)
    }
    fn call_json_replacer(
        &mut self,
        replacer: &Value,
        holder: &Value,
        key: &str,
        val: &Value,
    ) -> Result<Value, DynFlow> {
        self.call_json_hook(
            replacer,
            holder,
            vec![Value::Str(key.to_string()), val.clone()],
        )
    }
    /// Shared JSON hook caller (Batch NK): user functions run
    /// through the template locals path with `this` bound;
    /// sentinel hooks (e.g. Date.prototype.toJSON) dispatch
    /// recv-prefixed as [this, ...args].
    fn call_json_hook(
        &mut self,
        f: &Value,
        this_arg: &Value,
        argv: Vec<Value>,
    ) -> Result<Value, DynFlow> {
        let Value::Fn(cl) = f else {
            return Ok(this_arg.clone());
        };
        let Some(tmpl) = self.tmpl_by_idx(cl.func) else {
            let mut a2 = vec![this_arg.clone()];
            a2.extend(argv);
            return self.call_fn_value(f, &a2);
        };
        let tmpl = tmpl.clone();
        let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
        if tmpl.this_offset == 1 && !locals2.is_empty() {
            // Strict callees keep the passed this (undefined/null
            // included); sloppy callees coerce it (Batch PAH21).
            locals2[0] = if tmpl.strict {
                match this_arg {
                    Value::Tdz => Value::Void,
                    v => v.clone(),
                }
            } else {
                match this_arg {
                    Value::Void | Value::Tdz | Value::Null => self.global_object(),
                    // OrdinaryCallBindThis: sloppy callees box primitive
                    // this values; strict callees keep them as-is.
                    v @ (Value::Num(_) | Value::Str(_) | Value::Bool(_)) => {
                        self.object_call(std::slice::from_ref(v))
                    }
                    v => v.clone(),
                }
            };
        }
        let ncopy = argv
            .len()
            .min(tmpl.params.len().saturating_sub(tmpl.this_offset));
        for i in 0..ncopy {
            locals2[tmpl.this_offset + i] = argv[i].clone();
        }
        for (k, c) in cl.captures.borrow().iter().enumerate() {
            if tmpl.params.len() + k < locals2.len() {
                locals2[tmpl.params.len() + k] = c.clone();
            }
        }
        if self.depth > self.depth_limit {
            return Err(DynFlow::Error("D0 call depth exceeded".into()));
        }
        self.depth += 1;
        let r = self.exec_prepared(&tmpl, locals2, &argv, Some(Value::Fn(cl.clone())));
        self.depth -= 1;
        r
    }
    fn json_ser(
        &mut self,
        v: &Value,
        replacer: &Value,
        depth: usize,
        indent: &str,
        ancestors: &mut Vec<usize>,
    ) -> Result<Option<String>, DynFlow> {
        // Batch NK: real cycle detection via ancestors (below);
        // this is only a recursion fuel bound.
        if depth > 10_000 {
            return Err(DynFlow::Throw(self.make_error(
                0xFFFF_FF92,
                &[Value::Str("Maximum call stack size exceeded".to_string())],
            )));
        }
        Ok(match v {
            Value::Null => Some("null".to_string()),
            Value::Void | Value::Tdz | Value::Fn(_) | Value::Cell(_) | Value::Hole => None,
            Value::Num(n) => {
                if n.is_finite() {
                    Some(Value::Num(*n).to_display())
                } else {
                    Some("null".to_string())
                }
            }
            Value::Bool(b) => Some(b.to_string()),
            Value::Str(s) => Some(json_quote(s)),
            // Batch PAE (G1): symbol values serialize as
            // undefined (top-level / omitted in objects / null
            // in arrays via the callers' None handling).
            Value::Arr(_) if symbol_desc(v).is_some() => None,
            // JS: RegExp has no enumerable own properties -> "{}".
            Value::Arr(_) if Self::regex_of(v).is_some() => Some("{}".to_string()),
            Value::Arr(a) if Self::is_uint8(v) || Self::buffer_bytes(v).is_some() => {
                // Batch NT: Uint8Array serializes as an object
                // with numeric keys; Buffer as {type,data}.
                let elems: Vec<Value> = a.borrow().elems.clone();
                let mut parts: Vec<String> = Vec::new();
                if Self::buffer_bytes(v).is_some() {
                    let data: Vec<String> = elems.iter().map(|e| e.to_display()).collect();
                    parts.push(format!("{}:{}", json_quote("type"), json_quote("Buffer")));
                    parts.push(format!("{}:[{}]", json_quote("data"), data.join(",")));
                } else {
                    for (i, e) in elems.iter().enumerate() {
                        parts.push(format!("{}:{}", json_quote(&i.to_string()), e.to_display()));
                    }
                }
                if indent.is_empty() || parts.is_empty() {
                    Some(format!("{{{}}}", parts.join(",")))
                } else {
                    let inner = indent.repeat(depth + 1);
                    let outer = indent.repeat(depth);
                    Some(format!(
                        "{{\n{}{}\n{}}}",
                        inner,
                        parts.join(&format!(",\n{inner}")),
                        outer
                    ))
                }
            }
            Value::Arr(a) => {
                let id = json_value_identity(v);
                if let Some(id) = id {
                    if ancestors.contains(&id) {
                        return Err(self.circular_json_err());
                    }
                    ancestors.push(id);
                }
                let elems: Vec<Value> = a.borrow().elems.clone();
                let mut parts = Vec::new();
                let mut ser_err: Option<DynFlow> = None;
                for (i, e) in elems.iter().enumerate() {
                    let key = i.to_string();
                    match self.json_ser_prop(v, &key, e, replacer, depth + 1, indent, ancestors) {
                        Ok(sv) => parts.push(sv.unwrap_or_else(|| "null".to_string())),
                        Err(e) => {
                            ser_err = Some(e);
                            break;
                        }
                    }
                }
                if id.is_some() {
                    ancestors.pop();
                }
                if let Some(e) = ser_err {
                    return Err(e);
                }
                if indent.is_empty() || parts.is_empty() {
                    Some(format!("[{}]", parts.join(",")))
                } else {
                    let inner = indent.repeat(depth + 1);
                    let outer = indent.repeat(depth);
                    Some(format!(
                        "[\n{}{}\n{}]",
                        inner,
                        parts.join(&format!(",\n{inner}")),
                        outer
                    ))
                }
            }
            Value::Obj { shape, fields } => {
                let id = json_value_identity(v);
                if let Some(id) = id {
                    if ancestors.contains(&id) {
                        return Err(self.circular_json_err());
                    }
                    ancestors.push(id);
                }
                let names = self.shape_names(shape.get());
                // Batch NK: integer-like keys first (ascending),
                // symbol-keyed fields excluded.
                let order = ordered_field_indices(&names);
                // Batch PAD (S2): snapshot entries first (borrow
                // ends), then invoke accessor getters (spec Get)
                // instead of serializing the raw tagged pair.
                let entries: Vec<(String, Value)> = {
                    let b = fields.borrow();
                    order
                        .iter()
                        .filter(|&&i| !names[i].starts_with("__sym_"))
                        .filter(|&&i| self.prop_attrs_of(v, &names[i]).enumerable)
                        .map(|&i| (names[i].clone(), b.get(i).cloned().unwrap_or(Value::Void)))
                        .collect()
                };
                let mut parts = Vec::new();
                let mut ser_err: Option<DynFlow> = None;
                for (name_s, fv0) in &entries {
                    let name = name_s.as_str();
                    if let Value::Arr(wl) = replacer {
                        let allowed = wl
                            .borrow()
                            .elems
                            .iter()
                            .any(|e| matches!(e, Value::Str(s) if s == name));
                        if !allowed {
                            continue;
                        }
                    }
                    let fv = match accessor_parts(fv0) {
                        Some((getter, _)) if matches!(getter, Value::Fn(_)) => {
                            match self.call_accessor(&getter, v, &[]) {
                                Ok(out) => out,
                                Err(e) => {
                                    ser_err = Some(e);
                                    break;
                                }
                            }
                        }
                        _ => fv0.clone(),
                    };
                    match self.json_ser_prop(v, name, &fv, replacer, depth + 1, indent, ancestors) {
                        Ok(Some(sv)) => {
                            let sep = if indent.is_empty() { ":" } else { ": " };
                            parts.push(format!("{}{}{}", json_quote(name), sep, sv));
                        }
                        Ok(None) => {}
                        Err(e) => {
                            ser_err = Some(e);
                            break;
                        }
                    }
                }
                if id.is_some() {
                    ancestors.pop();
                }
                if let Some(e) = ser_err {
                    return Err(e);
                }
                if indent.is_empty() || parts.is_empty() {
                    Some(format!("{{{}}}", parts.join(",")))
                } else {
                    let inner = indent.repeat(depth + 1);
                    let outer = indent.repeat(depth);
                    Some(format!(
                        "{{\n{}{}\n{}}}",
                        inner,
                        parts.join(&format!(",\n{inner}")),
                        outer
                    ))
                }
            }
            Value::ObjRt { .. } => None,
        })
    }
    fn dyn_json_to_value(&self, j: &anagama_interp::Json) -> Value {
        use anagama_interp::Json;
        match j {
            Json::Num(n) => Value::Num(*n),
            Json::Bool(b) => Value::Bool(*b),
            Json::Str(s) => Value::Str(s.clone()),
            Json::Void => Value::Null,
            Json::Arr(a) => Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(
                a.iter().map(|e| self.dyn_json_to_value(e)).collect(),
            )))),
            Json::Obj(m) => {
                let names: Vec<String> = m.keys().cloned().collect();
                let shape_id = {
                    let mut shapes = self.shapes.borrow_mut();
                    match shapes.iter().position(|s| *s == names) {
                        Some(i) => i as u32,
                        None => {
                            shapes.push(names.clone());
                            (shapes.len() - 1) as u32
                        }
                    }
                };
                let fields: Vec<Value> = names
                    .iter()
                    .map(|n| self.dyn_json_to_value(&m[n]))
                    .collect();
                Value::Obj {
                    shape: Rc::new(std::cell::Cell::new(shape_id)),
                    fields: Rc::new(RefCell::new(fields)),
                }
            }
        }
    }

    fn dyn_delete_field(&mut self, obj: &Value, name: &str) -> Result<bool, DynFlow> {
        // D0 sweep-v3: non-configurable properties are not deletable
        // (sloppy delete returns false; strictness is not tracked).
        if !self.prop_attrs_of(obj, name).configurable {
            return Ok(false);
        }
        let result = match obj {
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                if let Some(idx) = names.iter().position(|n| n == name) {
                    let mut new_names = names.clone();
                    new_names.remove(idx);
                    let id = {
                        let mut shapes = self.shapes.borrow_mut();
                        match shapes.iter().position(|s| *s == new_names) {
                            Some(i) => i as u32,
                            None => {
                                shapes.push(new_names);
                                (shapes.len() - 1) as u32
                            }
                        }
                    };
                    shape.set(id);
                    fields.borrow_mut().remove(idx);
                }
                true
            }
            Value::Arr(a) => {
                if name == "length" {
                    return Err(
                        self.throw_class_str("TypeError: Cannot delete property 'length' of array")
                    );
                }
                a.borrow_mut().props.retain(|(n, _)| n != name);
                true
            }
            Value::Str(_) => true,
            _ => return Err("D0 delete on unsupported value".into()),
        };
        self.remove_prop_attrs(obj, name);
        Ok(result)
    }
    fn dyn_delete_index(&mut self, obj: &Value, idx: &Value) -> Result<bool, DynFlow> {
        match (obj, idx) {
            (Value::Arr(a), Value::Num(n)) => {
                let i = *n as usize;
                if !self.prop_attrs_of(obj, &i.to_string()).configurable {
                    return Ok(false);
                }
                let mut b = a.borrow_mut();
                if i < b.elems.len() && *n >= 0.0 && *n == n.trunc() {
                    // Batch PAF: delete writes a hole, not undefined.
                    b.elems[i] = Value::Hole;
                }
                drop(b);
                self.remove_prop_attrs(obj, &i.to_string());
                Ok(true)
            }
            (Value::Arr(a), Value::Str(name)) => {
                if name == "length" {
                    return Err(
                        self.throw_class_str("TypeError: Cannot delete property 'length' of array")
                    );
                }
                if !self.prop_attrs_of(obj, name).configurable {
                    return Ok(false);
                }
                a.borrow_mut().props.retain(|(n, _)| n != name);
                self.remove_prop_attrs(obj, name);
                Ok(true)
            }
            // ToPropertyKey: a numeric key on a plain object names a
            // string property (delete o[1] is delete o['1']).
            (Value::Obj { .. }, Value::Num(n)) => {
                let name = anagama_interp::js_num_to_string(*n);
                self.dyn_delete_field(obj, &name)
            }
            (Value::Obj { .. }, Value::Str(name)) => self.dyn_delete_field(obj, name),
            (Value::Str(_), _) => Ok(true),
            _ => Err("D0 delete index on unsupported value".into()),
        }
    }
    /// Iterable elements for spread (Batch NK): arrays,
    /// strings (chars), Map entries, Set values.
    fn iterable_elems(&self, v: &Value) -> Result<Vec<Value>, DynFlow> {
        match v {
            // Batch PAF: iteration materializes holes to undefined.
            Value::Arr(a) => Ok(a
                .borrow()
                .elems
                .iter()
                .map(|v| {
                    if matches!(v, Value::Hole) {
                        Value::Void
                    } else {
                        v.clone()
                    }
                })
                .collect()),
            Value::Str(s) => Ok(s.chars().map(|c| Value::Str(c.to_string())).collect()),
            Value::Cell(c) => {
                let inner = c.borrow().clone();
                self.iterable_elems(&inner)
            }
            _ => {
                // A3: iterator objects yield their remaining items.
                if let Some(items) = self.iter_remaining(v) {
                    return Ok(items);
                }
                if let Some(id) = self.coll_key(v, "__anagama_map_id") {
                    return Ok(self
                        .map_states
                        .get(&id)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, val)| Self::arr_value(vec![k, val]))
                        .collect());
                }
                if let Some(id) = self.coll_key(v, "__anagama_set_id") {
                    return Ok(self.set_states.get(&id).cloned().unwrap_or_default());
                }
                Err(DynFlow::Error(
                    "TypeError: value is not iterable".to_string(),
                ))
            }
        }
    }

    /// structuredClone subset (Batch NR): deep clone with
    /// cycle/shared-reference preservation via a seen map
    /// keyed by allocation identity. Dates, RegExps, Buffers,
    /// Maps, Sets, and Errors rebuild through their makers;
    /// functions and symbols are DataCloneError throws
    /// (catchable). Prototype links are NOT copied for plain
    /// objects (Node drops prototypes; recorded subset for
    /// wrapper tags, which survive as plain fields).
    fn data_clone_err(&mut self, what: &str) -> DynFlow {
        let e = self.make_error(
            0xFFFF_FF90,
            &[Value::Str(format!(
                "DataCloneError: value could not be cloned ({what})"
            ))],
        );
        let _ = self.dyn_field_set(&e, "name", Value::Str("DataCloneError".to_string()));
        DynFlow::Throw(e)
    }

    fn clone_value(
        &mut self,
        v: &Value,
        seen: &mut std::collections::HashMap<usize, Value>,
    ) -> Result<Value, DynFlow> {
        match v {
            Value::Num(_) | Value::Bool(_) | Value::Str(_) | Value::Null => Ok(v.clone()),
            Value::Void | Value::Tdz => Ok(Value::Void),
            // Batch PAF: structuredClone preserves holes.
            Value::Hole => Ok(Value::Hole),
            Value::Cell(c) => {
                let inner = c.borrow().clone();
                self.clone_value(&inner, seen)
            }
            Value::Fn(_) => Err(self.data_clone_err("function")),
            Value::ObjRt { .. } => Err(self.data_clone_err("host object")),
            Value::Arr(a) => {
                let key = Self::obj_key(v).unwrap_or(0);
                if let Some(prev) = seen.get(&key) {
                    return Ok(prev.clone());
                }
                if matches!(a.borrow().prop("__anagama_symbol"), Some(Value::Bool(true))) {
                    return Err(self.data_clone_err("symbol"));
                }
                if let Some(bytes) = Self::buffer_bytes(v) {
                    let cloned = self.make_buffer(&bytes);
                    seen.insert(key, cloned.clone());
                    return Ok(cloned);
                }
                if Self::is_uint8(v) {
                    let bytes = Self::uint8_bytes(v).unwrap_or_default();
                    let cloned = self.make_uint8(&bytes);
                    seen.insert(key, cloned.clone());
                    return Ok(cloned);
                }
                if let Some((pat, flags)) = Self::regex_of(v) {
                    let cloned = self.make_regex_value(&pat, &flags);
                    seen.insert(key, cloned.clone());
                    return Ok(cloned);
                }
                let elems: Vec<Value> = a.borrow().elems.clone();
                let props: Vec<(String, Value)> = a.borrow().props.clone();
                let holder = Rc::new(RefCell::new(anagama_interp::ArrVal::new(Vec::new())));
                let out = Value::Arr(holder.clone());
                seen.insert(key, out.clone());
                let mut new_elems = Vec::with_capacity(elems.len());
                for e in &elems {
                    new_elems.push(self.clone_value(e, seen)?);
                }
                holder.borrow_mut().elems = new_elems;
                for (n, pv) in &props {
                    // Batch NR (design G3): symbol-keyed props drop.
                    if n.starts_with("__sym_") {
                        continue;
                    }
                    // Batch NR (design G1): getters invoke once,
                    // result clones as plain data.
                    let cp = match accessor_parts(pv) {
                        Some((g, _)) if matches!(g, Value::Fn(_)) => {
                            let got = self.call_accessor(&g, v, &[])?;
                            self.clone_value(&got, seen)?
                        }
                        _ => self.clone_value(pv, seen)?,
                    };
                    holder.borrow_mut().set_prop(n, cp);
                }
                Ok(out)
            }
            Value::Obj { shape, fields } => {
                let key = Self::obj_key(v).unwrap_or(0);
                if let Some(prev) = seen.get(&key) {
                    return Ok(prev.clone());
                }
                // Batch NR (design G2): Promises and weak
                // collections are not cloneable.
                if self.promise_key(v).is_some() {
                    return Err(self.data_clone_err("promise"));
                }
                if self.coll_key(v, "__anagama_weakmap_id").is_some()
                    || self.coll_key(v, "__anagama_weakset_id").is_some()
                {
                    return Err(self.data_clone_err("weak collection"));
                }
                if self.coll_key(v, "__anagama_weakref_id").is_some()
                    || self.coll_key(v, "__anagama_fr_id").is_some()
                {
                    return Err(self.data_clone_err("weak reference"));
                }
                if let Some(ms) = self.date_time_of(v) {
                    let cloned = self.make_date(ms);
                    seen.insert(key, cloned.clone());
                    return Ok(cloned);
                }
                if let Some(id) = self.coll_key(v, "__anagama_map_id") {
                    let cloned = self.new_map(None)?;
                    seen.insert(key, cloned.clone());
                    let entries = self.map_states.get(&id).cloned().unwrap_or_default();
                    let new_id = self.coll_key(&cloned, "__anagama_map_id").unwrap_or(0);
                    let mut new_entries = Vec::with_capacity(entries.len());
                    for (k, val) in &entries {
                        new_entries
                            .push((self.clone_value(k, seen)?, self.clone_value(val, seen)?));
                    }
                    self.map_states.insert(new_id, new_entries);
                    return Ok(cloned);
                }
                if let Some(id) = self.coll_key(v, "__anagama_set_id") {
                    let cloned = self.new_set(None)?;
                    seen.insert(key, cloned.clone());
                    let vals = self.set_states.get(&id).cloned().unwrap_or_default();
                    let mut new_vals = Vec::with_capacity(vals.len());
                    for val in &vals {
                        new_vals.push(self.clone_value(val, seen)?);
                    }
                    let new_id = self.coll_key(&cloned, "__anagama_set_id").unwrap_or(0);
                    self.set_states.insert(new_id, new_vals);
                    return Ok(cloned);
                }
                // Error holders: proto link to an Error ctor
                // prototype + message/name fields.
                let names = self.shape_names(shape.get());
                let proto_v = self.proto_links.get(&key).cloned();
                let is_error = names.iter().any(|n| n == "message")
                    && names.iter().any(|n| n == "name")
                    && proto_v
                        .as_ref()
                        .map(|p| {
                            (0xFFFF_FF90u32..=0xFFFF_FF95u32).any(|code| {
                                let ctor = self.error_ctor((code - 0xFFFF_FF90u32) as u8);
                                match &ctor {
                                    Value::Fn(cl) => {
                                        let ep = self.ensure_proto(cl);
                                        dyn_eq(p, &ep)
                                    }
                                    _ => false,
                                }
                            })
                        })
                        .unwrap_or(false);
                if is_error {
                    let get = |n: &str| {
                        names
                            .iter()
                            .position(|x| x == n)
                            .and_then(|i| fields.borrow().get(i).cloned())
                            .unwrap_or(Value::Void)
                    };
                    let ename = get("name").to_display();
                    let code = match ename.as_str() {
                        "TypeError" => 0xFFFF_FF91,
                        "RangeError" => 0xFFFF_FF92,
                        "SyntaxError" => 0xFFFF_FF93,
                        "ReferenceError" => 0xFFFF_FF94,
                        "URIError" => 0xFFFF_FF95,
                        _ => 0xFFFF_FF90,
                    };
                    let cloned = self.make_error(code, &[get("message")]);
                    seen.insert(key, cloned.clone());
                    let has_cause = names.iter().any(|n| n == "cause");
                    if has_cause {
                        let cause = get("cause");
                        let cc = self.clone_value(&cause, seen)?;
                        let _ = self.dyn_field_set(&cloned, "cause", cc);
                    }
                    return Ok(cloned);
                }
                let n = fields.borrow().len();
                let out = Value::Obj {
                    shape: shape.clone(),
                    fields: Rc::new(RefCell::new(vec![Value::Void; n])),
                };
                seen.insert(key, out.clone());
                let snapshot: Vec<Value> = fields.borrow().clone();
                for (i, fv) in snapshot.iter().enumerate() {
                    // Batch NR (design G3): symbol-keyed fields
                    // drop (placeholder Void stays).
                    if names[i].starts_with("__sym_") {
                        continue;
                    }
                    // Batch NR (design G1): getters invoke once.
                    let cv = match accessor_parts(fv) {
                        Some((g, _)) if matches!(g, Value::Fn(_)) => {
                            let got = self.call_accessor(&g, v, &[])?;
                            self.clone_value(&got, seen)?
                        }
                        _ => self.clone_value(fv, seen)?,
                    };
                    if let Value::Obj { fields: nf, .. } = &out {
                        nf.borrow_mut()[i] = cv;
                    }
                }
                Ok(out)
            }
        }
    }

    /// Enumerable string keys for for-in (Batch NS): own
    /// fields (integer-like keys first), then inherited
    /// fields along the proto chain (shadowed deduped).
    /// Exclusions modelling non-enumerables: symbol-keyed
    /// fields, __anagama_-internal fields, the prototype
    /// `constructor` back-ref, sentinel builtin methods on
    /// protos, and everything at/above the Object anchor.
    fn forin_names(&self, v: &Value) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let push = |name: &str, out: &mut Vec<String>| {
            if !name.starts_with("__sym_") && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        };
        match v {
            Value::Obj { shape, .. } | Value::ObjRt { shape, .. } => {
                let names = self.shape_names(shape.get());
                for i in ordered_field_indices(&names) {
                    if !self.prop_attrs_of(v, &names[i]).enumerable {
                        continue;
                    }
                    push(&names[i].clone(), &mut out);
                }
            }
            Value::Fn(cl) => {
                for (n, _) in cl.props.borrow().iter() {
                    if !self.prop_attrs_of(v, n).enumerable {
                        continue;
                    }
                    push(n, &mut out);
                }
            }
            _ => {}
        }
        // Inherited walk along proto links.
        let mut cur = Self::obj_key(v).and_then(|k| self.proto_links.get(&k).cloned());
        for _ in 0..16 {
            let Some(p) = cur else { break };
            if let Some(anchor) = &self.object_proto
                && dyn_eq(&p, anchor)
            {
                break;
            }
            let fields: Vec<(String, Value)> = match &p {
                Value::Obj { shape, fields } => {
                    let names = self.shape_names(shape.get());
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, n)| {
                            (
                                n.clone(),
                                fields.borrow().get(i).cloned().unwrap_or(Value::Void),
                            )
                        })
                        .collect()
                }
                Value::Fn(cl) => cl.props.borrow().clone(),
                _ => Vec::new(),
            };
            for (name, val) in &fields {
                if name == "constructor"
                    || name.starts_with("__anagama_")
                    || matches!(val, Value::Fn(cl) if cl.func >= 0xFFFF_FE00)
                {
                    continue;
                }
                if !self.prop_attrs_of(&p, name).enumerable {
                    continue;
                }
                push(name, &mut out);
            }
            cur = Self::obj_key(&p).and_then(|k| self.proto_links.get(&k).cloned());
        }
        out
    }

    fn dyn_array_set(&mut self, arr: &Value, idx: &Value, val: Value) -> Result<(), DynFlow> {
        // Batch PAE (G7): writes to a symbol receiver are ignored.
        if symbol_desc(arr).is_some() {
            return Ok(());
        }
        // Batch LB: computed symbol keys use synthesized names.
        if let Some(k) = symbol_key(idx) {
            return self.dyn_array_set(arr, &Value::Str(k), val);
        }
        // Batch NT: typed-array stores coerce via ToUint8 and
        // ignore out-of-range writes (never auto-extend);
        // "length" writes are ignored; other keys fall through.
        if Self::is_uint8(arr) || Self::buffer_bytes(arr).is_some() {
            if let Some(i) = anagama_interp::array_index_of(idx) {
                if let Value::Arr(a) = arr {
                    let mut b = a.borrow_mut();
                    if i < b.elems.len() {
                        b.elems[i] = Value::Num(to_uint8(&val) as f64);
                    }
                }
                return Ok(());
            }
            if matches!(idx, Value::Str(s) if s == "length") {
                return Ok(());
            }
            // Batch NT: negative/fractional numeric keys are
            // ignored on byte-tagged arrays (not named props).
            let numeric_noncanonical = match idx {
                Value::Num(_) => true,
                Value::Str(s) => s.trim().parse::<f64>().is_ok(),
                _ => false,
            };
            if numeric_noncanonical {
                return Ok(());
            }
        }
        // Batch GL: string-index assignment on functions sets
        // props (copyProps idiom in safe-buffer).
        if let Value::Fn(cl) = arr {
            if let Value::Str(name) = idx {
                let name = name.clone();
                if name == "prototype" {
                    *cl.proto.borrow_mut() = Some(val);
                } else {
                    let mut props = cl.props.borrow_mut();
                    match props.iter_mut().find(|(n, _)| n == &name) {
                        Some(slot) => slot.1 = val,
                        None => props.push((name, val)),
                    }
                }
                return Ok(());
            }
            return Err("D0 index-set on function with non-string key".into());
        }
        // Batch GB: string-index assignment on objects is a
        // field set (mime-types map building).
        if let Value::Obj { .. } = arr {
            let name = match idx {
                Value::Str(name) => name.clone(),
                Value::Num(n) => num_to_string_radix(*n, 10),
                _ => return Err("D0 index-set on object with non-string key".into()),
            };
            return self.dyn_field_set(arr, &name, val);
        }
        let Value::Arr(a) = arr else {
            return Err("D0 index-set on non-array".into());
        };
        if let Value::Str(name) = idx {
            if name == "length" {
                let n = as_num(&val)?;
                if n < 0.0 || n != n.trunc() || n > 4_294_967_295.0 {
                    return Err(self.throw_class_str("RangeError: Invalid array length"));
                }
                // Batch PAF: length-extension writes holes.
                a.borrow_mut().elems.resize(n as usize, Value::Hole);
                return Ok(());
            }
            // Batch PAH9: canonical index strings (for-in keys,
            // "0") are element writes, mirroring the read fix;
            // non-index names stay props. Falls through to the
            // shared element path below.
            if anagama_interp::array_index_of(idx).is_none() {
                a.borrow_mut().set_prop(name, val);
                return Ok(());
            }
        }
        // Batch NB: only canonical array indices (integer,
        // 0 <= n < 2^32-1) are element writes; other numeric
        // keys (-1, 1.5, 2^32-1) are ordinary properties.
        // (`-1.0 as usize` would saturate to 0 and silently
        // overwrite element 0 — the lodash.concat bug.)
        let i = match idx {
            Value::Num(n) if *n >= 0.0 && *n == n.trunc() && *n < 4_294_967_295.0 => *n as usize,
            Value::Num(n) => {
                a.borrow_mut().set_prop(&num_to_string_radix(*n, 10), val);
                return Ok(());
            }
            _ => {
                // Batch PAG: ToPropertyKey via string-hint
                // ToPrimitive (custom toString keys work);
                // canonical index keys are element writes.
                let name = self.to_string_vm(idx)?;
                match anagama_interp::array_index_of(&Value::Str(name.clone())) {
                    Some(ci) => ci,
                    None => {
                        a.borrow_mut().set_prop(&name, val);
                        return Ok(());
                    }
                }
            }
        };
        // D0 sweep-v3: array element descriptors honor writable.
        if !self.prop_attrs_of(arr, &i.to_string()).writable {
            return Ok(());
        }
        let mut b = a.borrow_mut();
        // Batch GL: JS arrays auto-extend on index assignment
        // (lookup-table building idiom); huge indices Err.
        if i > 1_000_000 {
            return Err(DynFlow::Error(format!("D0 array index {i} out of bounds")));
        }
        if i >= b.elems.len() {
            // Batch PAF: sparse extension writes holes.
            b.elems.resize(i + 1, Value::Hole);
        }
        b.elems[i] = val;
        Ok(())
    }
    /// [[Set]] accessor lookup (Batch IB): walks own field then
    /// the prototype chain; returns the setter value (Fn, or
    /// Void for get-only) when an accessor owns the property.
    fn find_accessor_setter(&self, obj: &Value, name: &str) -> Option<Value> {
        let mut cur = obj.clone();
        for _ in 0..16 {
            let Value::Obj {
                shape: cshape,
                fields: cfields,
            } = &cur
            else {
                return None;
            };
            let cnames = self.shape_names(cshape.get());
            match cnames.iter().position(|n| n == name) {
                Some(i) => {
                    let fv = cfields.borrow().get(i).cloned().unwrap_or(Value::Void);
                    return accessor_parts(&fv).map(|(_, s)| s);
                }
                None => {
                    let k = Self::obj_key(&cur)?;
                    cur = self.proto_links.get(&k).cloned()?;
                }
            }
        }
        None
    }

    /// D0 sweep-v3: recorded attributes for (obj, name); absent means
    /// the ordinary all-true data property default.
    fn prop_attrs_of(&self, obj: &Value, name: &str) -> PropAttrs {
        Self::obj_key(obj)
            .and_then(|k| self.prop_attrs.get(&(k, name.to_string())).copied())
            .unwrap_or(PropAttrs::DATA)
    }

    fn set_prop_attrs(&mut self, obj: &Value, name: &str, attrs: PropAttrs) {
        let Some(k) = Self::obj_key(obj) else { return };
        let key = (k, name.to_string());
        if attrs == PropAttrs::DATA {
            self.prop_attrs.remove(&key);
        } else {
            self.prop_attrs.insert(key, attrs);
        }
    }

    fn remove_prop_attrs(&mut self, obj: &Value, name: &str) {
        if let Some(k) = Self::obj_key(obj) {
            self.prop_attrs.remove(&(k, name.to_string()));
        }
    }

    /// Own property value (no proto walk) for descriptor/define logic.
    fn own_prop_value(&mut self, target: &Value, k: &str) -> Option<Value> {
        match target {
            Value::Fn(cl) => {
                if k == "prototype" {
                    let clc = cl.clone();
                    Some(self.ensure_proto(&clc))
                } else if k == "length" {
                    let n = self
                        .tmpl_by_idx(cl.func)
                        .map(|t| t.params.len().saturating_sub(t.this_offset))
                        .unwrap_or(0);
                    Some(Value::Num(n as f64))
                } else if k == "name" {
                    let n = self
                        .tmpl_by_idx(cl.func)
                        .map(|t| t.name.clone())
                        .unwrap_or_default();
                    Some(Value::Str(n))
                } else {
                    cl.props
                        .borrow()
                        .iter()
                        .rev()
                        .find(|(n, _)| n == k)
                        .map(|(_, v)| v.clone())
                }
            }
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                names
                    .iter()
                    .position(|n| n == k)
                    .and_then(|i| fields.borrow().get(i).cloned())
            }
            Value::Arr(a) => {
                if let Some(i) = anagama_interp::array_index_of(&Value::Str(k.to_string())) {
                    match a.borrow().elems.get(i) {
                        Some(Value::Hole) | None => None,
                        Some(v) => Some(v.clone()),
                    }
                } else {
                    a.borrow().prop(k)
                }
            }
            _ => None,
        }
    }

    /// Fill a descriptor object with either a data or accessor
    /// descriptor (D0 sweep-v3).
    fn fill_own_desc(&mut self, desc: &Value, value: Value, attrs: PropAttrs, accessor: bool) {
        if accessor {
            let (g, s) = accessor_parts(&value).unwrap_or((Value::Void, Value::Void));
            let _ = self.dyn_field_set(desc, "get", g);
            let _ = self.dyn_field_set(desc, "set", s);
        } else {
            let _ = self.dyn_field_set(desc, "value", value);
            let _ = self.dyn_field_set(desc, "writable", Value::Bool(attrs.writable));
        }
        let _ = self.dyn_field_set(desc, "enumerable", Value::Bool(attrs.enumerable));
        let _ = self.dyn_field_set(desc, "configurable", Value::Bool(attrs.configurable));
    }

    /// [[DefineOwnProperty]] subset (D0 sweep-v3): data and accessor
    /// descriptors on plain objects, function props and array
    /// elements/named props, honoring writable/enumerable/
    /// configurable and the non-configurable redefinition rules.
    /// `throw` selects Object.defineProperty (TypeError) versus
    /// Reflect.defineProperty (false).
    fn define_own_property(
        &mut self,
        target: &Value,
        k: &str,
        desc: &Value,
        throw: bool,
    ) -> Result<bool, DynFlow> {
        if !matches!(target, Value::Obj { .. } | Value::Arr(_) | Value::Fn(_)) {
            if throw {
                return Err(
                    self.throw_class_str("TypeError: Object.defineProperty called on non-object")
                );
            }
            return Ok(false);
        }
        let names = match desc {
            Value::Obj { shape, .. } => self.shape_names(shape.get()),
            _ => Vec::new(),
        };
        let has = |n: &str| names.iter().any(|x| x == n);
        let has_get = has("get");
        let has_set = has("set");
        let is_accessor = has_get || has_set;
        let has_value = has("value");
        let has_writable = has("writable");
        let has_enumerable = has("enumerable");
        let has_configurable = has("configurable");
        let flag = |vm: &mut Self, n: &str| truthy(&vm.field_get_value(desc, n));

        let old = self.own_prop_value(target, k);
        let exists = old.is_some();
        let old = old.unwrap_or(Value::Void);
        let old_is_accessor = accessor_parts(&old).is_some();
        let cur = if exists {
            self.prop_attrs_of(target, k)
        } else {
            PropAttrs {
                writable: false,
                enumerable: false,
                configurable: false,
            }
        };
        let reject = |vm: &mut Self| -> Result<bool, DynFlow> {
            if throw {
                Err(vm.throw_class_str("TypeError: Cannot redefine property"))
            } else {
                Ok(false)
            }
        };
        if exists && !cur.configurable {
            if (has_configurable && flag(self, "configurable"))
                || (has_enumerable && flag(self, "enumerable") != cur.enumerable)
                || (is_accessor != old_is_accessor)
            {
                return reject(self);
            }
            if is_accessor && old_is_accessor {
                let (og, os) = accessor_parts(&old).unwrap_or((Value::Void, Value::Void));
                if has_get && !dyn_eq(&self.field_get_value(desc, "get"), &og) {
                    return reject(self);
                }
                if has_set && !dyn_eq(&self.field_get_value(desc, "set"), &os) {
                    return reject(self);
                }
            }
            if !is_accessor && !old_is_accessor && !cur.writable {
                if has_writable && flag(self, "writable") {
                    return reject(self);
                }
                if has_value && !dyn_eq(&self.field_get_value(desc, "value"), &old) {
                    return reject(self);
                }
            }
        }
        let mut attrs = cur;
        if is_accessor {
            // Accessor descriptors carry no writable flag; keep the
            // internal marker true so the setter path still runs.
            attrs.writable = true;
        } else if exists && old_is_accessor {
            // Accessor -> data conversion: [[Writable]] defaults to
            // false when the descriptor omits it (spec 10.1.6.2).
            attrs.writable = has_writable && flag(self, "writable");
        } else if has_writable {
            attrs.writable = flag(self, "writable");
        }
        if has_enumerable {
            attrs.enumerable = flag(self, "enumerable");
        }
        if has_configurable {
            attrs.configurable = flag(self, "configurable");
        }
        let new_val = if is_accessor {
            let (og, os) = if old_is_accessor {
                accessor_parts(&old).unwrap_or((Value::Void, Value::Void))
            } else {
                (Value::Void, Value::Void)
            };
            let g = if has_get {
                self.field_get_value(desc, "get")
            } else {
                og
            };
            let s = if has_set {
                self.field_get_value(desc, "set")
            } else {
                os
            };
            let mut av = anagama_interp::ArrVal::new(vec![g, s]);
            av.set_prop("__anagama_accessor", Value::Bool(true));
            Some(Value::Arr(Rc::new(RefCell::new(av))))
        } else if has_value {
            Some(self.field_get_value(desc, "value"))
        } else if !exists {
            Some(Value::Void)
        } else {
            None
        };
        if let Some(val) = new_val {
            // Bypass the writable check while performing the allowed
            // redefinition, then install the resulting attributes.
            self.remove_prop_attrs(target, k);
            if exists && old_is_accessor {
                // An accessor slot must be removed first: the normal
                // setter path would otherwise re-enter the old get/set
                // pair instead of replacing it.
                if let (Value::Arr(a), Some(i)) = (
                    target,
                    anagama_interp::array_index_of(&Value::Str(k.to_string())),
                ) {
                    if i < a.borrow().elems.len() {
                        a.borrow_mut().elems[i] = Value::Hole;
                    }
                } else {
                    let _ = self.dyn_delete_field(target, k);
                }
            }
            if matches!(target, Value::Arr(_))
                && anagama_interp::array_index_of(&Value::Str(k.to_string())).is_some()
            {
                self.dyn_array_set(target, &Value::Str(k.to_string()), val)?;
            } else {
                self.dyn_field_set(target, k, val)?;
            }
        }
        self.set_prop_attrs(target, k, attrs);
        Ok(true)
    }

    fn dyn_field_set(&mut self, obj: &Value, name: &str, val: Value) -> Result<(), DynFlow> {
        // Batch PAE (G7): writes to a symbol receiver are ignored.
        if symbol_desc(obj).is_some() {
            return Ok(());
        }
        // D0 sweep-v3: a non-writable own descriptor ignores writes
        // (sloppy mode; strictness is not tracked, recorded).
        if !self.prop_attrs_of(obj, name).writable {
            return Ok(());
        }
        if let Value::Arr(a) = obj {
            if name == "length" && (Self::is_uint8(obj) || Self::buffer_bytes(obj).is_some()) {
                return Ok(());
            }
            if name == "length" {
                let n = as_num(&val)?;
                if n < 0.0 || n != n.trunc() || n > 4_294_967_295.0 {
                    return Err(self.throw_class_str("RangeError: Invalid array length"));
                }
                // Batch PAF: length-extension writes holes.
                a.borrow_mut().elems.resize(n as usize, Value::Hole);
                return Ok(());
            }
            a.borrow_mut().set_prop(name, val);
            return Ok(());
        }
        if let Value::Fn(cl) = obj {
            if name == "prototype" {
                *cl.proto.borrow_mut() = Some(val);
            } else {
                let mut props = cl.props.borrow_mut();
                match props.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = val,
                    None => props.push((name.to_string(), val)),
                }
            }
            return Ok(());
        }
        // JS [[Set]] on primitives: sloppy-mode assignment to a
        // number/boolean/string receiver is silently ignored
        // (strictness is not tracked; recorded); null/undefined
        // throw catchable TypeErrors.
        match obj {
            Value::Num(_) | Value::Bool(_) | Value::Str(_) => return Ok(()),
            Value::Null | Value::Void | Value::Tdz => {
                let word = if matches!(obj, Value::Null) {
                    "null"
                } else {
                    "undefined"
                };
                return Err(DynFlow::Throw(self.make_error(
                    0xFFFF_FF91,
                    &[Value::Str(format!(
                        "Cannot set properties of {word} (setting '{name}')"
                    ))],
                )));
            }
            _ => {}
        }
        let Value::Obj { shape, fields } = obj else {
            return Err("D0 field set on non-object".into());
        };
        // Batch HY/IB: accessor [[Set]] via shared lookup.
        // (Bytecode field-set arms intercept earlier for
        // handler-aware throws; this path serves internal sets.)
        if let Some(setter) = self.find_accessor_setter(obj, name) {
            if matches!(setter, Value::Fn(_)) {
                self.call_accessor(&setter, obj, std::slice::from_ref(&val))?;
            }
            return Ok(());
        }
        let idx = {
            let mut shapes = self.shapes.borrow_mut();
            let cur = shape.get() as usize;
            let cur_names = shapes.get(cur).cloned().unwrap_or_default();
            match cur_names.iter().position(|n| n == name) {
                Some(i) => i,
                None => {
                    let mut names = cur_names.clone();
                    names.push(name.to_string());
                    let id = match shapes.iter().position(|s| *s == names) {
                        Some(i) => i as u32,
                        None => {
                            shapes.push(names);
                            (shapes.len() - 1) as u32
                        }
                    };
                    shape.set(id);
                    shapes[id as usize].len() - 1
                }
            }
        };
        let mut b = fields.borrow_mut();
        while b.len() <= idx {
            b.push(Value::Void);
        }
        b[idx] = val;
        Ok(())
    }

    fn shape_names(&self, shape: u32) -> Vec<String> {
        self.shapes
            .borrow()
            .get(shape as usize)
            .cloned()
            .unwrap_or_default()
    }

    /// Template lookup including runtime-compiled extras (Batch FO).
    fn tmpl_by_idx(&self, idx: u32) -> Option<DynFn> {
        if let Some(f) = self.module.functions.get(idx as usize) {
            return Some(f.clone());
        }
        let base = self.module.functions.len() as u32;
        self.extra_fns.get((idx - base) as usize).cloned()
    }

    fn empty_obj(&mut self) -> Value {
        let idx = {
            let mut shapes = self.shapes.borrow_mut();
            match shapes.iter().position(|s| s.is_empty()) {
                Some(i) => i,
                None => {
                    shapes.push(Vec::new());
                    shapes.len() - 1
                }
            }
        };
        Value::Obj {
            shape: Rc::new(Cell::new(idx as u32)),
            fields: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// The closure's prototype object, created on first access.
    fn ensure_proto(&mut self, cl: &Rc<anagama_interp::ClosureVal>) -> Value {
        if let Some(v) = cl.proto.borrow().as_ref() {
            return v.clone();
        }
        let v = self.empty_obj();
        *cl.proto.borrow_mut() = Some(v.clone());
        // Batch HZ: F.prototype.constructor === F from creation.
        let _ = self.dyn_field_set(&v, "constructor", Value::Fn(cl.clone()));
        // Chain to the shared Object.prototype anchor (Batch FP).
        // Batch PAD (S5): Error subtype prototypes chain to
        // Error.prototype (whose own proto is the anchor), so
        // `new TypeError() instanceof Error` holds.
        if self.object_proto.is_none() {
            let q = self.empty_obj();
            self.object_proto = Some(q);
        }
        let anchor = if (0xFFFF_FF91..=0xFFFF_FF95).contains(&cl.func) {
            let ecl = match self.error_ctor(0) {
                Value::Fn(ecl) => ecl,
                _ => unreachable!("error_ctor returns sentinel Fn"),
            };
            self.ensure_proto(&ecl)
        } else {
            self.object_proto.clone().unwrap()
        };
        if let Some(key) = Self::obj_key(&v) {
            self.proto_links.insert(key, anchor);
        }
        v
    }

    /// The null-prototype marker object (created on demand).
    fn null_proto(&mut self) -> Value {
        if let Some(v) = &self.null_proto {
            return v.clone();
        }
        let v = self.empty_obj();
        self.null_proto = Some(v.clone());
        v
    }

    /// True when obj's proto chain reaches the null marker.
    fn chain_reaches_null_proto(&self, obj: &Value) -> bool {
        let Some(marker) = self.null_proto.as_ref() else {
            return false;
        };
        let Some(mk) = Self::obj_key(marker) else {
            return false;
        };
        let mut cur = obj.clone();
        for _ in 0..16 {
            let Some(k) = Self::obj_key(&cur) else {
                return false;
            };
            let Some(p) = self.proto_links.get(&k) else {
                return false;
            };
            if Self::obj_key(p) == Some(mk) {
                return true;
            }
            cur = p.clone();
        }
        false
    }

    /// Own-field presence on an Obj (Batch IY2 guard helper).
    /// Validate/normalize JS RegExp flags: only d g i m s u v y,
    /// no duplicates, and u/v are mutually exclusive (ECMA-262
    /// 22.2.3.2); result is the canonical sorted order used by
    /// `RegExp.prototype.flags`.
    fn normalize_regex_flags(flags: &str) -> Result<String, String> {
        const ORDER: &str = "dgimsuvy";
        let mut seen = String::new();
        for c in flags.chars() {
            let dup = seen.contains(c);
            let uv = (c == 'u' && seen.contains('v')) || (c == 'v' && seen.contains('u'));
            if !ORDER.contains(c) || dup || uv {
                return Err(format!(
                    "SyntaxError: Invalid flags supplied to RegExp constructor '{flags}'"
                ));
            }
            seen.push(c);
        }
        Ok(ORDER.chars().filter(|c| seen.contains(*c)).collect())
    }

    /// Compile a JS regex (subset) via the regex crate (Batch FT).
    fn compile_js_regex(pattern: &str, flags: &str) -> Result<regex::Regex, String> {
        let flags = Self::normalize_regex_flags(flags)?;
        let mut pat = String::new();
        if flags.contains('i') {
            pat.push_str("(?i)");
        }
        if flags.contains('m') {
            pat.push_str("(?m)");
        }
        if flags.contains('s') {
            pat.push_str("(?s)");
        }
        if pattern == r"\B(?=(\d{3})+(?!\d))" {
            // Batch GO shim: lookahead unsupported by regex crate;
            // String.replace intercepts this exact pattern (see
            // StrCall replace arm). Dummy never-matching regex.
            return regex::Regex::new("a^").map_err(|e| e.to_string());
        }
        pat.push_str(pattern);
        // JS \\uD800-\\uDFFF escapes (UTF-16 code units) have no
        // Rust-regex scalar equivalent; degrade to U+FFFD
        // (documented subset — lone surrogates are unrepresentable
        // in our Rust-string values anyway).
        {
            let bytes: Vec<char> = pat.chars().collect();
            let mut out = String::new();
            let mut i = 0;
            while i < bytes.len() {
                if i + 5 < bytes.len()
                    && bytes[i] == '\\'
                    && bytes[i + 1] == 'u'
                    && bytes[i + 2].is_ascii_hexdigit()
                    && bytes[i + 3].is_ascii_hexdigit()
                    && bytes[i + 4].is_ascii_hexdigit()
                    && bytes[i + 5].is_ascii_hexdigit()
                {
                    let hex: String = bytes[i + 2..i + 6].iter().collect();
                    let v = u32::from_str_radix(&hex, 16).unwrap_or(0);
                    if (0xD800..=0xDFFF).contains(&v) {
                        out.push_str("\\u{FFFD}");
                        i += 6;
                        continue;
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            pat = out;
        }
        // Batch HK: JS character classes treat `[` as a literal
        // and a leading `]` as a literal; the regex crate opens a
        // nested set on `[` and rejects the empty class. Escape
        // unescaped `[` inside classes and a leading `]`.
        {
            let chars: Vec<char> = pat.chars().collect();
            let mut fixed = String::new();
            let mut in_class = false;
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                if c == '\\' {
                    fixed.push(c);
                    if i + 1 < chars.len() {
                        fixed.push(chars[i + 1]);
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if !in_class && c == '[' {
                    in_class = true;
                    fixed.push(c);
                    i += 1;
                    // Optional negation, then a leading `]` is a
                    // literal member in JS.
                    if i < chars.len() && chars[i] == '^' {
                        fixed.push('^');
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == ']' {
                        fixed.push_str("\\]");
                        i += 1;
                    }
                    continue;
                }
                if in_class && c == '[' {
                    fixed.push_str("\\[");
                    i += 1;
                    continue;
                }
                if in_class && c == ']' {
                    in_class = false;
                }
                fixed.push(c);
                i += 1;
            }
            pat = fixed;
        }
        regex::Regex::new(&pat).map_err(|e| format!("SyntaxError: invalid regex: {e}"))
    }

    /// Box a regex as an Arr tagged __anagama_regex (Batch FT).
    /// Memoized RegExp ctor sentinel (Batch NR): LoadBuiltin
    /// must return the same Rc so ensure_proto identity (and
    /// instanceof) is stable across loads.
    /// Memoized ArrayBuffer ctor sentinel (Batch NT):
    /// LoadBuiltin must return the same Rc so ensure_proto
    /// identity (instanceof) is stable across loads.
    fn arraybuffer_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF0A) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF0A);
        self.closure_cache0.insert(0xFFFF_FF0A, v.clone());
        v
    }

    fn regexp_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF87) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF87);
        self.closure_cache0.insert(0xFFFF_FF87, v.clone());
        v
    }

    fn regexp_proto(&mut self) -> Value {
        // Batch NR: cached RegExp.prototype (instanceof anchor),
        // mirroring map_proto.
        if let Some(v) = self.closure_cache0.get(&(0xFFFF_FF87 ^ 0x1111_1111)) {
            return v.clone();
        }
        let ctor = match self.closure_cache0.get(&0xFFFF_FF87) {
            Some(v) => v.clone(),
            None => {
                let v = Self::sentinel_fn(0xFFFF_FF87);
                self.closure_cache0.insert(0xFFFF_FF87, v.clone());
                v
            }
        };
        let m = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        let _ = self.dyn_field_set(&m, "constructor", ctor);
        self.closure_cache0
            .insert(0xFFFF_FF87 ^ 0x1111_1111, m.clone());
        m
    }

    fn make_regex_value(&mut self, pattern: &str, flags: &str) -> Value {
        // Callers validate first; normalize so `.flags` is canonical
        // even for literals written as /a/ygi.
        let flags = Self::normalize_regex_flags(flags).unwrap_or_else(|_| flags.to_string());
        let mut av = anagama_interp::ArrVal::new(vec![
            Value::Str(pattern.to_string()),
            Value::Str(flags.to_string()),
        ]);
        av.set_prop("__anagama_regex", Value::Bool(true));
        av.set_prop("lastIndex", Value::Num(0.0));
        let v = Value::Arr(Rc::new(RefCell::new(av)));
        // Batch NR: link RegExp.prototype so instanceof works
        // for literals, ctor results, and clones alike.
        let proto = self.regexp_proto();
        if let Some(k) = Self::obj_key(&v) {
            self.proto_links.insert(k, proto);
        }
        v
    }

    /// Extract (pattern, flags) if `v` is a boxed regex.
    /// RegExp constructor (pattern, flags) resolution (Batch KQ):
    /// a RegExp source copies its pattern (and flags unless
    /// overridden) instead of display-coercing the tagged Arr.
    fn regexp_ctor_parts(argv: &[Value]) -> (String, String) {
        if let Some(first) = argv.first()
            && let Some((pat, src_flags)) = Self::regex_of(first)
        {
            // JS: an explicit undefined flags argument copies the
            // source RegExp's flags; any other value is ToString'd.
            let flags = match argv.get(1) {
                None | Some(Value::Void) => src_flags,
                Some(v) => v.to_display(),
            };
            return (pat, flags);
        }
        let pattern = match argv.first() {
            Some(Value::Str(s)) => s.clone(),
            Some(other) => other.to_display(),
            None => String::new(),
        };
        let flags = argv.get(1).map(|v| v.to_display()).unwrap_or_default();
        (pattern, flags)
    }

    fn regex_of(v: &Value) -> Option<(String, String)> {
        let Value::Arr(a) = v else { return None };
        let b = a.borrow();
        if !matches!(b.prop("__anagama_regex"), Some(Value::Bool(true))) {
            return None;
        }
        let pat = match b.elems.first() {
            Some(Value::Str(s)) => s.clone(),
            _ => return None,
        };
        let flags = match b.elems.get(1) {
            Some(Value::Str(s)) => s.clone(),
            _ => String::new(),
        };
        Some((pat, flags))
    }

    /// Collect captures for String.replace, honoring JS matching
    /// state: sticky anchors every attempt at the cursor, global
    /// keeps scanning, plain does one match at 0. Returns the
    /// captures and the post-match lastIndex.
    fn regex_collect_caps<'r>(
        re: &'r regex::Regex,
        subject: &'r str,
        flags: &str,
        start_at: usize,
    ) -> (Vec<regex::Captures<'r>>, usize) {
        let sticky = flags.contains('y');
        let global = flags.contains('g');
        let mut out: Vec<regex::Captures<'r>> = Vec::new();
        let mut pos = start_at.min(subject.len());
        loop {
            if pos > subject.len() {
                break;
            }
            match re.captures_at(subject, pos) {
                Some(c) => {
                    let m = c.get(0).unwrap();
                    if sticky && m.start() != pos {
                        return (out, 0);
                    }
                    let (s, e) = (m.start(), m.end());
                    out.push(c);
                    pos = e;
                    if !global {
                        return (out, pos);
                    }
                    if s == e {
                        match subject[pos..].chars().next() {
                            Some(ch) => pos += ch.len_utf8(),
                            None => break,
                        }
                    }
                }
                None => return (out, 0),
            }
        }
        (out, pos)
    }

    /// exec/test/match core (Batch FT): subject coerced via
    /// display for scalars; global exec/match returns all full
    /// matches for String.match, first-match captures for exec.
    fn regex_exec_value(
        pattern: &str,
        flags: &str,
        subject: &str,
        global: bool,
        start_at: usize,
        exec_mode: bool,
    ) -> Result<(Value, usize), String> {
        let re = Self::compile_js_regex(pattern, flags)?;
        // lastIndex only participates for global/sticky regexes;
        // a plain /a/ starts at 0 no matter what lastIndex holds.
        let anchored = flags.contains('g') || flags.contains('y');
        let start_at = if anchored { start_at } else { 0 };
        if global && !exec_mode {
            let mut all: Vec<Value> = Vec::new();
            if flags.contains('y') {
                // Sticky: matches must start exactly at the cursor.
                let mut pos = start_at.min(subject.len());
                while pos <= subject.len() {
                    match re.captures_at(subject, pos) {
                        Some(c) => {
                            let m = c.get(0).unwrap();
                            if m.start() != pos {
                                break;
                            }
                            all.push(Value::Str(m.as_str().to_string()));
                            pos = m.end();
                            if m.start() == m.end() {
                                match subject[pos..].chars().next() {
                                    Some(ch) => pos += ch.len_utf8(),
                                    None => break,
                                }
                            }
                        }
                        None => break,
                    }
                }
            } else {
                all = re
                    .find_iter(subject)
                    .map(|m| Value::Str(m.as_str().to_string()))
                    .collect();
            }
            if all.is_empty() {
                return Ok((Value::Null, 0));
            }
            return Ok((
                Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(all)))),
                0,
            ));
        }
        let start_at = if start_at <= subject.len() && subject.is_char_boundary(start_at) {
            start_at
        } else if start_at <= subject.len() {
            let mut s = start_at;
            while s < subject.len() && !subject.is_char_boundary(s) {
                s += 1;
            }
            s
        } else {
            subject.len()
        };
        match re.captures_at(subject, start_at) {
            None => Ok((Value::Null, 0)),
            Some(caps) => {
                let start = caps.get(0).map(|m| m.start()).unwrap_or(0);
                // Sticky is an anchored match: a hit later in the
                // subject means failure at this lastIndex.
                if flags.contains('y') && start != start_at {
                    return Ok((Value::Null, 0));
                }
                let mut elems: Vec<Value> = Vec::new();
                for i in 0..caps.len() {
                    match caps.get(i) {
                        Some(m) => elems.push(Value::Str(m.as_str().to_string())),
                        None => elems.push(Value::Void),
                    }
                }
                let end = caps.get(0).map(|m| m.end()).unwrap_or(start);
                let mut av = anagama_interp::ArrVal::new(elems);
                av.set_prop("index", Value::Num(start as f64));
                av.set_prop("input", Value::Str(subject.to_string()));
                let next = if anchored { end } else { start_at };
                Ok((Value::Arr(Rc::new(RefCell::new(av))), next))
            }
        }
    }

    /// Dispatch a sentinel builtin call, with VM-aware cases
    /// (url.parse needs the shape table; Batch FY).
    /// Sentinel dispatch with resolve/reject capture handling
    /// (Batch GQ): FFC9/FFCA carry the promise in captures.
    /// Bound-function invocation (Batch HF): preset args follow
    /// the target; Function.prototype.call/apply sentinels need
    /// the thisArg preserved in dispatch position.
    fn bound_call(
        &mut self,
        target: &Value,
        this_arg: &Value,
        preset: &[Value],
        argv: &[Value],
    ) -> Result<Value, DynFlow> {
        if let Value::Fn(cl) = target
            && matches!(cl.func, 0xFFFF_FF70 | 0xFFFF_FF71)
        {
            let mut a2 = vec![target.clone(), this_arg.clone()];
            a2.extend(preset.iter().cloned());
            a2.extend(argv.iter().cloned());
            return if cl.func == 0xFFFF_FFDF {
                self.dispatch_sentinel(cl, &a2)
            } else {
                self.builtin_dispatch(cl.func, &a2)
            };
        }
        let mut a2: Vec<Value> = preset.to_vec();
        a2.extend(argv.iter().cloned());
        // Batch PAH8: seed the `this` slot (call_fn_value drops it, so
        // `o.f.bind(o)` ran with this = undefined).
        self.call_json_hook(target, this_arg, a2)
    }

    fn dispatch_sentinel(
        &mut self,
        cl: &anagama_interp::ClosureVal,
        argv: &[Value],
    ) -> Result<Value, DynFlow> {
        if cl.func == 0xFFFF_FFDF {
            // Batch NV: byte iterator methods share one code;
            // capture[0] names values/keys/entries. Returns an
            // Arr snapshot (iterator-object subset, recorded).
            let kind = cl
                .captures
                .borrow()
                .first()
                .map(|v| v.to_display())
                .unwrap_or_else(|| "values".to_string());
            let recv = argv.first().cloned().unwrap_or(Value::Void);
            let Some(bytes) = Self::byte_bytes(&recv) else {
                return Err(self.throw_class_str("TypeError: iterator on incompatible receiver"));
            };
            return Ok(match kind.as_str() {
                "keys" => Self::arr_value((0..bytes.len()).map(|i| Value::Num(i as f64)).collect()),
                "entries" => Self::arr_value(
                    bytes
                        .iter()
                        .enumerate()
                        .map(|(i, b)| {
                            Self::arr_value(vec![Value::Num(i as f64), Value::Num(*b as f64)])
                        })
                        .collect(),
                ),
                _ => Self::arr_value(bytes.into_iter().map(|b| Value::Num(b as f64)).collect()),
            });
        }
        if cl.func == 0xFFFF_FFC9 || cl.func == 0xFFFF_FFCA {
            let target = cl.captures.borrow().first().cloned().unwrap_or(Value::Void);
            if let Some(k) = self.promise_target_key(&target) {
                let v = argv.first().cloned().unwrap_or(Value::Void);
                if cl.func == 0xFFFF_FFC9 {
                    self.resolve_promise(k, v);
                } else {
                    self.reject_promise(k, v);
                }
            }
            return Ok(Value::Void);
        }
        if cl.func == 0xFFFF_FF08 {
            // `Function('return this')` fn (Batch HN).
            return Ok(self.global_object());
        }
        if cl.func == 0xFFFF_FE30 {
            // Batch PAH19: String.prototype method value.
            let name = cl
                .captures
                .borrow()
                .first()
                .map(|v| v.to_display())
                .unwrap_or_default();
            let recv = argv.first().cloned().unwrap_or(Value::Void);
            let Value::Str(s) = recv else {
                return Err(format!(
                    "TypeError: String.prototype.{name} called on incompatible receiver"
                )
                .into());
            };
            return Ok(str_method_value(&s, &name, &argv[1..])?);
        }
        if cl.func == 0xFFFF_FF4E {
            // Bound-function call (Batch HF): captures =
            // [target, thisArg(ignored), ...preset].
            let caps = cl.captures.borrow().clone();
            if caps.is_empty() {
                return Err(self.throw_class_str("TypeError: bind sentinel called without target"));
            }
            let target = caps[0].clone();
            let this_arg = caps.get(1).cloned().unwrap_or(Value::Void);
            let preset: Vec<Value> = caps.iter().skip(2).cloned().collect();
            return self.bound_call(&target, &this_arg, &preset, argv);
        }
        self.builtin_dispatch(cl.func, argv)
    }

    /// Batch PW: shared Object.keys(0)/values(1)/entries(2)
    /// body (extracted from the FF80-82 sentinel arm so the
    /// ByteInst::ObjectKeys exec arm delegates identically).
    fn object_keys_values_entries(&mut self, mode: u8, target: &Value) -> Result<Value, DynFlow> {
        // Object.keys/values/entries (Batch GB).
        // Batch PAE (G7): symbol receivers enumerate nothing.
        if symbol_desc(target).is_some() {
            return Ok(Self::arr_value(vec![]));
        }
        let mut keys: Vec<Value> = Vec::new();
        let mut vals: Vec<Value> = Vec::new();
        match target {
            Value::Fn(cl) => {
                for (n, v) in cl.props.borrow().iter() {
                    if !self.prop_attrs_of(target, n).enumerable {
                        continue;
                    }
                    keys.push(Value::Str(n.clone()));
                    vals.push(v.clone());
                }
            }
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                // Batch PAH27: wrapper tag fields are internal, and a
                // String wrapper's length is non-enumerable.
                let is_str_wrapper = names.len() > 1
                    && names[names.len() - 1] == "length"
                    && names[..names.len() - 1]
                        .iter()
                        .enumerate()
                        .all(|(i, n)| n == &i.to_string());
                // Batch NK: integer-like keys enumerate
                // first in ascending numeric order.
                for i in ordered_field_indices(&names) {
                    let n = &names[i];
                    // Batch LB: symbol-keyed fields are not
                    // string keys (JS Object.keys excludes them).
                    if n.starts_with("__sym_") {
                        continue;
                    }
                    if i == 0 && matches!(n.as_str(), "__anagama_number" | "__anagama_bool") {
                        continue;
                    }
                    if is_str_wrapper && *n == "length" {
                        continue;
                    }
                    // D0 sweep-v3: enumerable:false is hidden from
                    // Object.keys/values/entries.
                    if !self.prop_attrs_of(target, n).enumerable {
                        continue;
                    }
                    keys.push(Value::Str(n.clone()));
                    vals.push(fields.borrow().get(i).cloned().unwrap_or(Value::Void));
                }
            }
            Value::Arr(a) => {
                let b = a.borrow();
                // Batch PAF: holes are not own keys.
                for (i, v) in b.elems.iter().enumerate() {
                    if matches!(v, Value::Hole) {
                        continue;
                    }
                    if !self.prop_attrs_of(target, &i.to_string()).enumerable {
                        continue;
                    }
                    keys.push(Value::Str(i.to_string()));
                    vals.push(v.clone());
                }
                for (n, v) in &b.props {
                    if n.starts_with("__sym_") {
                        continue;
                    }
                    if !self.prop_attrs_of(target, n).enumerable {
                        continue;
                    }
                    keys.push(Value::Str(n.clone()));
                    vals.push(v.clone());
                }
            }
            Value::Str(s) => {
                for (i, _) in s.chars().enumerate() {
                    keys.push(Value::Str(i.to_string()));
                    vals.push(Value::Str(s.chars().nth(i).unwrap().to_string()));
                }
            }
            Value::Num(_) | Value::Bool(_) => {
                // JS: primitives box to empty own-property sets.
            }
            _ => {
                return Err(self.throw_class_str(
                    "TypeError: Object.keys/values/entries called on non-object",
                ));
            }
        }
        let out = match mode {
            0 => keys,
            1 => vals,
            _ => keys
                .iter()
                .cloned()
                .zip(vals.iter().cloned())
                .map(|(k, v)| {
                    Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(vec![
                        k, v,
                    ]))))
                })
                .collect(),
        };
        Ok(Value::Arr(Rc::new(RefCell::new(
            anagama_interp::ArrVal::new(out),
        ))))
    }

    fn builtin_dispatch(&mut self, code: u32, argv: &[Value]) -> Result<Value, DynFlow> {
        match code {
            0xFFFF_FFC3 => {
                // Object.prototype.toString with shape access
                // (Batch HZ String-wrapper detection), plus Batch PX
                // @@toStringTag override: a string tag (own or
                // inherited, getter-invoking) replaces the builtin
                // tag — except on intrinsic holders whose proto tag
                // is non-writable (Map/Set/Weak*/Promise/typed
                // arrays/Symbol wrappers), where assignment fails in
                // JS so the builtin tag stands.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let (builtin, suppress): (&str, bool) = match &recv {
                    Value::Obj { shape, fields } => {
                        let names = self.shape_names(shape.get());
                        // Core fields exclude __sym_* tag fields so a
                        // tag-bearing wrapper still detects (PX).
                        let core: Vec<usize> = (0..names.len())
                            .filter(|&i| !names[i].starts_with("__sym_"))
                            .collect();
                        let cn = core.len();
                        let core_is = |k: usize, want: &str| cn > k && names[core[k]] == want;
                        let is_bool_wrapper = cn == 1 && core_is(0, "__anagama_bool");
                        let is_weakmap_wrapper = cn == 1 && core_is(0, "__anagama_weakmap_id");
                        let is_weakref_wrapper = cn == 1 && core_is(0, "__anagama_weakref_id");
                        let is_fr_wrapper = cn == 1 && core_is(0, "__anagama_fr_id");
                        let is_weakset_wrapper = cn == 1 && core_is(0, "__anagama_weakset_id");
                        let is_map_wrapper = cn == 1 && core_is(0, "__anagama_map_id");
                        let is_set_wrapper = cn == 1 && core_is(0, "__anagama_set_id");
                        let is_date_wrapper = cn == 1 && core_is(0, "__anagama_time");
                        let is_num_wrapper = cn == 1 && core_is(0, "__anagama_number");
                        let is_promise_wrapper = names.iter().any(|n| n == "__promise_id");
                        let is_str_wrapper = cn >= 1
                            && core_is(cn - 1, "length")
                            && (0..cn - 1).all(|j| names[core[j]] == j.to_string())
                            && matches!(
                                fields.borrow().get(core[cn - 1]),
                                Some(Value::Num(v)) if *v == (cn - 1) as f64
                            );
                        let suppress = is_promise_wrapper
                            || names.iter().any(|n| {
                                matches!(
                                    n.as_str(),
                                    "__anagama_map_id"
                                        | "__anagama_set_id"
                                        | "__anagama_weakmap_id"
                                        | "__anagama_weakset_id"
                                        | "__anagama_weakref_id"
                                        | "__anagama_fr_id"
                                )
                            });
                        let tag = if is_date_wrapper {
                            "[object Date]"
                        } else if is_weakref_wrapper {
                            "[object WeakRef]"
                        } else if is_fr_wrapper {
                            "[object FinalizationRegistry]"
                        } else if is_weakmap_wrapper {
                            "[object WeakMap]"
                        } else if is_weakset_wrapper {
                            "[object WeakSet]"
                        } else if is_map_wrapper {
                            "[object Map]"
                        } else if is_set_wrapper {
                            "[object Set]"
                        } else if is_promise_wrapper {
                            "[object Promise]"
                        } else if is_bool_wrapper {
                            "[object Boolean]"
                        } else if is_num_wrapper {
                            "[object Number]"
                        } else if is_str_wrapper {
                            "[object String]"
                        } else {
                            "[object Object]"
                        };
                        (tag, suppress)
                    }
                    Value::Arr(a) => {
                        let b = a.borrow();
                        let suppress =
                            matches!(b.prop("__anagama_symbol"), Some(Value::Bool(true)))
                                || matches!(b.prop("__anagama_buffer"), Some(Value::Bool(true)))
                                || matches!(
                                    b.prop("__anagama_uint8array"),
                                    Some(Value::Bool(true))
                                )
                                || matches!(
                                    b.prop("__anagama_arraybuffer"),
                                    Some(Value::Bool(true))
                                );
                        let tag = if matches!(b.prop("__anagama_buffer"), Some(Value::Bool(true)))
                            || matches!(b.prop("__anagama_uint8array"), Some(Value::Bool(true)))
                        {
                            "[object Uint8Array]"
                        } else if matches!(b.prop("__anagama_arraybuffer"), Some(Value::Bool(true)))
                        {
                            "[object ArrayBuffer]"
                        } else if matches!(b.prop("__anagama_regex"), Some(Value::Bool(true))) {
                            "[object RegExp]"
                        } else if matches!(b.prop("__anagama_symbol"), Some(Value::Bool(true))) {
                            "[object Symbol]"
                        } else if b.prop("callee").is_some() {
                            "[object Arguments]"
                        } else {
                            "[object Array]"
                        };
                        (tag, suppress)
                    }
                    Value::Fn(_) => ("[object Function]", false),
                    Value::Str(_) => ("[object String]", false),
                    Value::Num(_) => ("[object Number]", false),
                    Value::Bool(_) => ("[object Boolean]", false),
                    Value::Null => ("[object Null]", false),
                    _ => ("[object Undefined]", false),
                };
                let tag = if suppress {
                    builtin.to_string()
                } else {
                    match self.tostring_tag_get(&recv)? {
                        Some(s) => format!("[object {s}]"),
                        None => builtin.to_string(),
                    }
                };
                return Ok(Value::Str(tag));
            }
            0xFFFF_FF4E => {
                // f.bind(thisArg, ...preset) via CallValueThis
                // (Batch HF): argv = [target, thisArg, ...preset];
                // returns a bound-function sentinel capturing all.
                return Ok(Self::fn_with_captures(0xFFFF_FF4E, argv.to_vec()));
            }
            0xFFFF_FF86 | 0xFFFF_FF49..=0xFFFF_FF4C => {
                // Array splice/slice/shift/unshift/reverse
                // (Batch HF); argv = [recv, ...args].
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                // Batch PAH21 (sweep A8): [].slice.call("abc") -
                // slice on array-likes (strings) slices by chars.
                if code == 0xFFFF_FF49
                    && let Value::Str(s) = &recv
                {
                    let elems: Vec<Value> = s.chars().map(|c| Value::Str(c.to_string())).collect();
                    let av = Rc::new(RefCell::new(anagama_interp::ArrVal::new(elems)));
                    return Ok(arr_method_value(&av, "slice", &argv[1..])?);
                }
                let Value::Arr(a) = &recv else {
                    return Err(self.throw_class_str("TypeError: array method on non-array"));
                };
                let a = a.clone();
                let method = match code {
                    0xFFFF_FF86 => "splice",
                    0xFFFF_FF49 => "slice",
                    0xFFFF_FF4A => "shift",
                    0xFFFF_FF4B => "unshift",
                    _ => "reverse",
                };
                let rest: Vec<Value> = argv.iter().skip(1).cloned().collect();
                return Ok(arr_method_value(&a, method, &rest)?);
            }
            0xFFFF_FE36 => {
                // String.raw(template, ...subs): join raw segments with
                // substitutions; escapes stay unprocessed.
                let template = argv.first().cloned().unwrap_or(Value::Void);
                let raw = self.field_get_value(&template, "raw");
                if matches!(raw, Value::Void) {
                    return Err(
                        self.throw_class_str("TypeError: String.raw requires a template object")
                    );
                }
                let segs: Vec<Value> = match &raw {
                    Value::Arr(a) => a.borrow().elems.clone(),
                    Value::Str(s) => s.chars().map(|c| Value::Str(c.to_string())).collect(),
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: String.raw raw is not array-like")
                        );
                    }
                };
                let mut out = String::new();
                for (i, seg) in segs.iter().enumerate() {
                    out.push_str(&self.to_string_vm(seg)?);
                    if i + 1 < segs.len()
                        && let Some(sub) = argv.get(i + 1)
                    {
                        out.push_str(&self.to_string_vm(sub)?);
                    }
                }
                return Ok(Value::Str(out));
            }
            0xFFFF_FF0E => {
                // String.fromCodePoint(...cps) (Batch IE).
                let mut out = String::new();
                for a in argv {
                    let n = to_number_js(a);
                    let cp = if n.is_nan() { 0.0 } else { n.trunc() };
                    if cp < 0.0 || cp > 0x10FFFF as f64 {
                        return Err(self.throw_class_str("RangeError: Invalid code point"));
                    }
                    match char::from_u32(cp as u32) {
                        Some(c) => out.push(c),
                        None => return Err(self.throw_class_str("RangeError: Invalid code point")),
                    }
                }
                return Ok(Value::Str(out));
            }
            0xFFFF_FF0F => {
                // Object.prototype.propertyIsEnumerable (Batch IR):
                // recv-prefixed; length/name/prototype excluded on
                // fns, length excluded on arrays/strings.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let name = match argv.get(1) {
                    Some(Value::Str(s)) => s.clone(),
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: property name must be a string")
                        );
                    }
                };
                let has = match &recv {
                    Value::Obj { shape, .. } => {
                        self.shape_names(shape.get()).iter().any(|n| n == &name)
                    }
                    Value::Fn(cl) => {
                        name != "length"
                            && name != "name"
                            && name != "prototype"
                            && cl.props.borrow().iter().any(|(n, _)| n == &name)
                    }
                    Value::Arr(a) => {
                        let b = a.borrow();
                        b.prop(&name).is_some()
                            || name
                                .parse::<usize>()
                                .map(|i| i < b.elems.len())
                                .unwrap_or(false)
                    }
                    Value::Str(s) => name
                        .parse::<usize>()
                        .map(|i| i < s.chars().count())
                        .unwrap_or(false),
                    _ => false,
                };
                return Ok(Value::Bool(has));
            }
            0xFFFF_FFFF => {
                // Object(x) plain call (Batch IY).
                return Ok(self.object_call(argv));
            }
            0xFFFF_FF0A => {
                return Err(
                    self.throw_class_str("TypeError: Constructor ArrayBuffer requires 'new'")
                );
            }
            0xFFFF_FFA9 => {
                // Batch NT: catchable TypeError (unwinds at
                // generic call sites since Batch NR).
                return Err(DynFlow::Throw(self.make_error(
                    0xFFFF_FF91,
                    &[Value::Str(
                        "Constructor Uint8Array requires 'new'".to_string(),
                    )],
                )));
            }
            0xFFFF_FF9E => {
                // Symbol.for(key) (Batch LH): global registry
                // singleton per stringified key.
                let key_val = match argv.first() {
                    Some(Value::Fn(cl)) if cl.func == 0xFFFF_FF10 => argv.get(1),
                    other => other,
                };
                let Some(kv) = key_val else {
                    return Ok(Value::Void);
                };
                if symbol_desc(kv).is_some() {
                    return Err(self
                        .throw_class_str("TypeError: Cannot convert a Symbol value to a string"));
                }
                let key = kv.to_display();
                if let Some(v) = self.symbol_registry.get(&key) {
                    return Ok(v.clone());
                }
                let sym = make_symbol_value(&key);
                self.symbol_registry.insert(key, sym.clone());
                return Ok(sym);
            }
            0xFFFF_FF9F => {
                // Symbol.keyFor(sym) (Batch LH): registry key or
                // undefined for non-registry/non-symbol inputs.
                let arg = match argv.first() {
                    Some(Value::Fn(cl)) if cl.func == 0xFFFF_FF10 => argv.get(1),
                    other => other,
                };
                let Some(av) = arg else {
                    return Ok(Value::Void);
                };
                for (k, v) in self.symbol_registry.iter() {
                    if dyn_eq(v, av) {
                        return Ok(Value::Str(k.clone()));
                    }
                }
                return Ok(Value::Void);
            }
            0xFFFF_FF5C => {
                return Ok(Value::Num(Self::math_random()));
            }
            0xFFFF_FF5D => {
                // fs.statSync(path) (Batch MJ).
                let path = argv.first().map(|v| v.to_display()).unwrap_or_default();
                return self.fs_stat_value(&path);
            }
            0xFFFF_FF5E => {
                // fs.stat(path, cb) (Batch MJ): callback queued
                // as a microtask job; error arg is a message string
                // (Error-object subset, recorded).
                let path = argv.first().map(|v| v.to_display()).unwrap_or_default();
                let cb = argv.get(1).cloned().unwrap_or(Value::Void);
                let (err_v, stat_v) = match self.fs_stat_value(&path) {
                    Ok(v) => (Value::Null, v),
                    Err(DynFlow::Error(msg)) => (Value::Str(msg), Value::Void),
                    Err(e) => return Err(e),
                };
                self.microtasks
                    .push_back(Job::Call(cb, vec![err_v, stat_v]));
                return Ok(Value::Void);
            }
            0xFFFF_FF1F => {
                // Stats.isFile() (Batch MJ).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                return Ok(Value::Bool(matches!(
                    self.field_get_value(&recv, "__anagama_stat_isfile"),
                    Value::Bool(true)
                )));
            }
            0xFFFF_FF5F => {
                // Stats.isDirectory() (Batch MJ).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                return Ok(Value::Bool(matches!(
                    self.field_get_value(&recv, "__anagama_stat_isdir"),
                    Value::Bool(true)
                )));
            }
            0xFFFF_FFA3 => {
                #[cfg(unix)]
                {
                    unsafe extern "C" {
                        fn getuid() -> u32;
                    }
                    return Ok(Value::Num(unsafe { getuid() } as f64));
                }
                #[allow(unreachable_code)]
                return Ok(Value::Num(0.0));
            }
            0xFFFF_FFA4 => {
                #[cfg(unix)]
                {
                    unsafe extern "C" {
                        fn getgid() -> u32;
                    }
                    return Ok(Value::Num(unsafe { getgid() } as f64));
                }
                #[allow(unreachable_code)]
                return Ok(Value::Num(0.0));
            }
            0xFFFF_FF1D => {
                // Symbol.prototype.toString (Batch LE).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                return Ok(match symbol_desc(&recv) {
                    Some(desc) => Value::Str(format!("Symbol({desc})")),
                    None => {
                        return Err(self.throw_class_str(
                            "TypeError: Symbol.prototype.toString called on non-Symbol",
                        ));
                    }
                });
            }
            0xFFFF_FF1E => {
                // Symbol.prototype.valueOf (Batch LE).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                if symbol_desc(&recv).is_none() {
                    return Err(self.throw_class_str(
                        "TypeError: Symbol.prototype.valueOf called on non-Symbol",
                    ));
                }
                return Ok(recv);
            }
            0xFFFF_FF10 => {
                // Symbol(desc) (Batch IY): unique tagged Arr
                // (typeof/toString identity subset; Symbol.for
                // and well-known symbols are not modeled).
                if matches!(argv.first(), None | Some(Value::Void)) {
                    return Ok(make_symbol_value_opt(None));
                }
                let desc = match argv.first() {
                    Some(v) => v.to_display(),
                    None => String::new(),
                };
                return Ok(make_symbol_value(&desc));
            }
            0xFFFF_FF0D => {
                // Object.prototype.isPrototypeOf(other) (Batch HZ):
                // walk arg's proto chain for the receiver; the
                // Object.prototype anchors terminate every ordinary
                // chain, and plain literals implicitly chain there.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let arg = argv.get(1).cloned().unwrap_or(Value::Void);
                let mut anchor_keys: Vec<usize> = Vec::new();
                if let Some(ap) = &self.object_proto
                    && let Some(k) = Self::obj_key(ap)
                {
                    anchor_keys.push(k);
                }
                let obj_ctor = self.builtin_object();
                if let Value::Fn(cl) = &obj_ctor {
                    let p = self.ensure_proto(cl);
                    if let Some(k) = Self::obj_key(&p) {
                        anchor_keys.push(k);
                    }
                }
                let rkey = Self::obj_key(&recv);
                let recv_is_anchor = rkey.map(|k| anchor_keys.contains(&k)).unwrap_or(false);
                let mut cur = arg.clone();
                let mut any_link = false;
                for _ in 0..32 {
                    let Some(k) = Self::obj_key(&cur) else {
                        break;
                    };
                    let Some(p) = self.proto_links.get(&k).cloned() else {
                        break;
                    };
                    any_link = true;
                    let pk = Self::obj_key(&p);
                    if pk.is_some() && pk == rkey {
                        return Ok(Value::Bool(true));
                    }
                    if recv_is_anchor && pk.map(|k| anchor_keys.contains(&k)).unwrap_or(false) {
                        return Ok(Value::Bool(true));
                    }
                    cur = p;
                }
                let implicit = recv_is_anchor
                    && !any_link
                    && matches!(arg, Value::Obj { .. })
                    && !self.chain_reaches_null_proto(&arg);
                return Ok(Value::Bool(implicit));
            }
            0xFFFF_FF0C => {
                // Accessor field tagger (Batch HY): [get, set] ->
                // Arr tagged __anagama_accessor.
                let mut av = anagama_interp::ArrVal::new(argv.to_vec());
                av.set_prop("__anagama_accessor", Value::Bool(true));
                return Ok(Value::Arr(Rc::new(RefCell::new(av))));
            }
            0xFFFF_FF11 => {
                // Array(...) plain call (Batch HQ): single
                // numeric arg -> length array, else the args.
                // Batch NH: invalid lengths are RangeErrors
                // (never a saturating cast); >1e6 subset cap.
                if argv.len() == 1
                    && let Value::Num(n) = &argv[0]
                {
                    if !(*n >= 0.0 && *n == n.trunc() && *n <= 4_294_967_295.0) {
                        return Err(self.throw_class_str("RangeError: Invalid array length"));
                    }
                    if *n > 1_000_000.0 {
                        return Err(self.throw_class_str(
                            "RangeError: Invalid array length (subset cap 1000000)",
                        ));
                    }
                    // Batch PAF: Array(n) is holey.
                    return Ok(Self::arr_value(vec![Value::Hole; *n as usize]));
                }
                return Ok(Self::arr_value(argv.to_vec()));
            }
            0xFFFF_FF04 => {
                // Reflect.ownKeys(target) (Batch HK subset):
                // Obj shape names; Fn length/name + own props;
                // Arr indices + length; Str indices + length.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let elems: Vec<Value> = match &target {
                    Value::Obj { shape, .. } => self
                        .shape_names(shape.get())
                        .iter()
                        .map(|n| Value::Str(n.clone()))
                        .collect(),
                    Value::Fn(cl) => {
                        let mut out: Vec<Value> = vec![
                            Value::Str("length".to_string()),
                            Value::Str("name".to_string()),
                            Value::Str("prototype".to_string()),
                        ];
                        for (n, _) in cl.props.borrow().iter() {
                            if !out.iter().any(|v| matches!(v, Value::Str(s) if s == n)) {
                                out.push(Value::Str(n.clone()));
                            }
                        }
                        out
                    }
                    Value::Arr(a) => {
                        let b = a.borrow();
                        // Batch PAF: holes are not own properties.
                        let mut out: Vec<Value> = b
                            .elems
                            .iter()
                            .enumerate()
                            .filter(|(_, v)| !matches!(v, Value::Hole))
                            .map(|(i, _)| Value::Str(i.to_string()))
                            .collect();
                        out.push(Value::Str("length".to_string()));
                        out
                    }
                    Value::Str(s) => {
                        let mut out: Vec<Value> = (0..s.chars().count())
                            .map(|i| Value::Str(i.to_string()))
                            .collect();
                        out.push(Value::Str("length".to_string()));
                        out
                    }
                    _ => Vec::new(),
                };
                return Ok(Self::arr_value(elems));
            }
            0xFFFF_FF05 => {
                // Reflect.getOwnPropertyDescriptor(t, k) (D0
                // sweep-v3): accessors report {get, set, enumerable,
                // configurable}; data properties report recorded
                // attributes; arrays report element/named props.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let Value::Str(k) = &key else {
                    return Err(self.throw_class_str("TypeError: property key must be a string"));
                };
                let desc = self.empty_obj();
                let mut found = false;
                if let Some(v) = self.own_prop_value(&target, k) {
                    let mut attrs = self.prop_attrs_of(&target, k);
                    match &target {
                        // length/name on fns are non-enumerable;
                        // prototype is non-enumerable/non-configurable.
                        Value::Fn(_) if k == "prototype" => {
                            attrs = PropAttrs {
                                writable: true,
                                enumerable: false,
                                configurable: false,
                            }
                        }
                        Value::Fn(_) if k == "length" || k == "name" => {
                            attrs = PropAttrs {
                                writable: false,
                                enumerable: false,
                                configurable: true,
                            }
                        }
                        _ => {}
                    }
                    let accessor = accessor_parts(&v).is_some();
                    self.fill_own_desc(&desc, v, attrs, accessor);
                    found = true;
                }
                return Ok(if found { desc } else { Value::Void });
            }
            0xFFFF_FF06 => {
                // Reflect.defineProperty(t, k, desc) (D0 sweep-v3):
                // shared [[DefineOwnProperty]] subset; returns Bool
                // instead of throwing on failure.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let Value::Str(k) = &key else {
                    return Err(self.throw_class_str("TypeError: property key must be a string"));
                };
                let desc = argv.get(2).cloned().unwrap_or(Value::Void);
                let ok = self.define_own_property(&target, k, &desc, false)?;
                return Ok(Value::Bool(ok));
            }
            0xFFFF_FF4F => {
                // Date() plain call: current-date string (UTC
                // rendering subset, recorded).
                return Ok(Value::Str(Self::date_string(Self::now_ms())));
            }
            0xFFFF_FF3E => {
                return Ok(Value::Num(Self::now_ms()));
            }
            0xFFFF_FF3F => {
                // Date.parse subset: numeric strings trunc-parse,
                // anything else NaN (ISO parsing not modeled).
                let arg0 = match argv.first() {
                    Some(Value::Fn(cl)) if cl.func == 0xFFFF_FF4F => argv.get(1),
                    other => other,
                };
                let n = match arg0 {
                    Some(Value::Str(s)) => Self::parse_date_string(s),
                    Some(v) => to_number_js(v),
                    None => f64::NAN,
                };
                return Ok(Value::Num(n));
            }
            0xFFFF_FF0B => {
                // Date.UTC(y, m, d?, ...) in UTC (Batch JJ).
                let argv: &[Value] = match argv.first() {
                    Some(Value::Fn(cl)) if cl.func == 0xFFFF_FF4F => &argv[1..],
                    _ => argv,
                };
                let g = |i: usize, def: f64| argv.get(i).map(to_number_js).unwrap_or(def);
                let y = g(0, f64::NAN);
                // Batch D0: the month defaults to January so
                // Date.UTC(2020) is valid (Node 1577836800000).
                let mo = g(1, 0.0);
                if y.is_nan()
                    || mo.is_nan()
                    || argv
                        .iter()
                        .skip(2)
                        .take(5)
                        .any(|v| to_number_js(v).is_nan())
                {
                    return Ok(Value::Num(f64::NAN));
                }
                // Batch NH: 0..=99 years map to 1900+; month
                // overflow carries into the year.
                let y0 = y.trunc() as i64;
                let y0 = if (0..=99).contains(&y0) {
                    y0 + 1900
                } else {
                    y0
                };
                let mo0 = mo.trunc() as i64;
                let ms = Self::days_from_civil(
                    y0 + mo0.div_euclid(12),
                    mo0.rem_euclid(12) + 1,
                    g(2, 1.0).trunc() as i64,
                ) as f64
                    * 86_400_000.0
                    + g(3, 0.0) * 3_600_000.0
                    + g(4, 0.0) * 60_000.0
                    + g(5, 0.0) * 1000.0
                    + g(6, 0.0);
                return Ok(Value::Num(ms));
            }
            0xFFFF_FF7C..=0xFFFF_FF7F | 0xFFFF_FF8D..=0xFFFF_FF8F => {
                // Local setters (Batch KV): compute in local
                // timeline (host TZif offset), convert back.
                // DST gap/overlap resolution is approximate
                // (two-pass offset guess; recorded subset).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(ms0) = self.date_time_of(&recv) else {
                    return Err(self.throw_class_str("TypeError: Date method called on non-Date"));
                };
                let arg = |i: usize| -> Option<f64> { argv.get(i + 1).map(to_number_js) };
                let trunc_or_nan = |v: Option<f64>| -> f64 {
                    match v {
                        Some(n) if n.is_nan() => f64::NAN,
                        Some(n) => n.trunc(),
                        None => f64::NAN,
                    }
                };
                let base_local = ms0 + Self::local_offset_ms(ms0) as f64;
                let (y0, mo0, d0, _, h0, mi0, s0, milli0) =
                    Self::date_parts(base_local).unwrap_or((1970, 0, 1, 0, 0, 0, 0, 0));
                let tod = |h: i64, mi: i64, s: i64, ms: i64| -> f64 {
                    (h * 3600 + mi * 60 + s) as f64 * 1000.0 + ms as f64
                };
                let local_new: f64 = match code {
                    0xFFFF_FF7C..=0xFFFF_FF7E => {
                        let (mut yy, mut mm, mut dd) = (y0, mo0 as i64, d0 as i64);
                        if code == 0xFFFF_FF7C {
                            yy = trunc_or_nan(arg(0)) as i64;
                            if argv.len() > 2 {
                                mm = trunc_or_nan(arg(1)) as i64;
                            }
                            if argv.len() > 3 {
                                dd = trunc_or_nan(arg(2)) as i64;
                            }
                        } else if code == 0xFFFF_FF7D {
                            mm = trunc_or_nan(arg(0)) as i64;
                            if argv.len() > 2 {
                                dd = trunc_or_nan(arg(1)) as i64;
                            }
                        } else {
                            dd = trunc_or_nan(arg(0)) as i64;
                        }
                        let total_months = yy * 12 + mm;
                        let ny = total_months.div_euclid(12);
                        let nm = total_months.rem_euclid(12) + 1;
                        let days = Self::days_from_civil(ny, nm, 1) + (dd - 1);
                        days as f64 * 86_400_000.0
                            + tod(h0 as i64, mi0 as i64, s0 as i64, milli0 as i64)
                    }
                    _ => {
                        if Self::date_parts(ms0).is_none() {
                            return Ok(Value::Num(f64::NAN));
                        }
                        let days = Self::days_from_civil(y0, mo0 as i64 + 1, d0 as i64);
                        let day_ms = days as f64 * 86_400_000.0;
                        let (mut h, mut mi, mut s, mut milli) =
                            (h0 as i64, mi0 as i64, s0 as i64, milli0 as i64);
                        match code {
                            0xFFFF_FF7F => {
                                h = trunc_or_nan(arg(0)) as i64;
                                if argv.len() > 2 {
                                    mi = trunc_or_nan(arg(1)) as i64;
                                }
                                if argv.len() > 3 {
                                    s = trunc_or_nan(arg(2)) as i64;
                                }
                                if argv.len() > 4 {
                                    milli = trunc_or_nan(arg(3)) as i64;
                                }
                            }
                            0xFFFF_FF8D => {
                                mi = trunc_or_nan(arg(0)) as i64;
                                if argv.len() > 2 {
                                    s = trunc_or_nan(arg(1)) as i64;
                                }
                                if argv.len() > 3 {
                                    milli = trunc_or_nan(arg(2)) as i64;
                                }
                            }
                            0xFFFF_FF8E => {
                                s = trunc_or_nan(arg(0)) as i64;
                                if argv.len() > 2 {
                                    milli = trunc_or_nan(arg(1)) as i64;
                                }
                            }
                            _ => {
                                milli = trunc_or_nan(arg(0)) as i64;
                            }
                        }
                        day_ms + tod(h, mi, s, milli)
                    }
                };
                // Batch D0: resolve the wall-clock result with the
                // compatible disambiguation (earlier instant on
                // overlap, pre-transition offset in a gap).
                let utc = Self::local_ms_to_utc(local_new);
                let _ = self.dyn_field_set(&recv, "__anagama_time", Value::Num(utc));
                return Ok(Value::Num(utc));
            }
            0xFFFF_FF69..=0xFFFF_FF6F | 0xFFFF_FF72 => {
                // Date setters (Batch JP): recv-prefixed; mutate
                // __anagama_time, return new ms. UTC arithmetic with
                // overflow normalization (local names alias UTC).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(ms0) = self.date_time_of(&recv) else {
                    return Err(self.throw_class_str("TypeError: Date method called on non-Date"));
                };
                let arg = |i: usize| -> Option<f64> { argv.get(i + 1).map(to_number_js) };
                let trunc_or_nan = |v: Option<f64>| -> f64 {
                    match v {
                        Some(n) if n.is_nan() => f64::NAN,
                        Some(n) => n.trunc(),
                        None => f64::NAN,
                    }
                };
                let (y0, mo0, d0, _, h0, mi0, s0, milli0) =
                    Self::date_parts(ms0).unwrap_or((1970, 0, 1, 0, 0, 0, 0, 0));
                let tod = |h: i64, mi: i64, s: i64, ms: i64| -> f64 {
                    (h * 3600 + mi * 60 + s) as f64 * 1000.0 + ms as f64
                };
                let new_ms: f64 = match code {
                    0xFFFF_FF69 => trunc_or_nan(arg(0)),
                    0xFFFF_FF6A..=0xFFFF_FF6C => {
                        let (mut yy, mut mm, mut dd) = (y0, mo0 as i64, d0 as i64);
                        if code == 0xFFFF_FF6A {
                            yy = trunc_or_nan(arg(0)) as i64;
                            if argv.len() > 2 {
                                mm = trunc_or_nan(arg(1)) as i64;
                            }
                            if argv.len() > 3 {
                                dd = trunc_or_nan(arg(2)) as i64;
                            }
                        } else if code == 0xFFFF_FF6B {
                            mm = trunc_or_nan(arg(0)) as i64;
                            if argv.len() > 2 {
                                dd = trunc_or_nan(arg(1)) as i64;
                            }
                        } else {
                            dd = trunc_or_nan(arg(0)) as i64;
                        }
                        let total_months = yy * 12 + mm;
                        let ny = total_months.div_euclid(12);
                        let nm = total_months.rem_euclid(12) + 1;
                        let days = Self::days_from_civil(ny, nm, 1) + (dd - 1);
                        days as f64 * 86_400_000.0
                            + tod(h0 as i64, mi0 as i64, s0 as i64, milli0 as i64)
                    }
                    _ => {
                        // Batch JP: time setters on an Invalid Date
                        // stay NaN (date setters above may revive).
                        if Self::date_parts(ms0).is_none() {
                            return Ok(Value::Num(f64::NAN));
                        }
                        let days = Self::days_from_civil(y0, mo0 as i64 + 1, d0 as i64);
                        let day_ms = days as f64 * 86_400_000.0;
                        let (mut h, mut mi, mut s, mut milli) =
                            (h0 as i64, mi0 as i64, s0 as i64, milli0 as i64);
                        match code {
                            0xFFFF_FF6D => {
                                h = trunc_or_nan(arg(0)) as i64;
                                if argv.len() > 2 {
                                    mi = trunc_or_nan(arg(1)) as i64;
                                }
                                if argv.len() > 3 {
                                    s = trunc_or_nan(arg(2)) as i64;
                                }
                                if argv.len() > 4 {
                                    milli = trunc_or_nan(arg(3)) as i64;
                                }
                            }
                            0xFFFF_FF6E => {
                                mi = trunc_or_nan(arg(0)) as i64;
                                if argv.len() > 2 {
                                    s = trunc_or_nan(arg(1)) as i64;
                                }
                                if argv.len() > 3 {
                                    milli = trunc_or_nan(arg(2)) as i64;
                                }
                            }
                            0xFFFF_FF6F => {
                                s = trunc_or_nan(arg(0)) as i64;
                                if argv.len() > 2 {
                                    milli = trunc_or_nan(arg(1)) as i64;
                                }
                            }
                            _ => {
                                milli = trunc_or_nan(arg(0)) as i64;
                            }
                        }
                        day_ms + tod(h, mi, s, milli)
                    }
                };
                let _ = self.dyn_field_set(&recv, "__anagama_time", Value::Num(new_ms));
                return Ok(Value::Num(new_ms));
            }
            0xFFFF_FF73..=0xFFFF_FF7B => {
                // Local getters (Batch KS): shift by host offset.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(ms) = self.date_time_of(&recv) else {
                    return Err(self.throw_class_str("TypeError: Date method called on non-Date"));
                };
                if code == 0xFFFF_FF73 {
                    return Ok(Value::Num(-(Self::local_offset_ms(ms) as f64) / 60_000.0));
                }
                let parts = Self::date_parts(ms + Self::local_offset_ms(ms) as f64);
                return Ok(match parts {
                    None => Value::Num(f64::NAN),
                    Some((y, mo, d, wd, h, mi, s, milli)) => Value::Num(match code {
                        0xFFFF_FF74 => y as f64,
                        0xFFFF_FF75 => mo as f64,
                        0xFFFF_FF76 => d as f64,
                        0xFFFF_FF77 => wd as f64,
                        0xFFFF_FF78 => h as f64,
                        0xFFFF_FF79 => mi as f64,
                        0xFFFF_FF7A => s as f64,
                        _ => milli as f64,
                    }),
                });
            }
            0xFFFF_FF31..=0xFFFF_FF3D => {
                // Date.prototype methods (Batch JJ): recv-prefixed,
                // UTC getters (local-time getters recorded subset).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(ms) = self.date_time_of(&recv) else {
                    return Err(self.throw_class_str("TypeError: Date method called on non-Date"));
                };
                if code == 0xFFFF_FF31 || code == 0xFFFF_FF32 {
                    return Ok(Value::Num(ms));
                }
                if code == 0xFFFF_FF3C {
                    return Ok(Value::Str(Self::date_string(ms)));
                }
                let parts = Self::date_parts(ms);
                if code == 0xFFFF_FF33 {
                    return Ok(match parts {
                        Some(_) => Value::Str(Self::date_iso(ms)),
                        None => return Err(self.throw_class_str("RangeError: Invalid time value")),
                    });
                }
                if code == 0xFFFF_FF3D {
                    return Ok(match parts {
                        Some(_) => Value::Str(Self::date_iso(ms)),
                        None => Value::Null,
                    });
                }
                return Ok(match parts {
                    None => Value::Num(f64::NAN),
                    Some((y, mo, d, wd, h, mi, s, milli)) => Value::Num(match code {
                        0xFFFF_FF34 => y as f64,
                        0xFFFF_FF35 => mo as f64,
                        0xFFFF_FF36 => d as f64,
                        0xFFFF_FF37 => wd as f64,
                        0xFFFF_FF38 => h as f64,
                        0xFFFF_FF39 => mi as f64,
                        0xFFFF_FF3A => s as f64,
                        _ => milli as f64,
                    }),
                });
            }
            0xFFFF_FE48..=0xFFFF_FE4A => {
                // Date.prototype.toDateString/toTimeString/
                // toUTCString (Batch D0-missing).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(ms) = self.date_time_of(&recv) else {
                    return Err(self.throw_class_str("TypeError: Date method called on non-Date"));
                };
                return Ok(Value::Str(match code {
                    0xFFFF_FE48 => Self::date_to_date_string(ms),
                    0xFFFF_FE49 => Self::date_to_time_string(ms),
                    _ => Self::date_to_utc_string(ms),
                }));
            }
            0xFFFF_FFEB | 0xFFFF_FFEC => {
                let name = if code == 0xFFFF_FFEB { "Map" } else { "Set" };
                return Err(format!(
                    "TypeError: {name} constructor cannot be invoked without 'new'"
                )
                .into());
            }
            // Batch OS: WeakRef.deref / FinalizationRegistry
            // register+unregister (recv-prefixed).
            0xFFFF_FE11 | 0xFFFF_FE13 | 0xFFFF_FE14 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                if code == 0xFFFF_FE11 {
                    let Some(id) = self.coll_key(&recv, "__anagama_weakref_id") else {
                        return Err(self.throw_class_str(
                            "TypeError: WeakRef.prototype.deref called on incompatible receiver",
                        ));
                    };
                    let Some(st) = self.weakrefs.get(&id) else {
                        return Err(self.throw_class_str(
                            "TypeError: WeakRef.prototype.deref called on incompatible receiver",
                        ));
                    };
                    return Ok(self.weakref_deref(st));
                }
                if code == 0xFFFF_FE13 {
                    let Some(id) = self.coll_key(&recv, "__anagama_fr_id") else {
                        return Err(self.throw_class_str("TypeError: FinalizationRegistry.prototype.register called on incompatible receiver"));
                    };
                    let target = argv.get(1).cloned().unwrap_or(Value::Void);
                    let held = argv.get(2).cloned().unwrap_or(Value::Void);
                    // Batch OS (Node-verified): an omitted token
                    // gets a FRESH internal object — unregistering
                    // by the target identity then finds nothing.
                    let token = match argv.get(3) {
                        Some(v) if !matches!(v, Value::Void) => v.clone(),
                        _ => self.empty_obj(),
                    };
                    let Some(tkey) = Self::weak_key_of(&target) else {
                        return Err(self.throw_class_str(
                            "TypeError: FinalizationRegistry target must be an object",
                        ));
                    };
                    if Self::weak_key_of(&token).is_none() {
                        return Err(self.throw_class_str(
                            "TypeError: FinalizationRegistry token must be an object",
                        ));
                    }
                    if let Some(st) = self.fr_states.get_mut(&id) {
                        st.regs.push(FrReg {
                            target: tkey,
                            held,
                            token,
                        });
                    }
                    return Ok(Value::Void);
                }
                // 0xFFFF_FE14 unregister
                let Some(id) = self.coll_key(&recv, "__anagama_fr_id") else {
                    return Err(self.throw_class_str("TypeError: FinalizationRegistry.prototype.unregister called on incompatible receiver"));
                };
                let token = argv.get(1).cloned().unwrap_or(Value::Void);
                if matches!(token, Value::Void) {
                    return Err(
                        self.throw_class_str("TypeError: Invalid unregisterToken ('undefined')")
                    );
                }
                let mut found = false;
                if let Some(st) = self.fr_states.get_mut(&id) {
                    let before = st.regs.len();
                    st.regs.retain(|r| !dyn_eq(&r.token, &token));
                    found = st.regs.len() != before;
                }
                return Ok(Value::Bool(found));
            }
            0xFFFF_FFFD | 0xFFFF_FFFE | 0xFFFF_FE10 | 0xFFFF_FE12 => {
                let name = match code {
                    0xFFFF_FFFD => "WeakMap",
                    0xFFFF_FFFE => "WeakSet",
                    0xFFFF_FE10 => "WeakRef",
                    _ => "FinalizationRegistry",
                };
                return Err(
                    self.throw_class_str(&format!("TypeError: {name} constructor requires 'new'"))
                );
            }
            0xFFFF_FF2A..=0xFFFF_FF2F => {
                self.weak_ops_since_prune += 1;
                // WeakMap/WeakSet methods (Batch LK): recv-prefixed.
                // get/set are WeakMap-only codes; add is WeakSet-only;
                // has/delete dispatch by holder kind via hidden id.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let is_obj_key = matches!(
                    key,
                    Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
                );
                if code == 0xFFFF_FF2A || code == 0xFFFF_FF2B {
                    let Some(id) = self.coll_key(&recv, "__anagama_weakmap_id") else {
                        let nm = if code == 0xFFFF_FF2A { "get" } else { "set" };
                        return Err(format!(
                            "TypeError: WeakMap.prototype.{nm} called on incompatible receiver"
                        )
                        .into());
                    };
                    if code == 0xFFFF_FF2A {
                        if !is_obj_key {
                            return Ok(Value::Void);
                        }
                        self.prune_weakmap(id);
                        let found = self
                            .weakmap_states
                            .get(&id)
                            .and_then(|es| {
                                es.iter()
                                    .find(|e| Self::weak_key_matches(&e.key, &key))
                                    .map(|e| e.value.clone())
                            })
                            .unwrap_or(Value::Void);
                        return Ok(found);
                    }
                    if !is_obj_key || self.is_registered_symbol(&key) {
                        return Err(
                            self.throw_class_str("TypeError: Invalid value used as weak map key")
                        );
                    }
                    let val = argv.get(2).cloned().unwrap_or(Value::Void);
                    self.weakmap_insert(id, &key, val);
                    return Ok(recv);
                }
                if code == 0xFFFF_FF2E {
                    let Some(id) = self.coll_key(&recv, "__anagama_weakset_id") else {
                        return Err(self.throw_class_str(
                            "TypeError: WeakSet.prototype.add called on incompatible receiver",
                        ));
                    };
                    if !is_obj_key || self.is_registered_symbol(&key) {
                        return Err(
                            self.throw_class_str("TypeError: Invalid value used in weak set")
                        );
                    }
                    self.weakset_insert(id, &key);
                    return Ok(recv);
                }
                // Shared has (FF2C) / delete (FF2D).
                if let Some(id) = self.coll_key(&recv, "__anagama_weakmap_id") {
                    if !is_obj_key {
                        return Ok(Value::Bool(false));
                    }
                    self.prune_weakmap(id);
                    if code == 0xFFFF_FF2C {
                        let has = self
                            .weakmap_states
                            .get(&id)
                            .map(|es| es.iter().any(|e| Self::weak_key_matches(&e.key, &key)))
                            .unwrap_or(false);
                        return Ok(Value::Bool(has));
                    }
                    let mut removed = false;
                    if let Some(es) = self.weakmap_states.get_mut(&id)
                        && let Some(pos) =
                            es.iter().position(|e| Self::weak_key_matches(&e.key, &key))
                    {
                        es.remove(pos);
                        removed = true;
                    }
                    return Ok(Value::Bool(removed));
                }
                if let Some(id) = self.coll_key(&recv, "__anagama_weakset_id") {
                    if !is_obj_key {
                        return Ok(Value::Bool(false));
                    }
                    self.prune_weakset(id);
                    if code == 0xFFFF_FF2C {
                        let has = self
                            .weakset_states
                            .get(&id)
                            .map(|st| st.iter().any(|k| Self::weak_key_matches(k, &key)))
                            .unwrap_or(false);
                        return Ok(Value::Bool(has));
                    }
                    let mut removed = false;
                    if let Some(st) = self.weakset_states.get_mut(&id)
                        && let Some(pos) = st.iter().position(|k| Self::weak_key_matches(k, &key))
                    {
                        st.remove(pos);
                        removed = true;
                    }
                    return Ok(Value::Bool(removed));
                }
                return Err(self.throw_class_str(
                    "TypeError: WeakMap/WeakSet method called on incompatible receiver",
                ));
            }
            0xFFFF_FE43 => {
                // Iterator.next() (A3): recv-prefixed; advances the
                // side-table cursor and returns {value, done}.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(key) = Self::obj_key(&recv) else {
                    return Err(
                        self.throw_class_str("TypeError: next called on incompatible receiver")
                    );
                };
                let identity_ok = self
                    .iter_states
                    .get(&key)
                    .map(|st| dyn_eq(&st.owner, &recv))
                    .unwrap_or(false);
                if !identity_ok {
                    return Err(
                        self.throw_class_str("TypeError: next called on incompatible receiver")
                    );
                }
                let (value, done) = {
                    let st = self.iter_states.get_mut(&key).expect("identity checked");
                    if st.index < st.items.len() {
                        let v = st.items[st.index].clone();
                        st.index += 1;
                        (v, false)
                    } else {
                        (Value::Void, true)
                    }
                };
                let out = self.empty_obj();
                let _ = self.dyn_field_set(&out, "value", value);
                let _ = self.dyn_field_set(&out, "done", Value::Bool(done));
                return Ok(out);
            }
            0xFFFF_FE44 => {
                // Iterator @@iterator: returns the receiver (this).
                return Ok(argv.first().cloned().unwrap_or(Value::Void));
            }
            0xFFFF_FFED => {
                // Map.get(key); argv = [recv, key].
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(self
                        .throw_class_str("TypeError: Map.prototype.get on incompatible receiver"));
                };
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let found = self
                    .map_states
                    .get(&id)
                    .and_then(|es| {
                        es.iter()
                            .find(|(k, _)| same_value_zero(k, &key))
                            .map(|(_, v)| v.clone())
                    })
                    .unwrap_or(Value::Void);
                return Ok(found);
            }
            0xFFFF_FFEE => {
                // Map.set(key, value) -> this; argv = [recv, k, v].
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(self
                        .throw_class_str("TypeError: Map.prototype.set on incompatible receiver"));
                };
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let val = argv.get(2).cloned().unwrap_or(Value::Void);
                if let Some(entries) = self.map_states.get_mut(&id) {
                    if let Some(e) = entries.iter_mut().find(|(k, _)| same_value_zero(k, &key)) {
                        e.1 = val;
                    } else {
                        entries.push((key, val));
                    }
                }
                return Ok(recv);
            }
            0xFFFF_FFEF => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(self
                        .throw_class_str("TypeError: Map.prototype.has on incompatible receiver"));
                };
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let has = self
                    .map_states
                    .get(&id)
                    .map(|es| es.iter().any(|(k, _)| same_value_zero(k, &key)))
                    .unwrap_or(false);
                return Ok(Value::Bool(has));
            }
            0xFFFF_FFF0 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(self.throw_class_str(
                        "TypeError: Map.prototype.delete on incompatible receiver",
                    ));
                };
                let key = argv.get(1).cloned().unwrap_or(Value::Void);
                let mut removed = false;
                if let Some(entries) = self.map_states.get_mut(&id)
                    && let Some(pos) = entries.iter().position(|(k, _)| same_value_zero(k, &key))
                {
                    entries.remove(pos);
                    removed = true;
                }
                return Ok(Value::Bool(removed));
            }
            0xFFFF_FFF1 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(self.throw_class_str(
                        "TypeError: Map.prototype.clear on incompatible receiver",
                    ));
                };
                if let Some(entries) = self.map_states.get_mut(&id) {
                    entries.clear();
                }
                return Ok(Value::Void);
            }
            0xFFFF_FFF2..=0xFFFF_FFF4 => {
                // Map keys()/values()/entries() -> iterator object
                // (A3; entries are [k, v] arrays).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(
                        self.throw_class_str("TypeError: Map iterator on incompatible receiver")
                    );
                };
                let entries = self.map_states.get(&id).cloned().unwrap_or_default();
                let elems: Vec<Value> = match code {
                    0xFFFF_FFF2 => entries.into_iter().map(|(k, _)| k).collect(),
                    0xFFFF_FFF3 => entries.into_iter().map(|(_, v)| v).collect(),
                    _ => entries
                        .into_iter()
                        .map(|(k, v)| Self::arr_value(vec![k, v]))
                        .collect(),
                };
                return Ok(self.new_iter(elems));
            }
            0xFFFF_FFF5 => {
                // Map.forEach(cb[, thisArg]): cb(value, key, map) over the
                // LIVE entry list. A cursor walks the backing Vec: entries
                // deleted before being visited are skipped, entries added
                // during iteration are appended and visited. thisArg is
                // forwarded; sloppy callees box primitive this values.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_map_id") else {
                    return Err(self.throw_class_str(
                        "TypeError: Map.prototype.forEach on incompatible receiver",
                    ));
                };
                let cb = argv.get(1).cloned().unwrap_or(Value::Void);
                let this_arg = argv.get(2).cloned().unwrap_or(Value::Void);
                let mut cursor = 0usize;
                #[allow(clippy::while_let_loop)] // live cursor over the backing vec
                loop {
                    let Some((k, v)) = self
                        .map_states
                        .get(&id)
                        .and_then(|entries| entries.get(cursor))
                        .cloned()
                    else {
                        break;
                    };
                    self.call_fn_value_this(&cb, &this_arg, &[v, k.clone(), recv.clone()])?;
                    // The entry survives iff the slot still holds the same
                    // key; when it was deleted the next unvisited entry
                    // shifted into `cursor`, so do not advance.
                    let survived = self
                        .map_states
                        .get(&id)
                        .and_then(|entries| entries.get(cursor))
                        .map(|(k2, _)| same_value_zero(k2, &k))
                        .unwrap_or(false);
                    if survived {
                        cursor += 1;
                    }
                }
                return Ok(Value::Void);
            }
            0xFFFF_FFF6 => {
                // Set.add(value) -> this; argv = [recv, v].
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_set_id") else {
                    return Err(self
                        .throw_class_str("TypeError: Set.prototype.add on incompatible receiver"));
                };
                let val = argv.get(1).cloned().unwrap_or(Value::Void);
                if let Some(st) = self.set_states.get_mut(&id)
                    && !st.iter().any(|e| same_value_zero(e, &val))
                {
                    st.push(val);
                }
                return Ok(recv);
            }
            0xFFFF_FFF7 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_set_id") else {
                    return Err(self
                        .throw_class_str("TypeError: Set.prototype.has on incompatible receiver"));
                };
                let val = argv.get(1).cloned().unwrap_or(Value::Void);
                let has = self
                    .set_states
                    .get(&id)
                    .map(|st| st.iter().any(|e| same_value_zero(e, &val)))
                    .unwrap_or(false);
                return Ok(Value::Bool(has));
            }
            0xFFFF_FFF8 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_set_id") else {
                    return Err(self.throw_class_str(
                        "TypeError: Set.prototype.delete on incompatible receiver",
                    ));
                };
                let val = argv.get(1).cloned().unwrap_or(Value::Void);
                let mut removed = false;
                if let Some(st) = self.set_states.get_mut(&id)
                    && let Some(pos) = st.iter().position(|e| same_value_zero(e, &val))
                {
                    st.remove(pos);
                    removed = true;
                }
                return Ok(Value::Bool(removed));
            }
            0xFFFF_FFF9 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_set_id") else {
                    return Err(self.throw_class_str(
                        "TypeError: Set.prototype.clear on incompatible receiver",
                    ));
                };
                if let Some(st) = self.set_states.get_mut(&id) {
                    st.clear();
                }
                return Ok(Value::Void);
            }
            0xFFFF_FFFA..=0xFFFF_FFFB => {
                // Set keys()/values() -> values; entries() -> [v, v]
                // (iterator objects, A3).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_set_id") else {
                    return Err(
                        self.throw_class_str("TypeError: Set iterator on incompatible receiver")
                    );
                };
                let vals = self.set_states.get(&id).cloned().unwrap_or_default();
                let elems: Vec<Value> = if code == 0xFFFF_FFFA {
                    vals
                } else {
                    vals.into_iter()
                        .map(|v| Self::arr_value(vec![v.clone(), v]))
                        .collect()
                };
                return Ok(self.new_iter(elems));
            }
            0xFFFF_FFFC => {
                // Set.forEach(cb[, thisArg]): cb(value, value, set) over the
                // LIVE value list, with the same cursor discipline as
                // Map.forEach (deleted entries skipped, added ones visited).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(id) = self.coll_key(&recv, "__anagama_set_id") else {
                    return Err(self.throw_class_str(
                        "TypeError: Set.prototype.forEach on incompatible receiver",
                    ));
                };
                let cb = argv.get(1).cloned().unwrap_or(Value::Void);
                let this_arg = argv.get(2).cloned().unwrap_or(Value::Void);
                let mut cursor = 0usize;
                #[allow(clippy::while_let_loop)] // live cursor over the backing vec
                loop {
                    let Some(v) = self
                        .set_states
                        .get(&id)
                        .and_then(|vals| vals.get(cursor))
                        .cloned()
                    else {
                        break;
                    };
                    self.call_fn_value_this(&cb, &this_arg, &[v.clone(), v.clone(), recv.clone()])?;
                    let survived = self
                        .set_states
                        .get(&id)
                        .and_then(|vals| vals.get(cursor))
                        .map(|e| same_value_zero(e, &v))
                        .unwrap_or(false);
                    if survived {
                        cursor += 1;
                    }
                }
                return Ok(Value::Void);
            }
            0xFFFF_FE4D..=0xFFFF_FE51 => {
                // Array.prototype.fill/copyWithin/keys/values/entries
                // (Batch D0-missing). Subset: Arr receivers only;
                // keys/values/entries return the snapshot iterator
                // object (new_iter), not a live array iterator.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Value::Arr(a) = &recv else {
                    return Err(self
                        .throw_class_str("TypeError: Array method called on non-array (subset)"));
                };
                let a = a.clone();
                if code == 0xFFFF_FE4D || code == 0xFFFF_FE4E {
                    let len = a.borrow().elems.len();
                    let rel = |v: Option<&Value>, dflt: i64| -> usize {
                        let n = match v {
                            None | Some(Value::Void) => dflt,
                            Some(v) => {
                                let f = to_number_js(v);
                                if f.is_nan() {
                                    0
                                } else if f == f64::INFINITY {
                                    len as i64
                                } else if f == f64::NEG_INFINITY {
                                    0
                                } else {
                                    f.trunc() as i64
                                }
                            }
                        };
                        if n < 0 {
                            (len as i64 + n).max(0) as usize
                        } else {
                            n.min(len as i64) as usize
                        }
                    };
                    if code == 0xFFFF_FE4D {
                        let val = argv.get(1).cloned().unwrap_or(Value::Void);
                        let start = rel(argv.get(2), 0);
                        let end = rel(argv.get(3), len as i64);
                        let mut b = a.borrow_mut();
                        #[allow(clippy::needless_range_loop)] // index also drives the callback
                        for i in start..end {
                            b.elems[i] = val.clone();
                        }
                    } else {
                        let target = rel(argv.get(1), 0);
                        let start = rel(argv.get(2), 0);
                        let end = rel(argv.get(3), len as i64);
                        let count = if end > start {
                            (end - start).min(len - target)
                        } else {
                            0
                        };
                        let src: Vec<Value> = a.borrow().elems[start..start + count].to_vec();
                        let mut b = a.borrow_mut();
                        for (i, v) in src.into_iter().enumerate() {
                            b.elems[target + i] = v;
                        }
                    }
                    return Ok(recv);
                }
                // holes read as undefined in all three snapshots.
                let elems: Vec<Value> = a
                    .borrow()
                    .elems
                    .iter()
                    .map(|v| {
                        if matches!(v, Value::Hole) {
                            Value::Void
                        } else {
                            v.clone()
                        }
                    })
                    .collect();
                let items: Vec<Value> = match code {
                    0xFFFF_FE4F => (0..elems.len()).map(|i| Value::Num(i as f64)).collect(),
                    0xFFFF_FE50 => elems,
                    _ => elems
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| Self::arr_value(vec![Value::Num(i as f64), v]))
                        .collect(),
                };
                return Ok(self.new_iter(items));
            }
            0xFFFF_FFE6 => {
                // Readable.from(iterable subset: arrays)
                let elems: Vec<Value> = match argv.first() {
                    Some(Value::Arr(a)) => a.borrow().elems.clone(),
                    _ => {
                        return Err(self.throw_class_str(
                            "TypeError: Readable.from expects an array (subset)",
                        ));
                    }
                };
                let inst = self.new_stream(0xFFFF_FFE0);
                if let Some(k) = Self::obj_key(&inst)
                    && let Some(st) = self.stream_states.get_mut(&k)
                {
                    st.chunks = elems.into_iter().collect();
                    // Finite array source: ended once drained.
                    st.ended = true;
                }
                return Ok(inst);
            }
            0xFFFF_FFE7 => {
                // Readable.prototype.read([size]) subset: next chunk or null.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(k) = Self::obj_key(&recv) else {
                    return Err(self.throw_class_str("TypeError: read on non-stream"));
                };
                let chunk = self
                    .stream_states
                    .get_mut(&k)
                    .and_then(|st| st.chunks.pop_front());
                return Ok(chunk.unwrap_or(Value::Null));
            }
            0xFFFF_FFE8 => {
                // pipe(dest): flowing + pump jobs. argv = [recv, dest].
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let dest = argv.get(1).cloned().unwrap_or(Value::Void);
                let Some(k) = Self::obj_key(&recv) else {
                    return Err(self.throw_class_str("TypeError: pipe on non-stream"));
                };
                if let Some(st) = self.stream_states.get_mut(&k) {
                    st.dest = Some(dest.clone());
                    st.flowing = true;
                }
                self.microtasks.push_back(Job::StreamPump { key: k });
                return Ok(dest);
            }
            0xFFFF_FFE9 => {
                // write(chunk) on Writable/PassThrough/Transform.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(k) = Self::obj_key(&recv) else {
                    return Err(self.throw_class_str("TypeError: write on non-stream"));
                };
                if let Some(arg) = argv.get(1).cloned() {
                    if let Some(st) = self.stream_states.get_mut(&k) {
                        st.chunks.push_back(arg);
                    }
                    self.microtasks.push_back(Job::StreamPump { key: k });
                }
                return Ok(Value::Bool(true));
            }
            0xFFFF_FFEA => {
                // end([chunk]): flush + end semantics subset.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(k) = Self::obj_key(&recv) else {
                    return Err(self.throw_class_str("TypeError: end on non-stream"));
                };
                if let Some(arg) = argv.get(1).cloned()
                    && !matches!(arg, Value::Void)
                    && let Some(st) = self.stream_states.get_mut(&k)
                {
                    st.chunks.push_back(arg);
                }
                if let Some(st) = self.stream_states.get_mut(&k) {
                    st.ended = true;
                }
                self.microtasks.push_back(Job::StreamPump { key: k });
                return Ok(recv);
            }
            0xFFFF_FFC8 => {
                return Err(self.throw_class_str(
                    "TypeError: Promise constructor cannot be invoked without 'new'",
                ));
            }
            0xFFFF_FFCB => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let on_f = argv.get(1).cloned().unwrap_or(Value::Void);
                let on_r = argv.get(2).cloned().unwrap_or(Value::Void);
                return self.then_impl(&recv, on_f, on_r);
            }
            0xFFFF_FFCC => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let on_r = argv.get(1).cloned().unwrap_or(Value::Void);
                return self.then_impl(&recv, Value::Void, on_r);
            }
            0xFFFF_FFCD => {
                // finally: marker reaction (FFD9) wraps callback.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let cb = argv.get(1).cloned().unwrap_or(Value::Void);
                let marker = Self::fn_with_captures(0xFFFF_FFD9, vec![cb]);
                return self.then_impl(&recv, marker.clone(), marker);
            }
            0xFFFF_FFD0 => {
                let f = argv.first().cloned().unwrap_or(Value::Void);
                let rest: Vec<Value> = argv.iter().skip(1).cloned().collect();
                self.microtasks.push_back(Job::Call(f, rest));
                return Ok(Value::Void);
            }
            0xFFFF_FFD1 => {
                let f = argv.first().cloned().unwrap_or(Value::Void);
                let rest: Vec<Value> = argv.iter().skip(1).cloned().collect();
                self.next_ticks.push_back(Job::Call(f, rest));
                return Ok(Value::Void);
            }
            0xFFFF_FFB8 => {
                // setImmediate (Batch ND): same virtual-clock
                // timer list at delay 0; args follow the callback.
                let cb = argv.first().cloned().unwrap_or(Value::Void);
                if !matches!(cb, Value::Fn(_)) {
                    return Err(self.throw_class_str(
                        "TypeError: setImmediate callback must be a function (string form unsupported)",
                    ));
                }
                let rest: Vec<Value> = argv.iter().skip(1).cloned().collect();
                let id = self.next_timer_id;
                self.next_timer_id += 1;
                let seq = self.next_timer_seq;
                self.next_timer_seq += 1;
                self.timers.push(TimerState {
                    id,
                    due: self.timer_clock,
                    seq,
                    interval: None,
                    cb,
                    args: rest,
                    immediate: true,
                });
                let o = self.empty_obj();
                let _ = self.dyn_field_set(&o, "__anagama_timer_id", Value::Num(id as f64));
                return Ok(o);
            }
            0xFFFF_FFB4 | 0xFFFF_FFB6 => {
                // setTimeout/setInterval (Batch MP): virtual-clock
                // macrotasks; string callbacks unsupported.
                let cb = argv.first().cloned().unwrap_or(Value::Void);
                if !matches!(cb, Value::Fn(_)) {
                    return Err(self.throw_class_str(
                        "TypeError: timer callback must be a function (string form unsupported)",
                    ));
                }
                let delay = argv.get(1).map(to_number_js).unwrap_or(0.0);
                let mut delay_ms: i64 = if delay.is_nan() || delay < 0.0 {
                    0
                } else {
                    delay as i64
                };
                let interval = if code == 0xFFFF_FFB6 {
                    delay_ms = delay_ms.max(1);
                    Some(delay_ms)
                } else {
                    None
                };
                let rest: Vec<Value> = argv.iter().skip(2).cloned().collect();
                let id = self.next_timer_id;
                self.next_timer_id += 1;
                let seq = self.next_timer_seq;
                self.next_timer_seq += 1;
                self.timers.push(TimerState {
                    id,
                    due: self.timer_clock + delay_ms,
                    seq,
                    interval,
                    cb,
                    args: rest,
                    immediate: false,
                });
                let o = self.empty_obj();
                let _ = self.dyn_field_set(&o, "__anagama_timer_id", Value::Num(id as f64));
                return Ok(o);
            }
            0xFFFF_FFB5 | 0xFFFF_FFB7 | 0xFFFF_FFB9 => {
                // clearTimeout/clearInterval (Batch MP);
                // Batch ND: accepts the tagged timer object
                // or a bare numeric id.
                if let Some(v) = argv.first() {
                    let id = match v {
                        Value::Num(n) => *n,
                        other => to_number_js(&self.field_get_value(other, "__anagama_timer_id")),
                    };
                    if !id.is_nan() {
                        self.timers.retain(|t| t.id != id as u64);
                    }
                }
                return Ok(Value::Void);
            }
            0xFFFF_FFD5 => {
                let v = argv.first().cloned().unwrap_or(Value::Void);
                if self
                    .promise_key(&v)
                    .map(|k| self.promises.contains_key(&k))
                    .unwrap_or(false)
                {
                    return Ok(v);
                }
                let p = self.new_promise();
                let k = self.promise_key(&p).unwrap();
                // Batch PAH23: resolve (assimilates thenables), not a
                // direct fulfil.
                self.resolve_promise(k, v);
                return Ok(p);
            }
            0xFFFF_FFD6 => {
                let v = argv.first().cloned().unwrap_or(Value::Void);
                let p = self.new_promise();
                let k = self.promise_key(&p).unwrap();
                self.settle_promise(k, false, v);
                return Ok(p);
            }
            0xFFFF_FFD7 => {
                // Promise.all(iterable)
                let derived = self.new_promise();
                let dk = self.promise_key(&derived).unwrap();
                let elems: Vec<Value> = match argv.first() {
                    Some(Value::Arr(a)) => a.borrow().elems.clone(),
                    _ => {
                        return Err(self
                            .throw_class_str("TypeError: Promise.all expects an array (subset)"));
                    }
                };
                if elems.is_empty() {
                    self.settle_promise(
                        dk,
                        true,
                        Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(
                            Vec::new(),
                        )))),
                    );
                    return Ok(derived);
                }
                self.promise_all
                    .insert(dk, (elems.len(), vec![Value::Void; elems.len()]));
                for (i, el) in elems.iter().enumerate() {
                    match self.promise_key(el) {
                        Some(pk) if self.promises.contains_key(&pk) => {
                            let step = Self::fn_with_captures(
                                0xFFFF_FFD2,
                                vec![derived.clone(), Value::Num(i as f64)],
                            );
                            let reaction = PromiseReaction {
                                derived_key: dk,
                                on_fulfilled: step.clone(),
                                on_rejected: step,
                            };
                            let settled = {
                                let st = self.promises.get_mut(&pk);
                                match st {
                                    Some(st) if st.status == 0 => {
                                        st.reactions.push(reaction);
                                        None
                                    }
                                    Some(st) => Some((st.status == 1, st.value.clone())),
                                    None => None,
                                }
                            };
                            if let Some((fulfilled, value)) = settled {
                                self.microtasks.push_back(Job::AllStep {
                                    derived_key: dk,
                                    index: i,
                                    value,
                                    fulfilled,
                                });
                            }
                        }
                        _ => {
                            self.microtasks.push_back(Job::AllStep {
                                derived_key: dk,
                                index: i,
                                value: el.clone(),
                                fulfilled: true,
                            });
                        }
                    }
                }
                return Ok(derived);
            }
            0xFFFF_FFD8 => {
                // Promise.race(iterable)
                let derived = self.new_promise();
                let dk = self.promise_key(&derived).unwrap();
                let elems: Vec<Value> = match argv.first() {
                    Some(Value::Arr(a)) => a.borrow().elems.clone(),
                    _ => {
                        return Err(self
                            .throw_class_str("TypeError: Promise.race expects an array (subset)"));
                    }
                };
                for el in elems.iter() {
                    match self.promise_key(el) {
                        Some(pk) if self.promises.contains_key(&pk) => {
                            let step = Self::fn_with_captures(0xFFFF_FFD3, vec![derived.clone()]);
                            let reaction = PromiseReaction {
                                derived_key: dk,
                                on_fulfilled: step.clone(),
                                on_rejected: step,
                            };
                            let settled = {
                                let st = self.promises.get_mut(&pk);
                                match st {
                                    Some(st) if st.status == 0 => {
                                        st.reactions.push(reaction);
                                        None
                                    }
                                    Some(st) => Some((st.status == 1, st.value.clone())),
                                    None => None,
                                }
                            };
                            if let Some((fulfilled, value)) = settled {
                                self.microtasks.push_back(Job::RaceStep {
                                    derived_key: dk,
                                    value,
                                    fulfilled,
                                });
                            }
                        }
                        _ => {
                            self.microtasks.push_back(Job::RaceStep {
                                derived_key: dk,
                                value: el.clone(),
                                fulfilled: true,
                            });
                        }
                    }
                }
                return Ok(derived);
            }
            0xFFFF_FE52 => {
                // Promise.allSettled(iterable) subset: array input.
                let derived = self.new_promise();
                let dk = self.promise_key(&derived).unwrap();
                let elems: Vec<Value> = match argv.first() {
                    Some(Value::Arr(a)) => a.borrow().elems.clone(),
                    _ => {
                        return Err(self.throw_class_str(
                            "TypeError: Promise.allSettled expects an array (subset)",
                        ));
                    }
                };
                if elems.is_empty() {
                    self.settle_promise(dk, true, Self::arr_value(Vec::new()));
                    return Ok(derived);
                }
                self.promise_all_settled
                    .insert(dk, (elems.len(), vec![Value::Void; elems.len()]));
                for (i, el) in elems.iter().enumerate() {
                    match self.promise_key(el) {
                        Some(pk) if self.promises.contains_key(&pk) => {
                            let step = Self::fn_with_captures(
                                0xFFFF_FE46,
                                vec![derived.clone(), Value::Num(i as f64)],
                            );
                            let reaction = PromiseReaction {
                                derived_key: dk,
                                on_fulfilled: step.clone(),
                                on_rejected: step,
                            };
                            let settled = {
                                let st = self.promises.get_mut(&pk);
                                match st {
                                    Some(st) if st.status == 0 => {
                                        st.reactions.push(reaction);
                                        None
                                    }
                                    Some(st) => Some((st.status == 1, st.value.clone())),
                                    None => None,
                                }
                            };
                            if let Some((fulfilled, value)) = settled {
                                self.microtasks.push_back(Job::AllSettledStep {
                                    derived_key: dk,
                                    index: i,
                                    value,
                                    fulfilled,
                                });
                            }
                        }
                        _ => {
                            self.microtasks.push_back(Job::AllSettledStep {
                                derived_key: dk,
                                index: i,
                                value: el.clone(),
                                fulfilled: true,
                            });
                        }
                    }
                }
                return Ok(derived);
            }
            0xFFFF_FE53 => {
                // Promise.any(iterable) subset: array input; rejects
                // with an AggregateError-like Error once every input
                // rejects (Node message "All promises were rejected").
                let derived = self.new_promise();
                let dk = self.promise_key(&derived).unwrap();
                let elems: Vec<Value> = match argv.first() {
                    Some(Value::Arr(a)) => a.borrow().elems.clone(),
                    _ => {
                        return Err(self
                            .throw_class_str("TypeError: Promise.any expects an array (subset)"));
                    }
                };
                if elems.is_empty() {
                    let err = self.make_aggregate_error(Vec::new());
                    self.settle_promise(dk, false, err);
                    return Ok(derived);
                }
                self.promise_any
                    .insert(dk, (elems.len(), vec![Value::Void; elems.len()]));
                for (i, el) in elems.iter().enumerate() {
                    match self.promise_key(el) {
                        Some(pk) if self.promises.contains_key(&pk) => {
                            let step = Self::fn_with_captures(
                                0xFFFF_FE47,
                                vec![derived.clone(), Value::Num(i as f64)],
                            );
                            let reaction = PromiseReaction {
                                derived_key: dk,
                                on_fulfilled: step.clone(),
                                on_rejected: step,
                            };
                            let settled = {
                                let st = self.promises.get_mut(&pk);
                                match st {
                                    Some(st) if st.status == 0 => {
                                        st.reactions.push(reaction);
                                        None
                                    }
                                    Some(st) => Some((st.status == 1, st.value.clone())),
                                    None => None,
                                }
                            };
                            if let Some((fulfilled, value)) = settled {
                                self.microtasks.push_back(Job::AnyStep {
                                    derived_key: dk,
                                    index: i,
                                    value,
                                    fulfilled,
                                });
                            }
                        }
                        _ => {
                            self.microtasks.push_back(Job::AnyStep {
                                derived_key: dk,
                                index: i,
                                value: el.clone(),
                                fulfilled: true,
                            });
                        }
                    }
                }
                return Ok(derived);
            }
            0xFFFF_FFD2 | 0xFFFF_FFD3 | 0xFFFF_FFD4 | 0xFFFF_FFD9 => {
                return Err(
                    self.throw_class_str("TypeError: internal promise sentinel called directly")
                );
            }
            0xFFFF_FF96 => {
                return Ok(Value::Str(
                    std::env::current_dir()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|_| ".".to_string()),
                ));
            }
            0xFFFF_FF5B => {
                // path.relative subset (Batch GI).
                // Batch PAH3: path_arg errors become catchable
                // Throws at this DynFlow boundary.
                let from_raw = match path_arg(argv, 0) {
                    Ok(s) => s,
                    Err(e) => return Err(self.throw_class_str(&e)),
                };
                let to_raw = match path_arg(argv, 1) {
                    Ok(s) => s,
                    Err(e) => return Err(self.throw_class_str(&e)),
                };
                let abs = |s: &str| -> String {
                    if s.starts_with('/') {
                        posix_normalize(s)
                    } else {
                        let base = self.base_dir.to_string_lossy().to_string();
                        posix_normalize(&format!("{base}/{s}"))
                    }
                };
                let from = abs(&from_raw);
                let to = abs(&to_raw);
                let fseg: Vec<&str> = from.split('/').filter(|x| !x.is_empty()).collect();
                let tseg: Vec<&str> = to.split('/').filter(|x| !x.is_empty()).collect();
                let mut i = 0;
                while i < fseg.len() && i < tseg.len() && fseg[i] == tseg[i] {
                    i += 1;
                }
                let mut out: Vec<String> = Vec::new();
                for _ in i..fseg.len() {
                    out.push("..".to_string());
                }
                for s in &tseg[i..] {
                    out.push(s.to_string());
                }
                // Node: equal paths give "" (the "." form is
                // only for path.normalize of an empty result).
                let joined = out.join("/");
                return Ok(Value::Str(joined));
            }
            0xFFFF_FFB0 => {
                // crypto.createHash(algo)
                let algo = match argv.first() {
                    Some(Value::Str(s)) => s.to_lowercase(),
                    _ => return Err(self.throw_class_str("TypeError: algorithm must be a string")),
                };
                if !matches!(algo.as_str(), "md5" | "sha1" | "sha256") {
                    return Err(self.throw_class_str(&format!("Error: Unknown algorithm: {algo}")));
                }
                let proto = self.hash_proto();
                let inst = self.empty_obj();
                if let Some(k) = Self::obj_key(&inst) {
                    self.proto_links.insert(k, proto);
                    self.hash_states.insert(k, (algo, Vec::new()));
                }
                return Ok(inst);
            }
            0xFFFF_FFB1 => {
                // hash.update(data[, enc]) — recv-prefixed argv.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(key) = Self::obj_key(&recv) else {
                    return Err(self.throw_class_str("TypeError: update on non-hash"));
                };
                let bytes = match argv.get(1) {
                    Some(Value::Str(s)) => {
                        let enc = argv
                            .get(2)
                            .map(|v| v.to_display())
                            .unwrap_or_else(|| "utf8".to_string());
                        encode_bytes(s, &enc).map_err(|e| self.throw_class_str(&e))?
                    }
                    Some(Value::Arr(_)) => {
                        Self::byte_bytes(argv.get(1).unwrap()).ok_or_else(|| {
                            self.throw_class_str("TypeError: update data must be string or Buffer")
                        })?
                    }
                    _ => Vec::new(),
                };
                match self.hash_states.get_mut(&key) {
                    Some((_, buf)) => buf.extend(bytes),
                    None => return Err(self.throw_class_str("TypeError: update on non-hash")),
                }
                return Ok(recv);
            }
            0xFFFF_FFB2 => {
                // hash.digest([enc]) — buffered: repeatable.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(key) = Self::obj_key(&recv) else {
                    return Err(self.throw_class_str("TypeError: digest on non-hash"));
                };
                let (algo, buf) = match self.hash_states.get(&key) {
                    Some((a, b)) => (a.clone(), b.clone()),
                    None => return Err(self.throw_class_str("TypeError: digest on non-hash")),
                };
                let digest = hash_bytes(&algo, &buf);
                return match argv.get(1) {
                    None => Ok(self.make_buffer(&digest)),
                    Some(Value::Str(enc)) => Ok(Value::Str(
                        decode_bytes(&digest, enc).map_err(|e| self.throw_class_str(&e))?,
                    )),
                    Some(_) => {
                        Err(self.throw_class_str("TypeError: digest encoding must be string"))
                    }
                };
            }
            0xFFFF_FFC1 => {
                // fs.readFileSync(path) — Buffer of host text.
                let path = match argv.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.throw_class_str("TypeError: path must be a string")),
                };
                let host = self
                    .host
                    .as_mut()
                    .ok_or_else(|| DynFlow::Error("fs unavailable (no host bound)".into()))?;
                let text = host.read_file(&path)?;
                let bytes = text.into_bytes();
                return Ok(self.make_buffer(&bytes));
            }
            0xFFFF_FFC2 => {
                // fs.existsSync(path)
                let path = match argv.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Ok(Value::Bool(false)),
                };
                let ok = match self.host.as_mut() {
                    Some(h) => h.read_file(&path).is_ok(),
                    None => false,
                };
                return Ok(Value::Bool(ok));
            }
            0xFFFF_FF87 => {
                // RegExp(pattern[, flags]) callable form.
                let (pattern, flags) = Self::regexp_ctor_parts(argv);
                let flags = match Self::normalize_regex_flags(&flags) {
                    Ok(f) => f,
                    Err(e) => return Err(self.throw_class_str(&e)),
                };
                if let Err(e) = Self::compile_js_regex(&pattern, &flags) {
                    return Err(self.throw_class_str(&e));
                }
                return Ok(self.make_regex_value(&pattern, &flags));
            }
            0xFFFF_FF88 => {
                // Object.getOwnPropertyNames subset.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let mut names: Vec<Value> = Vec::new();
                match &target {
                    Value::Obj { shape, .. } => {
                        // Batch PAH26: synthesized symbol keys are
                        // not string keys. PAH27: wrapper tags neither.
                        for (i, n) in self.shape_names(shape.get()).iter().enumerate() {
                            if n.starts_with("__sym_") {
                                continue;
                            }
                            if i == 0 && matches!(n.as_str(), "__anagama_number" | "__anagama_bool")
                            {
                                continue;
                            }
                            names.push(Value::Str(n.clone()));
                        }
                    }
                    Value::Arr(a) => {
                        let b = a.borrow();
                        // Batch PAF: holes are not own properties.
                        for (i, v) in b.elems.iter().enumerate() {
                            if !matches!(v, Value::Hole) {
                                names.push(Value::Str(i.to_string()));
                            }
                        }
                        for (n, _) in &b.props {
                            if !n.starts_with("__sym_") {
                                names.push(Value::Str(n.clone()));
                            }
                        }
                        names.push(Value::Str("length".to_string()));
                    }
                    // Batch PAH26: string primitives expose their
                    // indices and length.
                    Value::Str(s) => {
                        for i in 0..s.chars().count() {
                            names.push(Value::Str(i.to_string()));
                        }
                        names.push(Value::Str("length".to_string()));
                    }
                    Value::Fn(cl) => {
                        for (n, _) in cl.props.borrow().iter() {
                            names.push(Value::Str(n.clone()));
                        }
                        names.push(Value::Str("length".to_string()));
                        names.push(Value::Str("name".to_string()));
                        names.push(Value::Str("prototype".to_string()));
                    }
                    _ => {}
                }
                return Ok(Value::Arr(Rc::new(RefCell::new(
                    anagama_interp::ArrVal::new(names),
                ))));
            }
            0xFFFF_FF89 => {
                // Object.getPrototypeOf subset. Recv-prefixed via
                // CallValueThis ([Object, x]) or plain ([x]) via
                // overArg-style extracted references (Batch IY).
                let target = if argv.len() >= 2
                    && matches!(&argv[0], Value::Fn(cl) if cl.func == u32::MAX)
                {
                    argv[1].clone()
                } else {
                    argv.first().cloned().unwrap_or(Value::Void)
                };
                // Batch D0-missing: Object.getPrototypeOf(null or
                // undefined) is a catchable TypeError, not Null.
                if matches!(target, Value::Null | Value::Void) {
                    return Err(self
                        .throw_class_str("TypeError: Cannot convert undefined or null to object"));
                }
                // Batch IY2: direct null-prototype -> Null.
                if let Some(mp) = self.null_proto.as_ref()
                    && let Some(k) = Self::obj_key(&target)
                    && let Some(p) = self.proto_links.get(&k)
                    && Self::obj_key(p) == Self::obj_key(mp)
                {
                    return Ok(Value::Null);
                }
                if let Value::Fn(cl) = &target {
                    let k = Rc::as_ptr(cl) as usize;
                    if let Some(p) = self.proto_links.get(&k) {
                        return Ok(p.clone());
                    }
                }
                if let Some(k) = Self::obj_key(&target)
                    && let Some(p) = self.proto_links.get(&k)
                {
                    return Ok(p.clone());
                }
                return Ok(match &target {
                    // Batch IY2: per-kind prototype fallbacks.
                    Value::Arr(_) => {
                        let c = self.builtin_array();
                        match &c {
                            Value::Fn(cl) => self.ensure_proto(cl),
                            _ => self.object_proto_value(),
                        }
                    }
                    Value::Str(_) => {
                        let c = self.string_ctor();
                        match &c {
                            Value::Fn(cl) => self.ensure_proto(cl),
                            _ => self.object_proto_value(),
                        }
                    }
                    Value::Num(_) => {
                        let c = self.builtin_number();
                        match &c {
                            Value::Fn(cl) => self.ensure_proto(cl),
                            _ => self.object_proto_value(),
                        }
                    }
                    Value::Bool(_) => {
                        let c = self.boolean_ctor();
                        match &c {
                            Value::Fn(cl) => self.ensure_proto(cl),
                            _ => self.object_proto_value(),
                        }
                    }
                    Value::Fn(_) => {
                        let c = self.function_ctor();
                        match &c {
                            Value::Fn(cl) => self.ensure_proto(cl),
                            _ => self.object_proto_value(),
                        }
                    }
                    Value::Obj { .. } => {
                        // Object.prototype itself (Batch IY identity
                        // for lodash proto comparisons).
                        let oc = self.builtin_object();
                        match &oc {
                            Value::Fn(cl) => self.ensure_proto(cl),
                            _ => self.object_proto_value(),
                        }
                    }
                    _ => Value::Null,
                });
            }
            0xFFFF_FF8A => {
                // Object.setPrototypeOf(obj, proto)
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let proto = argv.get(1).cloned().unwrap_or(Value::Null);
                if let Some(k) = Self::obj_key(&target) {
                    self.proto_links.insert(k, proto);
                }
                return Ok(target);
            }
            0xFFFF_FFBE => {
                // RegExp.escape (Batch NJ): SyntaxCharacters
                // backslash-escaped; leading ASCII printable
                // (except '_') hex-escaped (\xHH lowercase);
                // \t\n\r\f\v named escapes.
                let s = match argv.first() {
                    Some(Value::Str(s)) => s.clone(),
                    Some(other) => other.to_display(),
                    None => "undefined".to_string(),
                };
                let mut out = String::new();
                for (i, c) in s.chars().enumerate() {
                    match c {
                        '\t' => out.push_str("\\t"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\x0C' => out.push_str("\\f"),
                        '\x0B' => out.push_str("\\v"),
                        '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{'
                        | '}' | '|' | '/' => {
                            out.push('\\');
                            out.push(c);
                        }
                        _ if i == 0 && (' '..='~').contains(&c) && c != '_' => {
                            out.push_str(&format!("\\x{:02x}", c as u32));
                        }
                        _ => out.push(c),
                    }
                }
                return Ok(Value::Str(out));
            }
            0xFFFF_FF8B => {
                // String.fromCharCode subset (Batch GV).
                let s: String = argv
                    .iter()
                    .map(|v| {
                        // Batch NF: ToUint16(ToInteger(x)) wraps
                        // mod 2^16 (a saturating cast lost -1).
                        let t = to_number_js(v);
                        let u = if t.is_nan() { 0.0 } else { t.trunc() };
                        let n = ((u % 65536.0) + 65536.0) % 65536.0;
                        char::from_u32(n as u32).unwrap_or('\u{FFFD}')
                    })
                    .collect();
                return Ok(Value::Str(s));
            }
            0xFFFF_FFBF => {
                // __anagama_iter_array__ spread conversion (Batch NK).
                let elems = self.iterable_elems(&argv.first().cloned().unwrap_or(Value::Void))?;
                return Ok(Self::arr_value(elems));
            }
            0xFFFF_FFA8 => {
                // structuredClone subset (Batch NR).
                let v = argv.first().cloned().unwrap_or(Value::Void);
                let mut seen: std::collections::HashMap<usize, Value> =
                    std::collections::HashMap::new();
                return self.clone_value(&v, &mut seen);
            }
            0xFFFF_FFA7 => {
                // Map.groupBy(items, cb) subset (Batch NP):
                // raw Value keys (SameValueZero), insertion
                // order = first-seen key order.
                let items = self.iterable_elems(&argv.first().cloned().unwrap_or(Value::Void))?;
                let cb = argv.get(1).cloned().unwrap_or(Value::Void);
                if !matches!(cb, Value::Fn(_)) {
                    return Err(
                        self.throw_class_str("TypeError: Map.groupBy callback must be a function")
                    );
                }
                let map_obj = self.new_map(None)?;
                let Some(id) = self.coll_key(&map_obj, "__anagama_map_id") else {
                    return Err(self.throw_class_str("TypeError: Map.groupBy internal"));
                };
                for (i, item) in items.into_iter().enumerate() {
                    let key = self.call_fn_value(&cb, &[item.clone(), Value::Num(i as f64)])?;
                    let entries = self.map_states.get_mut(&id).unwrap();
                    match entries.iter_mut().find(|(k, _)| same_value_zero(k, &key)) {
                        Some((_, v)) => {
                            if let Value::Arr(a) = v {
                                a.borrow_mut().elems.push(item);
                            }
                        }
                        None => {
                            entries.push((key, Self::arr_value(vec![item])));
                        }
                    }
                }
                return Ok(map_obj);
            }
            0xFFFF_FFA5 => {
                // Object.groupBy(items, cb) subset (Batch NM):
                // null-prototype result, string keys via host
                // display coercion (symbol keys recorded subset).
                let items = self.iterable_elems(&argv.first().cloned().unwrap_or(Value::Void))?;
                let cb = argv.get(1).cloned().unwrap_or(Value::Void);
                if !matches!(cb, Value::Fn(_)) {
                    return Err(self
                        .throw_class_str("TypeError: Object.groupBy callback must be a function"));
                }
                let o = self.empty_obj();
                let marker = self.null_proto();
                if let Some(k) = Self::obj_key(&o) {
                    self.proto_links.insert(k, marker);
                }
                for (i, item) in items.into_iter().enumerate() {
                    let key_v = self.call_fn_value(&cb, &[item.clone(), Value::Num(i as f64)])?;
                    let key = match &key_v {
                        Value::Str(s) => s.clone(),
                        Value::Num(n) => anagama_interp::js_num_to_string(*n),
                        Value::Bool(b) => b.to_string(),
                        Value::Null => "null".to_string(),
                        Value::Void | Value::Tdz => "undefined".to_string(),
                        other => other.to_display(),
                    };
                    match self.field_get_value(&o, &key) {
                        Value::Arr(a) => a.borrow_mut().elems.push(item),
                        _ => {
                            let _ = self.dyn_field_set(&o, &key, Self::arr_value(vec![item]));
                        }
                    }
                }
                return Ok(o);
            }
            0xFFFF_FFC4 => {
                // Object.fromEntries(entries) subset (Batch NJ).
                let src = argv.first().cloned().unwrap_or(Value::Void);
                let pairs: Vec<Value> = if let Some(id) = self.coll_key(&src, "__anagama_map_id") {
                    self.map_states
                        .get(&id)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(k, v)| Self::arr_value(vec![k, v]))
                        .collect()
                } else if let Value::Arr(a) = &src {
                    a.borrow().elems.clone()
                } else if let Some(items) = self.iter_remaining(&src) {
                    // A3: iterator objects (e.g. m.entries()).
                    items
                } else {
                    return Err(self.throw_class_str(
                        "TypeError: Object.fromEntries expects an iterable of pairs",
                    ));
                };
                let o = self.empty_obj();
                for p in &pairs {
                    let Value::Arr(pa) = p else {
                        return Err(self.throw_class_str(
                            "TypeError: Object.fromEntries entries must be pairs",
                        ));
                    };
                    let pe = pa.borrow().elems.clone();
                    if pe.len() < 2 {
                        continue;
                    }
                    let key = match &pe[0] {
                        Value::Str(s) => s.clone(),
                        Value::Num(n) => anagama_interp::js_num_to_string(*n),
                        Value::Bool(b) => b.to_string(),
                        // Batch NP: symbol keys keep their
                        // synthesized field name (as hasOwn).
                        other => match symbol_key(other) {
                            Some(k) => k,
                            None => other.to_display(),
                        },
                    };
                    let _ = self.dyn_field_set(&o, &key, pe[1].clone());
                }
                return Ok(o);
            }
            0xFFFF_FFCE => {
                // Promise.withResolvers (Batch NJ).
                let p = self.new_promise();
                let resolve = Self::fn_with_captures(0xFFFF_FFC9, vec![p.clone()]);
                let reject = Self::fn_with_captures(0xFFFF_FFCA, vec![p.clone()]);
                let o = self.empty_obj();
                let _ = self.dyn_field_set(&o, "promise", p);
                let _ = self.dyn_field_set(&o, "resolve", resolve);
                let _ = self.dyn_field_set(&o, "reject", reject);
                return Ok(o);
            }
            0xFFFF_FFCF => {
                // Promise.try(fn, ...args) (Batch NJ).
                let p = self.new_promise();
                let pk = self.promise_key(&p).unwrap_or(0);
                let f = argv.first().cloned().unwrap_or(Value::Void);
                match self.call_fn_value(&f, &argv[1..]) {
                    Ok(v) => self.resolve_promise(pk, v),
                    Err(DynFlow::Throw(v)) => self.reject_promise(pk, v),
                    Err(e) => return Err(e),
                }
                return Ok(p);
            }
            0xFFFF_FFDD => {
                // crypto.getRandomValues (Batch NT): fills a
                // byte-tagged array in place, returns it.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let Value::Arr(a) = &target else {
                    return Err(self.throw_class_str(
                        "TypeError: getRandomValues argument must be a typed array",
                    ));
                };
                if Self::byte_bytes(&target).is_none() {
                    return Err(self.throw_class_str(
                        "TypeError: getRandomValues argument must be a typed array",
                    ));
                }
                let len = a.borrow().elems.len();
                if len > 65536 {
                    return Err("QuotaExceededError: length exceeds 65536 bytes".into());
                }
                let vals: Vec<Value> = (0..len)
                    .map(|_| Value::Num((Self::math_random() * 256.0) as u8 as f64))
                    .collect();
                a.borrow_mut().elems = vals;
                return Ok(target);
            }
            0xFFFF_FFAA => {
                // Uint8Array.prototype.set (Batch NT), recv-prefixed.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                if Self::byte_bytes(&recv).is_none() {
                    return Err(self.throw_class_str("TypeError: set on incompatible receiver"));
                }
                let src_bytes =
                    self.uint8_bytes_from(&argv.get(1).cloned().unwrap_or(Value::Void))?;
                let off_f = argv.get(2).map(to_number_js).unwrap_or(0.0);
                let off = if off_f.is_nan() {
                    0
                } else {
                    off_f.trunc() as i64
                };
                let Value::Arr(a) = &recv else {
                    return Err(self.throw_class_str("TypeError: set on incompatible receiver"));
                };
                let len = a.borrow().elems.len() as i64;
                if off < 0 || off + src_bytes.len() as i64 > len {
                    return Err(self.throw_class_str("RangeError: offset is out of bounds"));
                }
                {
                    let mut b = a.borrow_mut();
                    for (i, byte) in src_bytes.iter().enumerate() {
                        b.elems[(off as usize) + i] = Value::Num(*byte as f64);
                    }
                }
                return Ok(Value::Void);
            }
            0xFFFF_FFAB | 0xFFFF_FFAC => {
                // subarray/slice copies (Batch NT; sharing is a
                // recorded subset), recv-prefixed.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(bytes) = Self::byte_bytes(&recv) else {
                    return Err(self.throw_class_str("TypeError: slice on incompatible receiver"));
                };
                let len = bytes.len() as i64;
                let norm = |v: Option<f64>, dflt: i64| -> usize {
                    let n = v.map(|x| x as i64).unwrap_or(dflt);
                    let n = if n < 0 { (len + n).max(0) } else { n.min(len) };
                    n as usize
                };
                let s = norm(argv.get(1).map(to_number_js), 0);
                let e = norm(argv.get(2).map(to_number_js), len);
                let part = if s <= e {
                    bytes[s..e].to_vec()
                } else {
                    Vec::new()
                };
                return Ok(if Self::is_uint8(&recv) {
                    self.make_uint8(&part)
                } else {
                    self.make_buffer(&part)
                });
            }
            0xFFFF_FFAD => {
                // Uint8Array.prototype.fill (Batch NT), recv-prefixed.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                if Self::byte_bytes(&recv).is_none() {
                    return Err(self.throw_class_str("TypeError: fill on incompatible receiver"));
                }
                let fill_v = to_uint8(&argv.get(1).cloned().unwrap_or(Value::Void));
                let Value::Arr(a) = &recv else {
                    return Err(self.throw_class_str("TypeError: fill on incompatible receiver"));
                };
                let len = a.borrow().elems.len() as i64;
                let norm = |v: Option<f64>, dflt: i64| -> usize {
                    let n = v.map(|x| x as i64).unwrap_or(dflt);
                    let n = if n < 0 { (len + n).max(0) } else { n.min(len) };
                    n as usize
                };
                let s = norm(argv.get(2).map(to_number_js), 0);
                let e = norm(argv.get(3).map(to_number_js), len);
                if s < e {
                    let mut b = a.borrow_mut();
                    for slot in &mut b.elems[s..e] {
                        *slot = Value::Num(fill_v as f64);
                    }
                }
                return Ok(recv);
            }
            0xFFFF_FFDC => {
                // Uint8Array.prototype.toString (Batch NT): join.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(bytes) = Self::byte_bytes(&recv) else {
                    return Err(
                        self.throw_class_str("TypeError: toString on incompatible receiver")
                    );
                };
                let parts: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
                return Ok(Value::Str(parts.join(",")));
            }
            0xFFFF_FFDA => {
                // Uint8Array.from(source[, mapFn]) (Batch NT).
                let src = argv.first().cloned().unwrap_or(Value::Void);
                let mut bytes = self.uint8_bytes_from(&src)?;
                if let Some(f) = argv.get(1)
                    && matches!(f, Value::Fn(_))
                {
                    let f = f.clone();
                    let mut out = Vec::with_capacity(bytes.len());
                    for (i, b) in bytes.iter().enumerate() {
                        let rv =
                            self.call_fn_value(&f, &[Value::Num(*b as f64), Value::Num(i as f64)])?;
                        out.push(to_uint8(&rv));
                    }
                    bytes = out;
                }
                return Ok(self.make_uint8(&bytes));
            }
            0xFFFF_FFDB => {
                // Uint8Array.of(...items) (Batch NT).
                let bytes: Vec<u8> = argv.iter().map(to_uint8).collect();
                return Ok(self.make_uint8(&bytes));
            }
            0xFFFF_FFA6 => {
                // crypto.randomUUID (Batch NM): v4 UUID from
                // the Math.random splitmix source (subset).
                let mut b = [0u8; 16];
                for x in b.iter_mut() {
                    *x = (Self::math_random() * 256.0) as u8;
                }
                b[6] = (b[6] & 0x0f) | 0x40;
                b[8] = (b[8] & 0x3f) | 0x80;
                let hex: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
                let s = format!(
                    "{}-{}-{}-{}-{}",
                    hex[0..4].join(""),
                    hex[4..6].join(""),
                    hex[6..8].join(""),
                    hex[8..10].join(""),
                    hex[10..16].join("")
                );
                return Ok(Value::Str(s));
            }
            0xFFFF_FFBA => {
                // Object.hasOwn(obj, key) (Batch NF).
                let target = argv.first().cloned().unwrap_or(Value::Void);
                if matches!(target, Value::Null | Value::Void) {
                    return Err(self
                        .throw_class_str("TypeError: Cannot convert undefined or null to object"));
                }
                let name = match argv.get(1) {
                    Some(Value::Str(s)) => s.clone(),
                    Some(Value::Num(n)) => anagama_interp::js_num_to_string(*n),
                    Some(Value::Bool(b)) => b.to_string(),
                    Some(other) => match symbol_key(other) {
                        Some(k) => k,
                        None => "undefined".to_string(),
                    },
                    None => "undefined".to_string(),
                };
                let has = match &target {
                    Value::Obj { shape, .. } => {
                        self.shape_names(shape.get()).iter().any(|n| n == &name)
                    }
                    Value::Fn(cl) => cl.props.borrow().iter().any(|(n, _)| n == &name),
                    Value::Arr(a) => {
                        let b = a.borrow();
                        b.prop(&name).is_some()
                            || name
                                .parse::<usize>()
                                .map(|i| matches!(b.elems.get(i), Some(v) if !matches!(v, Value::Hole)))
                                .unwrap_or(false)
                            || name == "length"
                    }
                    Value::Str(s) => {
                        name == "length"
                            || name
                                .parse::<usize>()
                                .map(|i| i < s.chars().count())
                                .unwrap_or(false)
                    }
                    _ => false,
                };
                return Ok(Value::Bool(has));
            }
            0xFFFF_FFBB => {
                // Array.from(source[, mapFn]) subset (Batch NF):
                // arrays, strings, Map/Set holders, array-likes;
                // thisArg ignored (recorded).
                let src = argv.first().cloned().unwrap_or(Value::Void);
                let mut elems: Vec<Value> = Vec::new();
                if let Some(id) = self.coll_key(&src, "__anagama_map_id") {
                    let entries = self.map_states.get(&id).cloned().unwrap_or_default();
                    elems = entries
                        .into_iter()
                        .map(|(k, v)| Self::arr_value(vec![k, v]))
                        .collect();
                } else if let Some(id) = self.coll_key(&src, "__anagama_set_id") {
                    elems = self.set_states.get(&id).cloned().unwrap_or_default();
                } else if let Some(items) = self.iter_remaining(&src) {
                    // A3: iterator objects (Map/Set keys/values/entries).
                    elems = items;
                } else {
                    match &src {
                        // Batch PAF: Array.from materializes holes.
                        Value::Arr(a) => {
                            elems = a
                                .borrow()
                                .elems
                                .iter()
                                .map(|v| {
                                    if matches!(v, Value::Hole) {
                                        Value::Void
                                    } else {
                                        v.clone()
                                    }
                                })
                                .collect()
                        }
                        Value::Str(s) => {
                            elems = s.chars().map(|c| Value::Str(c.to_string())).collect()
                        }
                        Value::Null | Value::Void => {}
                        _ => {
                            let len_f = to_number_js(&self.field_get_value(&src, "length"));
                            let len = if len_f.is_nan() || len_f < 0.0 {
                                0
                            } else {
                                len_f.trunc() as usize
                            };
                            if len > 1_000_000 {
                                return Err(self.throw_class_str(
                                    "RangeError: Array.from length too large (subset cap)",
                                ));
                            }
                            for i in 0..len {
                                elems.push(self.field_get_value(&src, &i.to_string()));
                            }
                        }
                    }
                }
                if let Some(f) = argv.get(1)
                    && matches!(f, Value::Fn(_))
                {
                    let f = f.clone();
                    let mut out = Vec::with_capacity(elems.len());
                    for (i, e) in elems.into_iter().enumerate() {
                        out.push(self.call_fn_value(&f, &[e, Value::Num(i as f64)])?);
                    }
                    elems = out;
                }
                return Ok(Self::arr_value(elems));
            }
            0xFFFF_FF8C => {
                // hasOwnProperty subset (Batch GV): recv-prefixed.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                // Batch D0-missing: .call(null/undefined, k) throws
                // the spec's catchable TypeError.
                if matches!(recv, Value::Null | Value::Void) {
                    return Err(self
                        .throw_class_str("TypeError: Cannot convert undefined or null to object"));
                }
                let name = match argv.get(1) {
                    Some(Value::Str(s)) => s.clone(),
                    Some(other) => match symbol_key(other) {
                        Some(k) => k,
                        None => {
                            return Err(
                                self.throw_class_str("TypeError: property name must be a string")
                            );
                        }
                    },
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: property name must be a string")
                        );
                    }
                };
                let has = match &recv {
                    Value::Obj { shape, .. } => {
                        self.shape_names(shape.get()).iter().any(|n| n == &name)
                    }
                    Value::Fn(cl) => cl.props.borrow().iter().any(|(n, _)| n == &name),
                    Value::Arr(a) => {
                        let b = a.borrow();
                        // Batch PAF: holes are not own properties.
                        b.prop(&name).is_some()
                            || name
                                .parse::<usize>()
                                .map(|i| {
                                    b.elems
                                        .get(i)
                                        .map(|v| !matches!(v, Value::Hole))
                                        .unwrap_or(false)
                                })
                                .unwrap_or(false)
                            || name == "length"
                    }
                    // Batch HH: string indices + length are own.
                    Value::Str(s) => {
                        name == "length"
                            || name
                                .parse::<usize>()
                                .map(|i| i < s.chars().count())
                                .unwrap_or(false)
                    }
                    _ => false,
                };
                return Ok(Value::Bool(has));
            }
            0xFFFF_FF85 => {
                // Object.defineProperty(obj, name, desc) (D0
                // sweep-v3): shared [[DefineOwnProperty]] subset;
                // throws a catchable TypeError on invalid
                // redefinition; returns obj.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                let name = match argv.get(1) {
                    Some(Value::Str(s)) => s.clone(),
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: property name must be a string")
                        );
                    }
                };
                let desc = argv.get(2).cloned().unwrap_or(Value::Void);
                self.define_own_property(&target, &name, &desc, true)?;
                return Ok(target);
            }
            0xFFFF_FF80..=0xFFFF_FF82 => {
                // Batch PW: delegate to the shared helper.
                let target = argv.first().cloned().unwrap_or(Value::Void);
                return self.object_keys_values_entries((code - 0xFFFF_FF80) as u8, &target);
            }
            0xFFFF_FF83 => {
                // Object.assign(target, ...srcs): ToObject(target) first (a
                // primitive target is boxed and the box is returned), then
                // copy each source's own enumerable string keys.
                let target_arg = argv.first().cloned().unwrap_or(Value::Void);
                if matches!(target_arg, Value::Null | Value::Void) {
                    return Err(
                        self.throw_class_str("TypeError: Object.assign target is null/undefined")
                    );
                }
                let target = self.object_call(&[target_arg]);
                for src in argv.iter().skip(1) {
                    match src {
                        Value::Obj { shape, fields } => {
                            let names = self.shape_names(shape.get());
                            let snapshot: Vec<(String, Value)> = names
                                .iter()
                                .enumerate()
                                .map(|(i, n)| {
                                    (
                                        n.clone(),
                                        fields.borrow().get(i).cloned().unwrap_or(Value::Void),
                                    )
                                })
                                .collect();
                            for (k, v0) in snapshot {
                                // Batch PAD (S2): source getters are
                                // invoked once (snapshot semantics),
                                // not copied as live getters.
                                let v = match accessor_parts(&v0) {
                                    Some((getter, _)) if matches!(getter, Value::Fn(_)) => {
                                        self.call_accessor(&getter, src, &[])?
                                    }
                                    _ => v0,
                                };
                                self.dyn_field_set(&target, &k, v)?;
                            }
                        }
                        Value::Arr(a) => {
                            let snapshot: Vec<Value> = a.borrow().elems.clone();
                            // Batch PAF2: holes are not copied.
                            for (i, v) in snapshot.iter().enumerate() {
                                if matches!(v, Value::Hole) {
                                    continue;
                                }
                                self.dyn_field_set(&target, &i.to_string(), v.clone())?;
                            }
                        }
                        Value::Str(s) => {
                            // String sources expose their index properties
                            // (chars, matching the string-wrapper model);
                            // length is not enumerable.
                            for (i, ch) in s.chars().enumerate() {
                                self.dyn_field_set(
                                    &target,
                                    &i.to_string(),
                                    Value::Str(ch.to_string()),
                                )?;
                            }
                        }
                        _ => {}
                    }
                }
                return Ok(target);
            }
            0xFFFF_FF84 => {
                // Object.create(proto[, props]) subset: value fields.
                let proto = argv.first().cloned().unwrap_or(Value::Null);
                let obj = self.empty_obj();
                if matches!(proto, Value::Null) {
                    let marker = self.null_proto();
                    if let Some(k) = Self::obj_key(&obj) {
                        self.proto_links.insert(k, marker);
                    }
                } else if let Some(k) = Self::obj_key(&obj) {
                    self.proto_links.insert(k, proto);
                }
                if let Some(Value::Obj { shape, fields }) = argv.get(1) {
                    let names = self.shape_names(shape.get());
                    let snapshot: Vec<(String, Value)> = names
                        .iter()
                        .enumerate()
                        .map(|(i, n)| {
                            (
                                n.clone(),
                                fields.borrow().get(i).cloned().unwrap_or(Value::Void),
                            )
                        })
                        .collect();
                    for (k, desc) in snapshot {
                        let v = match &desc {
                            Value::Obj {
                                shape: ds,
                                fields: df,
                            } => {
                                let dn = self.shape_names(ds.get());
                                match dn.iter().position(|n| n == "value") {
                                    Some(i) => df.borrow().get(i).cloned().unwrap_or(Value::Void),
                                    None => Value::Void,
                                }
                            }
                            other => other.clone(),
                        };
                        let _ = self.dyn_field_set(&obj, &k, v);
                    }
                }
                return Ok(obj);
            }
            0xFFFF_FF70 => {
                // Function.prototype.apply(thisArg, argsArray):
                // argv[0]=fn (this-prefixed by dispatch sites),
                // argv[1]=thisArg (ignored — recorded limit),
                // argv[2]=args array.
                let fv = argv.first().cloned().unwrap_or(Value::Void);
                // Nested (Function.prototype.apply).call(t, arr)
                // (Batch HF bound_has path): target arrives in
                // the thisArg slot.
                if matches!(&fv, Value::Fn(cl) if cl.func == 0xFFFF_FF70) {
                    let target = argv.get(1).cloned().unwrap_or(Value::Void);
                    let arr = match argv.get(2) {
                        Some(Value::Arr(a)) => a.borrow().elems.clone(),
                        _ => Vec::new(),
                    };
                    return self.call_fn_value(&target, &arr);
                }
                let arr = match argv.get(2) {
                    Some(Value::Arr(a)) => a.borrow().elems.clone(),
                    Some(Value::Void) | None => Vec::new(),
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: apply args must be array-like")
                        );
                    }
                };
                // Recv-prefixed sentinels (hasOwnProperty,
                // Map/Set methods, emitter/stream/Buffer methods,
                // promise reactions) expect [recv, ...args] when
                // reached via builtin_dispatch; reinsert thisArg
                // (Batch HF `hop.call(obj, key)` composition).
                let recv_prefixed = |fv: &Value| -> bool {
                    matches!(fv, Value::Fn(cl) if (0xFFFF_FF62..=0xFFFF_FF68).contains(&cl.func)
                        || (0xFFFF_FFA0..=0xFFFF_FFA2).contains(&cl.func)
                            || (0xFFFF_FFAA..=0xFFFF_FFAD).contains(&cl.func)
                            || cl.func == 0xFFFF_FFDF || cl.func == 0xFFFF_FE11 || cl.func == 0xFFFF_FE13 || cl.func == 0xFFFF_FE14
                            || cl.func == 0xFFFF_FFDC
                        || (0xFFFF_FFB1..=0xFFFF_FFB2).contains(&cl.func)
                        || matches!(cl.func, 0xFFFF_FFC3 | 0xFFFF_FFC5 | 0xFFFF_FF8C | 0xFFFF_FF0D | 0xFFFF_FF1D | 0xFFFF_FF1E | 0xFFFF_FF1F | 0xFFFF_FF5F | 0xFFFF_FF2A..=0xFFFF_FF2F | 0xFFFF_FF0F | 0xFFFF_FF31..=0xFFFF_FF3F | 0xFFFF_FE48..=0xFFFF_FE4B | 0xFFFF_FE4D..=0xFFFF_FE51 | 0xFFFF_FF69..=0xFFFF_FF6F | 0xFFFF_FF72 | 0xFFFF_FF73..=0xFFFF_FF7B | 0xFFFF_FF7C..=0xFFFF_FF7F | 0xFFFF_FF9E | 0xFFFF_FF9F | 0xFFFF_FF8D..=0xFFFF_FF8F | 0xFFFF_FF0B | 0xFFFF_FF86 | 0xFFFF_FF49..=0xFFFF_FF4C)
                        || (0xFFFF_FFE7..=0xFFFF_FFEA).contains(&cl.func)
                        || (0xFFFF_FFED..=0xFFFF_FFFC).contains(&cl.func)
                        || (0xFFFF_FFCB..=0xFFFF_FFCD).contains(&cl.func))
                };
                if recv_prefixed(&fv) {
                    let mut a2 = vec![fv.clone(), argv.get(1).cloned().unwrap_or(Value::Void)];
                    a2.extend(arr.iter().cloned());
                    let code = match &fv {
                        Value::Fn(cl) => cl.func,
                        _ => unreachable!(),
                    };
                    if code == 0xFFFF_FFDF
                        && let Value::Fn(fcl) = &fv
                    {
                        return self.dispatch_sentinel(fcl, &a2[1..]);
                    }
                    return self.builtin_dispatch(code, &a2[1..]);
                }
                return self.call_fn_value_this(
                    &fv,
                    &argv.get(1).cloned().unwrap_or(Value::Void),
                    &arr,
                );
            }
            0xFFFF_FF71 => {
                // Function.prototype.call(thisArg, ...args)
                let fv = argv.first().cloned().unwrap_or(Value::Void);
                // Nested (Function.prototype.call).call(t, ...args)
                // (Batch HF): the real target arrives in the
                // thisArg slot (argv[1]).
                if matches!(&fv, Value::Fn(cl) if cl.func == 0xFFFF_FF71) {
                    let target = argv.get(1).cloned().unwrap_or(Value::Void);
                    let rest: Vec<Value> = argv.iter().skip(2).cloned().collect();
                    return self.call_fn_value(&target, &rest);
                }
                // Recv-prefixed sentinels (hasOwnProperty,
                // Map/Set methods, emitter/stream/Buffer methods,
                // promise reactions) expect [recv, ...args] when
                // reached via builtin_dispatch; reinsert thisArg
                // (Batch HF `hop.call(obj, key)` composition).
                let recv_prefixed = |fv: &Value| -> bool {
                    matches!(fv, Value::Fn(cl) if (0xFFFF_FF62..=0xFFFF_FF68).contains(&cl.func)
                        || (0xFFFF_FFA0..=0xFFFF_FFA2).contains(&cl.func)
                            || (0xFFFF_FFAA..=0xFFFF_FFAD).contains(&cl.func)
                            || cl.func == 0xFFFF_FFDF || cl.func == 0xFFFF_FE11 || cl.func == 0xFFFF_FE13 || cl.func == 0xFFFF_FE14
                            || cl.func == 0xFFFF_FFDC
                        || (0xFFFF_FFB1..=0xFFFF_FFB2).contains(&cl.func)
                        || matches!(cl.func, 0xFFFF_FFC3 | 0xFFFF_FFC5 | 0xFFFF_FF8C | 0xFFFF_FF0D | 0xFFFF_FF1D | 0xFFFF_FF1E | 0xFFFF_FF1F | 0xFFFF_FF5F | 0xFFFF_FF2A..=0xFFFF_FF2F | 0xFFFF_FF0F | 0xFFFF_FF31..=0xFFFF_FF3F | 0xFFFF_FE48..=0xFFFF_FE4B | 0xFFFF_FE4D..=0xFFFF_FE51 | 0xFFFF_FF69..=0xFFFF_FF6F | 0xFFFF_FF72 | 0xFFFF_FF73..=0xFFFF_FF7B | 0xFFFF_FF7C..=0xFFFF_FF7F | 0xFFFF_FF9E | 0xFFFF_FF9F | 0xFFFF_FF8D..=0xFFFF_FF8F | 0xFFFF_FF0B | 0xFFFF_FF86 | 0xFFFF_FF49..=0xFFFF_FF4C)
                        || (0xFFFF_FFE7..=0xFFFF_FFEA).contains(&cl.func)
                        || (0xFFFF_FFED..=0xFFFF_FFFC).contains(&cl.func)
                        || (0xFFFF_FFCB..=0xFFFF_FFCD).contains(&cl.func))
                };
                if recv_prefixed(&fv) {
                    let mut a2 = vec![argv.get(1).cloned().unwrap_or(Value::Void)];
                    a2.extend(argv.iter().skip(2).cloned());
                    let code = match &fv {
                        Value::Fn(cl) => cl.func,
                        _ => unreachable!(),
                    };
                    if code == 0xFFFF_FFDF
                        && let Value::Fn(fcl) = &fv
                    {
                        return self.dispatch_sentinel(fcl, &a2);
                    }
                    return self.builtin_dispatch(code, &a2);
                }
                let rest: Vec<Value> = argv.iter().skip(2).cloned().collect();
                return self.call_fn_value_this(
                    &fv,
                    &argv.get(1).cloned().unwrap_or(Value::Void),
                    &rest,
                );
            }
            0xFFFF_FF90..=0xFFFF_FF95 => {
                return Ok(self.make_error(code, argv));
            }
            0xFFFF_FFAF => {
                return Ok(self.buffer_alloc_dispatch(argv));
            }
            0xFFFF_FF98 => {
                return Ok(self.buffer_alloc_dispatch(argv));
            }
            0xFFFF_FF99 => {
                let bytes = match argv.first() {
                    Some(Value::Str(s)) => {
                        let enc = argv
                            .get(1)
                            .map(|v| v.to_display())
                            .unwrap_or_else(|| "utf8".to_string());
                        encode_bytes(s, &enc).map_err(|e| self.throw_class_str(&e))?
                    }
                    other => buffer_from_arg(other).map_err(|e| self.throw_class_str(&e))?,
                };
                return Ok(self.make_buffer(&bytes));
            }
            0xFFFF_FF9A => {
                let Some(Value::Arr(list)) = argv.first() else {
                    return Err(self.throw_class_str("TypeError: list must be an array"));
                };
                let mut bytes: Vec<u8> = Vec::new();
                for el in list.borrow().elems.iter() {
                    match Self::byte_bytes(el) {
                        Some(b) => bytes.extend(b),
                        None => {
                            return Err(
                                self.throw_class_str("TypeError: concat entries must be Buffers")
                            );
                        }
                    }
                }
                if let Some(total) = argv.get(1) {
                    bytes.truncate(to_number_js(total).max(0.0) as usize);
                }
                return Ok(self.make_buffer(&bytes));
            }
            0xFFFF_FF9B => {
                let n = match argv.first() {
                    Some(Value::Str(s)) => {
                        let enc = argv
                            .get(1)
                            .map(|v| v.to_display())
                            .unwrap_or_else(|| "utf8".to_string());
                        encode_bytes(s, &enc)
                            .map_err(|e| self.throw_class_str(&e))?
                            .len()
                    }
                    Some(v) => Self::byte_bytes(v).map(|b| b.len()).unwrap_or(0),
                    None => 0,
                };
                return Ok(Value::Num(n as f64));
            }
            0xFFFF_FF9C => {
                return Ok(Value::Bool(
                    argv.first()
                        .map(|v| Self::buffer_bytes(v).is_some())
                        .unwrap_or(false),
                ));
            }
            0xFFFF_FF9D => {
                let e = argv.first().map(|v| v.to_display()).unwrap_or_default();
                return Ok(Value::Bool(matches!(
                    e.as_str(),
                    "utf8" | "utf-8" | "hex" | "base64" | "latin1" | "ascii" | "utf16le"
                )));
            }
            0xFFFF_FFA0 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(bytes) = Self::buffer_bytes(&recv) else {
                    return Err(self.throw_class_str("TypeError: toString on non-Buffer"));
                };
                let enc = argv
                    .get(1)
                    .map(|v| v.to_display())
                    .unwrap_or_else(|| "utf8".to_string());
                let start = argv.get(2).map(to_number_js).unwrap_or(0.0).max(0.0) as usize;
                let end = argv
                    .get(3)
                    .map(to_number_js)
                    .map(|n| n.max(0.0) as usize)
                    .unwrap_or(bytes.len())
                    .min(bytes.len());
                let slice = if start <= end && start < bytes.len() {
                    &bytes[start..end.min(bytes.len())]
                } else {
                    &[]
                };
                return Ok(Value::Str(
                    decode_bytes(slice, &enc).map_err(|e| self.throw_class_str(&e))?,
                ));
            }
            0xFFFF_FFA1 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Some(bytes) = Self::buffer_bytes(&recv) else {
                    return Err(self.throw_class_str("TypeError: slice on non-Buffer"));
                };
                let len = bytes.len() as i64;
                let norm = |v: Option<f64>, dflt: i64| -> usize {
                    let n = v.map(|x| x as i64).unwrap_or(dflt);
                    let n = if n < 0 { (len + n).max(0) } else { n.min(len) };
                    n as usize
                };
                let s = norm(argv.get(1).map(to_number_js), 0);
                let e = norm(argv.get(2).map(to_number_js), len);
                let part = if s <= e {
                    bytes[s..e].to_vec()
                } else {
                    Vec::new()
                };
                return Ok(self.make_buffer(&part));
            }
            0xFFFF_FFA2 => {
                let a = argv
                    .first()
                    .and_then(Self::buffer_bytes)
                    .unwrap_or_default();
                let b = argv.get(1).and_then(Self::buffer_bytes).unwrap_or_default();
                return Ok(Value::Bool(a == b));
            }
            0xFFFF_FE4B => {
                // Buffer.prototype.write(string, offset?, length?,
                // encoding?) (Batch D0-missing). Writes in place and
                // returns the byte count. Subset: the utf8 truncation
                // rule (never split a character) is honored; other
                // encodings go through encode_bytes. Range checks are
                // simplified to catchable RangeErrors.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                if Self::buffer_bytes(&recv).is_none() {
                    return Err(self.throw_class_str("TypeError: write on non-Buffer"));
                }
                let text = match argv.get(1) {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.throw_class_str("TypeError: argument must be a string")),
                };
                let Value::Arr(a) = &recv else { unreachable!() };
                let len = a.borrow().elems.len();
                let off = match argv.get(2) {
                    None | Some(Value::Void) => 0,
                    Some(v) => {
                        let n = to_number_js(v);
                        if !n.is_finite() || n.trunc() != n || n < 0.0 || n > len as f64 {
                            return Err(self.throw_class_str("RangeError: offset out of range"));
                        }
                        n as usize
                    }
                };
                let max = len - off;
                let want = match argv.get(3) {
                    None | Some(Value::Void) => max,
                    Some(v) => {
                        let n = to_number_js(v);
                        if !n.is_finite() || n.trunc() != n || n < 0.0 {
                            return Err(self.throw_class_str("RangeError: length out of range"));
                        }
                        (n as usize).min(max)
                    }
                };
                let enc = argv
                    .get(4)
                    .map(|v| v.to_display())
                    .unwrap_or_else(|| "utf8".to_string());
                let bytes = encode_bytes(&text, &enc).map_err(|e| self.throw_class_str(&e))?;
                let mut n = bytes.len().min(want);
                if matches!(enc.as_str(), "utf8" | "utf-8") && n < bytes.len() {
                    // Do not write a partial UTF-8 sequence.
                    while n > 0 && (bytes[n] & 0xC0) == 0x80 {
                        n -= 1;
                    }
                }
                {
                    let mut b = a.borrow_mut();
                    for (i, byte) in bytes[..n].iter().enumerate() {
                        b.elems[off + i] = Value::Num(*byte as f64);
                    }
                }
                return Ok(Value::Num(n as f64));
            }
            0xFFFF_FE4C => {
                // Buffer.compare(a, b) (Batch D0-missing):
                // lexicographic byte order (-1/0/1). Accepts Buffer
                // or Uint8Array like Node.
                let first = argv.first().and_then(Self::byte_bytes);
                let second = argv.get(1).and_then(Self::byte_bytes);
                let (x, y) = match (first, second) {
                    (Some(x), Some(y)) => (x, y),
                    (None, _) => {
                        return Err(self.throw_class_str(
                            "TypeError: The \"buf1\" argument must be an instance of Buffer or Uint8Array",
                        ));
                    }
                    (_, None) => {
                        return Err(self.throw_class_str(
                            "TypeError: The \"buf2\" argument must be an instance of Buffer or Uint8Array",
                        ));
                    }
                };
                return Ok(Value::Num(match x.cmp(&y) {
                    std::cmp::Ordering::Less => -1.0,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Greater => 1.0,
                }));
            }
            0xFFFF_FE21 => {
                // Batch PAH11: Number.prototype.toPrecision.
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Value::Num(n) = recv else {
                    return Err(self.throw_class_str("TypeError: toPrecision on non-number"));
                };
                match argv.get(1) {
                    None | Some(Value::Void) => {
                        return Ok(Value::Str(anagama_interp::js_num_to_string(n)));
                    }
                    Some(pv) => {
                        let p = to_number_js(pv);
                        let pi = if p.is_nan() { 0.0 } else { p.trunc() };
                        if !(1.0..=100.0).contains(&pi) {
                            return Err(self.throw_class_str(
                                "RangeError: toPrecision precision out of range (subset 1..=100)",
                            ));
                        }
                        return Ok(Value::Str(anagama_interp::js_num_to_precision(
                            n,
                            pi as usize,
                        )));
                    }
                }
            }
            0xFFFF_FFC7 => {
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let Value::Num(n) = recv else {
                    return Err(self.throw_class_str("TypeError: toFixed on non-number"));
                };
                // Batch PAH26: JS ToIntegerOrInfinity (2.9 -> 2,
                // undefined/NaN -> 0); only the range is an error.
                let digits = argv.get(1).map(to_number_js).unwrap_or(0.0);
                let digits = if digits.is_nan() { 0.0 } else { digits.trunc() };
                if !(0.0..=100.0).contains(&digits) {
                    return Err(self.throw_class_str(
                        "RangeError: toFixed digits out of range (subset 0..=100)",
                    ));
                }
                let d = digits as usize;
                // Batch PAH28: exact rounding (ties judged on the exact
                // binary value, half-up on the magnitude); non-finite and
                // >=1e21 fall through to the JS number string.
                return Ok(Value::Str(anagama_interp::js_num_to_fixed(n, d)));
            }
            0xFFFF_FFC6 => {
                return Ok(Value::Bool(truthy(
                    &argv.first().cloned().unwrap_or(Value::Void),
                )));
            }
            0xFFFF_FFC5 => {
                // Number/String/Boolean.prototype.toString (Batch GJ).
                // Batch NH: numeric radix validated like JS
                // (undefined -> 10; NaN truncates to 0, which is
                // out of range unless no radix was given).
                let recv = argv.first().cloned().unwrap_or(Value::Void);
                let s = match &recv {
                    Value::Str(s) => s.clone(),
                    Value::Bool(b) => {
                        if *b {
                            "true".to_string()
                        } else {
                            "false".to_string()
                        }
                    }
                    Value::Num(n) => {
                        let radix_f = argv.get(1).map(to_number_js).unwrap_or(10.0);
                        let r = radix_f.trunc();
                        if r != 10.0 && !(2.0..=36.0).contains(&r) {
                            return Err(
                                self.throw_class_str("RangeError: radix must be between 2 and 36")
                            );
                        }
                        num_to_string_radix(*n, r as u32)
                    }
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: toString on unsupported receiver")
                        );
                    }
                };
                return Ok(Value::Str(s));
            }
            0xFFFF_FF59 => {
                // path.parse subset (Batch GA).
                let pth = match argv.first() {
                    Some(Value::Str(s)) => s.clone(),
                    _ => return Err(self.throw_class_str("TypeError: Path must be a string")),
                };
                let root = if pth.starts_with('/') { "/" } else { "" };
                let dir = match pth.rfind('/') {
                    Some(0) => "/".to_string(),
                    Some(i) => pth[..i].to_string(),
                    None => String::new(),
                };
                let base = pth.rsplit('/').next().unwrap_or("").to_string();
                let ext = match base.rfind('.') {
                    Some(0) | None => String::new(),
                    Some(i) => base[i..].to_string(),
                };
                let name = base[..base.len() - ext.len()].to_string();
                let obj = self.empty_obj();
                for (k, v) in [
                    ("root", Value::Str(root.to_string())),
                    ("dir", Value::Str(dir)),
                    ("base", Value::Str(base)),
                    ("ext", Value::Str(ext)),
                    ("name", Value::Str(name)),
                ] {
                    let _ = self.dyn_field_set(&obj, k, v);
                }
                return Ok(obj);
            }
            0xFFFF_FF5A => {
                // path.format subset (Batch GA).
                let get = |k: &str| -> String {
                    match argv.first() {
                        Some(Value::Obj { shape, fields }) => {
                            let names = self.shape_names(shape.get());
                            match names.iter().position(|n| n == k) {
                                Some(i) => fields
                                    .borrow()
                                    .get(i)
                                    .map(|v| v.to_display())
                                    .unwrap_or_default(),
                                None => String::new(),
                            }
                        }
                        _ => String::new(),
                    }
                };
                let dir = get("dir");
                let root = get("root");
                let base = get("base");
                let out = if !base.is_empty() {
                    if !dir.is_empty() {
                        format!("{dir}/{base}")
                    } else if !root.is_empty() {
                        format!("{root}{base}")
                    } else {
                        base.clone()
                    }
                } else {
                    let stem = format!("{}{}", get("name"), get("ext"));
                    if !dir.is_empty() {
                        format!("{dir}/{stem}")
                    } else if !root.is_empty() {
                        format!("{root}{stem}")
                    } else {
                        stem
                    }
                };
                return Ok(Value::Str(out));
            }
            0xFFFF_FF57 => {
                // path.resolve(...parts) against base_dir.
                let mut parts: Vec<String> = Vec::new();
                for a in argv {
                    let Value::Str(s) = a else {
                        return Err(self.throw_class_str("TypeError: Path must be a string"));
                    };
                    parts.push(s.clone());
                }
                let mut acc = String::new();
                for part in parts.iter().rev() {
                    if part.starts_with('/') {
                        acc = part.clone();
                        break;
                    }
                    if acc.is_empty() {
                        acc = part.clone();
                    } else {
                        acc = format!("{part}/{acc}");
                    }
                }
                if !acc.starts_with('/') {
                    let base = self.base_dir.to_string_lossy().to_string();
                    let base = if base.is_empty() {
                        ".".to_string()
                    } else {
                        base
                    };
                    acc = if acc.is_empty() {
                        base.clone()
                    } else {
                        format!("{base}/{acc}")
                    };
                }
                return Ok(Value::Str(posix_normalize(&acc)));
            }
            0xFFFF_FF60 => {
                // util.inherits(ctor, superCtor)
                let (ctor, sup) = match (argv.first(), argv.get(1)) {
                    (Some(Value::Fn(c)), Some(Value::Fn(s))) => (c.clone(), s.clone()),
                    _ => {
                        return Err(
                            self.throw_class_str("TypeError: inherits args must be functions")
                        );
                    }
                };
                let sup_proto = self.ensure_proto(&sup);
                let ctor_proto = self.ensure_proto(&ctor);
                if let Some(k) = Self::obj_key(&ctor_proto) {
                    self.proto_links.insert(k, sup_proto);
                }
                let _ = self.dyn_field_set(&ctor_proto, "constructor", Value::Fn(ctor.clone()));
                let _ = self.dyn_field_set(&Value::Fn(ctor.clone()), "super_", Value::Fn(sup));
                return Ok(Value::Void);
            }
            0xFFFF_FF61 => {
                // EventEmitter() called as plain function: new instance.
                let inst = self.new_emitter();
                return Ok(inst);
            }
            0xFFFF_FF62..=0xFFFF_FF68 => {
                return self.emitter_method(code, argv);
            }
            _ => {}
        }
        if code == 0xFFFF_FF50 {
            let input = match argv.first() {
                Some(Value::Str(s)) => s.clone(),
                Some(other) => other.to_display(),
                None => String::new(),
            };
            return Ok(self.url_parse(&input));
        }
        // Batch PAG Phase B: sentinel targeting — listed codes
        // coerce argv via ToPrimitive (number/string hint) before
        // the static builtin_call. Number.is* (FF01/02/03/FFBD)
        // excluded (no coercion, probe-verified).
        let converted: Vec<Value>;
        let argv: &[Value] = match code {
            0xFFFF_FF00
            | 0xFFFF_FF20..=0xFFFF_FF29
            | 0xFFFF_FFBC
            | 0xFFFF_FFE4
            | 0xFFFF_FF09
            | 0xFFFF_FFAE
            | 0xFFFF_FFB3
            | 0xFFFF_FFDE
            | 0xFFFF_FE22
            | 0xFFFF_FE23
            | 0xFFFF_FE24..=0xFFFF_FE2F
            | 0xFFFF_FE32..=0xFFFF_FE34
            | 0xFFFF_FF40
            | 0xFFFF_FF41 => {
                converted = argv
                    .iter()
                    .map(|a| self.to_number_vm(a).map(Value::Num))
                    .collect::<Result<Vec<_>, _>>()?;
                &converted
            }
            0xFFFF_FF42 | 0xFFFF_FF43 => {
                converted = argv
                    .iter()
                    .map(|a| self.to_string_vm(a).map(Value::Str))
                    .collect::<Result<Vec<_>, _>>()?;
                &converted
            }
            // String() indirect: string-hint except direct symbols
            // (String(sym) is "Symbol(desc)", never throws).
            0xFFFF_FF48 => {
                converted = argv
                    .iter()
                    .map(|a| {
                        if symbol_direct(a) {
                            Ok(a.clone())
                        } else {
                            self.to_string_vm(a).map(Value::Str)
                        }
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                &converted
            }
            0xFFFF_FF4D => {
                // Batch PAH3: Function ctor via sentinel value
                // position (direct-by-name calls lower to the
                // FunctionCtor byteinst; nested calls dispatch here).
                let mut strs: Vec<String> = Vec::new();
                for a in argv {
                    match a {
                        Value::Str(s) => strs.push(s.clone()),
                        _ => {
                            return Err(self
                                .throw_class_str("TypeError: Function arguments must be strings"));
                        }
                    }
                }
                let (params, body) = if strs.is_empty() {
                    (Vec::new(), String::new())
                } else {
                    let body = strs.pop().unwrap();
                    (strs, body)
                };
                if body.trim() == "return this" {
                    return Ok(Self::fn_with_captures(0xFFFF_FF08, vec![]));
                }
                let src = format!(
                    "function __anagama_anon({}) {{ {} }}",
                    params.join(","),
                    body
                );
                let before = self.extra_fns.len();
                self.compile_runtime_fn(&src, "__anagama_anon")?;
                let func = (self.module.functions.len() + before) as u32;
                return Ok(Value::Fn(Rc::new(anagama_interp::ClosureVal {
                    func,
                    captures: Rc::new(RefCell::new(Vec::new())),
                    proto: Rc::new(RefCell::new(None)),
                    props: Rc::new(RefCell::new(Vec::new())),
                })));
            }
            _ => argv,
        };
        // Batch PAH3 (Phase C boundary): String-channel errors
        // from the static builtin_call become catchable Throws
        // when class-prefixed; unprefixed stay fatal.
        match Self::builtin_call(code, argv) {
            Ok(v) => Ok(v),
            Err(e) => Err(self.throw_class_str(&e)),
        }
    }

    /// Buffer constructor sentinel (memoized, Batch GI Phase A):
    /// callable as Buffer(n) and `new Buffer(n)` (alloc forms).
    fn buffer_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFAF) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFAF);
        for (name, code) in [
            ("alloc", 0xFFFF_FF98u32),
            ("allocUnsafe", 0xFFFF_FF98),
            ("allocUnsafeSlow", 0xFFFF_FF98),
            ("from", 0xFFFF_FF99),
            ("concat", 0xFFFF_FF9A),
            ("byteLength", 0xFFFF_FF9B),
            ("isBuffer", 0xFFFF_FF9C),
            ("isEncoding", 0xFFFF_FF9D),
            // Batch D0-missing: static byte-order comparison.
            ("compare", 0xFFFF_FE4C),
        ] {
            let _ = self.dyn_field_set(&v, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FFAF, v.clone());
        v
    }

    /// Buffer instance prototype (methods as sentinel fields).
    fn buffer_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFAE) {
            return v.clone();
        }
        let ctor = self.buffer_ctor();
        // Batch NV: link the ctor's ensured proto itself so
        // `buf instanceof Buffer` identity holds (was a fresh
        // empty_obj, never matching ensure_proto).
        let m = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        for (name, code) in [
            ("toString", 0xFFFF_FFA0u32),
            ("slice", 0xFFFF_FFA1),
            ("equals", 0xFFFF_FFA2),
            // Batch D0-missing: in-place string write.
            ("write", 0xFFFF_FE4B),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        for name in ["values", "keys", "entries"] {
            let _ = self.dyn_field_set(
                &m,
                name,
                Self::fn_with_captures(0xFFFF_FFDF, vec![Value::Str(name.to_string())]),
            );
        }
        let _ = self.dyn_field_set(&m, "constructor", ctor);
        // Batch NV: Buffer inherits Uint8Array.prototype in
        // Node — chain the buffer proto to the u8 proto so
        // `buf instanceof Uint8Array` holds.
        let up = self.uint8_proto();
        if let Some(k) = Self::obj_key(&m) {
            self.proto_links.insert(k, up);
        }
        self.closure_cache0.insert(0xFFFF_FFAE, m.clone());
        m
    }

    /// Uint8Array ctor sentinel (Batch NT), memoized.
    fn uint8_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFA9) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFA9);
        let _ = self.dyn_field_set(&v, "BYTES_PER_ELEMENT", Value::Num(1.0));
        let _ = self.dyn_field_set(&v, "from", Self::sentinel_fn(0xFFFF_FFDA));
        let _ = self.dyn_field_set(&v, "of", Self::sentinel_fn(0xFFFF_FFDB));
        self.closure_cache0.insert(0xFFFF_FFA9, v.clone());
        v
    }

    /// Uint8Array prototype (Batch NT): the ctor's ensured
    /// proto itself (never a fresh empty_obj), so instanceof
    /// identity holds.
    fn uint8_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFDE) {
            return v.clone();
        }
        let ctor = self.uint8_ctor();
        let m = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        let _ = self.dyn_field_set(&m, "constructor", ctor);
        let _ = self.dyn_field_set(&m, "BYTES_PER_ELEMENT", Value::Num(1.0));
        for (name, code) in [
            ("set", 0xFFFF_FFAAu32),
            ("subarray", 0xFFFF_FFAB),
            ("slice", 0xFFFF_FFAC),
            ("fill", 0xFFFF_FFAD),
            ("toString", 0xFFFF_FFDC),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        for name in ["values", "keys", "entries"] {
            let _ = self.dyn_field_set(
                &m,
                name,
                Self::fn_with_captures(0xFFFF_FFDF, vec![Value::Str(name.to_string())]),
            );
        }
        self.closure_cache0.insert(0xFFFF_FFDE, m.clone());
        m
    }

    /// Box bytes as a Uint8Array (Arr tagged __anagama_uint8array).
    fn make_uint8(&mut self, bytes: &[u8]) -> Value {
        let mut av =
            anagama_interp::ArrVal::new(bytes.iter().map(|b| Value::Num(*b as f64)).collect());
        av.set_prop("__anagama_uint8array", Value::Bool(true));
        let v = Value::Arr(Rc::new(RefCell::new(av)));
        let proto = self.uint8_proto();
        if let Some(k) = Self::obj_key(&v) {
            self.proto_links.insert(k, proto);
        }
        v
    }

    /// Source bytes for Uint8Array construction (Batch NT):
    /// byte-backed copy, array elems, iterable elems, or
    /// array-like length+indices; strings yield empty
    /// (recorded Node quirk).
    fn uint8_bytes_from(&mut self, src: &Value) -> Result<Vec<u8>, DynFlow> {
        if let Some(b) = Self::byte_bytes(src) {
            return Ok(b);
        }
        match src {
            Value::Arr(a) => Ok(a.borrow().elems.iter().map(to_uint8).collect()),
            Value::Str(_) | Value::Null | Value::Void => Ok(Vec::new()),
            _ => {
                if let Ok(elems) = self.iterable_elems(src) {
                    return Ok(elems.iter().map(to_uint8).collect());
                }
                let len_f = to_number_js(&self.field_get_value(src, "length"));
                let len = if len_f.is_nan() || len_f < 0.0 {
                    0
                } else {
                    len_f.trunc() as usize
                };
                if len > 16_000_000 {
                    return Err(self.throw_class_str("RangeError: Invalid typed array length"));
                }
                let mut out = Vec::with_capacity(len);
                for i in 0..len {
                    out.push(to_uint8(&self.field_get_value(src, &i.to_string())));
                }
                Ok(out)
            }
        }
    }

    /// `new Uint8Array(...)` construction (Batch NT).
    fn uint8_ctor_dispatch(&mut self, argv: &[Value]) -> Result<Value, DynFlow> {
        let Some(first) = argv.first() else {
            return Ok(self.make_uint8(&[]));
        };
        match first {
            Value::Num(n) => {
                if n.is_nan() {
                    return Ok(self.make_uint8(&[]));
                }
                let t = n.trunc();
                if !n.is_finite() || t < 0.0 {
                    return Err(DynFlow::Throw(self.make_error(
                        0xFFFF_FF92,
                        &[Value::Str("Invalid typed array length".to_string())],
                    )));
                }
                if t > 16_000_000.0 {
                    return Err(DynFlow::Throw(self.make_error(
                        0xFFFF_FF92,
                        &[Value::Str(
                            "Invalid typed array length (subset cap)".to_string(),
                        )],
                    )));
                }
                Ok(self.make_uint8(&vec![0u8; t as usize]))
            }
            Value::Arr(a)
                if matches!(
                    a.borrow().prop("__anagama_arraybuffer"),
                    Some(Value::Bool(true))
                ) =>
            {
                let elems = a.borrow().elems.clone();
                let off_f = argv.get(1).map(to_number_js).unwrap_or(0.0);
                let off = if off_f.is_nan() { 0.0 } else { off_f.trunc() };
                if off < 0.0 || off > elems.len() as f64 {
                    return Err(DynFlow::Throw(self.make_error(
                        0xFFFF_FF92,
                        &[Value::Str("Invalid typed array length".to_string())],
                    )));
                }
                let rem = elems.len() as f64 - off;
                let len_f = argv.get(2).map(to_number_js).unwrap_or(rem);
                let len = if len_f.is_nan() { 0.0 } else { len_f.trunc() };
                if len < 0.0 || off + len > elems.len() as f64 {
                    return Err(DynFlow::Throw(self.make_error(
                        0xFFFF_FF92,
                        &[Value::Str("Invalid typed array length".to_string())],
                    )));
                }
                let bytes: Vec<u8> = elems[off as usize..(off + len) as usize]
                    .iter()
                    .map(to_uint8)
                    .collect();
                let v = self.make_uint8(&bytes);
                if let Value::Arr(av) = &v {
                    av.borrow_mut()
                        .set_prop("__anagama_u8_buffer", first.clone());
                    av.borrow_mut()
                        .set_prop("__anagama_u8_byteOffset", Value::Num(off));
                }
                Ok(v)
            }
            _ => {
                let bytes = self.uint8_bytes_from(first)?;
                Ok(self.make_uint8(&bytes))
            }
        }
    }

    /// Box bytes as a Buffer (Arr tagged __anagama_buffer, Batch GI).
    fn make_buffer(&mut self, bytes: &[u8]) -> Value {
        let mut av =
            anagama_interp::ArrVal::new(bytes.iter().map(|b| Value::Num(*b as f64)).collect());
        av.set_prop("__anagama_buffer", Value::Bool(true));
        let v = Value::Arr(Rc::new(RefCell::new(av)));
        let proto = self.buffer_proto();
        if let Some(k) = Self::obj_key(&v) {
            self.proto_links.insert(k, proto);
        }
        v
    }

    /// Extract bytes from a Buffer value (tagged Arr).
    fn buffer_bytes(v: &Value) -> Option<Vec<u8>> {
        let Value::Arr(a) = v else { return None };
        let b = a.borrow();
        if !matches!(b.prop("__anagama_buffer"), Some(Value::Bool(true))) {
            return None;
        }
        Some(b.elems.iter().map(to_uint8).collect())
    }

    /// Batch NT: Uint8Array tag predicate (distinct from
    /// __anagama_buffer so Buffer.isBuffer stays false for u8).
    fn is_uint8(v: &Value) -> bool {
        let Value::Arr(a) = v else {
            return false;
        };
        matches!(
            a.borrow().prop("__anagama_uint8array"),
            Some(Value::Bool(true))
        )
    }

    fn uint8_bytes(v: &Value) -> Option<Vec<u8>> {
        if !Self::is_uint8(v) {
            return None;
        }
        let Value::Arr(a) = v else {
            return None;
        };
        Some(a.borrow().elems.iter().map(to_uint8).collect())
    }

    /// Bytes from either byte-backed kind (Buffer or u8).
    fn byte_bytes(v: &Value) -> Option<Vec<u8>> {
        Self::buffer_bytes(v).or_else(|| Self::uint8_bytes(v))
    }

    /// `buffer` module object (Batch GI): namespace forwarding
    /// to the Buffer constructor sentinel fields.
    fn builtin_buffer_module(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF17) {
            return v.clone();
        }
        let ctor = self.buffer_ctor();
        let m = self.empty_obj();
        for (name, code) in [
            ("alloc", 0xFFFF_FF98u32),
            ("from", 0xFFFF_FF99),
            ("concat", 0xFFFF_FF9A),
            ("byteLength", 0xFFFF_FF9B),
            ("isBuffer", 0xFFFF_FF9C),
            ("isEncoding", 0xFFFF_FF9D),
            ("compare", 0xFFFF_FE4C),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        let _ = self.dyn_field_set(&m, "Buffer", ctor.clone());
        let _ = self.dyn_field_set(&m, "default", ctor);
        self.closure_cache0.insert(0xFFFF_FF17, m.clone());
        m
    }

    /// Buffer alloc-from-size (shared by Buffer()/new Buffer()).
    fn buffer_alloc_dispatch(&mut self, argv: &[Value]) -> Value {
        let n = argv.first().map(to_number_js).unwrap_or(0.0).max(0.0) as usize;
        let fill = argv
            .get(1)
            .map(|v| match v {
                Value::Str(s) => s.bytes().next().unwrap_or(0),
                other => to_number_js(other) as u8,
            })
            .unwrap_or(0);
        let p = self.buffer_proto();
        let mut av = anagama_interp::ArrVal::new(vec![Value::Num(fill as f64); n]);
        av.set_prop("__anagama_buffer", Value::Bool(true));
        let v = Value::Arr(Rc::new(RefCell::new(av)));
        if let Some(k) = Self::obj_key(&v) {
            self.proto_links.insert(k, p);
        }
        v
    }

    /// `process` global subset (Batch GI): argv/env/version/
    /// platform data + cwd() sentinel. env is a creation-time
    /// snapshot of the host environment (documented subset).
    fn builtin_process(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF16) {
            return v.clone();
        }
        let m = self.empty_obj();
        let argv: Vec<Value> = vec![
            Value::Str("anagama".to_string()),
            Value::Str(self.base_dir.to_string_lossy().to_string()),
        ];
        let _ = self.dyn_field_set(
            &m,
            "argv",
            Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(argv)))),
        );
        let env = self.empty_obj();
        for (k, v) in std::env::vars() {
            let _ = self.dyn_field_set(&env, &k, Value::Str(v));
        }
        let _ = self.dyn_field_set(&m, "env", env);
        let _ = self.dyn_field_set(&m, "version", Value::Str("v0.0.0-anagama".to_string()));
        let _ = self.dyn_field_set(&m, "platform", Value::Str("darwin".to_string()));
        let _ = self.dyn_field_set(&m, "cwd", Self::sentinel_fn(0xFFFF_FF96));
        let _ = self.dyn_field_set(&m, "getuid", Self::sentinel_fn(0xFFFF_FFA3));
        let _ = self.dyn_field_set(&m, "getgid", Self::sentinel_fn(0xFFFF_FFA4));
        let _ = self.dyn_field_set(&m, "nextTick", Self::sentinel_fn(0xFFFF_FFD1));
        self.closure_cache0.insert(0xFFFF_FF16, m.clone());
        m
    }

    /// Node `path` builtin (posix subset, Batch GA).
    /// Minimal `os` module shim (Batch PAH10): platform() plus
    /// EOL; other members read undefined (subset recorded).
    fn builtin_os(&mut self) -> Value {
        let m = self.empty_obj();
        let _ = self.dyn_field_set(&m, "platform", Self::sentinel_fn(0xFFFF_FE20));
        let _ = self.dyn_field_set(&m, "EOL", Value::Str("\n".into()));
        m
    }

    fn builtin_path(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF13) {
            return v.clone();
        }
        let m = self.empty_obj();
        for (name, code) in [
            ("join", 0xFFFF_FF52u32),
            ("dirname", 0xFFFF_FF53),
            ("basename", 0xFFFF_FF54),
            ("extname", 0xFFFF_FF55),
            ("isAbsolute", 0xFFFF_FF56),
            ("resolve", 0xFFFF_FF57),
            ("normalize", 0xFFFF_FF58),
            ("parse", 0xFFFF_FF59),
            ("format", 0xFFFF_FF5A),
            ("relative", 0xFFFF_FF5B),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        let _ = self.dyn_field_set(&m, "sep", Value::Str("/".to_string()));
        let _ = self.dyn_field_set(&m, "delimiter", Value::Str(":".to_string()));
        let _ = self.dyn_field_set(&m, "posix", m.clone());
        self.closure_cache0.insert(0xFFFF_FF13, m.clone());
        m
    }

    /// Node `util` builtin shim (Batch GA): inherits only.
    fn builtin_util(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF14) {
            return v.clone();
        }
        let m = self.empty_obj();
        let _ = self.dyn_field_set(&m, "inherits", Self::sentinel_fn(0xFFFF_FF60));
        let _ = self.dyn_field_set(&m, "format", Self::sentinel_fn(0xFFFF_FF97));
        self.closure_cache0.insert(0xFFFF_FF14, m.clone());
        m
    }

    /// Fresh EventEmitter instance linked to the EE prototype.
    fn new_emitter(&mut self) -> Value {
        let ctor = match self.closure_cache0.get(&0xFFFF_FF61) {
            Some(v) => match v {
                Value::Fn(cl) => cl.clone(),
                _ => unreachable!(),
            },
            None => {
                let cl = Rc::new(anagama_interp::ClosureVal {
                    func: 0xFFFF_FF61,
                    captures: Rc::new(RefCell::new(Vec::new())),
                    proto: Rc::new(RefCell::new(None)),
                    props: Rc::new(RefCell::new(Vec::new())),
                });
                self.closure_cache0
                    .insert(0xFFFF_FF61, Value::Fn(cl.clone()));
                cl
            }
        };
        let proto = self.ensure_proto(&ctor);
        let inst = self.empty_obj();
        if let Some(k) = Self::obj_key(&inst) {
            self.proto_links.insert(k, proto);
        }
        inst
    }

    /// Node `events` builtin shim (Batch GA): EventEmitter ctor
    /// (also the module.exports default, with .EventEmitter).
    fn builtin_events(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF15) {
            return v.clone();
        }
        let _ = self.new_emitter();
        let ctor = match self.closure_cache0.get(&0xFFFF_FF61).unwrap() {
            Value::Fn(cl) => cl.clone(),
            _ => unreachable!(),
        };
        let proto = self.ensure_proto(&ctor);
        for (name, code) in [
            ("on", 0xFFFF_FF62u32),
            ("addListener", 0xFFFF_FF62),
            ("once", 0xFFFF_FF63),
            ("emit", 0xFFFF_FF64),
            ("removeListener", 0xFFFF_FF65),
            ("off", 0xFFFF_FF65),
            ("removeAllListeners", 0xFFFF_FF66),
            ("listenerCount", 0xFFFF_FF67),
            ("listeners", 0xFFFF_FF68),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(code));
        }
        let ctor_val = self.closure_cache0.get(&0xFFFF_FF61).unwrap().clone();
        let _ = self.dyn_field_set(&ctor_val, "EventEmitter", ctor_val.clone());
        let _ = self.dyn_field_set(&ctor_val, "default", ctor_val.clone());
        self.closure_cache0.insert(0xFFFF_FF15, ctor_val.clone());
        ctor_val
    }

    /// EventEmitter methods (Batch GA) via the listener table.
    /// argv[0] is the receiver (supplied explicitly by the
    /// CallValueThis-style dispatch below).
    fn emitter_method(&mut self, code: u32, argv: &[Value]) -> Result<Value, DynFlow> {
        let recv = argv.first().cloned().unwrap_or(Value::Void);
        let Some(key) = Self::obj_key(&recv) else {
            return Err(self.throw_class_str("TypeError: emitter method on non-object"));
        };
        let ty_of = |i: usize| -> String {
            match argv.get(i) {
                Some(Value::Str(s)) => s.clone(),
                _ => String::new(),
            }
        };
        match code {
            0xFFFF_FF62 | 0xFFFF_FF63 => {
                let ty = ty_of(1);
                let cb = argv.get(2).cloned().unwrap_or(Value::Void);
                let once = code == 0xFFFF_FF63;
                let is_stream = self.stream_states.contains_key(&key);
                self.emitter_listeners.entry(key).or_default().push((
                    ty.clone(),
                    cb.clone(),
                    cb,
                    once,
                ));
                if is_stream && ty == "data" {
                    if let Some(st) = self.stream_states.get_mut(&key) {
                        st.flowing = true;
                    }
                    self.microtasks.push_back(Job::StreamPump { key });
                }
                Ok(recv)
            }
            0xFFFF_FF64 => {
                let ty = ty_of(1);
                let entries = self
                    .emitter_listeners
                    .get(&key)
                    .cloned()
                    .unwrap_or_default();
                let matching: Vec<(Value, Value, bool)> = entries
                    .iter()
                    .filter(|(t, _, _, _)| *t == ty)
                    .map(|(_, orig, cb, once)| (orig.clone(), cb.clone(), *once))
                    .collect();
                if matching.is_empty() {
                    return Ok(Value::Bool(false));
                }
                if matching.iter().any(|(_, _, once)| *once)
                    && let Some(list) = self.emitter_listeners.get_mut(&key)
                {
                    list.retain(|(t, _, _, once)| !(*t == ty && *once));
                }
                for (_, cb, _) in &matching {
                    self.call_fn_value(cb, &argv[2..])?;
                }
                Ok(Value::Bool(true))
            }
            0xFFFF_FF65 => {
                let ty = ty_of(1);
                let target = argv.get(2).cloned().unwrap_or(Value::Void);
                if let Some(list) = self.emitter_listeners.get_mut(&key)
                    && let Some(pos) = list
                        .iter()
                        .position(|(t, orig, _, _)| *t == ty && dyn_eq(orig, &target))
                {
                    list.remove(pos);
                }
                Ok(recv)
            }
            0xFFFF_FF66 => {
                let ty = argv.get(1).cloned();
                if let Some(list) = self.emitter_listeners.get_mut(&key) {
                    match &ty {
                        Some(Value::Str(t)) => list.retain(|(x, _, _, _)| x != t),
                        _ => list.clear(),
                    }
                }
                Ok(recv)
            }
            0xFFFF_FF67 => {
                let ty = ty_of(1);
                let n = self
                    .emitter_listeners
                    .get(&key)
                    .map(|l| l.iter().filter(|(t, _, _, _)| *t == ty).count())
                    .unwrap_or(0);
                Ok(Value::Num(n as f64))
            }
            0xFFFF_FF68 => {
                let ty = ty_of(1);
                let fns: Vec<Value> = self
                    .emitter_listeners
                    .get(&key)
                    .map(|l| {
                        l.iter()
                            .filter(|(t, _, _, _)| *t == ty)
                            .map(|(_, orig, _, _)| orig.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(Value::Arr(Rc::new(RefCell::new(
                    anagama_interp::ArrVal::new(fns),
                ))))
            }
            _ => Err(format!("D0: unknown emitter method code {code:#x}").into()),
        }
    }

    /// Error-family constructor sentinel (memoized, Batch GE):
    /// idx 0=Error 1=TypeError 2=RangeError 3=SyntaxError
    /// 4=ReferenceError 5=URIError; codes FF90+idx.
    fn error_ctor(&mut self, idx: u8) -> Value {
        let code = 0xFFFF_FF90 + idx as u32;
        if let Some(v) = self.closure_cache0.get(&code) {
            return v.clone();
        }
        let v = Self::sentinel_fn(code);
        self.closure_cache0.insert(code, v.clone());
        v
    }

    /// Batch PAH3 (Phase B): prefixed fatal string -> catchable
    /// Throw of the named error class (message prefix stripped).
    /// Unknown prefixes (QuotaExceededError, internals) stay fatal.
    fn throw_class_str(&mut self, s: &str) -> DynFlow {
        let (code, msg) = match s.split_once(": ") {
            Some(("TypeError", m)) => (0xFFFF_FF91, m),
            Some(("RangeError", m)) => (0xFFFF_FF92, m),
            Some(("SyntaxError", m)) => (0xFFFF_FF93, m),
            Some(("ReferenceError", m)) => (0xFFFF_FF94, m),
            Some(("URIError", m)) => (0xFFFF_FF95, m),
            Some(("Error", m)) => (0xFFFF_FF90, m),
            _ => return DynFlow::Error(s.to_string()),
        };
        DynFlow::Throw(self.make_error(code, &[Value::Str(msg.to_string())]))
    }

    /// Build an Error object: {message, name} + proto link to
    /// the constructor's prototype (Batch GE).
    fn make_error(&mut self, code: u32, argv: &[Value]) -> Value {
        let name = match code {
            0xFFFF_FF90 => "Error",
            0xFFFF_FF91 => "TypeError",
            0xFFFF_FF92 => "RangeError",
            0xFFFF_FF93 => "SyntaxError",
            0xFFFF_FF94 => "ReferenceError",
            _ => "URIError",
        };
        let obj = self.empty_obj();
        let ctor = match self.closure_cache0.get(&code) {
            Some(Value::Fn(cl)) => cl.clone(),
            _ => {
                let v = Self::sentinel_fn(code);
                self.closure_cache0.insert(code, v.clone());
                match &v {
                    Value::Fn(cl) => cl.clone(),
                    _ => unreachable!(),
                }
            }
        };
        let proto = self.ensure_proto(&ctor);
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto.clone());
        }
        let msg = match argv.first() {
            Some(Value::Str(s)) => s.clone(),
            Some(other) => other.to_display(),
            None => String::new(),
        };
        let ctor_val = self
            .closure_cache0
            .get(&code)
            .cloned()
            .unwrap_or(Value::Void);
        if !matches!(ctor_val, Value::Void) {
            let _ = self.dyn_field_set(&proto, "constructor", ctor_val);
        }
        let _ = self.dyn_field_set(&obj, "message", Value::Str(msg));
        let _ = self.dyn_field_set(&obj, "name", Value::Str(name.to_string()));
        // Batch NJ: Error options {cause} (own prop only).
        if let Some(Value::Obj { shape, fields }) = argv.get(1) {
            let names = self.shape_names(shape.get());
            if let Some(i) = names.iter().position(|n| n == "cause") {
                let cause = fields.borrow().get(i).cloned().unwrap_or(Value::Void);
                let _ = self.dyn_field_set(&obj, "cause", cause);
            }
        }
        obj
    }

    /// Promise.any rejection value (Batch D0-missing): an
    /// AggregateError-like Error carrying Node's exact message and
    /// the per-input rejection reasons under `errors`.
    fn make_aggregate_error(&mut self, reasons: Vec<Value>) -> Value {
        let err = self.make_error(
            0xFFFF_FF90,
            &[Value::Str("All promises were rejected".to_string())],
        );
        let _ = self.dyn_field_set(&err, "name", Value::Str("AggregateError".to_string()));
        let _ = self.dyn_field_set(&err, "errors", Self::arr_value(reasons));
        err
    }

    /// Field read helper (own + proto chain) for stream wiring.
    fn field_get_value(&self, obj: &Value, name: &str) -> Value {
        match obj {
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                match names.iter().position(|n| n == name) {
                    Some(i) => fields.borrow().get(i).cloned().unwrap_or(Value::Void),
                    None => self.proto_lookup(obj, name, 0),
                }
            }
            Value::Fn(cl) => {
                if name == "prototype" {
                    cl.proto.borrow().clone().unwrap_or(Value::Void)
                } else {
                    cl.props
                        .borrow()
                        .iter()
                        .rev()
                        .find(|(n, _)| n == name)
                        .map(|(_, v)| v.clone())
                        .unwrap_or(Value::Void)
                }
            }
            Value::Arr(a) => a.borrow().prop(name).unwrap_or(Value::Void),
            _ => Value::Void,
        }
    }

    /// Fire local listeners for `ty` (stream pump helper).
    fn emit_local(&mut self, obj: &Value, ty: &str, args: &[Value]) -> Result<bool, DynFlow> {
        let Some(key) = Self::obj_key(obj) else {
            return Ok(false);
        };
        let entries = self
            .emitter_listeners
            .get(&key)
            .cloned()
            .unwrap_or_default();
        let matching: Vec<Value> = entries
            .iter()
            .filter(|(t, _, _, _)| t == ty)
            .map(|(_, _, cb, _)| cb.clone())
            .collect();
        if matching.is_empty() {
            return Ok(false);
        }
        if entries.iter().any(|(t, _, _, once)| t == ty && *once)
            && let Some(list) = self.emitter_listeners.get_mut(&key)
        {
            list.retain(|(t, _, _, once)| !(t == ty && *once));
        }
        for cb in &matching {
            self.call_fn_value(cb, args)?;
        }
        Ok(true)
    }

    /// Stream prototype for a ctor code (memoized per code).
    fn stream_proto(&mut self, code: u32) -> Value {
        if let Some(v) = self.closure_cache0.get(&(code ^ 0x1111_1111)) {
            return v.clone();
        }
        let ctor = Self::sentinel_fn(code);
        self.closure_cache0.insert(code, ctor.clone());
        let cl = match &ctor {
            Value::Fn(cl) => cl.clone(),
            _ => unreachable!(),
        };
        let proto = self.ensure_proto(&cl);
        for (name, mcode) in [
            ("read", 0xFFFF_FFE7u32),
            ("pipe", 0xFFFF_FFE8),
            ("write", 0xFFFF_FFE9),
            ("end", 0xFFFF_FFEA),
            ("on", 0xFFFF_FF62),
            ("addListener", 0xFFFF_FF62),
            ("once", 0xFFFF_FF63),
            ("emit", 0xFFFF_FF64),
            ("removeListener", 0xFFFF_FF65),
            ("off", 0xFFFF_FF65),
            ("removeAllListeners", 0xFFFF_FF66),
            ("listenerCount", 0xFFFF_FF67),
            ("listeners", 0xFFFF_FF68),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(mcode));
        }
        self.closure_cache0
            .insert(code ^ 0x1111_1111, proto.clone());
        proto
    }

    /// Fresh stream instance for a ctor code (Batch GR).
    fn new_stream(&mut self, code: u32) -> Value {
        let proto = self.stream_proto(code);
        let inst = self.empty_obj();
        if let Some(k) = Self::obj_key(&inst) {
            self.proto_links.insert(k, proto);
            self.stream_states.insert(
                k,
                StreamState {
                    obj: inst.clone(),
                    chunks: std::collections::VecDeque::new(),
                    flowing: false,
                    ended: false,
                    ended_emitted: false,
                    dest: None,
                },
            );
        }
        inst
    }

    /// `stream` module (Batch GR): ctor sentinels + Readable.from.
    fn builtin_stream(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF1A) {
            return v.clone();
        }
        let m = self.empty_obj();
        for (name, code) in [
            ("Readable", 0xFFFF_FFE0u32),
            ("Writable", 0xFFFF_FFE1),
            ("Transform", 0xFFFF_FFE2),
            ("PassThrough", 0xFFFF_FFE3),
            ("Duplex", 0xFFFF_FFE5),
        ] {
            let ctor = Self::sentinel_fn(code);
            self.closure_cache0.insert(code, ctor.clone());
            let _ = self.dyn_field_set(&m, name, ctor);
        }
        let readable = self.closure_cache0.get(&0xFFFF_FFE0).unwrap().clone();
        let _ = self.dyn_field_set(&readable, "from", Self::sentinel_fn(0xFFFF_FFE6));
        let _ = self.dyn_field_set(&m, "Stream", readable);
        self.closure_cache0.insert(0xFFFF_FF1A, m.clone());
        m
    }

    /// `zlib` module stub (Batch GR): gzip-family ctors are
    /// PassThrough placeholders (no compression — documented).
    fn builtin_zlib(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF1B) {
            return v.clone();
        }
        let m = self.empty_obj();
        for name in [
            "Gzip",
            "Inflate",
            "Deflate",
            "Unzip",
            "Gunzip",
            "InflateRaw",
            "DeflateRaw",
        ] {
            let ctor = Self::sentinel_fn(0xFFFF_FFE2);
            self.closure_cache0.insert(0xFFFF_FFE2, ctor.clone());
            let _ = self.dyn_field_set(&m, name, ctor);
        }
        for name in [
            "createGzip",
            "createInflate",
            "createDeflate",
            "createUnzip",
            "createGunzip",
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(0xFFFF_FFE2));
        }
        self.closure_cache0.insert(0xFFFF_FF1B, m.clone());
        m
    }

    /// Node `crypto` builtin subset (Batch GJ): createHash only.
    fn builtin_crypto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF18) {
            return v.clone();
        }
        let m = self.empty_obj();
        let _ = self.dyn_field_set(&m, "createHash", Self::sentinel_fn(0xFFFF_FFB0));
        let _ = self.dyn_field_set(&m, "randomUUID", Self::sentinel_fn(0xFFFF_FFA6));
        let _ = self.dyn_field_set(&m, "getRandomValues", Self::sentinel_fn(0xFFFF_FFDD));
        self.closure_cache0.insert(0xFFFF_FF18, m.clone());
        m
    }

    /// Hash instance prototype (update/digest sentinels).
    fn hash_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFB3) {
            return v.clone();
        }
        let m = self.empty_obj();
        let _ = self.dyn_field_set(&m, "update", Self::sentinel_fn(0xFFFF_FFB1));
        let _ = self.dyn_field_set(&m, "digest", Self::sentinel_fn(0xFFFF_FFB2));
        self.closure_cache0.insert(0xFFFF_FFB3, m.clone());
        m
    }

    /// Build a Stats value from host metadata (Batch MJ).
    fn fs_stat_value(&mut self, path: &str) -> Result<Value, DynFlow> {
        let host = self
            .host
            .as_mut()
            .ok_or_else(|| DynFlow::Error("fs.stat unavailable (no host bound)".into()))?;
        let st = host.stat(path).map_err(DynFlow::Error)?;
        let obj = self.empty_obj();
        let _ = self.dyn_field_set(&obj, "mode", Value::Num(st.mode as f64));
        let _ = self.dyn_field_set(&obj, "uid", Value::Num(st.uid as f64));
        let _ = self.dyn_field_set(&obj, "gid", Value::Num(st.gid as f64));
        let _ = self.dyn_field_set(&obj, "size", Value::Num(st.size as f64));
        let _ = self.dyn_field_set(&obj, "__anagama_stat_isfile", Value::Bool(st.is_file));
        let _ = self.dyn_field_set(&obj, "__anagama_stat_isdir", Value::Bool(st.is_dir));
        let _ = self.dyn_field_set(&obj, "isFile", Self::sentinel_fn(0xFFFF_FF1F));
        let _ = self.dyn_field_set(&obj, "isDirectory", Self::sentinel_fn(0xFFFF_FF5F));
        Ok(obj)
    }

    /// Node `fs` builtin subset (Batch GJ): Stats ctor +
    /// readFileSync/existsSync via host; rest explicit misses.
    fn builtin_fs(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF19) {
            return v.clone();
        }
        let m = self.empty_obj();
        let stats = Self::sentinel_fn(0xFFFF_FFC0);
        self.closure_cache0.insert(0xFFFF_FFC0, stats.clone());
        let _ = self.dyn_field_set(&m, "Stats", stats);
        let _ = self.dyn_field_set(&m, "readFileSync", Self::sentinel_fn(0xFFFF_FFC1));
        let _ = self.dyn_field_set(&m, "existsSync", Self::sentinel_fn(0xFFFF_FFC2));
        let _ = self.dyn_field_set(&m, "ReadStream", Self::sentinel_fn(0xFFFF_FFE7));
        // Batch MJ: statSync/stat via host.stat.
        let _ = self.dyn_field_set(&m, "statSync", Self::sentinel_fn(0xFFFF_FF5D));
        let _ = self.dyn_field_set(&m, "stat", Self::sentinel_fn(0xFFFF_FF5E));
        self.closure_cache0.insert(0xFFFF_FF19, m.clone());
        m
    }

    /// Node `http` builtin subset (Batch GT): METHODS list.
    fn builtin_http(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF1C) {
            return v.clone();
        }
        let methods = [
            "ACL",
            "BIND",
            "CHECKOUT",
            "CONNECT",
            "COPY",
            "DELETE",
            "GET",
            "HEAD",
            "LINK",
            "LOCK",
            "M-SEARCH",
            "MERGE",
            "MKACTIVITY",
            "MKCALENDAR",
            "MKCOL",
            "MOVE",
            "NOTIFY",
            "OPTIONS",
            "PATCH",
            "POST",
            "PROPFIND",
            "PROPPATCH",
            "PURGE",
            "PUT",
            "QUERY",
            "REBIND",
            "REPORT",
            "SEARCH",
            "SOURCE",
            "SUBSCRIBE",
            "TRACE",
            "UNBIND",
            "UNLINK",
            "UNLOCK",
            "UNSUBSCRIBE",
        ];
        let arr = Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(
            methods.iter().map(|m| Value::Str(m.to_string())).collect(),
        ))));
        let m = self.empty_obj();
        let _ = self.dyn_field_set(&m, "METHODS", arr);
        self.closure_cache0.insert(0xFFFF_FF1C, m.clone());
        m
    }

    /// Node `url` builtin module shim (Batch FY): { parse, Url }.
    fn builtin_url(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF12) {
            return v.clone();
        }
        let url_fn = Self::sentinel_fn(0xFFFF_FF51);
        self.closure_cache0.insert(0xFFFF_FF51, url_fn.clone());
        let m = self.empty_obj();
        let _ = self.dyn_field_set(&m, "parse", Self::sentinel_fn(0xFFFF_FF50));
        let _ = self.dyn_field_set(&m, "Url", url_fn);
        self.closure_cache0.insert(0xFFFF_FF12, m.clone());
        m
    }

    /// Legacy url.parse subset (Batch FY): scheme/slashes/auth/
    /// host/port/hostname/hash/search/query/pathname/path/href.
    fn url_parse(&mut self, input: &str) -> Value {
        let mut rest = input.to_string();
        let mut hash: Option<String> = None;
        if let Some(i) = rest.find('#') {
            hash = Some(rest[i..].to_string());
            rest.truncate(i);
        }
        let mut protocol: Option<String> = None;
        if let Some(i) = rest.find(':') {
            let cand = &rest[..i];
            let valid = !cand.is_empty()
                && cand
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_alphabetic())
                    .unwrap_or(false)
                && cand
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
            // A colon after a '/' is path, not scheme.
            let slash = rest.find('/');
            if valid && slash.map(|s| i < s).unwrap_or(true) {
                protocol = Some(format!("{}:", cand.to_lowercase()));
                rest = rest[i + 1..].to_string();
            }
        }
        let mut slashes = false;
        let mut auth: Option<String> = None;
        let mut host: Option<String> = None;
        let mut port: Option<String> = None;
        let mut hostname: Option<String> = None;
        if let Some(after) = rest.strip_prefix("//") {
            slashes = true;
            let end = after.find(['/', '?']).unwrap_or(after.len());
            let authority = &after[..end];
            let hostport = match authority.rfind('@') {
                Some(at) => {
                    auth = Some(authority[..at].to_string());
                    &authority[at + 1..]
                }
                None => authority,
            };
            match hostport.rfind(':') {
                Some(ci)
                    if hostport[ci + 1..].chars().all(|c| c.is_ascii_digit())
                        && !hostport[ci + 1..].is_empty() =>
                {
                    hostname = Some(hostport[..ci].to_string());
                    port = Some(hostport[ci + 1..].to_string());
                }
                _ => hostname = Some(hostport.to_string()),
            }
            host = Some(hostport.to_string());
            rest = after[end..].to_string();
        }
        let mut search: Option<String> = None;
        let mut query: Option<String> = None;
        let pathname_part = match rest.find('?') {
            Some(q) => {
                search = Some(rest[q..].to_string());
                query = Some(rest[q + 1..].to_string());
                rest[..q].to_string()
            }
            None => rest.clone(),
        };
        let pathname: Option<String> = if pathname_part.is_empty() {
            if host.is_some() {
                Some("/".to_string())
            } else {
                None
            }
        } else {
            Some(pathname_part)
        };
        let path = match (&pathname, &search) {
            (Some(p), Some(s)) => Some(format!("{p}{s}")),
            (Some(p), None) => Some(p.clone()),
            (None, Some(s)) => Some(s.clone()),
            (None, None) => None,
        };
        let opt_str = |o: &Option<String>| -> Value {
            match o {
                Some(s) => Value::Str(s.clone()),
                None => Value::Null,
            }
        };
        let obj = self.empty_obj();
        for (k, v) in [
            ("protocol", opt_str(&protocol)),
            ("slashes", Value::Bool(slashes)),
            ("auth", opt_str(&auth)),
            ("host", opt_str(&host)),
            ("port", opt_str(&port)),
            ("hostname", opt_str(&hostname)),
            ("hash", opt_str(&hash)),
            ("search", opt_str(&search)),
            ("query", opt_str(&query)),
            ("pathname", opt_str(&pathname)),
            ("path", opt_str(&path)),
            ("href", Value::Str(input.to_string())),
        ] {
            let _ = self.dyn_field_set(&obj, k, v);
        }
        obj
    }

    /// Sentinel fn carrying captures (Batch GQ promise steps).
    fn fn_with_captures(code: u32, caps: Vec<Value>) -> Value {
        Value::Fn(Rc::new(anagama_interp::ClosureVal {
            func: code,
            captures: Rc::new(RefCell::new(caps)),
            proto: Rc::new(RefCell::new(None)),
            props: Rc::new(RefCell::new(Vec::new())),
        }))
    }

    /// String constructor sentinel (memoized, Batch GV).
    /// WeakMap constructor sentinel (memoized, Batch LK).
    fn weakmap_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFFD) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFFD);
        self.closure_cache0.insert(0xFFFF_FFFD, v.clone());
        v
    }

    /// WeakSet constructor sentinel (memoized, Batch LK).
    fn weakset_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFFE) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFFE);
        self.closure_cache0.insert(0xFFFF_FFFE, v.clone());
        v
    }

    /// WeakMap.prototype (ctor's ensured proto, Batch LK).
    fn weakmap_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE02) {
            return v.clone();
        }
        let ctor = self.weakmap_ctor();
        let proto = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        for (name, code) in [
            ("get", 0xFFFF_FF2Au32),
            ("set", 0xFFFF_FF2B),
            ("has", 0xFFFF_FF2C),
            ("delete", 0xFFFF_FF2D),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FE02, proto.clone());
        proto
    }

    /// WeakSet.prototype (ctor's ensured proto, Batch LK).
    fn weakset_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE03) {
            return v.clone();
        }
        let ctor = self.weakset_ctor();
        let proto = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        for (name, code) in [
            ("add", 0xFFFF_FF2Eu32),
            ("has", 0xFFFF_FF2C),
            ("delete", 0xFFFF_FF2D),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FE03, proto.clone());
        proto
    }

    /// Allocate a WeakMap holder (Batch LK).
    fn weak_key_of(v: &Value) -> Option<WeakKey> {
        match v {
            Value::Obj { fields, shape, .. } => Some(WeakKey::Obj {
                fields: Rc::downgrade(fields),
                shape: Rc::downgrade(shape),
            }),
            Value::Arr(a) => Some(WeakKey::Arr(Rc::downgrade(a))),
            Value::Fn(cl) => Some(WeakKey::Fn(Rc::downgrade(cl))),
            Value::ObjRt {
                heap, rref, shape, ..
            } => Some(WeakKey::ObjRt {
                heap: Rc::downgrade(heap),
                rref: *rref,
                shape: shape.clone(),
            }),
            Value::Cell(c) => {
                let inner = c.borrow().clone();
                Self::weak_key_of(&inner)
            }
            _ => None,
        }
    }

    fn weak_key_alive(k: &WeakKey) -> bool {
        match k {
            WeakKey::Obj { fields: w, .. } => w.upgrade().is_some(),
            WeakKey::Arr(w) => w.upgrade().is_some(),
            WeakKey::Fn(w) => w.upgrade().is_some(),
            WeakKey::ObjRt { heap, rref, .. } => heap
                .upgrade()
                .map(|h| !h.borrow().is_dead(*rref))
                .unwrap_or(false),
        }
    }

    fn weak_key_matches(k: &WeakKey, v: &Value) -> bool {
        match (k, v) {
            (WeakKey::Obj { fields: w, .. }, Value::Obj { fields, .. }) => w
                .upgrade()
                .map(|rc| Rc::ptr_eq(&rc, fields))
                .unwrap_or(false),
            (WeakKey::Arr(w), Value::Arr(a)) => {
                w.upgrade().map(|rc| Rc::ptr_eq(&rc, a)).unwrap_or(false)
            }
            (WeakKey::Fn(w), Value::Fn(cl)) => {
                w.upgrade().map(|rc| Rc::ptr_eq(&rc, cl)).unwrap_or(false)
            }
            (
                WeakKey::ObjRt { heap, rref, .. },
                Value::ObjRt {
                    heap: h2, rref: r2, ..
                },
            ) => {
                rref == r2
                    && heap
                        .upgrade()
                        .map(|h| Rc::ptr_eq(&h, h2) && !h.borrow().is_dead(*rref))
                        .unwrap_or(false)
            }
            _ => false,
        }
    }

    fn prune_weakmap(&mut self, id: usize) {
        if let Some(es) = self.weakmap_states.get_mut(&id) {
            es.retain(|e| Self::weak_key_alive(&e.key));
        }
    }

    fn prune_weakset(&mut self, id: usize) {
        if let Some(st) = self.weakset_states.get_mut(&id) {
            st.retain(Self::weak_key_alive);
        }
    }

    fn mark_id_of(v: &Value) -> Option<MarkId> {
        match v {
            Value::Obj { fields, .. } => Some(MarkId::Obj(Rc::as_ptr(fields) as usize)),
            Value::Arr(a) => Some(MarkId::Arr(Rc::as_ptr(a) as usize)),
            Value::Fn(cl) => Some(MarkId::Fn(Rc::as_ptr(cl) as usize)),
            Value::Cell(c) => Some(MarkId::Cell(Rc::as_ptr(c) as usize)),
            Value::ObjRt { heap, rref, .. } => {
                Some(MarkId::ObjRt(Rc::as_ptr(heap) as usize, *rref))
            }
            _ => None,
        }
    }

    fn weak_key_mark_id(k: &WeakKey) -> Option<MarkId> {
        match k {
            WeakKey::Obj { fields: w, .. } => {
                w.upgrade().map(|rc| MarkId::Obj(Rc::as_ptr(&rc) as usize))
            }
            WeakKey::Arr(w) => w.upgrade().map(|rc| MarkId::Arr(Rc::as_ptr(&rc) as usize)),
            WeakKey::Fn(w) => w.upgrade().map(|rc| MarkId::Fn(Rc::as_ptr(&rc) as usize)),
            WeakKey::ObjRt { heap, rref, .. } => heap
                .upgrade()
                .map(|h| MarkId::ObjRt(Rc::as_ptr(&h) as usize, *rref)),
        }
    }

    /// Traverse one freshly-marked value's edges (Batch OR).
    /// WeakMap entry values are NOT traversed here — they are
    /// ephemeron edges collected into `pending` and only marked
    /// if their key turns out marked (fixpoint in the caller).
    #[allow(clippy::too_many_arguments)]
    fn mark_traverse(
        &self,
        v: &Value,
        work: &mut Vec<Value>,
        pending: &mut Vec<(MarkId, Value)>,
        pending_fr: &mut Vec<(MarkId, Value, Value)>,
        wm_holders: &mut std::collections::HashMap<usize, MarkId>,
        ws_holders: &mut std::collections::HashMap<usize, MarkId>,
        fr_holders: &mut std::collections::HashMap<usize, MarkId>,
    ) {
        match v {
            Value::Obj { fields, .. } => {
                let snap = fields.borrow().clone();
                work.extend(snap);
            }
            Value::Arr(a) => {
                let (elems, props) = {
                    let b = a.borrow();
                    (b.elems.clone(), b.props.clone())
                };
                work.extend(elems);
                work.extend(props.into_iter().map(|(_, val)| val));
            }
            Value::Fn(cl) => {
                let caps = cl.captures.borrow().clone();
                work.extend(caps);
                let pr = cl.props.borrow().clone();
                work.extend(pr.into_iter().map(|(_, val)| val));
                if let Some(pv) = cl.proto.borrow().clone() {
                    work.push(pv);
                }
            }
            Value::Cell(c) => work.push(c.borrow().clone()),
            Value::ObjRt { .. } => {}
            _ => {}
        }
        if let Some(key) = Self::obj_key(v) {
            if let Some(pv) = self.proto_links.get(&key) {
                work.push(pv.clone());
            }
            if let Some(list) = self.emitter_listeners.get(&key) {
                for (_, orig, cb, _) in list {
                    work.push(orig.clone());
                    work.push(cb.clone());
                }
            }
            if let Some(st) = self.stream_states.get(&key) {
                work.push(st.obj.clone());
                work.extend(st.chunks.iter().cloned());
                if let Some(d) = &st.dest {
                    work.push(d.clone());
                }
            }
        }
        if let Some(id) = self.coll_key(v, "__anagama_weakmap_id") {
            if let Some(mid) = Self::mark_id_of(v) {
                wm_holders.insert(id, mid);
            }
            if let Some(entries) = self.weakmap_states.get(&id) {
                for e in entries {
                    if let Some(kid) = Self::weak_key_mark_id(&e.key) {
                        pending.push((kid, e.value.clone()));
                    }
                }
            }
        }
        if let Some(id) = self.coll_key(v, "__anagama_weakset_id")
            && let Some(mid) = Self::mark_id_of(v)
        {
            ws_holders.insert(id, mid);
        }
        if let Some(id) = self.coll_key(v, "__anagama_fr_id") {
            if let Some(mid) = Self::mark_id_of(v) {
                fr_holders.insert(id, mid);
            }
            if let Some(st) = self.fr_states.get(&id) {
                for reg in &st.regs {
                    if let Some(kid) = Self::weak_key_mark_id(&reg.target) {
                        pending_fr.push((kid, reg.held.clone(), reg.token.clone()));
                    }
                }
            }
        }
        if let Some(id) = self.coll_key(v, "__anagama_map_id")
            && let Some(es) = self.map_states.get(&id)
        {
            for (k, val) in es {
                work.push(k.clone());
                work.push(val.clone());
            }
        }
        if let Some(id) = self.coll_key(v, "__anagama_set_id")
            && let Some(es) = self.set_states.get(&id)
        {
            work.extend(es.iter().cloned());
        }
        if let Some(pid) = self.promise_key(v) {
            if let Some(st) = self.promises.get(&pid) {
                work.push(st.value.clone());
                for r in &st.reactions {
                    work.push(r.on_fulfilled.clone());
                    work.push(r.on_rejected.clone());
                }
            }
            if let Some((_, results)) = self.promise_all.get(&pid) {
                work.extend(results.iter().cloned());
            }
            if let Some((_, results)) = self.promise_all_settled.get(&pid) {
                work.extend(results.iter().cloned());
            }
            if let Some((_, results)) = self.promise_any.get(&pid) {
                work.extend(results.iter().cloned());
            }
        }
    }

    /// Batch OR (agent9-weak Stage 2a): quiescent mark-prune.
    /// Marks from unconditional roots; WeakMap values traverse
    /// only when their key is marked (ephemeron fixpoint), so
    /// cyclic keys and value->key chains die. Applies by
    /// dropping tables whose holder is unmarked and entries
    /// whose key is unmarked. Abort-retain-all past the visit
    /// budget (safe: retaining is never incorrect).
    fn weak_mark_prune(&mut self) {
        use std::collections::{HashMap, HashSet};
        let mut marked: HashSet<MarkId> = HashSet::new();
        let mut wm_holders: HashMap<usize, MarkId> = HashMap::new();
        let mut ws_holders: HashMap<usize, MarkId> = HashMap::new();
        let mut pending: Vec<(MarkId, Value)> = Vec::new();
        let mut pending_fr: Vec<(MarkId, Value, Value)> = Vec::new();
        let mut fr_holders: HashMap<usize, MarkId> = HashMap::new();
        let mut work: Vec<Value> = Vec::new();
        for v in &self.globals {
            work.push(v.clone());
        }
        for v in self.closure_cache0.values() {
            work.push(v.clone());
        }
        for c in &self.exports_cells {
            work.push(c.borrow().clone());
        }
        for v in self.require_cache.values() {
            work.push(v.clone());
        }
        for v in self.symbol_registry.values() {
            work.push(v.clone());
        }
        if let Some(v) = &self.object_proto {
            work.push(v.clone());
        }
        if let Some(v) = &self.null_proto {
            work.push(v.clone());
        }
        for job in self.microtasks.iter().chain(self.next_ticks.iter()) {
            match job {
                Job::Call(f, args) => {
                    work.push(f.clone());
                    work.extend(args.iter().cloned());
                }
                Job::Reaction { cb, arg, .. } => {
                    work.push(cb.clone());
                    work.push(arg.clone());
                }
                Job::AllStep { value, .. }
                | Job::RaceStep { value, .. }
                | Job::AllSettledStep { value, .. }
                | Job::AnyStep { value, .. } => work.push(value.clone()),
                Job::StreamPump { .. } => {}
                Job::Thenable { thenable, then, .. } => {
                    work.push(thenable.clone());
                    work.push(then.clone());
                }
                Job::Finalize { cb, held } => {
                    work.push(cb.clone());
                    work.push(held.clone());
                }
                Job::PromiseExecutor {
                    exec,
                    resolve,
                    reject,
                    ..
                } => {
                    work.push(exec.clone());
                    work.push(resolve.clone());
                    work.push(reject.clone());
                }
            }
        }
        for t in &self.timers {
            work.push(t.cb.clone());
            work.extend(t.args.iter().cloned());
        }
        let mut budget: usize = 1_000_000;
        let mut aborted = false;
        #[allow(clippy::while_let_loop)] // live cursor over the backing vec
        loop {
            while let Some(v) = work.pop() {
                if budget == 0 {
                    aborted = true;
                    break;
                }
                budget -= 1;
                let Some(id) = Self::mark_id_of(&v) else {
                    continue;
                };
                if !marked.insert(id) {
                    continue;
                }
                self.mark_traverse(
                    &v,
                    &mut work,
                    &mut pending,
                    &mut pending_fr,
                    &mut wm_holders,
                    &mut ws_holders,
                    &mut fr_holders,
                );
            }
            if aborted || work.is_empty() {
                // Ephemeron fixpoint sweep: values whose keys are
                // now marked join the worklist; repeat until stable.
                let mut progress = false;
                let mut still: Vec<(MarkId, Value)> = Vec::new();
                for (kid, val) in pending.drain(..) {
                    if marked.contains(&kid) {
                        work.push(val);
                        progress = true;
                    } else {
                        still.push((kid, val));
                    }
                }
                pending = still;
                // FR ephemeron sweep (same round structure).
                let mut still_fr: Vec<(MarkId, Value, Value)> = Vec::new();
                let mut fr_progress = false;
                for (kid, held, token) in pending_fr.drain(..) {
                    if marked.contains(&kid) {
                        work.push(held);
                        work.push(token);
                        fr_progress = true;
                    } else {
                        still_fr.push((kid, held, token));
                    }
                }
                pending_fr = still_fr;
                if aborted || !(progress || fr_progress) {
                    break;
                }
            }
        }
        self.weak_ops_since_prune = 0;
        if aborted {
            return;
        }
        self.weakmap_states.retain(|id, es| {
            if !wm_holders.contains_key(id) {
                return false;
            }
            es.retain(
                |e| matches!(Self::weak_key_mark_id(&e.key), Some(kid) if marked.contains(&kid)),
            );
            true
        });
        self.weakset_states.retain(|id, ks| {
            if !ws_holders.contains_key(id) {
                return false;
            }
            ks.retain(|k| matches!(Self::weak_key_mark_id(k), Some(kid) if marked.contains(&kid)));
            true
        });
        // Batch OS: FinalizationRegistry — regs whose target is
        // unmarked enqueue Finalize jobs on the microtask tail
        // (drained before the next timer at this checkpoint).
        let mut fin_jobs: Vec<Job> = Vec::new();
        self.fr_states.retain(|id, st| {
            if !fr_holders.contains_key(id) {
                return false;
            }
            let cb = st.cb.clone();
            st.regs.retain(|reg| {
                let alive =
                    matches!(Self::weak_key_mark_id(&reg.target), Some(kid) if marked.contains(&kid));
                if !alive {
                    fin_jobs.push(Job::Finalize {
                        cb: cb.clone(),
                        held: reg.held.clone(),
                    });
                }
                alive
            });
            true
        });
        for j in fin_jobs {
            self.microtasks.push_back(j);
        }
        self.last_marked = marked;
        self.prune_seq += 1;
    }

    fn is_registered_symbol(&self, v: &Value) -> bool {
        let Some(k) = Self::obj_key(v) else {
            return false;
        };
        self.symbol_registry
            .values()
            .any(|sv| Self::obj_key(sv) == Some(k))
    }

    /// Insert/replace a WeakMap entry (prunes dead keys first).
    fn weakmap_insert(&mut self, id: usize, key: &Value, val: Value) {
        self.prune_weakmap(id);
        if let Some(es) = self.weakmap_states.get_mut(&id) {
            if let Some(e) = es.iter_mut().find(|e| Self::weak_key_matches(&e.key, key)) {
                e.value = val;
            } else if let Some(wk) = Self::weak_key_of(key) {
                es.push(WeakEntry {
                    key: wk,
                    value: val,
                });
            }
        }
    }

    fn weakset_insert(&mut self, id: usize, key: &Value) {
        self.prune_weakset(id);
        if let Some(st) = self.weakset_states.get_mut(&id)
            && !st.iter().any(|k| Self::weak_key_matches(k, key))
            && let Some(wk) = Self::weak_key_of(key)
        {
            st.push(wk);
        }
    }

    fn new_weakmap(&mut self) -> Value {
        let proto = self.weakmap_proto();
        let obj = self.empty_obj();
        let id = self.next_weakmap_id;
        self.next_weakmap_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__anagama_weakmap_id", Value::Num(id as f64));
        self.weakmap_states.insert(id, Vec::new());
        obj
    }

    /// Allocate a WeakSet holder (Batch LK).
    fn new_weakset(&mut self) -> Value {
        let proto = self.weakset_proto();
        let obj = self.empty_obj();
        let id = self.next_weakset_id;
        self.next_weakset_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__anagama_weakset_id", Value::Num(id as f64));
        self.weakset_states.insert(id, Vec::new());
        obj
    }

    /// WeakRef constructor sentinel (memoized, Batch OS).
    /// FE-range codes: FF00-FFFF is exhausted; the sentinel
    /// threshold widened to >= 0xFFFF_FE00 (8 sites).
    fn weakref_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE10) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FE10);
        self.closure_cache0.insert(0xFFFF_FE10, v.clone());
        v
    }

    /// FinalizationRegistry constructor sentinel (memoized, Batch OS).
    fn fr_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE12) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FE12);
        self.closure_cache0.insert(0xFFFF_FE12, v.clone());
        v
    }

    /// WeakRef.prototype (Batch OS); cache key FE15.
    fn weakref_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE15) {
            return v.clone();
        }
        let ctor = self.weakref_ctor();
        let proto = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        let _ = self.dyn_field_set(&proto, "deref", Self::sentinel_fn(0xFFFF_FE11));
        self.closure_cache0.insert(0xFFFF_FE15, proto.clone());
        proto
    }

    /// FinalizationRegistry.prototype (Batch OS); cache key FE16.
    fn fr_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE16) {
            return v.clone();
        }
        let ctor = self.fr_ctor();
        let proto = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        let _ = self.dyn_field_set(&proto, "register", Self::sentinel_fn(0xFFFF_FE13));
        let _ = self.dyn_field_set(&proto, "unregister", Self::sentinel_fn(0xFFFF_FE14));
        self.closure_cache0.insert(0xFFFF_FE16, proto.clone());
        proto
    }

    /// Allocate a WeakRef holder (Batch OS).
    fn new_weakref(&mut self, target: &Value) -> Result<Value, DynFlow> {
        let Some(token) = Self::weak_key_of(target) else {
            return Err(self.throw_class_str("TypeError: WeakRef target must be an object"));
        };
        let proto = self.weakref_proto();
        let obj = self.empty_obj();
        let id = self.next_weakref_id;
        self.next_weakref_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__anagama_weakref_id", Value::Num(id as f64));
        self.weakrefs.insert(
            id,
            WeakRefState {
                token,
                created_seq: self.prune_seq,
            },
        );
        Ok(obj)
    }

    /// Allocate a FinalizationRegistry holder (Batch OS).
    fn new_fr(&mut self, cb: &Value) -> Result<Value, DynFlow> {
        if !matches!(cb, Value::Fn(_)) {
            return Err(
                self.throw_class_str("TypeError: FinalizationRegistry callback must be a function")
            );
        }
        let proto = self.fr_proto();
        let obj = self.empty_obj();
        let id = self.next_fr_id;
        self.next_fr_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__anagama_fr_id", Value::Num(id as f64));
        self.fr_states.insert(
            id,
            FrState {
                cb: cb.clone(),
                regs: Vec::new(),
            },
        );
        Ok(obj)
    }

    /// WeakRef.deref() (Batch OS): after a prune newer than the
    /// WeakRef's creation, liveness answers from the marked set
    /// (cyclically-dead targets read undefined); before that, a
    /// plain token upgrade (documented deviation: mid-job deref
    /// of a cyclically-dead target may still return it).
    fn weakref_deref(&self, st: &WeakRefState) -> Value {
        let live = |mid: Option<MarkId>| -> bool {
            match mid {
                None => false,
                Some(m) => self.prune_seq <= st.created_seq || self.last_marked.contains(&m),
            }
        };
        match &st.token {
            WeakKey::Obj { fields, shape } => {
                let Some(f) = fields.upgrade() else {
                    return Value::Void;
                };
                if !live(Some(MarkId::Obj(Rc::as_ptr(&f) as usize))) {
                    return Value::Void;
                }
                match shape.upgrade() {
                    Some(s) => Value::Obj {
                        shape: s,
                        fields: f,
                    },
                    None => Value::Void,
                }
            }
            WeakKey::Arr(w) => match w.upgrade() {
                Some(a) if live(Some(MarkId::Arr(Rc::as_ptr(&a) as usize))) => Value::Arr(a),
                _ => Value::Void,
            },
            WeakKey::Fn(w) => match w.upgrade() {
                Some(cl) if live(Some(MarkId::Fn(Rc::as_ptr(&cl) as usize))) => Value::Fn(cl),
                _ => Value::Void,
            },
            WeakKey::ObjRt { heap, rref, shape } => {
                let Some(h) = heap.upgrade() else {
                    return Value::Void;
                };
                let mid = MarkId::ObjRt(Rc::as_ptr(&h) as usize, *rref);
                if !live(Some(mid)) || h.borrow().is_dead(*rref) {
                    return Value::Void;
                }
                Value::ObjRt {
                    heap: h,
                    rref: *rref,
                    shape: shape.clone(),
                }
            }
        }
    }

    /// Symbol constructor sentinel (memoized, Batch LB) with
    /// well-known symbol singleton props.
    fn symbol_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF10) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF10);
        for ws in [
            "iterator",
            "toStringTag",
            "hasInstance",
            "toPrimitive",
            "species",
            "match",
            "matchAll",
            "replace",
            "search",
            "split",
            "unscopables",
        ] {
            let sv = make_symbol_value(&format!("Symbol.{ws}"));
            let _ = self.dyn_field_set(&v, ws, sv);
        }
        self.closure_cache0.insert(0xFFFF_FF10, v.clone());
        v
    }

    /// Boolean constructor sentinel (memoized, Batch IY2).
    fn boolean_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFC6) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFC6);
        self.closure_cache0.insert(0xFFFF_FFC6, v.clone());
        v
    }

    fn string_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF48) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF48);
        self.closure_cache0.insert(0xFFFF_FF48, v.clone());
        v
    }

    /// Sentinel-func Fn value for builtin dispatch (Batch FR).
    fn sentinel_fn(code: u32) -> Value {
        Value::Fn(Rc::new(anagama_interp::ClosureVal {
            func: code,
            captures: Rc::new(RefCell::new(Vec::new())),
            proto: Rc::new(RefCell::new(None)),
            props: Rc::new(RefCell::new(Vec::new())),
        }))
    }

    /// Batch PAB2: memoized sentinel Fn by code — synthesized
    /// Object.prototype methods must be IDENTICAL across reads
    /// (`({}).toString === Object.prototype.toString`, the
    /// is-empty guard). Dedicated map (closure_cache0 keys ctor
    /// singletons and protos).
    /// Symbol.iterator singleton (Batch PAH24).
    fn iterator_symbol(&mut self) -> Value {
        let ctor = self.symbol_ctor();
        self.field_get_value(&ctor, "iterator")
    }

    fn is_iterator_symbol(&mut self, v: &Value) -> bool {
        let sym = self.iterator_symbol();
        dyn_eq(v, &sym)
    }

    /// Declared name of a sentinel builtin (Batch PAH22).
    fn sentinel_fn_name(code: u32) -> Option<&'static str> {
        Some(match code {
            0xFFFF_FF90 => "Error",
            0xFFFF_FF91 => "TypeError",
            0xFFFF_FF92 => "RangeError",
            0xFFFF_FF93 => "SyntaxError",
            0xFFFF_FF94 => "ReferenceError",
            0xFFFF_FF95 => "URIError",
            0xFFFF_FFAF => "Buffer",
            0xFFFF_FFC8 => "Promise",
            0xFFFF_FFEB => "Map",
            0xFFFF_FFEC => "Set",
            0xFFFF_FE10 => "WeakRef",
            0xFFFF_FE12 => "FinalizationRegistry",
            0xFFFF_FFFD => "WeakMap",
            0xFFFF_FFFE => "WeakSet",
            0xFFFF_FF4F => "Date",
            0xFFFF_FFA9 => "Uint8Array",
            _ => return None,
        })
    }

    /// Function arity (Batch PAH22): template params minus `this`;
    /// bound functions subtract preset count recursively (the bare
    /// bind sentinel has length 1).
    fn fn_arity(&self, f: &Value) -> Option<usize> {
        let Value::Fn(cl) = f else { return None };
        if cl.func == 0xFFFF_FF4E {
            let (target, preset) = {
                let caps = cl.captures.borrow();
                (caps.first().cloned(), caps.len().saturating_sub(2))
            };
            let Some(target) = target else { return Some(1) };
            return Some(self.fn_arity(&target).unwrap_or(0).saturating_sub(preset));
        }
        self.tmpl_by_idx(cl.func)
            .map(|t| t.params.len().saturating_sub(t.this_offset))
    }

    /// Function .name (Batch PAH22), composing "bound " recursively.
    fn fn_display_name(&self, f: &Value) -> Option<String> {
        let Value::Fn(cl) = f else { return None };
        if cl.func == 0xFFFF_FF4E {
            let target = cl.captures.borrow().first().cloned();
            let Some(target) = target else {
                return Some("bind".to_string());
            };
            let base = self.fn_display_name(&target).unwrap_or_default();
            return Some(format!("bound {base}"));
        }
        if let Some(t) = self.tmpl_by_idx(cl.func) {
            return Some(t.name.clone());
        }
        Self::sentinel_fn_name(cl.func).map(|s| s.to_string())
    }

    fn sentinel_cached(&mut self, code: u32) -> Value {
        if let Some(v) = self.sentinel_singletons.get(&code) {
            return v.clone();
        }
        let v = Self::sentinel_fn(code);
        self.sentinel_singletons.insert(code, v.clone());
        v
    }

    /// Array builtin (Batch FT): object with isArray field.
    fn builtin_array(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF11) {
            return v.clone();
        }
        // Batch HQ: a sentinel Fn (was an Obj, which broke
        // `Array.prototype.slice` value access); isArray rides
        // in props, slice/splice on the ensured prototype.
        let cl = Rc::new(anagama_interp::ClosureVal {
            func: 0xFFFF_FF11,
            captures: Rc::new(RefCell::new(Vec::new())),
            proto: Rc::new(RefCell::new(None)),
            props: Rc::new(RefCell::new(vec![
                ("isArray".to_string(), Self::sentinel_fn(0xFFFF_FF30)),
                // Array.of(...items): an array of the arguments.
                ("of".to_string(), Self::sentinel_fn(0xFFFF_FE31)),
            ])),
        });
        let a = Value::Fn(cl.clone());
        let proto = self.ensure_proto(&cl);
        let _ = self.dyn_field_set(&proto, "slice", Self::sentinel_fn(0xFFFF_FF49));
        let _ = self.dyn_field_set(&proto, "splice", Self::sentinel_fn(0xFFFF_FF86));
        // Batch D0-missing: mutators and iterator-valued methods on
        // the Array prototype so both `a.fill(...)` and
        // `Array.prototype.fill.call(a, ...)` reach the same sentinel.
        for (name, code) in [
            ("fill", 0xFFFF_FE4Du32),
            ("copyWithin", 0xFFFF_FE4E),
            ("keys", 0xFFFF_FE4F),
            ("values", 0xFFFF_FE50),
            ("entries", 0xFFFF_FE51),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FF11, a.clone());
        a
    }

    /// Number builtin (Batch FR): sentinel fn with isFinite /
    /// isInteger / isSafeInteger sentinel props. Codes:
    /// ...00 Number(x), ...01 isFinite, ...02 isInteger,
    /// ...03 isSafeInteger, ...20.. Math methods (see dispatch).
    fn builtin_number(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF00) {
            return v.clone();
        }
        let cl = Rc::new(anagama_interp::ClosureVal {
            func: 0xFFFF_FF00,
            captures: Rc::new(RefCell::new(Vec::new())),
            proto: Rc::new(RefCell::new(None)),
            props: Rc::new(RefCell::new(vec![
                ("isFinite".to_string(), Self::sentinel_fn(0xFFFF_FF01)),
                ("isInteger".to_string(), Self::sentinel_fn(0xFFFF_FF02)),
                ("isSafeInteger".to_string(), Self::sentinel_fn(0xFFFF_FF03)),
                ("isNaN".to_string(), Self::sentinel_fn(0xFFFF_FFBD)),
                ("parseInt".to_string(), Self::sentinel_fn(0xFFFF_FF43)),
                ("parseFloat".to_string(), Self::sentinel_fn(0xFFFF_FF42)),
            ])),
        });
        let v = Value::Fn(cl);
        // Batch NJ: Number constants.
        for (n, val) in [
            ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
            ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
            ("MAX_VALUE", f64::MAX),
            // JS MIN_VALUE is the smallest subnormal (5e-324), not MIN_POSITIVE.
            ("MIN_VALUE", f64::from_bits(1)),
            ("EPSILON", f64::EPSILON),
            ("POSITIVE_INFINITY", f64::INFINITY),
            ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
            ("NaN", f64::NAN),
        ] {
            let _ = self.dyn_field_set(&v, n, Value::Num(val));
        }
        self.closure_cache0.insert(0xFFFF_FF00, v.clone());
        v
    }

    /// Math builtin object (Batch FR): sentinel-fn fields.
    fn builtin_math(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF10) {
            return v.clone();
        }
        let m = self.empty_obj();
        for (name, code) in [
            ("abs", 0xFFFF_FF20u32),
            ("floor", 0xFFFF_FF21),
            ("ceil", 0xFFFF_FF22),
            ("round", 0xFFFF_FF23),
            ("max", 0xFFFF_FF24),
            ("min", 0xFFFF_FF25),
            ("pow", 0xFFFF_FF26),
            ("sqrt", 0xFFFF_FF27),
            ("sign", 0xFFFF_FF28),
            ("log", 0xFFFF_FF29),
            // Batch LT: Math.random (time-seeded splitmix).
            ("random", 0xFFFF_FF5C),
            // Batch NF: Math.hypot (scaled sum of squares).
            ("hypot", 0xFFFF_FFBC),
            ("trunc", 0xFFFF_FFE4),
            // Batch OJ: exp/sin/cos/tan. Codes FF09/FFAE/FFB3/FFDE
            // were cache-key-only (global object / Buffer proto /
            // hash proto / uint8 proto memo keys, never assigned
            // as func codes nor dispatched); reused as func codes.
            // sentinel_fn values never enter closure_cache0, and
            // the only generic cache0 lookup (MakeClosureMemo) is
            // keyed by template indices, so no collision.
            ("exp", 0xFFFF_FF09),
            ("sin", 0xFFFF_FFAE),
            ("cos", 0xFFFF_FFB3),
            ("tan", 0xFFFF_FFDE),
            // Batch PAH11: log10/log2 as ln/ln(10), ln/ln(2).
            ("log10", 0xFFFF_FE22),
            ("log2", 0xFFFF_FE23),
            // Batch PAH15: remaining common Math functions.
            ("atan2", 0xFFFF_FE24),
            ("atan", 0xFFFF_FE25),
            ("asin", 0xFFFF_FE26),
            ("acos", 0xFFFF_FE27),
            ("cbrt", 0xFFFF_FE28),
            ("log1p", 0xFFFF_FE29),
            ("expm1", 0xFFFF_FE2A),
            ("fround", 0xFFFF_FE2B),
            ("clz32", 0xFFFF_FE2C),
            ("sinh", 0xFFFF_FE2D),
            ("cosh", 0xFFFF_FE2E),
            ("tanh", 0xFFFF_FE2F),
            ("asinh", 0xFFFF_FE32),
            ("acosh", 0xFFFF_FE33),
            ("atanh", 0xFFFF_FE34),
            // D0 sweep-v3: Math.imul (32-bit wrapping integer product).
            ("imul", 0xFFFF_FE35),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        let _ = self.dyn_field_set(&m, "LN2", Value::Num(std::f64::consts::LN_2));
        let _ = self.dyn_field_set(&m, "PI", Value::Num(std::f64::consts::PI));
        let _ = self.dyn_field_set(&m, "E", Value::Num(std::f64::consts::E));
        // Batch OJ: remaining standard constants.
        let _ = self.dyn_field_set(&m, "LN10", Value::Num(std::f64::consts::LN_10));
        let _ = self.dyn_field_set(&m, "LOG2E", Value::Num(std::f64::consts::LOG2_E));
        let _ = self.dyn_field_set(&m, "LOG10E", Value::Num(std::f64::consts::LOG10_E));
        let _ = self.dyn_field_set(&m, "SQRT1_2", Value::Num(std::f64::consts::FRAC_1_SQRT_2));
        let _ = self.dyn_field_set(&m, "SQRT2", Value::Num(std::f64::consts::SQRT_2));
        self.closure_cache0.insert(0xFFFF_FF10, m.clone());
        m
    }

    /// Sentinel builtin dispatch (Batch FR). Non-number args to
    /// Number.is* are false (no coercion, per JS); Math methods
    /// coerce via ToNumber.
    fn builtin_call(code: u32, argv: &[Value]) -> Result<Value, String> {
        let n0 = argv.first().map(to_number_js).unwrap_or(0.0);
        Ok(match code {
            // Batch PAH10: minimal `os` shim (platform only; other
            // properties read undefined).
            0xFFFF_FE20 => Value::Str(std::env::consts::OS.to_string()),
            // Batch PAH24: Array/String @@iterator factory - the value
            // is already iterable by the engine's own machinery, so the
            // iterator is the receiver itself (subset: no .next object).
            0xFFFF_FE42 => argv.first().cloned().unwrap_or(Value::Void),
            0xFFFF_FF00 => Value::Num(if argv.is_empty() { 0.0 } else { n0 }),
            0xFFFF_FFBD => {
                // Number.isNaN (Batch NJ): no coercion.
                Value::Bool(matches!(argv.first(), Some(Value::Num(n)) if n.is_nan()))
            }
            0xFFFF_FF01 => {
                Value::Bool(matches!(argv.first(), Some(Value::Num(n)) if n.is_finite()))
            }
            0xFFFF_FF02 => Value::Bool(
                matches!(argv.first(), Some(Value::Num(n)) if n.is_finite() && n.trunc() == *n),
            ),
            0xFFFF_FF03 => Value::Bool(
                matches!(argv.first(), Some(Value::Num(n)) if n.is_finite() && n.trunc() == *n && n.abs() <= 9_007_199_254_740_991.0),
            ),
            0xFFFF_FF20 => Value::Num(n0.abs()),
            0xFFFF_FF21 => Value::Num(n0.floor()),
            0xFFFF_FF22 => Value::Num(n0.ceil()),
            0xFFFF_FF23 => Value::Num(if n0 >= 0.0 {
                (n0 + 0.5).floor()
            } else {
                (n0 + 0.5).ceil()
            }),
            // Batch NF: NaN propagates (f64::max/min skip NaN).
            0xFFFF_FF24 => Value::Num(if argv.iter().any(|v| to_number_js(v).is_nan()) {
                f64::NAN
            } else {
                argv.iter()
                    .map(to_number_js)
                    .fold(f64::NEG_INFINITY, f64::max)
            }),
            0xFFFF_FF25 => Value::Num(if argv.iter().any(|v| to_number_js(v).is_nan()) {
                f64::NAN
            } else {
                argv.iter().map(to_number_js).fold(f64::INFINITY, f64::min)
            }),
            0xFFFF_FF26 => Value::Num(n0.powf(argv.get(1).map(to_number_js).unwrap_or(0.0))),
            0xFFFF_FFBC => {
                // Math.hypot (Batch NF): any infinite -> +inf,
                // else any NaN -> NaN, else scaled sqrt.
                let xs: Vec<f64> = argv.iter().map(to_number_js).collect();
                if xs.iter().any(|x| x.is_infinite()) {
                    Value::Num(f64::INFINITY)
                } else if xs.iter().any(|x| x.is_nan()) {
                    Value::Num(f64::NAN)
                } else {
                    let m = xs.iter().fold(0.0f64, |a, x| a.max(x.abs()));
                    if m == 0.0 {
                        Value::Num(0.0)
                    } else {
                        Value::Num(m * xs.iter().map(|x| (x / m) * (x / m)).sum::<f64>().sqrt())
                    }
                }
            }
            0xFFFF_FF27 => Value::Num(n0.sqrt()),
            0xFFFF_FF29 => Value::Num(n0.ln()),
            0xFFFF_FE22 => Value::Num(n0.log10()),
            0xFFFF_FE23 => Value::Num(n0.log2()),
            0xFFFF_FE24 => Value::Num(n0.atan2(argv.get(1).map(to_number_js).unwrap_or(0.0))),
            0xFFFF_FE25 => Value::Num(n0.atan()),
            0xFFFF_FE26 => Value::Num(n0.asin()),
            0xFFFF_FE27 => Value::Num(n0.acos()),
            0xFFFF_FE28 => Value::Num(n0.cbrt()),
            0xFFFF_FE29 => Value::Num(n0.ln_1p()),
            0xFFFF_FE2A => Value::Num(n0.exp_m1()),
            // JS fround = round to the nearest f32, returned as f64.
            0xFFFF_FE2B => Value::Num((n0 as f32) as f64),
            // JS clz32: ToUint32 then leading zeros (32 for 0).
            0xFFFF_FE2C => {
                // ToUint32: non-finite -> 0 (Rust's saturating cast would
                // give u32::MAX for +Inf), then leading zeros.
                let u = if n0.is_finite() {
                    (n0.trunc() as i64) as u32
                } else {
                    0
                };
                Value::Num(u.leading_zeros() as f64)
            }
            0xFFFF_FE2D => Value::Num(n0.sinh()),
            0xFFFF_FE2E => Value::Num(n0.cosh()),
            0xFFFF_FE2F => Value::Num(n0.tanh()),
            // Array.of(...items): argv is already the spread-expanded
            // argument list (no receiver is prepended for FE31).
            0xFFFF_FE31 => Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(
                argv.to_vec(),
            )))),
            0xFFFF_FE32 => Value::Num(n0.asinh()),
            0xFFFF_FE33 => Value::Num(n0.acosh()),
            0xFFFF_FE34 => Value::Num(n0.atanh()),
            // D0 sweep-v3: Math.imul uses JS ToInt32 (mod 2^32,
            // wrapping) on both operands, not a saturating cast.
            0xFFFF_FE35 => {
                let n1 = argv.get(1).map(to_number_js).unwrap_or(0.0);
                let a = anagama_interp::to_int32_js(&Value::Num(n0));
                let b = anagama_interp::to_int32_js(&Value::Num(n1));
                Value::Num(a.wrapping_mul(b) as f64)
            }
            0xFFFF_FFE4 => Value::Num(n0.trunc()),
            // Batch OJ: exp/sin/cos/tan (codes reused from
            // cache-key-only space; see builtin_math).
            0xFFFF_FF09 => Value::Num(n0.exp()),
            0xFFFF_FFAE => Value::Num(n0.sin()),
            0xFFFF_FFB3 => Value::Num(n0.cos()),
            0xFFFF_FFDE => Value::Num(n0.tan()),
            // Batch OH: JS-exact sign (NaN propagates, ±0 kept).
            0xFFFF_FF28 => Value::Num(if n0.is_nan() {
                f64::NAN
            } else if n0 > 0.0 {
                1.0
            } else if n0 < 0.0 {
                -1.0
            } else {
                n0
            }),
            0xFFFF_FF52 => {
                // path.join (posix subset)
                let mut parts: Vec<String> = Vec::new();
                for i in 0..argv.len() {
                    let s = path_arg(argv, i)?;
                    if !s.is_empty() {
                        parts.push(s);
                    }
                }
                if parts.is_empty() {
                    Value::Str(".".to_string())
                } else {
                    Value::Str(posix_normalize(&parts.join("/")))
                }
            }
            0xFFFF_FF53 => {
                let pth = path_arg(argv, 0)?;
                let trimmed = pth.trim_end_matches('/');
                let trimmed = if trimmed.is_empty() { "/" } else { trimmed };
                match trimmed.rfind('/') {
                    None => Value::Str(".".to_string()),
                    Some(0) => Value::Str("/".to_string()),
                    Some(i) => Value::Str(trimmed[..i].to_string()),
                }
            }
            0xFFFF_FF54 => {
                let pth = path_arg(argv, 0)?;
                let trimmed = pth.trim_end_matches('/');
                let mut base = match trimmed.rfind('/') {
                    Some(i) => &trimmed[i + 1..],
                    None => trimmed,
                };
                if let Some(Value::Str(ext)) = argv.get(1)
                    && base.ends_with(ext.as_str())
                    && base.len() > ext.len()
                {
                    base = &base[..base.len() - ext.len()];
                }
                Value::Str(base.to_string())
            }
            0xFFFF_FF55 => {
                let pth = path_arg(argv, 0)?;
                let base = pth.rsplit('/').next().unwrap_or("");
                match base.rfind('.') {
                    Some(0) | None => Value::Str(String::new()),
                    Some(i) => Value::Str(base[i..].to_string()),
                }
            }
            0xFFFF_FF56 => Value::Bool(path_arg(argv, 0)?.starts_with('/')),
            0xFFFF_FF58 => Value::Str(posix_normalize(&path_arg(argv, 0)?)),
            // Batch PX: dead mirror — FFC3 always routes through
            // builtin_dispatch (which returns earlier); this static
            // arm cannot do shape/proto/tag lookups. Kept for the
            // kind dispatch shape only.
            0xFFFF_FFC3 => {
                let tag = match argv.first() {
                    Some(Value::Obj { .. }) => "[object Object]",
                    Some(Value::Arr(a)) => {
                        if matches!(a.borrow().prop("__anagama_buffer"), Some(Value::Bool(true)))
                            || matches!(
                                a.borrow().prop("__anagama_uint8array"),
                                Some(Value::Bool(true))
                            )
                        {
                            "[object Uint8Array]"
                        } else if matches!(
                            a.borrow().prop("__anagama_arraybuffer"),
                            Some(Value::Bool(true))
                        ) {
                            "[object ArrayBuffer]"
                        } else if matches!(
                            a.borrow().prop("__anagama_regex"),
                            Some(Value::Bool(true))
                        ) {
                            // Batch HW: RegExp values are tagged Arrs.
                            "[object RegExp]"
                        } else if matches!(
                            a.borrow().prop("__anagama_symbol"),
                            Some(Value::Bool(true))
                        ) {
                            "[object Symbol]"
                        } else if a.borrow().prop("callee").is_some() {
                            "[object Arguments]"
                        } else {
                            "[object Array]"
                        }
                    }
                    Some(Value::Fn(_)) => "[object Function]",
                    Some(Value::Str(_)) => "[object String]",
                    Some(Value::Num(_)) => "[object Number]",
                    Some(Value::Bool(_)) => "[object Boolean]",
                    Some(Value::Null) => "[object Null]",
                    _ => "[object Undefined]",
                };
                Value::Str(tag.to_string())
            }
            0xFFFF_FF97 => {
                // util.format subset (Batch GI): %s %d %j %% only.
                // util.format() with no args is "" in Node.
                let fmt_s = if argv.is_empty() {
                    String::new()
                } else {
                    arg_display(argv)
                };
                let mut out = String::new();
                let mut argi = 1usize;
                let mut chars = fmt_s.chars().peekable();
                while let Some(c) = chars.next() {
                    if c == '%' {
                        match chars.next() {
                            Some('s') => {
                                if argi < argv.len() {
                                    out.push_str(&argv[argi].to_display());
                                    argi += 1;
                                } else {
                                    out.push_str("%s");
                                }
                            }
                            Some('d') => {
                                if argi < argv.len() {
                                    out.push_str(&to_number_js(&argv[argi]).to_string());
                                    argi += 1;
                                } else {
                                    out.push_str("%d");
                                }
                            }
                            Some('j') => {
                                if argi < argv.len() {
                                    let v = &argv[argi];
                                    let rendered = match v {
                                        Value::Str(s) => format!("\"{s}\""),
                                        other => other.to_display(),
                                    };
                                    out.push_str(&rendered);
                                    argi += 1;
                                } else {
                                    out.push_str("%j");
                                }
                            }
                            Some('%') => out.push('%'),
                            Some(other) => {
                                out.push('%');
                                out.push(other);
                            }
                            None => out.push('%'),
                        }
                    } else {
                        out.push(c);
                    }
                }
                for extra in argv.iter().skip(argi) {
                    out.push(' ');
                    out.push_str(&extra.to_display());
                }
                Value::Str(out)
            }
            // Batch PAB: Array.isArray excludes every non-array
            // Arr-tagged holder (Buffer/Uint8Array/ArrayBuffer/
            // RegExp/Symbol markers) and arguments objects (callee
            // prop) — is-array corpus divergence fix.
            0xFFFF_FF30 => Value::Bool(match argv.first() {
                Some(Value::Arr(a)) => {
                    let b = a.borrow();
                    let tagged = [
                        "__anagama_buffer",
                        "__anagama_uint8array",
                        "__anagama_arraybuffer",
                        "__anagama_regex",
                        "__anagama_symbol",
                    ]
                    .iter()
                    .any(|n| matches!(b.prop(n), Some(Value::Bool(true))));
                    !tagged && b.prop("callee").is_none()
                }
                _ => false,
            }),
            0xFFFF_FF44 => Value::Str(encode_uri_js(&arg_display(argv), true)),
            0xFFFF_FF45 => Value::Str(decode_uri_js(&arg_display(argv), true)?),
            0xFFFF_FF46 => Value::Str(encode_uri_js(&arg_display(argv), false)),
            0xFFFF_FF47 => Value::Str(decode_uri_js(&arg_display(argv), false)?),
            // Batch OP: String() with no args is "" (spec);
            // String(undefined) is "undefined".
            0xFFFF_FF48 => Value::Str(if argv.is_empty() {
                String::new()
            } else {
                arg_display(argv)
            }),
            0xFFFF_FF42 => Value::Num(parse_float_js(
                &argv.first().cloned().unwrap_or(Value::Void),
            )),
            0xFFFF_FF43 => Value::Num(parse_int_js(
                &argv.first().cloned().unwrap_or(Value::Void),
                argv.get(1).map(to_number_js).unwrap_or(0.0),
            )),
            // Global isFinite/isNaN coerce via ToNumber (unlike
            // Number.isFinite) — Batch FV.
            0xFFFF_FF40 => {
                Value::Bool(to_number_js(&argv.first().cloned().unwrap_or(Value::Void)).is_finite())
            }
            0xFFFF_FF41 => {
                Value::Bool(to_number_js(&argv.first().cloned().unwrap_or(Value::Void)).is_nan())
            }
            _ => return Err(format!("D0: unknown builtin sentinel {code:#x}")),
        })
    }

    /// The shared Object.prototype anchor value.
    fn object_proto_value(&mut self) -> Value {
        if self.object_proto.is_none() {
            let q = self.empty_obj();
            self.object_proto = Some(q);
        }
        self.object_proto.clone().unwrap()
    }

    /// Console-print display (Batch IY2): Number/Boolean
    /// wrappers inspect as `[Number: 5]` / `[Boolean: true]`.
    fn print_display(&self, v: &Value) -> String {
        if let Some(desc) = symbol_desc(v) {
            return format!("Symbol({desc})");
        }
        if let Value::Obj { shape, fields } = v {
            let names = self.shape_names(shape.get());
            if names.len() == 1
                && names[0] == "__anagama_time"
                && let Some(Value::Num(n)) = fields.borrow().first()
            {
                return Self::date_string(*n);
            }
            if names.len() == 1
                && names[0] == "__anagama_number"
                && let Some(Value::Num(n)) = fields.borrow().first()
            {
                return format!("[Number: {}]", Value::Num(*n).to_display());
            }
            if names.len() == 1
                && names[0] == "__anagama_bool"
                && let Some(Value::Bool(b)) = fields.borrow().first()
            {
                return format!("[Boolean: {b}]");
            }
        }
        // Batch PAD (S6): console.log(-0) prints -0 (Node
        // inspect style); the value itself is unchanged.
        if let Value::Num(n) = v
            && *n == 0.0
            && n.is_sign_negative()
        {
            return "-0".to_string();
        }
        v.to_display()
    }

    /// Object(x) conversion (Batch IY): object values pass
    /// through; primitives box into wrappers; null/undefined
    /// and no-arg produce a fresh plain object.
    fn object_call(&mut self, argv: &[Value]) -> Value {
        match argv.first() {
            None | Some(Value::Void) | Some(Value::Null) | Some(Value::Tdz) | Some(Value::Hole) => {
                self.empty_obj()
            }
            Some(v @ (Value::Obj { .. } | Value::Arr(_) | Value::Fn(_))) => v.clone(),
            Some(Value::Str(s)) => {
                let obj = self.empty_obj();
                for (i, ch) in s.chars().enumerate() {
                    let _ = self.dyn_field_set(&obj, &i.to_string(), Value::Str(ch.to_string()));
                }
                let _ = self.dyn_field_set(&obj, "length", Value::Num(s.chars().count() as f64));
                obj
            }
            Some(Value::Num(n)) => {
                let obj = self.empty_obj();
                let _ = self.dyn_field_set(&obj, "__anagama_number", Value::Num(*n));
                obj
            }
            Some(Value::Bool(b)) => {
                let obj = self.empty_obj();
                let _ = self.dyn_field_set(&obj, "__anagama_bool", Value::Bool(*b));
                obj
            }
            Some(Value::Cell(c)) => {
                let inner = c.borrow().clone();
                self.object_call(&[inner])
            }
            Some(Value::ObjRt { .. }) => self.empty_obj(),
        }
    }

    /// The builtin Object constructor singleton (func sentinel
    /// u32::MAX; Object(x) dispatch lives in builtin_dispatch).
    fn builtin_object(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&u32::MAX) {
            return v.clone();
        }
        let cl = Rc::new(anagama_interp::ClosureVal {
            func: u32::MAX,
            captures: Rc::new(RefCell::new(Vec::new())),
            proto: Rc::new(RefCell::new(None)),
            props: Rc::new(RefCell::new(Vec::new())),
        });
        let v = Value::Fn(cl.clone());
        // Route through ensure_proto so its .prototype is the anchor.
        let anchor = self.ensure_proto(&cl);
        let sv = self.sentinel_cached(0xFFFF_FFC3);
        let _ = self.dyn_field_set(&anchor, "toString", sv);
        let sv = self.sentinel_cached(0xFFFF_FF8C);
        let _ = self.dyn_field_set(&anchor, "hasOwnProperty", sv);
        let sv = self.sentinel_cached(0xFFFF_FF0D);
        let _ = self.dyn_field_set(&anchor, "isPrototypeOf", sv);
        let sv = self.sentinel_cached(0xFFFF_FF0F);
        let _ = self.dyn_field_set(&anchor, "propertyIsEnumerable", sv);
        self.closure_cache0.insert(u32::MAX, v.clone());
        v
    }

    fn obj_key(v: &Value) -> Option<usize> {
        match v {
            Value::Obj { fields, .. } => Some(Rc::as_ptr(fields) as usize),
            // Batch PAG: Arr allocation ids are process-monotone
            // (never reused) — proto_links cannot alias a dead
            // array's entry onto a new allocation at the same Rc
            // address (ABA bug class).
            Value::Arr(a) => Some(a.borrow().id as usize),
            Value::Fn(cl) => Some(Rc::as_ptr(cl) as usize),
            _ => None,
        }
    }

    /// Inherited field lookup through instance -> prototype links
    /// (Batch FO), depth-capped; missing reads Void (undefined).
    /// Batch PX: spec Get(recv, @@toStringTag) for
    /// Object.prototype.toString — own field first (present-
    /// undefined counts), else the proto chain; accessor getters
    /// invoke exactly once (DynFlow::Throw propagates). Returns
    /// Some(s) only for string results (empty included).
    fn tostring_tag_get(&mut self, recv: &Value) -> Result<Option<String>, DynFlow> {
        let ctor = self.symbol_ctor();
        let tag_val = self.field_get_value(&ctor, "toStringTag");
        let Some(key) = symbol_key(&tag_val) else {
            return Ok(None);
        };
        let own: Option<Value> = match recv {
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                names
                    .iter()
                    .position(|n| *n == key)
                    .map(|idx| fields.borrow().get(idx).cloned().unwrap_or(Value::Void))
            }
            Value::Arr(a) => a.borrow().prop(&key),
            Value::Fn(cl) => cl
                .props
                .borrow()
                .iter()
                .rev()
                .find(|(n, _)| *n == key)
                .map(|(_, v)| v.clone()),
            _ => None,
        };
        let raw = match own {
            Some(v) => v,
            None => self.proto_lookup(recv, &key, 0),
        };
        let raw = match &raw {
            Value::Cell(c) => c.borrow().clone(),
            _ => raw.clone(),
        };
        let raw = if let Some((getter, _)) = accessor_parts(&raw) {
            if matches!(getter, Value::Fn(_)) {
                self.call_accessor(&getter, recv, &[])?
            } else {
                Value::Void
            }
        } else {
            raw
        };
        match &raw {
            Value::Str(s) => Ok(Some(s.clone())),
            _ => Ok(None),
        }
    }

    /// Batch PAG: method lookup for OrdinaryToPrimitive —
    /// own field, else proto chain; accessor getters invoked
    /// once (mirrors tostring_tag_get). None = missing.
    fn get_method(&mut self, recv: &Value, name: &str) -> Result<Option<Value>, DynFlow> {
        let own: Option<Value> = match recv {
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                names
                    .iter()
                    .position(|n| n == name)
                    .map(|i| fields.borrow().get(i).cloned().unwrap_or(Value::Void))
            }
            Value::Arr(a) => a.borrow().prop(name),
            Value::Fn(cl) => cl
                .props
                .borrow()
                .iter()
                .rev()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone()),
            _ => None,
        };
        let raw = match own {
            Some(v) => Some(v),
            None => {
                let p = self.proto_lookup(recv, name, 0);
                if matches!(p, Value::Void) {
                    None
                } else {
                    Some(p)
                }
            }
        };
        let raw = match raw {
            None => return Ok(None),
            Some(v) => v,
        };
        if let Some((getter, _)) = accessor_parts(&raw)
            && matches!(getter, Value::Fn(_))
        {
            let out = self.call_accessor(&getter, recv, &[])?;
            return Ok(Some(out));
        }
        Ok(Some(raw))
    }

    fn symbol_type_error(&mut self, domain: &str) -> DynFlow {
        DynFlow::Throw(self.make_error(
            0xFFFF_FF91,
            &[Value::Str(format!(
                "Cannot convert a Symbol value to a {domain}"
            ))],
        ))
    }

    fn prim_convert_error(&mut self) -> DynFlow {
        DynFlow::Throw(self.make_error(
            0xFFFF_FF91,
            &[Value::Str(
                "Cannot convert object to primitive value".to_string(),
            )],
        ))
    }

    /// Batch PAG: slot-default for valueOf/toString when the
    /// method is absent (or non-function): valueOf -> self
    /// (continues), wrappers -> their primitive, toString ->
    /// Arr join / Fn display / FFC3 tag (null-proto: none).
    fn prim_slot_default(&mut self, v: &Value, name: &str) -> Option<Value> {
        // Wrapper holders first (valueOf slot semantics).
        if let Value::Obj { shape, fields } = v {
            let names = self.shape_names(shape.get());
            if let Some(i) = names.iter().position(|n| n == "__anagama_number") {
                let fv = fields.borrow().get(i).cloned().unwrap_or(Value::Void);
                return Some(match name {
                    "valueOf" => fv,
                    _ => Value::Str(fv.to_display()),
                });
            }
            if let Some(i) = names.iter().position(|n| n == "__anagama_bool") {
                let fv = fields.borrow().get(i).cloned().unwrap_or(Value::Void);
                return Some(match name {
                    "valueOf" => fv,
                    _ => Value::Str(fv.to_display()),
                });
            }
            // String wrapper: core names 0..n-1,length.
            let core: Vec<usize> = (0..names.len())
                .filter(|&i| !names[i].starts_with("__sym_"))
                .collect();
            let cn = core.len();
            let is_str_wrap = cn >= 1
                && names[core[cn - 1]] == "length"
                && (0..cn - 1).all(|j| names[core[j]] == j.to_string());
            if is_str_wrap {
                let s: String = (0..cn - 1)
                    .map(|j| {
                        fields
                            .borrow()
                            .get(core[j])
                            .map(|v| v.to_display())
                            .unwrap_or_default()
                    })
                    .collect();
                return Some(match name {
                    "valueOf" => Value::Str(s.clone()),
                    _ => Value::Str(s),
                });
            }
        }
        match name {
            "valueOf" => Some(v.clone()),
            _ => match v {
                Value::Arr(a) => Some(Value::Str(arr_join_js(a))),
                Value::Fn(_) => Some(Value::Str(v.to_display())),
                Value::Obj { .. } | Value::ObjRt { .. } => {
                    if self.chain_reaches_null_proto(v) {
                        None
                    } else {
                        let ffc3 = Self::sentinel_fn(0xFFFF_FFC3);
                        self.call_json_hook(&ffc3, v, vec![]).ok()
                    }
                }
                _ => None,
            },
        }
    }

    #[allow(clippy::wrong_self_convention)]
    fn to_primitive(&mut self, v: &Value, hint: PrimHint) -> Result<Value, DynFlow> {
        if self.prim_depth > 256 {
            return Err(self.prim_convert_error());
        }
        self.prim_depth += 1;
        let r = self.to_primitive_inner(v, hint);
        self.prim_depth -= 1;
        r
    }

    #[allow(clippy::wrong_self_convention)]
    fn to_primitive_inner(&mut self, v: &Value, hint: PrimHint) -> Result<Value, DynFlow> {
        let owned: Value;
        let v = match v {
            Value::Cell(c) => {
                owned = c.borrow().clone();
                &owned
            }
            Value::Hole => return Ok(Value::Void),
            other => other,
        };
        // Batch PAG: symbol-tagged Arrs are already primitives
        // (pass through — loose-eq/strict compare them directly).
        if symbol_desc(v).is_some() {
            return Ok(v.clone());
        }
        let is_obj_like = matches!(
            v,
            Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
        );
        if !is_obj_like {
            return Ok(v.clone());
        }
        let hint_str = match hint {
            PrimHint::Number => "number",
            PrimHint::String => "string",
            PrimHint::Default => "default",
        };
        // @@toPrimitive (well-known symbol key).
        let ctor = self.symbol_ctor();
        let tv = self.field_get_value(&ctor, "toPrimitive");
        if let Some(key) = symbol_key(&tv)
            && let Some(m) = self.get_method(v, &key)?
        {
            if matches!(m, Value::Fn(_)) {
                // Batch PAG: sentinel receiver-mismatch (stale
                // proto link by Rc-address reuse) counts as
                // absent — fall through to ordinary conversion.
                let r_opt = match self.call_json_hook(&m, v, vec![Value::Str(hint_str.to_string())])
                {
                    Ok(r) => Some(r),
                    Err(DynFlow::Error(_)) => None,
                    Err(e) => return Err(e),
                };
                if let Some(r0) = r_opt {
                    let r = match &r0 {
                        Value::Cell(c) => c.borrow().clone(),
                        other => other.clone(),
                    };
                    if !matches!(
                        r,
                        Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
                    ) {
                        return Ok(r);
                    }
                    return Err(self.prim_convert_error());
                }
            }
            if !matches!(m, Value::Void) {
                return Err(DynFlow::Throw(self.make_error(
                    0xFFFF_FF91,
                    &[Value::Str(format!("{} is not a function", m.to_display()))],
                )));
            }
        }
        // Date default hint remaps to string.
        let eff_hint = if hint == PrimHint::Default {
            let is_date = matches!(v, Value::Obj{shape, ..}
                if self.shape_names(shape.get()) == ["__anagama_time"]);
            if is_date { PrimHint::String } else { hint }
        } else {
            hint
        };
        let order: [&str; 2] = if eff_hint == PrimHint::String {
            ["toString", "valueOf"]
        } else {
            ["valueOf", "toString"]
        };
        for name in order {
            if let Some(m) = self.get_method(v, name)? {
                if matches!(m, Value::Fn(_)) {
                    // Batch PAG: sentinel receiver-mismatch (stale
                    // proto link) counts as an absent method.
                    let r = match self.call_json_hook(&m, v, vec![]) {
                        Ok(r) => r,
                        Err(DynFlow::Error(_)) => continue,
                        Err(e) => return Err(e),
                    };
                    let r = match &r {
                        Value::Cell(c) => c.borrow().clone(),
                        other => other.clone(),
                    };
                    if !matches!(
                        r,
                        Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
                    ) {
                        return Ok(r);
                    }
                }
                continue;
            }
            if let Some(d) = self.prim_slot_default(v, name) {
                let d = match &d {
                    Value::Cell(c) => c.borrow().clone(),
                    other => other.clone(),
                };
                if !matches!(
                    d,
                    Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
                ) {
                    return Ok(d);
                }
            }
        }
        Err(self.prim_convert_error())
    }

    #[allow(clippy::wrong_self_convention)]
    fn to_number_vm(&mut self, v: &Value) -> Result<f64, DynFlow> {
        let p = self.to_primitive(v, PrimHint::Number)?;
        if symbol_direct(&p) {
            return Err(self.symbol_type_error("number"));
        }
        Ok(to_number_js(&p))
    }

    #[allow(clippy::wrong_self_convention)]
    fn to_string_vm(&mut self, v: &Value) -> Result<String, DynFlow> {
        let p = self.to_primitive(v, PrimHint::String)?;
        if symbol_direct(&p) {
            return Err(self.symbol_type_error("string"));
        }
        Ok(match &p {
            Value::Str(s) => s.clone(),
            other => other.to_display(),
        })
    }

    fn proto_lookup(&self, obj: &Value, name: &str, depth: u32) -> Value {
        if depth > 16 {
            return Value::Void;
        }
        let Some(key) = Self::obj_key(obj) else {
            return Value::Void;
        };
        let Some(proto) = self.proto_links.get(&key) else {
            return Value::Void;
        };
        match proto {
            Value::Obj { shape, fields } => {
                let names = self.shape_names(shape.get());
                match names.iter().position(|n| n.as_str() == name) {
                    Some(idx) => fields.borrow().get(idx).cloned().unwrap_or(Value::Void),
                    None => self.proto_lookup(proto, name, depth + 1),
                }
            }
            Value::Fn(cl) => {
                if name == "prototype" {
                    cl.proto.borrow().clone().unwrap_or(Value::Void)
                } else {
                    cl.props
                        .borrow()
                        .iter()
                        .rev()
                        .find(|(n, _)| n == name)
                        .map(|(_, v)| v.clone())
                        .unwrap_or(Value::Void)
                }
            }
            _ => Value::Void,
        }
    }

    /// `key in obj` (Batch GI): own or inherited field presence.
    /// Batch PAB3: shared Map/Set `size` intercept value (side
    /// tables; WeakMap/WeakSet have no size and fall through).
    fn coll_size_value(&self, obj: &Value) -> Option<Value> {
        if let Some(id) = self.coll_key(obj, "__anagama_map_id")
            && let Some(entries) = self.map_states.get(&id)
        {
            return Some(Value::Num(entries.len() as f64));
        }
        if let Some(id) = self.coll_key(obj, "__anagama_set_id")
            && let Some(vals) = self.set_states.get(&id)
        {
            return Some(Value::Num(vals.len() as f64));
        }
        None
    }

    /// Batch PAB3: anchor-name predicate (hasOwnProperty/toString/
    /// isPrototypeOf/propertyIsEnumerable/constructor on a
    /// non-null-proto chain) — single source for FieldGet,
    /// IndexGet, and in_op.
    fn obj_has_anchor_fallback(&self, obj: &Value, name: &str) -> bool {
        matches!(
            name,
            "hasOwnProperty"
                | "toString"
                | "isPrototypeOf"
                | "propertyIsEnumerable"
                | "constructor"
        ) && !self.chain_reaches_null_proto(obj)
    }

    /// Batch PAB3: synthesized Object.prototype fallback value
    /// (PAB2 canonical singletons). Caller guarantees own+proto
    /// miss; null-proto chains yield None.
    fn obj_anchor_fallback(&mut self, obj: &Value, name: &str) -> Option<Value> {
        if !self.obj_has_anchor_fallback(obj, name) {
            return None;
        }
        Some(match name {
            "hasOwnProperty" => self.sentinel_cached(0xFFFF_FF8C),
            "toString" => self.sentinel_cached(0xFFFF_FFC3),
            "isPrototypeOf" => self.sentinel_cached(0xFFFF_FF0D),
            "propertyIsEnumerable" => self.sentinel_cached(0xFFFF_FF0F),
            _ => self.builtin_object(),
        })
    }

    fn in_op(&mut self, key: &Value, obj: &Value) -> Result<bool, DynFlow> {
        // Batch LB/PAD: symbol keys synthesize __sym_N names;
        // other keys ToString-coerce like JS (`0 in arr`).
        let sym_owned: String;
        let name_owned: String;
        let name: &str = match key {
            Value::Str(s) => s.as_str(),
            Value::Num(n) => {
                name_owned = anagama_interp::js_num_to_string(*n);
                &name_owned
            }
            Value::Bool(b) => {
                name_owned = b.to_string();
                &name_owned
            }
            Value::Null => "null",
            Value::Void | Value::Tdz => "undefined",
            other => match symbol_key(other) {
                Some(k) => {
                    sym_owned = k;
                    &sym_owned
                }
                None => {
                    // Batch PAG: ToPropertyKey for object keys
                    // (custom toString); Throw propagates catchably
                    // via the BinOp In arm's local unwind.
                    name_owned = self.to_string_vm(other)?;
                    &name_owned
                }
            },
        };
        // Batch PAE (G6): `in` on a symbol receiver throws.
        if let Some(desc) = symbol_desc(obj) {
            let key_s = match symbol_desc(key) {
                Some(d) => format!("Symbol({d})"),
                None => name.to_string(),
            };
            return Err(DynFlow::Throw(self.make_error(
                0xFFFF_FF91,
                &[Value::Str(format!(
                    "Cannot use 'in' operator to search for '{key_s}' in Symbol({desc})"
                ))],
            )));
        }
        Ok(match obj {
            Value::Obj { shape, .. } => {
                let names = self.shape_names(shape.get());
                names.iter().any(|n| n == name)
                    || !matches!(self.proto_lookup(obj, name, 0), Value::Void)
                    || (name == "size" && self.coll_size_value(obj).is_some())
                    || self.obj_has_anchor_fallback(obj, name)
            }
            Value::Arr(a) => {
                let b = a.borrow();
                b.prop(name).is_some()
                    || name == "length"
                    || self.obj_has_anchor_fallback(obj, name)
                    || name
                        .parse::<usize>()
                        .map(|i| {
                            b.elems
                                .get(i)
                                .map(|v| !matches!(v, Value::Hole))
                                .unwrap_or(false)
                        })
                        .unwrap_or(false)
            }
            Value::Fn(cl) => {
                cl.props.borrow().iter().any(|(n, _)| n == name) || name == "prototype"
            }
            _ => {
                return Err(
                    self.throw_class_str("TypeError: Cannot use 'in' operator on non-object")
                );
            }
        })
    }

    /// `lhs instanceof rhs` (Batch FP): rhs must be a function;
    /// walks lhs's prototype-link chain for rhs's prototype
    /// object. Non-object lhs reads false (JS semantics).
    fn instance_of(&mut self, lhs: &Value, rhs: &Value) -> Result<bool, DynFlow> {
        let Value::Fn(cl) = rhs else {
            return Err(self.throw_class_str("TypeError: RHS of instanceof is not callable"));
        };
        if cl.func == u32::MAX {
            // Builtin Object: any object is an instance.
            return Ok(matches!(
                lhs,
                Value::Obj { .. } | Value::ObjRt { .. } | Value::Arr(_) | Value::Fn(_)
            ));
        }
        let target = self.ensure_proto(cl);
        if !matches!(
            target,
            Value::Obj { .. } | Value::ObjRt { .. } | Value::Fn(_)
        ) {
            return Err(self.throw_class_str("TypeError: rhs.prototype is not an object"));
        }
        let mut cur = lhs.clone();
        for _ in 0..16 {
            let Some(key) = Self::obj_key(&cur) else {
                return Ok(false);
            };
            let next = match self.proto_links.get(&key).cloned() {
                Some(p) => p,
                None => match self.implicit_proto(&cur) {
                    Some(p) => p,
                    None => return Ok(false),
                },
            };
            if dyn_eq(&next, &target) {
                return Ok(true);
            }
            cur = next;
        }
        Ok(false)
    }

    /// Intrinsic [[Prototype]] for exotic holders that carry no own
    /// proto_links entry: Array instances inherit Array.prototype and
    /// functions inherit Function.prototype. Objects keep the
    /// explicit-link-only walk (plain literals are covered by the
    /// Object fast path above; Object.create(Array.prototype) has an
    /// explicit link).
    fn implicit_proto(&mut self, v: &Value) -> Option<Value> {
        let ctor = match v {
            Value::Arr(_) => self.builtin_array(),
            Value::Fn(_) => self.function_ctor(),
            _ => return None,
        };
        match &ctor {
            Value::Fn(cl) => Some(self.ensure_proto(cl)),
            _ => None,
        }
    }

    /// Call a function value (sentinel or closure) — shared by
    /// callback intercepts (replace/map, Batch FX).
    /// Sloppy `this` coercion (Batch PAH21): undefined/null become
    /// the global object; strictness is not tracked (recorded).
    fn this_arg_or_global(&mut self, this_arg: &Value) -> Value {
        match this_arg {
            Value::Void | Value::Tdz | Value::Null => self.global_object(),
            v => v.clone(),
        }
    }

    /// Unwrap bound-function sentinels: returns (target, bound this,
    /// preset ++ args). Stops at an empty-capture bind sentinel
    /// (the `bind` method itself).
    fn unwrap_bound(
        mut target: Value,
        mut this_v: Value,
        mut args: Vec<Value>,
    ) -> (Value, Value, Vec<Value>) {
        while let Value::Fn(cl) = &target {
            if cl.func != 0xFFFF_FF4E {
                break;
            }
            let caps = cl.captures.borrow().clone();
            let Some(inner) = caps.first().cloned() else {
                break;
            };
            let mut a: Vec<Value> = caps.iter().skip(2).cloned().collect();
            a.extend(args);
            args = a;
            this_v = caps.get(1).cloned().unwrap_or(Value::Void);
            target = inner;
        }
        (target, this_v, args)
    }

    /// Call with an explicit `this` (Batch PAH21): bound targets keep
    /// the bound this; templates seed slot 0 (sloppy-coerced);
    /// recv-taking sentinels get the receiver prefix.
    fn call_fn_value_this(
        &mut self,
        fv: &Value,
        this_arg: &Value,
        argv: &[Value],
    ) -> Result<Value, DynFlow> {
        let (target, this_v, args) =
            Self::unwrap_bound(fv.clone(), this_arg.clone(), argv.to_vec());
        let Value::Fn(cl) = &target else {
            return Err("D0 callback is not a function".into());
        };
        if cl.func == 0xFFFF_FF4E {
            // `bind` itself (no captures): existing error path.
            return self.call_fn_value(&target, &args);
        }
        if cl.func >= 0xFFFF_FE00 {
            if matches!(cl.func, 0xFFFF_FFC9 | 0xFFFF_FFCA | 0xFFFF_FF08) {
                return self.call_fn_value(&target, &args);
            }
            let recv_prefixed = (0xFFFF_FF62..=0xFFFF_FF68).contains(&cl.func)
                || (0xFFFF_FFA0..=0xFFFF_FFA2).contains(&cl.func)
                || (0xFFFF_FFAA..=0xFFFF_FFAD).contains(&cl.func)
                || cl.func == 0xFFFF_FFDF
                || cl.func == 0xFFFF_FE11
                || cl.func == 0xFFFF_FE13
                || cl.func == 0xFFFF_FE14
                || cl.func == 0xFFFF_FFDC
                || cl.func == 0xFFFF_FE30
                || cl.func == 0xFFFF_FE21
                || (0xFFFF_FFB1..=0xFFFF_FFB2).contains(&cl.func)
                || matches!(cl.func, 0xFFFF_FFC3 | 0xFFFF_FFC5 | 0xFFFF_FF8C | 0xFFFF_FF0D | 0xFFFF_FF1D | 0xFFFF_FF1E | 0xFFFF_FF1F | 0xFFFF_FF5F | 0xFFFF_FF2A..=0xFFFF_FF2F | 0xFFFF_FFE7..=0xFFFF_FFEA | 0xFFFF_FFED..=0xFFFF_FFFC | 0xFFFF_FFCB..=0xFFFF_FFCD | 0xFFFF_FE43..=0xFFFF_FE44 | 0xFFFF_FE48..=0xFFFF_FE4B | 0xFFFF_FE4D..=0xFFFF_FE51);
            if recv_prefixed {
                let this_v = self.this_arg_or_global(&this_v);
                let mut a2 = vec![this_v];
                a2.extend(args);
                return if cl.func == 0xFFFF_FFDF {
                    self.dispatch_sentinel(cl, &a2)
                } else {
                    self.builtin_dispatch(cl.func, &a2)
                };
            }
            return self.call_fn_value(&target, &args);
        }
        let strict = match &target {
            Value::Fn(cl) => self.tmpl_by_idx(cl.func).map(|t| t.strict).unwrap_or(false),
            _ => false,
        };
        let this_v = if strict {
            match this_v {
                Value::Tdz => Value::Void,
                v => v,
            }
        } else {
            self.this_arg_or_global(&this_v)
        };
        self.call_json_hook(&target, &this_v, args)
    }

    fn call_fn_value(&mut self, fv: &Value, argv: &[Value]) -> Result<Value, DynFlow> {
        let Value::Fn(cl) = fv else {
            return Err("D0 callback is not a function".into());
        };
        if cl.func == 0xFFFF_FFC9 || cl.func == 0xFFFF_FFCA {
            let target = cl.captures.borrow().first().cloned().unwrap_or(Value::Void);
            if let Some(k) = self.promise_target_key(&target) {
                let v = argv.first().cloned().unwrap_or(Value::Void);
                if cl.func == 0xFFFF_FFC9 {
                    self.resolve_promise(k, v);
                } else {
                    self.reject_promise(k, v);
                }
            }
            return Ok(Value::Void);
        }
        if cl.func == 0xFFFF_FF08 {
            return Ok(self.global_object());
        }
        if cl.func == 0xFFFF_FF4E {
            let caps = cl.captures.borrow().clone();
            if caps.is_empty() {
                return Err(self.throw_class_str("TypeError: bind sentinel called without target"));
            }
            let target = caps[0].clone();
            let this_arg = caps.get(1).cloned().unwrap_or(Value::Void);
            let preset: Vec<Value> = caps.iter().skip(2).cloned().collect();
            return self.bound_call(&target, &this_arg, &preset, argv);
        }
        if cl.func >= 0xFFFF_FE00 {
            let r = self.builtin_dispatch(cl.func, argv)?;
            return Ok(r);
        }
        let tmpl = self
            .tmpl_by_idx(cl.func)
            .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?;
        let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
        for (i, a) in argv
            .iter()
            .take(tmpl.params.len().saturating_sub(tmpl.this_offset))
            .enumerate()
        {
            locals2[tmpl.this_offset + i] = a.clone();
        }
        for (k, c) in cl.captures.borrow().iter().enumerate() {
            if tmpl.params.len() + k < locals2.len() {
                locals2[tmpl.params.len() + k] = c.clone();
            }
        }
        if self.depth > self.depth_limit {
            return Err("D0 call depth exceeded".into());
        }
        self.depth += 1;
        let r = self.exec_prepared(&tmpl, locals2, argv, Some(Value::Fn(cl.clone())));
        self.depth -= 1;
        match r {
            Ok(v) => Ok(v),
            Err(DynFlow::Throw(v)) => Err(DynFlow::Throw(v)),
            Err(e) => Err(e),
        }
    }

    /// Cursor position of a Map/Set iterator object (A3):
    /// `(index, remaining)`. The identity check against the pinned
    /// owner rejects a recycled allocation (ABA).
    fn iter_state_pos(&self, v: &Value) -> Option<(usize, usize)> {
        let key = Self::obj_key(v)?;
        let st = self.iter_states.get(&key)?;
        if !dyn_eq(&st.owner, v) {
            return None;
        }
        Some((st.index, st.items.len().saturating_sub(st.index)))
    }

    /// Remaining items of an iterator object without advancing it
    /// (read-only helper used by spread/from/constructor paths;
    /// consuming them twice is a recorded divergence).
    fn iter_remaining(&self, v: &Value) -> Option<Vec<Value>> {
        let (start, _) = self.iter_state_pos(v)?;
        let key = Self::obj_key(v)?;
        let st = self.iter_states.get(&key)?;
        Some(st.items[start..].to_vec())
    }

    /// Shared prototype for Map/Set iterator objects: `next` and
    /// `@@iterator` (returns this).
    fn iter_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE45) {
            return v.clone();
        }
        let p = self.empty_obj();
        let _ = self.dyn_field_set(&p, "next", Self::sentinel_fn(0xFFFF_FE43));
        if let Some(sk) = symbol_key(&self.iterator_symbol()) {
            let _ = self.dyn_field_set(&p, &sk, Self::sentinel_fn(0xFFFF_FE44));
        }
        self.closure_cache0.insert(0xFFFF_FE45, p.clone());
        p
    }

    /// Allocate an iterator object over a snapshot of `items`.
    fn new_iter(&mut self, items: Vec<Value>) -> Value {
        let obj = self.empty_obj();
        if let Some(key) = Self::obj_key(&obj) {
            self.iter_states.insert(
                key,
                IterState {
                    owner: obj.clone(),
                    items,
                    index: 0,
                },
            );
        }
        let proto = self.iter_proto();
        if let Some(key) = Self::obj_key(&obj) {
            self.proto_links.insert(key, proto);
        }
        obj
    }

    /// Hidden-id field reader for Map/Set side tables (Batch HE).
    fn coll_key(&self, v: &Value, field: &str) -> Option<usize> {
        let Value::Obj { shape, fields } = v else {
            return None;
        };
        let names = self.shape_names(shape.get());
        let i = names.iter().position(|n| n == field)?;
        match fields.borrow().get(i) {
            Some(Value::Num(n)) => Some(*n as usize),
            _ => None,
        }
    }

    fn arr_value(elems: Vec<Value>) -> Value {
        Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(elems))))
    }

    /// Batch HOF: read array index `i` live (HasProperty semantics):
    /// `None` when the index is beyond the current length or is a hole.
    /// The borrow is scoped to this call, so a callback may re-enter the
    /// same array (nested HOF, splice, sort, ...) without a RefCell panic.
    fn arr_index_live(a: &Rc<RefCell<anagama_interp::ArrVal>>, i: usize) -> Option<Value> {
        let b = a.borrow();
        match b.elems.get(i) {
            Some(Value::Hole) | None => None,
            Some(v) => Some(v.clone()),
        }
    }

    /// The global object singleton (Batch HN): `global` /
    /// `globalThis` and the `Function('return this')()` idiom.
    /// Fields: Object, global, globalThis (self-refs).
    fn global_object(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF09) {
            return v.clone();
        }
        let o = self.empty_obj();
        let obj_ctor = self.builtin_object();
        let _ = self.dyn_field_set(&o, "Object", obj_ctor);
        // Batch IR: global isFinite/isNaN bindings (lodash
        // `root.isFinite` detection reads these).
        let _ = self.dyn_field_set(&o, "isFinite", Self::sentinel_fn(0xFFFF_FF40));
        // Batch LL: global Buffer binding (lodash root.Buffer
        // detection in isbuffer-style modules).
        let buf = self.buffer_ctor();
        let _ = self.dyn_field_set(&o, "Buffer", buf);
        let _ = self.dyn_field_set(&o, "isNaN", Self::sentinel_fn(0xFFFF_FF41));
        let _ = self.dyn_field_set(&o, "setTimeout", Self::sentinel_fn(0xFFFF_FFB4));
        let _ = self.dyn_field_set(&o, "setImmediate", Self::sentinel_fn(0xFFFF_FFB8));
        let _ = self.dyn_field_set(&o, "clearImmediate", Self::sentinel_fn(0xFFFF_FFB9));
        let _ = self.dyn_field_set(&o, "clearTimeout", Self::sentinel_fn(0xFFFF_FFB5));
        let _ = self.dyn_field_set(&o, "setInterval", Self::sentinel_fn(0xFFFF_FFB6));
        let _ = self.dyn_field_set(&o, "clearInterval", Self::sentinel_fn(0xFFFF_FFB7));
        let date_ctor_v = self.date_ctor();
        let _ = self.dyn_field_set(&o, "Date", date_ctor_v);
        let promise_ctor_v = self.promise_ctor();
        let _ = self.dyn_field_set(&o, "Promise", promise_ctor_v);
        let _ = self.dyn_field_set(&o, "queueMicrotask", Self::sentinel_fn(0xFFFF_FFD0));
        let crypto_v = self.builtin_crypto();
        let _ = self.dyn_field_set(&o, "crypto", crypto_v);
        let _ = self.dyn_field_set(&o, "structuredClone", Self::sentinel_fn(0xFFFF_FFA8));
        let u8_ctor_v = self.uint8_ctor();
        let _ = self.dyn_field_set(&o, "Uint8Array", u8_ctor_v);
        let _ = self.dyn_field_set(&o, "ArrayBuffer", Self::sentinel_fn(0xFFFF_FF0A));
        let _ = self.dyn_field_set(&o, "global", o.clone());
        let _ = self.dyn_field_set(&o, "globalThis", o.clone());
        self.closure_cache0.insert(0xFFFF_FF09, o.clone());
        o
    }

    /// Date constructor epoch-ml computation (Batch JJ).
    fn date_ctor_ms(vm: &DynVm, argv: &[Value]) -> f64 {
        match argv.len() {
            0 => Self::now_ms(),
            1 => {
                let a = &argv[0];
                if let Some(t) = vm.date_time_of(a) {
                    t
                } else {
                    match a {
                        Value::Str(s) => Self::parse_date_string(s),
                        v => to_number_js(v),
                    }
                }
            }
            _ => {
                let g = |i: usize, def: f64| argv.get(i).map(to_number_js).unwrap_or(def);
                let y = g(0, f64::NAN);
                let mo = g(1, f64::NAN);
                // Batch NH: any provided NaN field -> NaN time.
                if y.is_nan()
                    || mo.is_nan()
                    || argv
                        .iter()
                        .skip(2)
                        .take(5)
                        .any(|v| to_number_js(v).is_nan())
                {
                    return f64::NAN;
                }
                // Batch NH: years 0..=99 map to 1900+, and
                // month overflow carries into the year.
                let y0 = y.trunc() as i64;
                let y0 = if (0..=99).contains(&y0) {
                    y0 + 1900
                } else {
                    y0
                };
                let mo0 = mo.trunc() as i64;
                // Batch D0: multi-arg construction reads the
                // components as LOCAL time (Node), so build the
                // civil wall-clock ms then resolve it through the
                // host TZif offset.
                let local_ms = Self::days_from_civil(
                    y0 + mo0.div_euclid(12),
                    mo0.rem_euclid(12) + 1,
                    g(2, 1.0).trunc() as i64,
                ) as f64
                    * 86_400_000.0
                    + g(3, 0.0) * 3_600_000.0
                    + g(4, 0.0) * 60_000.0
                    + g(5, 0.0) * 1000.0
                    + g(6, 0.0);
                Self::local_ms_to_utc(local_ms)
            }
        }
    }

    /// TZif transition table (Batch KS): (start_epoch_sec, gmtoff_sec)
    /// pairs covering all instants; empty means UTC fallback.
    fn tz_transitions() -> &'static Vec<(i64, i32)> {
        static CACHE: std::sync::OnceLock<Vec<(i64, i32)>> = std::sync::OnceLock::new();
        CACHE.get_or_init(|| {
            fn be32(d: &[u8], o: usize) -> Option<u32> {
                d.get(o..o + 4)
                    .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            }
            fn be64(d: &[u8], o: usize) -> Option<i64> {
                d.get(o..o + 8)
                    .map(|b| i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
            }
            fn parse_block(d: &[u8], hdr: usize, wide: bool) -> Option<(Vec<(i64, i32)>, usize)> {
                if d.len() < hdr + 44 {
                    return None;
                }
                let timecnt = be32(d, hdr + 32)? as usize;
                let typecnt = be32(d, hdr + 36)? as usize;
                let charcnt = be32(d, hdr + 40)? as usize;
                let leapcnt = be32(d, hdr + 28)? as usize;
                let isstdcnt = be32(d, hdr + 24)? as usize;
                let isutcnt = be32(d, hdr + 20)? as usize;
                let tsz = if wide { 8 } else { 4 };
                let mut off = hdr + 44;
                let mut times: Vec<i64> = Vec::new();
                for _ in 0..timecnt {
                    times.push(if wide {
                        be64(d, off)?
                    } else {
                        be32(d, off)? as i32 as i64
                    });
                    off += tsz;
                }
                let idxs: Vec<u8> = d.get(off..off + timecnt)?.to_vec();
                off += timecnt;
                let mut types: Vec<(i32, u8)> = Vec::new();
                for _ in 0..typecnt {
                    let g = be32(d, off)? as i32;
                    let dst = *d.get(off + 4)?;
                    types.push((g, dst));
                    off += 6;
                }
                let total = types
                    .iter()
                    .find(|(_, dst)| *dst == 0)
                    .or_else(|| types.first())
                    .map(|t| t.0)
                    .unwrap_or(0);
                let mut out: Vec<(i64, i32)> = vec![(i64::MIN, total)];
                for (i, t) in times.iter().enumerate() {
                    let ty = types.get(idxs[i] as usize).copied().unwrap_or((0, 0));
                    out.push((*t, ty.0));
                }
                let consumed = off + charcnt + leapcnt * (tsz + 4) + isstdcnt + isutcnt;
                Some((out, consumed))
            }
            fn load(path: &std::path::Path) -> Option<Vec<(i64, i32)>> {
                let d = std::fs::read(path).ok()?;
                if d.len() < 44 || &d[0..4] != b"TZif" {
                    return None;
                }
                let (v1, used) = parse_block(&d, 0, false)?;
                if d[4] == 0 {
                    return Some(v1);
                }
                // v2+: second header at `used`, 64-bit transitions.
                parse_block(&d, used, true).map(|(v, _)| v).or(Some(v1))
            }
            // POSIX TZ string std-offset subset: letters then signed
            // hh[:mm]; POSIX sign is west-positive (EST5 = UTC-5).
            fn posix_offset(tz: &str) -> Option<Vec<(i64, i32)>> {
                let tz = tz.strip_prefix(':').unwrap_or(tz);
                let pos_sign_end = tz.find(|c: char| c.is_ascii_digit() || c == '-' || c == '+')?;
                let rest = &tz[pos_sign_end..];
                let (sign, rest) = if let Some(r) = rest.strip_prefix('-') {
                    (1i32, r)
                } else if let Some(r) = rest.strip_prefix('+') {
                    (-1i32, r)
                } else {
                    (-1i32, rest)
                };
                let mut segs = rest.split([',', ';']);
                let hms = segs.next()?;
                let parts: Vec<&str> = hms.split(':').collect();
                let h: i32 = parts.first()?.parse().ok()?;
                let m: i32 = if parts.len() > 1 {
                    parts[1].parse().ok()?
                } else {
                    0
                };
                Some(vec![(i64::MIN, sign * (h * 3600 + m * 60))])
            }
            if let Ok(tz) = std::env::var("TZ") {
                let tz = tz.trim();
                if !tz.is_empty() {
                    let name = tz.strip_prefix(':').unwrap_or(tz);
                    let candidates: Vec<std::path::PathBuf> = if name.starts_with('/') {
                        vec![name.into()]
                    } else {
                        vec![
                            format!("/usr/share/zoneinfo/{name}").into(),
                            format!("/var/db/timezone/zoneinfo/{name}").into(),
                        ]
                    };
                    for c in &candidates {
                        if let Some(v) = load(c) {
                            return v;
                        }
                    }
                    if let Some(v) = posix_offset(name) {
                        return v;
                    }
                    return Vec::new();
                }
            }
            load(std::path::Path::new("/etc/localtime")).unwrap_or_default()
        })
    }

    /// Local UTC offset in ms at an epoch-ms instant (Batch KS).
    fn local_offset_ms(ms: f64) -> i64 {
        let tr = Self::tz_transitions();
        if tr.is_empty() {
            return 0;
        }
        let t = (ms / 1000.0) as i64;
        let mut off = tr[0].1 as i64;
        for &(start, o) in tr.iter() {
            if t >= start {
                off = o as i64;
            } else {
                break;
            }
        }
        off * 1000
    }

    /// Resolve a LOCAL wall-clock ms to an epoch-ms instant via the
    /// host TZif transition table (Batch D0). Ambiguous (fall-back)
    /// local times resolve to the earlier instant and non-existent
    /// (spring-forward gap) times use the pre-transition offset,
    /// matching ECMA-262's compatible disambiguation and Node.
    fn local_ms_to_utc(local_ms: f64) -> f64 {
        if local_ms.is_nan() || !local_ms.is_finite() {
            return local_ms;
        }
        let tr = Self::tz_transitions();
        if tr.is_empty() {
            return local_ms;
        }
        // Interval of entry i in local time: [start + off, next + off).
        // Iterating in UTC order means an overlap matches the
        // pre-transition entry first (the earlier instant).
        for i in 0..tr.len() {
            let off = tr[i].1 as i64;
            let start = if tr[i].0 == i64::MIN {
                f64::NEG_INFINITY
            } else {
                tr[i].0 as f64 * 1000.0 + off as f64 * 1000.0
            };
            let end = match tr.get(i + 1) {
                Some((s, _)) => *s as f64 * 1000.0 + off as f64 * 1000.0,
                None => f64::INFINITY,
            };
            if local_ms >= start && local_ms < end {
                return local_ms - off as f64 * 1000.0;
            }
        }
        // Gap: no entry contains the local time; use the offset in
        // effect before the transition (ECMA-262 compatible rule).
        for i in 1..tr.len() {
            let before = tr[i - 1].1 as i64;
            let after = tr[i].1 as i64;
            let at = tr[i].0 as f64 * 1000.0;
            let lo = at + before.min(after) as f64 * 1000.0;
            let hi = at + before.max(after) as f64 * 1000.0;
            if local_ms >= lo && local_ms < hi {
                return local_ms - before as f64 * 1000.0;
            }
        }
        local_ms - Self::local_offset_ms(local_ms) as f64
    }

    /// Days-from-civil (Hinnant), m in 1..=12 (Batch JJ Date math).
    fn days_from_civil(mut y: i64, m: i64, d: i64) -> i64 {
        if m <= 2 {
            y -= 1;
        }
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    /// Civil-from-days (Hinnant): (year, month 1..12, day).
    fn civil_from_days(z0: i64) -> (i64, u32, u32) {
        let z = z0 + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = (z - era * 146097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        (if m <= 2 { y + 1 } else { y }, m, d)
    }

    /// Math.random source (Batch LT): splitmix64 over
    /// nanosecond time XOR a process counter (non-deterministic
    /// by design, like the real Math.random).
    fn math_random() -> f64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CTR: AtomicU64 = AtomicU64::new(0x2545_F491_4F6C_DD1D);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let mut x = nanos ^ CTR.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn now_ms() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(f64::NAN)
    }

    /// Legacy date-string subset (Batch KY): slash dates,
    /// month-name forms, optional weekday prefix and GMT/UTC
    /// suffix. Local-zone readings use UTC (recorded subset).
    fn parse_date_legacy(s: &str) -> f64 {
        fn month_num(tok: &str) -> Option<i64> {
            let t = tok.trim_end_matches(',');
            if t.len() < 3 {
                return None;
            }
            let head = t[..3].to_ascii_lowercase();
            const NAMES: [&str; 12] = [
                "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
            ];
            NAMES.iter().position(|n| *n == head).map(|i| i as i64 + 1)
        }
        fn num(tok: &str) -> Option<i64> {
            let t = tok.trim_end_matches(',');
            if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            t.parse().ok()
        }
        fn year_of(tok: &str) -> Option<i64> {
            let y = num(tok)?;
            if tok.trim_end_matches(',').len() == 2 {
                Some(2000 + y)
            } else {
                Some(y)
            }
        }
        let mut rest = s.trim();
        // Optional weekday prefix "Wed, ".
        if let Some(pos) = rest.find(", ") {
            let head = &rest[..pos].trim();
            const WDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
            if head.len() == 3 && WDAYS.contains(&head.to_ascii_lowercase().as_str()) {
                rest = rest[pos + 2..].trim();
            }
        }
        // Optional trailing GMT/UTC zone token.
        for z in [" GMT", " UTC"] {
            if let Some(stripped) = rest.strip_suffix(z) {
                rest = stripped.trim_end();
            }
        }
        let toks: Vec<&str> = rest.split_whitespace().collect();
        if toks.is_empty() {
            return f64::NAN;
        }
        // Optional trailing time token HH:mm(:ss(.fff)?)?.
        let (date_toks, tod_ms): (&[&str], f64) = match toks.last() {
            Some(t) if t.contains(':') => {
                let segs: Vec<&str> = t.split(':').collect();
                if segs.len() > 3 {
                    return f64::NAN;
                }
                let hh = num(segs[0]).unwrap_or(-1);
                let mm = if segs.len() > 1 {
                    num(segs[1]).unwrap_or(-1)
                } else {
                    0
                };
                let (ss, frac) = if segs.len() > 2 {
                    match segs[2].split_once('.') {
                        Some((w, f)) => {
                            let fv: f64 = if f.bytes().all(|b| b.is_ascii_digit()) && !f.is_empty()
                            {
                                format!("{:0<3}", &f[..f.len().min(3)])
                                    .parse()
                                    .unwrap_or(f64::NAN)
                            } else {
                                f64::NAN
                            };
                            (num(w).unwrap_or(-1), fv)
                        }
                        None => (num(segs[2]).unwrap_or(-1), 0.0),
                    }
                } else {
                    (0, 0.0)
                };
                if !(0..=23).contains(&hh)
                    || !(0..=59).contains(&mm)
                    || !(0..=59).contains(&ss)
                    || frac.is_nan()
                {
                    return f64::NAN;
                }
                (
                    &toks[..toks.len() - 1],
                    (hh * 3600 + mm * 60 + ss) as f64 * 1000.0 + frac,
                )
            }
            _ => (&toks[..], 0.0),
        };
        let (year, month, day): (i64, i64, i64) =
            if date_toks.len() == 1 && date_toks[0].contains('/') {
                // YYYY/MM/DD or MM/DD/YYYY slash forms.
                let segs: Vec<&str> = date_toks[0].split('/').collect();
                if segs.len() != 3 {
                    return f64::NAN;
                }
                let (Some(a), Some(b), Some(c)) = (num(segs[0]), num(segs[1]), num(segs[2])) else {
                    return f64::NAN;
                };
                if segs[0].len() >= 4 {
                    (a, b, c)
                } else {
                    (c, a, b)
                }
            } else if date_toks.len() == 3 {
                match (
                    month_num(date_toks[0]),
                    num(date_toks[1]),
                    year_of(date_toks[2]),
                ) {
                    (Some(m), Some(d), Some(y)) => (y, m, d),
                    _ => match (
                        num(date_toks[0]),
                        month_num(date_toks[1]),
                        year_of(date_toks[2]),
                    ) {
                        (Some(d), Some(m), Some(y)) => (y, m, d),
                        _ => return f64::NAN,
                    },
                }
            } else {
                return f64::NAN;
            };
        if !(1..=12).contains(&month) || day < 1 {
            return f64::NAN;
        }
        // Validate day against month length via civil roundtrip:
        // days_from_civil normalizes; reject overflow by
        // recomputing the date from the day count.
        let days = Self::days_from_civil(year, month, 1) + (day - 1);
        let (ry, rm, rd) = Self::civil_from_days(days);
        if ry != year || rm as i64 != month || rd as i64 != day {
            return f64::NAN;
        }
        days as f64 * 86_400_000.0 + tod_ms
    }

    /// Date-string entry (Batch KY): ISO subset first, legacy
    /// subset as fallback.
    fn parse_date_string(s: &str) -> f64 {
        let iso = Self::parse_date_iso(s);
        if iso.is_nan() {
            Self::parse_date_legacy(s)
        } else {
            iso
        }
    }

    /// ISO date-string subset parser (Batch JM): year, year-month,
    /// date, and date-time with optional Z/offset. Bare >=4-digit
    /// years read as Jan 1 UTC (JS ISO); no-zone date-times are
    /// read as UTC (local-time divergence recorded). NaN else.
    fn parse_date_iso(s: &str) -> f64 {
        fn days_in_month(y: i64, m: u32) -> u32 {
            match m {
                1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                4 | 6 | 9 | 11 => 30,
                2 => {
                    if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                        29
                    } else {
                        28
                    }
                }
                _ => 0,
            }
        }
        fn digits(s: &str, lo: usize, hi: usize) -> Option<i64> {
            if s.len() < lo || s.len() > hi || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()
        }
        let s = s.trim();
        if s.is_empty() {
            return f64::NAN;
        }
        // Split date / time at 'T' or a single space separator.
        let (date_part, time_part) = match s.find(['T', ' ']) {
            Some(i) => (&s[..i], Some(s[i + 1..].trim())),
            None => (s, None),
        };
        let dsegs: Vec<&str> = date_part.split('-').collect();
        let (year, month, day): (i64, i64, i64) = match dsegs.len() {
            1 => match digits(dsegs[0], 4, 6) {
                Some(y) => (y, 1, 1),
                None => return f64::NAN,
            },
            2 => {
                let (Some(y), Some(m)) = (digits(dsegs[0], 4, 6), digits(dsegs[1], 1, 2)) else {
                    return f64::NAN;
                };
                (y, m, 1)
            }
            3 => {
                let (Some(y), Some(m), Some(d)) = (
                    digits(dsegs[0], 4, 6),
                    digits(dsegs[1], 1, 2),
                    digits(dsegs[2], 1, 2),
                ) else {
                    return f64::NAN;
                };
                (y, m, d)
            }
            _ => return f64::NAN,
        };
        if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month as u32) as i64 {
            return f64::NAN;
        }
        let mut ms = Self::days_from_civil(year, month, day) as f64 * 86_400_000.0;
        if let Some(tp) = time_part {
            if tp.is_empty() {
                return f64::NAN;
            }
            // Zone suffix split. Batch D0: a date-time WITHOUT a
            // zone is local time (Node); date-only stays UTC.
            let (clock, offset_ms): (&str, Option<f64>) =
                if let Some(stripped) = tp.strip_suffix('Z') {
                    (stripped, Some(0.0))
                } else if let Some(pos) = tp.rfind(['+', '-'])
                    && pos > 0
                {
                    let z = &tp[pos..];
                    let zdig = z[1..].replace(':', "");
                    match digits(&zdig, 3, 4) {
                        Some(v) => {
                            let sign = if z.starts_with('-') { -1.0 } else { 1.0 };
                            let zh = v / 100;
                            let zm = v % 100;
                            if zh > 23 || zm > 59 {
                                return f64::NAN;
                            }
                            (&tp[..pos], Some(sign * ((zh * 60 + zm) as f64) * 60_000.0))
                        }
                        None => return f64::NAN,
                    }
                } else {
                    (tp, None)
                };
            let tsegs: Vec<&str> = clock.split(':').collect();
            if tsegs.len() > 3 {
                return f64::NAN;
            }
            let hh = digits(tsegs[0], 1, 2).unwrap_or(-1);
            let mm = if tsegs.len() > 1 {
                digits(tsegs[1], 2, 2).unwrap_or(-1)
            } else {
                0
            };
            let (ss, frac_ms) = if tsegs.len() > 2 {
                let sec = tsegs[2];
                let (whole, frac) = match sec.split_once('.') {
                    Some((w, f)) => (w, f),
                    None => (sec, ""),
                };
                let sv = digits(whole, 1, 2).unwrap_or(-1);
                let fv: f64 = if frac.is_empty() {
                    0.0
                } else if frac.bytes().all(|b| b.is_ascii_digit()) {
                    let padded = format!("{:0<3}", &frac[..frac.len().min(3)]);
                    padded.parse().unwrap_or(f64::NAN)
                } else {
                    f64::NAN
                };
                (sv, fv)
            } else {
                (0, 0.0)
            };
            if !(0..=23).contains(&hh)
                || !(0..=59).contains(&mm)
                || !(0..=59).contains(&ss)
                || frac_ms.is_nan()
            {
                return f64::NAN;
            }
            let wall_ms = ms + (hh * 3600 + mm * 60 + ss) as f64 * 1000.0 + frac_ms;
            ms = match offset_ms {
                Some(off) => wall_ms - off,
                None => Self::local_ms_to_utc(wall_ms),
            };
        }
        ms
    }

    /// Decompose epoch ms (UTC): (year, month0, day, weekday0Sun,
    /// hour, minute, second, millis) or None for invalid dates.
    fn date_parts(ms: f64) -> Option<DateParts> {
        if ms.is_nan() || !ms.is_finite() || ms.abs() > 8.64e15 {
            return None;
        }
        let total_ms = ms.trunc() as i64;
        let days = total_ms.div_euclid(86_400_000);
        let rem = total_ms.rem_euclid(86_400_000);
        let (y, mo, d) = Self::civil_from_days(days);
        let wd = (days + 4).rem_euclid(7) as u32;
        Some((
            y,
            mo - 1,
            d,
            wd,
            (rem / 3_600_000) as u32,
            ((rem / 60_000) % 60) as u32,
            ((rem / 1000) % 60) as u32,
            (rem % 1000) as u32,
        ))
    }

    /// ISO-8601 UTC string for a Date ms value (Batch JJ subset:
    /// 4-digit years only; out-of-range reads Invalid Date).
    fn date_iso(ms: f64) -> String {
        match Self::date_parts(ms) {
            None => "Invalid Date".to_string(),
            Some((y, mo, d, _, h, mi, s, milli)) => {
                format!(
                    "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z",
                    y = y,
                    mo = mo + 1
                )
            }
        }
    }

    /// JS Date.prototype.toString form (Batch D0): the host-local
    /// wall clock plus its GMT offset. The trailing zone name is a
    /// numeric offset, not ICU's localized long name (recorded
    /// subset).
    fn date_string(ms: f64) -> String {
        const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        if Self::date_parts(ms).is_none() {
            return "Invalid Date".to_string();
        }
        let off_ms = Self::local_offset_ms(ms);
        let Some((y, mo, d, wd, h, mi, s, _)) = Self::date_parts(ms + off_ms as f64) else {
            return "Invalid Date".to_string();
        };
        let mins = off_ms / 60_000;
        let sign = if mins < 0 { '-' } else { '+' };
        let a = mins.abs();
        format!(
            "{} {} {:02} {} {:02}:{:02}:{:02} GMT{}{:02}{:02} (GMT{}{:02}:{:02})",
            WDAYS[wd as usize],
            MONS[mo as usize],
            d,
            y,
            h,
            mi,
            s,
            sign,
            a / 60,
            a % 60,
            sign,
            a / 60,
            a % 60
        )
    }

    /// Date.prototype.toDateString (Batch D0-missing): local calendar
    /// date only, e.g. "Thu Jan 01 1970"; "Invalid Date" otherwise.
    fn date_to_date_string(ms: f64) -> String {
        const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let off_ms = Self::local_offset_ms(ms);
        match Self::date_parts(ms + off_ms as f64) {
            Some((y, mo, d, wd, _, _, _, _)) => {
                format!(
                    "{} {} {:02} {}",
                    WDAYS[wd as usize], MONS[mo as usize], d, y
                )
            }
            None => "Invalid Date".to_string(),
        }
    }

    /// Date.prototype.toTimeString (Batch D0-missing): local wall
    /// clock plus numeric GMT offset. Recorded subset: Node appends
    /// the ICU zone name in parentheses; we print the numeric
    /// "(GMT+01:00)" form used by Date.prototype.toString, so the
    /// "HH:MM:SS GMT+HHMM" prefix matches exactly.
    fn date_to_time_string(ms: f64) -> String {
        let off_ms = Self::local_offset_ms(ms);
        let Some((_, _, _, _, h, mi, s, _)) = Self::date_parts(ms + off_ms as f64) else {
            return "Invalid Date".to_string();
        };
        let mins = off_ms / 60_000;
        let sign = if mins < 0 { '-' } else { '+' };
        let a = mins.abs();
        format!(
            "{:02}:{:02}:{:02} GMT{}{:02}{:02} (GMT{}{:02}:{:02})",
            h,
            mi,
            s,
            sign,
            a / 60,
            a % 60,
            sign,
            a / 60,
            a % 60
        )
    }

    /// Date.prototype.toUTCString (Batch D0-missing):
    /// "Thu, 01 Jan 1970 00:00:00 GMT" from UTC parts.
    fn date_to_utc_string(ms: f64) -> String {
        const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const MONS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        match Self::date_parts(ms) {
            Some((y, mo, d, wd, h, mi, s, _)) => format!(
                "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
                WDAYS[wd as usize], d, MONS[mo as usize], y, h, mi, s
            ),
            None => "Invalid Date".to_string(),
        }
    }

    /// Date constructor sentinel (memoized, Batch JJ).
    fn date_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF4F) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF4F);
        self.closure_cache0.insert(0xFFFF_FF4F, v.clone());
        v
    }

    /// Date.prototype (the ctor's ensured prototype, Batch JJ):
    /// method fields installed once (cache key FE01).
    fn date_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FE01) {
            return v.clone();
        }
        let ctor = self.date_ctor();
        let proto = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        for (name, code) in [
            ("getTime", 0xFFFF_FF31u32),
            ("valueOf", 0xFFFF_FF32),
            ("toISOString", 0xFFFF_FF33),
            ("getUTCFullYear", 0xFFFF_FF34),
            ("getUTCMonth", 0xFFFF_FF35),
            ("getUTCDate", 0xFFFF_FF36),
            ("getUTCDay", 0xFFFF_FF37),
            ("getUTCHours", 0xFFFF_FF38),
            ("getUTCMinutes", 0xFFFF_FF39),
            ("getUTCSeconds", 0xFFFF_FF3A),
            ("getUTCMilliseconds", 0xFFFF_FF3B),
            // Batch KS: local getters via host TZif offset.
            ("getTimezoneOffset", 0xFFFF_FF73),
            ("getFullYear", 0xFFFF_FF74),
            ("getMonth", 0xFFFF_FF75),
            ("getDate", 0xFFFF_FF76),
            ("getDay", 0xFFFF_FF77),
            ("getHours", 0xFFFF_FF78),
            ("getMinutes", 0xFFFF_FF79),
            ("getSeconds", 0xFFFF_FF7A),
            ("getMilliseconds", 0xFFFF_FF7B),
            ("toString", 0xFFFF_FF3C),
            ("toJSON", 0xFFFF_FF3D),
            // Batch D0-missing: date/time string forms.
            ("toDateString", 0xFFFF_FE48),
            ("toTimeString", 0xFFFF_FE49),
            ("toUTCString", 0xFFFF_FE4A),
            // Batch JP: setters (local names alias UTC codes;
            // local-time semantics recorded subset).
            ("setTime", 0xFFFF_FF69),
            ("setUTCFullYear", 0xFFFF_FF6A),
            ("setFullYear", 0xFFFF_FF7C),
            ("setUTCMonth", 0xFFFF_FF6B),
            ("setMonth", 0xFFFF_FF7D),
            ("setUTCDate", 0xFFFF_FF6C),
            ("setDate", 0xFFFF_FF7E),
            ("setUTCHours", 0xFFFF_FF6D),
            ("setHours", 0xFFFF_FF7F),
            ("setUTCMinutes", 0xFFFF_FF6E),
            ("setMinutes", 0xFFFF_FF8D),
            ("setUTCSeconds", 0xFFFF_FF6F),
            ("setSeconds", 0xFFFF_FF8E),
            ("setUTCMilliseconds", 0xFFFF_FF72),
            ("setMilliseconds", 0xFFFF_FF8F),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FE01, proto.clone());
        proto
    }

    /// Build a Date holder from epoch ms (Batch JJ).
    fn make_date(&mut self, ms: f64) -> Value {
        let obj = self.empty_obj();
        let _ = self.dyn_field_set(&obj, "__anagama_time", Value::Num(ms));
        let proto = self.date_proto();
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        obj
    }

    /// Read __anagama_time from a Date holder (Batch JJ).
    fn date_time_of(&self, v: &Value) -> Option<f64> {
        let Value::Obj { shape, fields } = v else {
            return None;
        };
        let names = self.shape_names(shape.get());
        let i = names.iter().position(|n| n == "__anagama_time")?;
        match fields.borrow().get(i) {
            Some(Value::Num(n)) => Some(*n),
            _ => None,
        }
    }

    /// Reflect namespace sentinel (memoized, Batch HK):
    /// ownKeys/getOwnPropertyDescriptor/defineProperty statics
    /// for the mimic-fn copy idiom.
    fn builtin_reflect(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF07) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF07);
        for (name, code) in [
            ("ownKeys", 0xFFFF_FF04u32),
            ("getOwnPropertyDescriptor", 0xFFFF_FF05),
            ("defineProperty", 0xFFFF_FF06),
        ] {
            let _ = self.dyn_field_set(&v, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FF07, v.clone());
        v
    }

    /// Function constructor sentinel (memoized, Batch HF):
    /// value-position `Function` (Function.prototype.call access);
    /// direct calls still lower by name to FunctionCtor.
    fn function_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FF4D) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FF4D);
        self.closure_cache0.insert(0xFFFF_FF4D, v.clone());
        let proto = match &v {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        for (name, code) in [
            ("call", 0xFFFF_FF71u32),
            ("apply", 0xFFFF_FF70),
            ("bind", 0xFFFF_FF4E),
        ] {
            let _ = self.dyn_field_set(&proto, name, Self::sentinel_fn(code));
        }
        v
    }

    /// Map constructor sentinel (memoized, Batch HE).
    fn map_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFEB) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFEB);
        self.closure_cache0.insert(0xFFFF_FFEB, v.clone());
        v
    }

    /// Set constructor sentinel (memoized, Batch HE).
    fn set_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFEC) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFEC);
        self.closure_cache0.insert(0xFFFF_FFEC, v.clone());
        v
    }

    /// Map.prototype object (method sentinels, Batch HE).
    fn map_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&(0xFFFF_FFEB ^ 0x1111_1111)) {
            return v.clone();
        }
        let ctor = self.map_ctor();
        let m = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        let _ = self.dyn_field_set(&m, "constructor", ctor);
        for (name, code) in [
            ("get", 0xFFFF_FFEDu32),
            ("set", 0xFFFF_FFEE),
            ("has", 0xFFFF_FFEF),
            ("delete", 0xFFFF_FFF0),
            ("clear", 0xFFFF_FFF1),
            ("keys", 0xFFFF_FFF2),
            ("values", 0xFFFF_FFF3),
            ("entries", 0xFFFF_FFF4),
            ("forEach", 0xFFFF_FFF5),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        // Batch PAH24: @@iterator is entries (same value in JS).
        // A3: reuse the very value stored under "entries" so
        // `m[Symbol.iterator] === m.entries` holds.
        if let Some(sk) = symbol_key(&self.iterator_symbol()) {
            let entries_fn = self.field_get_value(&m, "entries");
            let _ = self.dyn_field_set(&m, &sk, entries_fn);
        }
        self.closure_cache0
            .insert(0xFFFF_FFEB ^ 0x1111_1111, m.clone());
        m
    }

    /// Set.prototype object (method sentinels, Batch HE).
    fn set_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&(0xFFFF_FFEC ^ 0x1111_1111)) {
            return v.clone();
        }
        let ctor = self.set_ctor();
        let m = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        let _ = self.dyn_field_set(&m, "constructor", ctor);
        for (name, code) in [
            ("add", 0xFFFF_FFF6u32),
            ("has", 0xFFFF_FFF7),
            ("delete", 0xFFFF_FFF8),
            ("clear", 0xFFFF_FFF9),
            ("keys", 0xFFFF_FFFA),
            ("values", 0xFFFF_FFFA),
            ("entries", 0xFFFF_FFFB),
            ("forEach", 0xFFFF_FFFC),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        // Batch PAH24: @@iterator is values (same value in JS).
        // A3: reuse the very value stored under "values" so
        // `s[Symbol.iterator] === s.values` holds.
        if let Some(sk) = symbol_key(&self.iterator_symbol()) {
            let values_fn = self.field_get_value(&m, "values");
            let _ = self.dyn_field_set(&m, &sk, values_fn);
        }
        self.closure_cache0
            .insert(0xFFFF_FFEC ^ 0x1111_1111, m.clone());
        m
    }

    /// Allocate a Map instance; init = array of [k, v] pairs or a
    /// Map to copy (Batch HE subset; strings/objects Err).
    fn new_map(&mut self, init: Option<&Value>) -> Result<Value, DynFlow> {
        let proto = self.map_proto();
        let obj = self.empty_obj();
        let id = self.next_map_id;
        self.next_map_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__anagama_map_id", Value::Num(id as f64));
        self.map_states.insert(id, Vec::new());
        let pairs: Vec<(Value, Value)> = match init {
            None | Some(Value::Void) | Some(Value::Null) => Vec::new(),
            Some(Value::Arr(a)) => {
                let elems = a.borrow().elems.clone();
                let mut out = Vec::new();
                for e in &elems {
                    let Value::Arr(pa) = e else {
                        return Err(self
                            .throw_class_str("TypeError: Map init entry is not a pair (subset)"));
                    };
                    let pb = pa.borrow();
                    let k = pb.elems.first().cloned().unwrap_or(Value::Void);
                    let v = pb.elems.get(1).cloned().unwrap_or(Value::Void);
                    out.push((k, v));
                }
                out
            }
            Some(other) => {
                if let Some(items) = self.iter_remaining(other) {
                    // A3: Map(iterator) drains the iterator snapshot.
                    let mut out = Vec::new();
                    for e in &items {
                        let Value::Arr(pa) = e else {
                            return Err(self.throw_class_str(
                                "TypeError: Map init entry is not a pair (subset)",
                            ));
                        };
                        let pb = pa.borrow();
                        let k = pb.elems.first().cloned().unwrap_or(Value::Void);
                        let v = pb.elems.get(1).cloned().unwrap_or(Value::Void);
                        out.push((k, v));
                    }
                    out
                } else {
                    let Some(src_id) = self.coll_key(other, "__anagama_map_id") else {
                        return Err(self.throw_class_str(
                            "TypeError: Map constructor expects an iterable of pairs (subset)",
                        ));
                    };
                    self.map_states.get(&src_id).cloned().unwrap_or_default()
                }
            }
        };
        if let Some(entries) = self.map_states.get_mut(&id) {
            for (k, v) in pairs {
                if let Some(e) = entries.iter_mut().find(|(ek, _)| same_value_zero(ek, &k)) {
                    e.1 = v;
                } else {
                    entries.push((k, v));
                }
            }
        }
        Ok(obj)
    }

    /// Allocate a Set instance; init = array, string chars, a Set
    /// to copy, or a Map (its keys) (Batch HE subset).
    fn new_set(&mut self, init: Option<&Value>) -> Result<Value, DynFlow> {
        let proto = self.set_proto();
        let obj = self.empty_obj();
        let id = self.next_set_id;
        self.next_set_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__anagama_set_id", Value::Num(id as f64));
        self.set_states.insert(id, Vec::new());
        let vals: Vec<Value> = match init {
            None | Some(Value::Void) | Some(Value::Null) => Vec::new(),
            Some(Value::Arr(a)) => a.borrow().elems.clone(),
            Some(Value::Str(s)) => s.chars().map(|c| Value::Str(c.to_string())).collect(),
            Some(other) => {
                if let Some(items) = self.iter_remaining(other) {
                    // A3: Set(iterator) drains the iterator snapshot.
                    items
                } else if let Some(src_id) = self.coll_key(other, "__anagama_set_id") {
                    self.set_states.get(&src_id).cloned().unwrap_or_default()
                } else if let Some(src_id) = self.coll_key(other, "__anagama_map_id") {
                    self.map_states
                        .get(&src_id)
                        .map(|es| es.iter().map(|(k, _)| k.clone()).collect())
                        .unwrap_or_default()
                } else {
                    return Err(self.throw_class_str(
                        "TypeError: Set constructor expects an iterable (subset)",
                    ));
                }
            }
        };
        if let Some(st) = self.set_states.get_mut(&id) {
            for v in vals {
                if !st.iter().any(|e| same_value_zero(e, &v)) {
                    st.push(v);
                }
            }
        }
        Ok(obj)
    }

    /// Accessor invocation (Batch HY): like a method call with
    /// `this` = receiver (setter throws propagate as DynFlow
    /// through field-set paths — recorded subset divergence for
    /// same-frame try/catch around sets).
    fn call_accessor(&mut self, f: &Value, recv: &Value, args: &[Value]) -> Result<Value, DynFlow> {
        let Value::Fn(cl) = f else {
            return Err("D0 accessor is not a function".into());
        };
        if cl.func >= 0xFFFF_FE00 {
            return self.call_fn_value(f, args);
        }
        let tmpl = self
            .tmpl_by_idx(cl.func)
            .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
            .clone();
        let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
        if tmpl.this_offset == 1 && !locals2.is_empty() {
            locals2[0] = recv.clone();
        }
        let ncopy = args
            .len()
            .min(tmpl.params.len().saturating_sub(tmpl.this_offset));
        for i in 0..ncopy {
            locals2[tmpl.this_offset + i] = args[i].clone();
        }
        for (k, c) in cl.captures.borrow().iter().enumerate() {
            if tmpl.params.len() + k < locals2.len() {
                locals2[tmpl.params.len() + k] = c.clone();
            }
        }
        if self.depth > self.depth_limit {
            return Err("D0 call depth exceeded".into());
        }
        self.depth += 1;
        let r = self.exec_prepared(&tmpl, locals2, args, Some(Value::Fn(cl.clone())));
        self.depth -= 1;
        match r {
            Ok(v) => Ok(v),
            Err(DynFlow::Throw(v)) => Err(DynFlow::Throw(v)),
            Err(e) => Err(e),
        }
    }

    /// Promise constructor sentinel value (memoized, Batch GQ).
    fn promise_ctor(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFC8) {
            return v.clone();
        }
        let v = Self::sentinel_fn(0xFFFF_FFC8);
        for (name, code) in [
            ("resolve", 0xFFFF_FFD5u32),
            ("reject", 0xFFFF_FFD6),
            ("all", 0xFFFF_FFD7),
            ("allSettled", 0xFFFF_FE52),
            ("any", 0xFFFF_FE53),
            ("race", 0xFFFF_FFD8),
            ("withResolvers", 0xFFFF_FFCE),
            ("try", 0xFFFF_FFCF),
        ] {
            let _ = self.dyn_field_set(&v, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FFC8, v.clone());
        v
    }

    /// Promise.prototype object (then/catch/finally sentinels).
    fn promise_proto(&mut self) -> Value {
        if let Some(v) = self.closure_cache0.get(&0xFFFF_FFC7) {
            return v.clone();
        }
        // The ctor's ensured prototype IS the promise proto, so
        // `p instanceof Promise` finds it in the chain (Batch GQ fix).
        let ctor = self.promise_ctor();
        let m = match &ctor {
            Value::Fn(cl) => self.ensure_proto(cl),
            _ => self.empty_obj(),
        };
        for (name, code) in [
            ("then", 0xFFFF_FFCBu32),
            ("catch", 0xFFFF_FFCC),
            ("finally", 0xFFFF_FFCD),
        ] {
            let _ = self.dyn_field_set(&m, name, Self::sentinel_fn(code));
        }
        self.closure_cache0.insert(0xFFFF_FFC7, m.clone());
        m
    }

    /// Allocate a pending promise object (monotonic id key).
    fn new_promise(&mut self) -> Value {
        let proto = self.promise_proto();
        let obj = self.empty_obj();
        let id = self.next_promise_id;
        self.next_promise_id += 1;
        if let Some(k) = Self::obj_key(&obj) {
            self.proto_links.insert(k, proto);
        }
        let _ = self.dyn_field_set(&obj, "__promise_id", Value::Num(id as f64));
        self.promises.insert(
            id,
            PromiseState {
                status: 0,
                value: Value::Void,
                reactions: Vec::new(),
            },
        );
        obj
    }

    fn promise_key(&self, v: &Value) -> Option<usize> {
        let Value::Obj { shape, fields } = v else {
            return None;
        };
        let names = self.shape_names(shape.get());
        let i = names.iter().position(|n| n == "__promise_id")?;
        match fields.borrow().get(i) {
            Some(Value::Num(n)) => Some(*n as usize),
            _ => None,
        }
    }

    /// Settle a promise and enqueue reaction jobs.
    fn settle_promise(&mut self, key: usize, fulfilled: bool, value: Value) {
        let reactions = {
            let Some(st) = self.promises.get_mut(&key) else {
                return;
            };
            if st.status != 0 {
                return;
            }
            st.status = if fulfilled { 1 } else { 2 };
            st.value = value.clone();
            std::mem::take(&mut st.reactions)
        };
        for r in reactions {
            let cb = if fulfilled {
                r.on_fulfilled.clone()
            } else {
                r.on_rejected.clone()
            };
            self.microtasks.push_back(Job::Reaction {
                derived_key: r.derived_key,
                cb,
                arg: value.clone(),
                fulfilled,
            });
        }
    }

    /// Resolve with thenable assimilation (subset: our promises).
    fn resolve_promise(&mut self, key: usize, value: Value) {
        // Batch PAH23: spec ResolvePromise. Already-settled promises
        // ignore later resolutions; direct self-resolution rejects;
        // any object with a callable `then` (native promises
        // included) is assimilated on a later microtask
        // (NewPromiseResolveThenableJob), which fixes the adoption
        // ordering (a returned promise used to adopt one tick early).
        if self
            .promises
            .get(&key)
            .map(|s| s.status != 0)
            .unwrap_or(true)
        {
            return;
        }
        if let Some(vk) = self.promise_key(&value)
            && vk == key
        {
            let e = self.make_error(
                0xFFFF_FF91,
                &[Value::Str(
                    "Chaining cycle detected for promise #<Promise>".to_string(),
                )],
            );
            self.reject_promise(key, e);
            return;
        }
        if matches!(value, Value::Obj { .. } | Value::Arr(_) | Value::Fn(_)) {
            let then = self.field_get_value(&value, "then");
            if matches!(then, Value::Fn(_)) {
                self.microtasks.push_back(Job::Thenable {
                    key,
                    thenable: value,
                    then,
                });
                return;
            }
        }
        self.settle_promise(key, true, value);
    }

    fn reject_promise(&mut self, key: usize, reason: Value) {
        self.settle_promise(key, false, reason);
    }

    /// Register a reaction on `source`, returning the derived promise.
    fn then_impl(
        &mut self,
        source: &Value,
        on_fulfilled: Value,
        on_rejected: Value,
    ) -> Result<Value, DynFlow> {
        let derived = self.new_promise();
        let Some(dk) = self.promise_key(&derived) else {
            return Ok(derived);
        };
        let Some(sk) = self.promise_key(source) else {
            return Err(self.throw_class_str("TypeError: then called on non-promise"));
        };
        let on_fulfilled_c = on_fulfilled.clone();
        let on_rejected_c = on_rejected.clone();
        let reaction = PromiseReaction {
            derived_key: dk,
            on_fulfilled,
            on_rejected,
        };
        let settled = {
            let st = self.promises.get_mut(&sk);
            match st {
                Some(st) if st.status == 0 => {
                    st.reactions.push(reaction);
                    None
                }
                Some(st) => Some((st.status == 1, st.value.clone())),
                None => None,
            }
        };
        if let Some((fulfilled, value)) = settled {
            let cb = if fulfilled {
                on_fulfilled_c
            } else {
                on_rejected_c
            };
            self.microtasks.push_back(Job::Reaction {
                derived_key: dk,
                cb,
                arg: value,
                fulfilled,
            });
        }
        Ok(derived)
    }

    /// Drain nextTick + microtask queues (Batch GQ scheduler).
    fn drain_jobs(&mut self) -> Result<(), DynFlow> {
        let mut fuel: u64 = 1_000_000;
        #[allow(clippy::while_let_loop)] // live cursor over the backing vec
        loop {
            while let Some(job) = self.next_ticks.pop_front() {
                fuel -= 1;
                if fuel == 0 {
                    return Err("D0 microtask fuel exceeded".into());
                }
                self.run_job(job)?;
            }
            while let Some(job) = self.microtasks.pop_front() {
                fuel -= 1;
                if fuel == 0 {
                    return Err("D0 microtask fuel exceeded".into());
                }
                self.run_job(job)?;
            }
            if self.next_ticks.is_empty() && self.microtasks.is_empty() {
                // Batch OR (agent9-weak Stage 2a): quiescent
                // mark-prune ONLY here (no exec frame is live at
                // the drain checkpoint; mid-execution marking
                // would miss caller-frame locals).
                if self.depth == 0
                    && (self.weak_ops_since_prune >= 64
                        || self.timers.is_empty()
                        || !self.weakrefs.is_empty()
                        || !self.fr_states.is_empty())
                    && (!self.weakmap_states.is_empty()
                        || !self.weakset_states.is_empty()
                        || !self.weakrefs.is_empty()
                        || !self.fr_states.is_empty())
                {
                    self.weak_mark_prune();
                }
                if !self.microtasks.is_empty() || !self.next_ticks.is_empty() {
                    // Batch OS: prune enqueued Finalize jobs —
                    // drain them before the next timer fires.
                    continue;
                }
                if self.timers.is_empty() {
                    return Ok(());
                }
                fuel -= 1;
                if fuel == 0 {
                    return Err("D0 microtask fuel exceeded".into());
                }
                let idx = self
                    .timers
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, t)| (t.due, if t.immediate { 0 } else { 1 }, t.seq))
                    .map(|(i, _)| i)
                    .unwrap();
                let t = self.timers.remove(idx);
                self.timer_clock = self.timer_clock.max(t.due);
                if let Some(iv) = t.interval {
                    let seq = self.next_timer_seq;
                    self.next_timer_seq += 1;
                    self.timers.push(TimerState {
                        due: t.due + iv,
                        seq,
                        ..t.clone()
                    });
                }
                self.run_job(Job::Call(t.cb.clone(), t.args.clone()))?;
            }
        }
    }

    /// Desugared async executor marker (Batch NO): closures
    /// minted by chain_from_segments have a first param named
    /// __await_res_<n>. User-written executors never match.
    fn is_desugar_executor(&self, exec: &Value) -> bool {
        let Value::Fn(cl) = exec else {
            return false;
        };
        match self.tmpl_by_idx(cl.func) {
            Some(t) => t
                .params
                .first()
                .map(|p| p.starts_with("__await_res_"))
                .unwrap_or(false),
            None => false,
        }
    }

    fn run_job(&mut self, job: Job) -> Result<(), DynFlow> {
        match job {
            Job::Finalize { cb, held } => self.call_fn_value(&cb, &[held]).map(|_| ()),
            Job::PromiseExecutor {
                key,
                exec,
                resolve,
                reject,
            } => {
                // Batch NO: deferred seg0 execution; executor
                // nesting budget re-arms per job chunk.
                self.executor_depth += 1;
                let r = self.call_fn_value(&exec, &[resolve, reject]);
                self.executor_depth -= 1;
                match r {
                    Ok(_) => Ok(()),
                    Err(DynFlow::Throw(v)) => {
                        self.reject_promise(key, v);
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            Job::Call(f, args) => {
                self.call_fn_value(&f, &args)?;
                Ok(())
            }
            Job::Thenable {
                key,
                thenable,
                then,
            } => {
                let resolve = Self::fn_with_captures(0xFFFF_FFC9, vec![Value::Num(key as f64)]);
                let reject = Self::fn_with_captures(0xFFFF_FFCA, vec![Value::Num(key as f64)]);
                match self.call_json_hook(&then, &thenable, vec![resolve, reject]) {
                    Ok(_) => Ok(()),
                    Err(DynFlow::Throw(v)) => {
                        self.reject_promise(key, v);
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            Job::Reaction {
                derived_key,
                cb,
                arg,
                fulfilled,
            } => {
                // Internal step sentinels (all/race/finally markers).
                if let Value::Fn(cl) = &cb {
                    if cl.func == 0xFFFF_FE46 || cl.func == 0xFFFF_FE47 {
                        let caps = cl.captures.borrow().clone();
                        let dk = caps
                            .first()
                            .and_then(|v| self.promise_key(v))
                            .unwrap_or(derived_key);
                        let idx = caps.get(1).map(to_number_js).unwrap_or(0.0) as usize;
                        return if cl.func == 0xFFFF_FE46 {
                            self.run_job(Job::AllSettledStep {
                                derived_key: dk,
                                index: idx,
                                value: arg,
                                fulfilled,
                            })
                        } else {
                            self.run_job(Job::AnyStep {
                                derived_key: dk,
                                index: idx,
                                value: arg,
                                fulfilled,
                            })
                        };
                    }
                    if cl.func == 0xFFFF_FFD2 {
                        let caps = cl.captures.borrow().clone();
                        let dk = caps
                            .first()
                            .and_then(|v| self.promise_key(v))
                            .unwrap_or(derived_key);
                        let idx = caps.get(1).map(to_number_js).unwrap_or(0.0) as usize;
                        return self.run_job(Job::AllStep {
                            derived_key: dk,
                            index: idx,
                            value: arg,
                            fulfilled,
                        });
                    }
                    if cl.func == 0xFFFF_FFD3 {
                        let caps = cl.captures.borrow().clone();
                        let dk = caps
                            .first()
                            .and_then(|v| self.promise_key(v))
                            .unwrap_or(derived_key);
                        return self.run_job(Job::RaceStep {
                            derived_key: dk,
                            value: arg,
                            fulfilled,
                        });
                    }
                    if cl.func == 0xFFFF_FFD9 {
                        let fin = cl.captures.borrow().first().cloned().unwrap_or(Value::Void);
                        if matches!(fin, Value::Fn(_)) {
                            match self.call_fn_value(&fin, &[]) {
                                Ok(_) => {}
                                Err(DynFlow::Throw(v)) => {
                                    self.reject_promise(derived_key, v);
                                    return Ok(());
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        self.settle_promise(derived_key, fulfilled, arg);
                        return Ok(());
                    }
                }
                // Pass-through sentinel (thenable adoption).
                let is_pass = matches!(&cb, Value::Fn(cl) if cl.func == 0xFFFF_FFD4);
                if is_pass || !matches!(cb, Value::Fn(_)) {
                    self.settle_promise(derived_key, fulfilled, arg);
                    return Ok(());
                }
                match self.call_fn_value(&cb, &[arg]) {
                    Ok(v) => {
                        self.resolve_promise(derived_key, v);
                        Ok(())
                    }
                    Err(DynFlow::Throw(v)) => {
                        self.reject_promise(derived_key, v);
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            }
            Job::StreamPump { key } => {
                // One chunk per job (Batch GR subset): emit data
                // locally, forward to dest.write, requeue.
                let (chunk, dest, flowing, ended, obj) = {
                    let Some(st) = self.stream_states.get_mut(&key) else {
                        return Ok(());
                    };
                    if !st.flowing {
                        return Ok(());
                    }
                    let chunk = st.chunks.pop_front();
                    (chunk, st.dest.clone(), st.flowing, st.ended, st.obj.clone())
                };
                let _ = flowing;
                match chunk {
                    Some(c) => {
                        // local 'data' listeners
                        self.emit_local(&obj, "data", std::slice::from_ref(&c))?;
                        if let Some(d) = dest {
                            let w = self.field_get_value(&d, "write");
                            if let Value::Fn(wcl) = &w {
                                self.dispatch_sentinel(wcl, &[d.clone(), c.clone()])?;
                            }
                        }
                        let more = self
                            .stream_states
                            .get(&key)
                            .map(|st| !st.chunks.is_empty() || st.ended)
                            .unwrap_or(false);
                        if more {
                            self.microtasks.push_back(Job::StreamPump { key });
                        }
                    }
                    None => {
                        if ended {
                            let already = self
                                .stream_states
                                .get_mut(&key)
                                .map(|st| {
                                    let was = st.ended_emitted;
                                    st.ended_emitted = true;
                                    was
                                })
                                .unwrap_or(true);
                            if !already {
                                self.emit_local(&obj, "end", &[])?;
                                if let Some(d) = dest {
                                    let e = self.field_get_value(&d, "end");
                                    if let Value::Fn(ecl) = &e {
                                        self.dispatch_sentinel(ecl, std::slice::from_ref(&d))?;
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(())
            }
            Job::AllStep {
                derived_key,
                index,
                value,
                fulfilled,
            } => {
                if !fulfilled {
                    self.settle_promise(derived_key, false, value);
                    return Ok(());
                }
                let done = match self.promise_all.get_mut(&derived_key) {
                    Some((remaining, results)) => {
                        if index < results.len() {
                            results[index] = value;
                        }
                        *remaining -= 1;
                        *remaining == 0
                    }
                    None => true,
                };
                if done {
                    let (_, results) = self
                        .promise_all
                        .remove(&derived_key)
                        .unwrap_or((0, Vec::new()));
                    self.settle_promise(
                        derived_key,
                        true,
                        Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(results)))),
                    );
                }
                Ok(())
            }
            Job::RaceStep {
                derived_key,
                value,
                fulfilled,
            } => {
                self.settle_promise(derived_key, fulfilled, value);
                Ok(())
            }
            Job::AllSettledStep {
                derived_key,
                index,
                value,
                fulfilled,
            } => {
                let result = self.empty_obj();
                if fulfilled {
                    let _ = self.dyn_field_set(&result, "status", Value::Str("fulfilled".into()));
                    let _ = self.dyn_field_set(&result, "value", value);
                } else {
                    let _ = self.dyn_field_set(&result, "status", Value::Str("rejected".into()));
                    let _ = self.dyn_field_set(&result, "reason", value);
                }
                let done = match self.promise_all_settled.get_mut(&derived_key) {
                    Some((remaining, results)) => {
                        if index < results.len() {
                            results[index] = result;
                        }
                        *remaining -= 1;
                        *remaining == 0
                    }
                    None => true,
                };
                if done {
                    let (_, results) = self
                        .promise_all_settled
                        .remove(&derived_key)
                        .unwrap_or((0, Vec::new()));
                    self.settle_promise(derived_key, true, Self::arr_value(results));
                }
                Ok(())
            }
            Job::AnyStep {
                derived_key,
                index,
                value,
                fulfilled,
            } => {
                if fulfilled {
                    self.settle_promise(derived_key, true, value);
                    return Ok(());
                }
                let done = match self.promise_any.get_mut(&derived_key) {
                    Some((remaining, reasons)) => {
                        if index < reasons.len() {
                            reasons[index] = value;
                        }
                        *remaining -= 1;
                        *remaining == 0
                    }
                    None => true,
                };
                if done {
                    let (_, reasons) = self
                        .promise_any
                        .remove(&derived_key)
                        .unwrap_or((0, Vec::new()));
                    let err = self.make_aggregate_error(reasons);
                    self.settle_promise(derived_key, false, err);
                }
                Ok(())
            }
        }
    }

    /// Load + execute a required module (Batch FR): resolves
    /// against base_dir/node_modules, remaps its function indices
    /// into the extra-fn table, swaps in its globals, executes
    /// its main with a fresh exports frame, restores globals.
    /// Known limit: static calls inside the loaded module
    /// resolve by name in the host module (name-based call_dyn).
    fn require_module(&mut self, spec: &str) -> Result<Value, DynFlow> {
        // Node builtin modules (Batch FY/GA): url/path/util/
        // events shims; other builtins resolve as files and
        // Err explicitly.
        match spec.strip_prefix("node:").unwrap_or(spec) {
            "url" => return Ok(self.builtin_url()),
            "path" => return Ok(self.builtin_path()),
            "os" => return Ok(self.builtin_os()),
            "util" => return Ok(self.builtin_util()),
            "events" => return Ok(self.builtin_events()),
            "buffer" => return Ok(self.builtin_buffer_module()),
            "crypto" => return Ok(self.builtin_crypto()),
            "fs" => return Ok(self.builtin_fs()),
            "http" => return Ok(self.builtin_http()),
            "stream" => return Ok(self.builtin_stream()),
            "zlib" => return Ok(self.builtin_zlib()),
            _ => {}
        }
        let mut candidates: Vec<std::path::PathBuf> = Vec::new();
        let rel = spec.starts_with("./") || spec.starts_with("../") || spec.starts_with('/');
        let cur_dir = self
            .dir_stack
            .last()
            .cloned()
            .unwrap_or_else(|| self.base_dir.clone());
        if rel {
            let p = cur_dir.join(spec);
            candidates.push(p.clone());
            candidates.push(p.with_extension("js"));
            candidates.push(p.with_extension("ts"));
            // Node appends .js/.ts when the specifier already has a
            // dotted tail (./Reflect.getPrototypeOf -> .js file).
            candidates.push(std::path::PathBuf::from(format!("{}.js", p.display())));
            candidates.push(std::path::PathBuf::from(format!("{}.ts", p.display())));
            candidates.push(p.join("index.js"));
            if spec.ends_with(".json") {
                candidates.insert(0, p);
            }
        } else {
            // Node-style upward node_modules walk (Batch GE).
            let mut anc: Option<&std::path::Path> = Some(cur_dir.as_path());
            while let Some(dir) = anc {
                let nm = dir.join("node_modules").join(spec);
                candidates.push(nm.join("index.js"));
                candidates.push(nm.with_extension("js"));
                candidates.push(std::path::PathBuf::from(format!("{}.js", nm.display())));
                candidates.push(nm.clone());
                anc = dir.parent();
            }
            candidates.push(std::path::PathBuf::from(spec));
        }
        // package.json "main" candidates (Batch GV): bare-spec
        // dirs may point at non-index entries (once.js etc).
        if !rel {
            let mut mains: Vec<std::path::PathBuf> = Vec::new();
            let mut anc: Option<&std::path::Path> = Some(cur_dir.as_path());
            while let Some(dir) = anc {
                let pj = dir.join("node_modules").join(spec).join("package.json");
                let key = pj.to_string_lossy().to_string();
                if let Some(host) = self.host.as_mut()
                    && let Ok(text) = host.read_file(&key)
                    && let Ok(j) = anagama_interp::parse_json(&text)
                    && let anagama_interp::Json::Obj(fields) = &j
                {
                    for (k, v) in fields {
                        if k == "main"
                            && let anagama_interp::Json::Str(m) = v
                        {
                            let base = dir.join("node_modules").join(spec).join(m);
                            mains.push(base.join("index.js"));
                            mains.push(base.with_extension("js"));
                            mains.push(base);
                        }
                    }
                }
                anc = dir.parent();
            }
            for m in mains.iter().rev() {
                candidates.insert(0, m.clone());
            }
        }
        let mut resolved: Option<String> = None;
        let mut text: Option<String> = None;
        for cand in &candidates {
            // Lexically normalize leading `./` so host file maps
            // and caches see one canonical key (Batch FR).
            let mut norm = std::path::PathBuf::new();
            for comp in cand.components() {
                match comp {
                    std::path::Component::CurDir => {}
                    std::path::Component::RootDir => norm.push("/"),
                    other => norm.push(other.as_os_str()),
                }
            }
            let key = norm.to_string_lossy().to_string();
            if let Some(v) = self.require_cache.get(&key) {
                return Ok(v.clone());
            }
            let host = self
                .host
                .as_mut()
                .ok_or_else(|| DynFlow::Error("require unavailable (no host bound)".into()))?;
            if let Ok(t) = host.read_file(&key) {
                resolved = Some(key);
                text = Some(t);
                break;
            }
        }
        let (resolved, text) = match (resolved, text) {
            (Some(r), Some(t)) => (r, t),
            _ => {
                return Err(DynFlow::Error(format!(
                    "Error: Cannot find module '{spec}'"
                )));
            }
        };
        // JSON modules (Batch GE): parse as data, no execution.
        if resolved.ends_with(".json") {
            let parsed = anagama_interp::parse_json(&text).map_err(|e| {
                DynFlow::Error(format!("SyntaxError in JSON module {resolved}: {e}"))
            })?;
            let v = self.dyn_json_to_value(&parsed);
            self.require_cache.insert(resolved, v.clone());
            return Ok(v);
        }
        let out = anagama_syntax::parse_source(&text);
        let hard: Vec<&String> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            let joined = hard
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(DynFlow::Error(format!(
                "SyntaxError in required module {resolved}: {joined}"
            )));
        }
        let loaded = lower_dyn(&out.module).map_err(|e| {
            DynFlow::Error(format!(
                "SyntaxError in required module {resolved}: {}",
                e.join("; ")
            ))
        })?;
        let base_idx = (self.module.functions.len() + self.extra_fns.len()) as u32;
        // Append loaded globals after the host's (Batch FR fix):
        // remap Load/StoreGlobal indices so closures created by
        // the loaded module keep resolving their home globals
        // when called later from host code.
        let gbase = self.globals.len() as u32;
        for i in 0..loaded.globals.len() {
            let init = if loaded.globals_var.get(i).copied().unwrap_or(false) {
                Value::Void
            } else {
                Value::Tdz
            };
            self.globals.push(init);
        }
        // Append loaded shapes (Batch FU): ObjectNew indices in
        // loaded code remap by this offset.
        let sbase = self.shapes.borrow().len() as u32;
        self.shapes
            .borrow_mut()
            .extend(loaded.shapes.iter().cloned());
        let exports_cell_idx = {
            let cell_obj = self.empty_obj();
            self.exports_cells.push(Rc::new(RefCell::new(cell_obj)));
            self.exports_cells.len() - 1
        };
        let mut main_tmpl: Option<DynFn> = None;
        for f in &loaded.functions {
            let mut nf = f.clone();
            nf.home_exports = Some(exports_cell_idx);
            for inst in nf.code.iter_mut() {
                match inst {
                    ByteInst::Call { func, .. }
                    | ByteInst::CallSpread { func, .. }
                    | ByteInst::MakeClosure { func, .. }
                    | ByteInst::MakeClosureMemo { func } => *func += base_idx,
                    ByteInst::LoadGlobal(gi)
                    | ByteInst::StoreGlobal(gi)
                    | ByteInst::LoadGlobalCapture(gi) => *gi += gbase,
                    ByteInst::ObjectNew { shape } => *shape += sbase,
                    _ => {}
                }
            }
            if nf.name == "__anagama_toplevel__" {
                main_tmpl = Some(nf.clone());
            }
            self.extra_fns.push(nf);
        }
        let main_tmpl = main_tmpl
            .ok_or_else(|| DynFlow::Error(format!("required module {resolved} has no main")))?;
        self.exports_stack.push(exports_cell_idx);
        if self.depth > self.depth_limit {
            self.exports_stack.pop();
            return Err("D0 call depth exceeded".into());
        }
        if let Some(parent) = std::path::Path::new(&resolved).parent() {
            self.dir_stack.push(parent.to_path_buf());
        }
        self.depth += 1;
        // Batch PAH21: required-module toplevel `this` is the new
        // module's exports object.
        let mut main_locals = vec![Value::Void; main_tmpl.locals.len()];
        if main_tmpl.this_offset == 1 && !main_locals.is_empty() {
            let ev = self
                .exports_cells
                .get(exports_cell_idx)
                .map(|c| c.borrow().clone())
                .unwrap_or(Value::Void);
            main_locals[0] = ev;
        }
        let r = self.exec_prepared(&main_tmpl, main_locals, &[], None);
        self.depth -= 1;
        if !self.dir_stack.is_empty() {
            // Only pop if we pushed (parent existed). The push
            // above is unconditional when parent() is Some —
            // Path::new(&resolved).parent() is Some for any
            // non-empty relative/absolute path with a separator;
            // for bare filenames it is Some("") so push happened.
            let _ = self.dir_stack.pop();
        }
        let exports = self
            .exports_stack
            .pop()
            .and_then(|i| self.exports_cells.get(i))
            .map(|c| c.borrow().clone())
            .unwrap_or(Value::Void);
        match r {
            Ok(_) => {
                self.require_cache.insert(resolved, exports.clone());
                Ok(exports)
            }
            Err(e) => Err(e),
        }
    }

    /// Runtime-compile a named function from source text (eval /
    /// Function ctor, Batch FO). ADR-30 (missing return type)
    /// errors are filtered, matching the test-harness convention;
    /// other parse/lowering errors are SyntaxErrors.
    fn compile_runtime_fn(&mut self, src: &str, fname: &str) -> Result<DynFn, DynFlow> {
        let out = anagama_syntax::parse_source(src);
        let hard: Vec<&String> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        if !hard.is_empty() {
            let joined = hard
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(self.throw_class_str(&format!("SyntaxError: {joined}")));
        }
        let dynm = lower_dyn(&out.module)
            .map_err(|e| self.throw_class_str(&format!("SyntaxError: {}", e.join("; "))))?;
        let tmpl = dynm
            .functions
            .iter()
            .find(|f| f.name == fname)
            .ok_or_else(|| self.throw_class_str(&format!("SyntaxError: no function {fname}")))?
            .clone();
        self.extra_fns.push(tmpl.clone());
        Ok(tmpl)
    }

    /// Batch PAH2: top-level flow formatting — thrown error
    /// objects (own name+message strings) render "Name: message"
    /// instead of "[object Object]".
    fn fmt_flow(&self, f: DynFlow) -> String {
        match f {
            DynFlow::Throw(v) => {
                let err_disp = if let Value::Obj { shape, fields } = &v {
                    let names = self.shape_names(shape.get());
                    let get = |want: &str| {
                        names.iter().position(|n| n == want).and_then(|i| {
                            match fields.borrow().get(i) {
                                Some(Value::Str(s)) => Some(s.clone()),
                                _ => None,
                            }
                        })
                    };
                    match (get("name"), get("message")) {
                        (Some(n), Some(m)) => Some(format!("{n}: {m}")),
                        _ => None,
                    }
                } else {
                    None
                };
                match err_disp {
                    Some(s) => s,
                    None => format!("uncaught throw: {}", v.to_display()),
                }
            }
            DynFlow::Error(e) => e,
        }
    }

    pub fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let v = self.call_dyn(name, args).map_err(|f| self.fmt_flow(f))?;
        // Batch GQ scheduler: drain tick/microtask queues
        // before returning to the caller (CLI prints after).
        self.drain_jobs().map_err(|f| self.fmt_flow(f))?;
        Ok(v)
    }

    fn call_dyn(&mut self, name: &str, args: &[Value]) -> Result<Value, DynFlow> {
        if self.depth > self.depth_limit {
            return Err("D0 call depth exceeded".into());
        }
        // Batch NX: "main" falls back to the synthetic
        // toplevel entry only when no user `main` exists
        // (keeps library/test call sites working).
        let f = self
            .module
            .function(name)
            .cloned()
            .or_else(|| {
                if name == "main" {
                    self.module.function("__anagama_toplevel__").cloned()
                } else {
                    None
                }
            })
            .or_else(|| {
                self.extra_fns
                    .iter()
                    .find(|f| {
                        f.name == name || (name == "main" && f.name == "__anagama_toplevel__")
                    })
                    .cloned()
            })
            .ok_or_else(|| format!("no function {name}"))?;
        self.depth += 1;
        // Batch PAH21: CJS toplevel `this` is module.exports.
        let r = if f.name == "__anagama_toplevel__" {
            let ev = self.current_exports_value();
            self.exec_with_this(&f, args, Some(ev), None)
        } else {
            self.exec(&f, args)
        };
        self.depth -= 1;
        r
    }

    /// FFC9/FFCA captures: a promise object (executor/withResolvers)
    /// or a bare promise id (ThenableJob). Batch PAH23.
    fn promise_target_key(&self, target: &Value) -> Option<usize> {
        match target {
            Value::Num(n) => Some(*n as usize),
            other => self.promise_key(other),
        }
    }

    /// Current CJS exports value (Batch PAH21): active cell, else
    /// the require stack top, else cell 0 (the entry module).
    fn current_exports_value(&self) -> Value {
        let idx = self
            .active_exports
            .or_else(|| self.exports_stack.last().copied())
            .or(Some(0));
        idx.and_then(|i| self.exports_cells.get(i))
            .map(|c| c.borrow().clone())
            .unwrap_or(Value::Void)
    }

    /// Zero-capture closure singleton for a template index: same
    /// identity as `MakeClosureMemo`, so `arguments.callee` in a
    /// directly-called sloppy function equals the function value.
    fn memo_closure(&mut self, func: u32) -> Value {
        if let Some(v) = self.closure_cache0.get(&func) {
            return v.clone();
        }
        let clos = Value::Fn(Rc::new(anagama_interp::ClosureVal {
            func,
            captures: Rc::new(RefCell::new(Vec::new())),
            proto: Rc::new(RefCell::new(None)),
            props: Rc::new(RefCell::new(Vec::new())),
        }));
        self.closure_cache0.insert(func, clos.clone());
        clos
    }

    fn exec(&mut self, f: &DynFn, args: &[Value]) -> Result<Value, DynFlow> {
        self.exec_with_this(f, args, None, None)
    }

    fn exec_with_this(
        &mut self,
        f: &DynFn,
        args: &[Value],
        this_value: Option<Value>,
        callee: Option<Value>,
    ) -> Result<Value, DynFlow> {
        let mut locals: Vec<Value> = vec![Value::Tdz; f.locals.len()];
        if let Some(v) = this_value
            && f.this_offset == 1
            && !locals.is_empty()
        {
            locals[0] = v;
        }
        // Args land after the implicit `this` slot when the
        // template has one (Batch GB fix: nested-`this` templates
        // otherwise shift every argument by one).
        for (i, a) in args.iter().enumerate() {
            let idx = i + f.this_offset;
            if idx < locals.len() {
                locals[idx] = a.clone();
            }
        }
        self.exec_prepared(f, locals, args, callee)
    }

    fn exec_prepared(
        &mut self,
        f: &DynFn,
        locals: Vec<Value>,
        argv: &[Value],
        callee: Option<Value>,
    ) -> Result<Value, DynFlow> {
        // Batch GE: activate the template's home exports cell
        // for the duration (nested calls restore afterwards).
        let saved = self.active_exports.take();
        if let Some(idx) = f.home_exports {
            self.active_exports = Some(idx);
        } else {
            self.active_exports = saved;
        }
        let r = self.exec_prepared_inner(f, locals, argv, callee);
        self.active_exports = saved;
        r
    }

    fn exec_prepared_inner(
        &mut self,
        f: &DynFn,
        mut locals: Vec<Value>,
        argv: &[Value],
        callee: Option<Value>,
    ) -> Result<Value, DynFlow> {
        if locals.len() < f.locals.len() {
            locals.resize(f.locals.len(), Value::Tdz);
        }
        // Batch PAH21: the implicit `this` slot is never Tdz/Void on
        // entry - plain calls seed the sloppy global object here
        // (callers that bind a receiver already wrote a real value).
        // Strict templates keep undefined instead (strict-mode this).
        if f.this_offset == 1 && !locals.is_empty() && matches!(locals[0], Value::Tdz | Value::Void)
        {
            locals[0] = if f.strict {
                Value::Void
            } else {
                self.global_object()
            };
        }
        // `arguments` binding (unless a parameter occupies the
        // name): the full argv slice, extras included.
        let args_pos = f
            .locals
            .iter()
            .position(|n| n == "arguments")
            .filter(|p| *p >= f.params.len());
        // Mapped arguments (sloppy simple parameter list): index i
        // aliases locals[this_offset + i] for i < min(params, argv).
        // Strict code, rest/default parameters leave it unmapped.
        let mut mapped_count = 0usize;
        if let Some(pos) = args_pos {
            // Batch IR: callee marker prop (hasOwnProperty sees
            // it; reads still hit the strict poison intercept).
            let mut av = anagama_interp::ArrVal::new(argv.to_vec());
            let simple = !f.strict
                && f.rest_index.is_none()
                && !f
                    .code
                    .iter()
                    .any(|inst| matches!(inst, ByteInst::JumpIfUndefined(_)));
            if simple {
                mapped_count = (f.params.len() - f.this_offset).min(argv.len());
            }
            // Sloppy `arguments.callee` is the function itself;
            // strict code keeps the poison-accessor marker.
            let callee_marker = if f.strict {
                Value::Bool(true)
            } else {
                callee.clone().unwrap_or(Value::Bool(true))
            };
            av.set_prop("callee", callee_marker);
            locals[pos] = Value::Arr(Rc::new(RefCell::new(av)));
        }
        // Rest parameter: trailing argv as an array (rest_index is
        // a locals index; argv excludes any `this` slot).
        if let Some(ri) = f.rest_index
            && ri < locals.len()
        {
            let ai = ri.saturating_sub(f.this_offset);
            let tail: Vec<Value> = if ai < argv.len() {
                argv[ai..].to_vec()
            } else {
                Vec::new()
            };
            locals[ri] = Value::Arr(Rc::new(RefCell::new(anagama_interp::ArrVal::new(tail))));
        }
        // Batch KQ2: missing-argument params read as undefined
        // (slots initialized Tdz by exec()/resize must not leak
        // into cell boxing or direct param reads).
        for i in f.this_offset..f.params.len().min(locals.len()) {
            if matches!(locals[i], Value::Tdz) {
                locals[i] = Value::Void;
            }
        }
        // Box cell locals (skip slots that already carry a shared cell).
        for (i, is_cell) in f.cell_locals.iter().enumerate() {
            if *is_cell && i < locals.len() && !matches!(locals[i], Value::Cell(_)) {
                let v = std::mem::replace(&mut locals[i], Value::Void);
                locals[i] = Value::Cell(Rc::new(RefCell::new(v)));
            }
        }
        // Mapped-arguments aliasing state (after boxing, so the
        // arguments object may live inside a captured cell).
        let mut mapped_args: Option<MappedArgs> = args_pos.and_then(|slot| {
            if mapped_count == 0 {
                return None;
            }
            let id = local_arr_id(&locals[slot])?;
            Some(MappedArgs {
                id,
                slot,
                base: f.this_offset,
                count: mapped_count,
                active: vec![true; mapped_count],
            })
        });
        // Keep a mapped parameter and arguments[i] in sync.
        macro_rules! sync_param_to_args {
            ($i:expr) => {{
                let ii = $i as usize;
                if let Some(ma) = &mapped_args
                    && ii >= ma.base
                    && ii < ma.base + ma.count
                    && ma.active[ii - ma.base]
                {
                    let v = local_read(&locals, ii, &f.cell_locals);
                    if let Some(ar) = local_arr(&locals[ma.slot]) {
                        let off = ii - ma.base;
                        let mut b = ar.borrow_mut();
                        if b.id == ma.id && off < b.elems.len() {
                            b.elems[off] = v;
                        }
                    }
                }
            }};
        }
        // Mirror a write through the arguments object into its param.
        macro_rules! sync_args_to_param {
            ($arr:expr, $idx:expr) => {{
                if let Some(ma) = &mapped_args
                    && local_arr_id(&$arr) == Some(ma.id)
                    && let Some(i) = anagama_interp::array_index_of(&$idx)
                    && i < ma.count
                    && ma.active[i]
                    && let Value::Arr(a) = &$arr
                {
                    let v = a.borrow().elems.get(i).cloned().unwrap_or(Value::Void);
                    local_write(&mut locals, ma.base + i, &f.cell_locals, v);
                }
            }};
        }
        // A deleted index stops aliasing for the rest of the frame.
        macro_rules! unmap_args_index {
            ($arr:expr, $idx:expr) => {{
                if let Some(ma) = &mut mapped_args
                    && local_arr_id(&$arr) == Some(ma.id)
                    && let Some(i) = anagama_interp::array_index_of(&$idx)
                    && i < ma.count
                {
                    ma.active[i] = false;
                }
            }};
        }
        let mut stack: Vec<Value> = Vec::new();
        let mut pc: usize = 0;
        let mut steps: u64 = 0;
        let mut handlers: Vec<(usize, usize)> = Vec::new();
        macro_rules! invoke_obj_method {
            ($slf:ident, $stack:ident, $method:expr, $argv:expr, $recv:expr, $shape:expr, $fields:expr, $handlers:ident, $pc:ident) => {{
                let names = $slf.shape_names($shape.get());
                let idx = names
                    .iter()
                    .position(|n| n.as_str() == $method.as_str())
                    .ok_or_else(|| format!("D0 object has no method {}", $method))?;
                let fv = $fields
                    .borrow()
                    .get(idx)
                    .cloned()
                    .ok_or("D0 method field missing")?;
                let Value::Fn(cl) = &fv else {
                    // Batch PAH2: catchable TypeError (macro sites
                    // have handlers/pc in scope).
                    unwind(
                        &mut $handlers,
                        &mut $stack,
                        &mut $pc,
                        $slf.make_error(
                            0xFFFF_FF91,
                            &[Value::Str(format!("{} is not a function", fv.to_display()))],
                        ),
                    )?;
                    continue;
                };
                if cl.func >= 0xFFFF_FE00 {
                    // Batch NR: sentinel JS-throws unwind to
                    // handlers like user-function throws.
                    match $slf.dispatch_sentinel(cl, &$argv) {
                        Ok(r) => $stack.push(r),
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut $handlers, &mut $stack, &mut $pc, tv)?
                        }
                        Err(e) => return Err(e),
                    }
                    continue;
                }
                let tmpl = $slf
                    .tmpl_by_idx(cl.func)
                    .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
                    .clone();
                let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                if tmpl.this_offset == 1 && !locals2.is_empty() {
                    locals2[0] = $recv.clone();
                }
                let ncopy = $argv
                    .len()
                    .min(tmpl.params.len().saturating_sub(tmpl.this_offset));
                for i in 0..ncopy {
                    locals2[tmpl.this_offset + i] = $argv[i].clone();
                }
                for (k, c) in cl.captures.borrow().iter().enumerate() {
                    if tmpl.params.len() + k < locals2.len() {
                        locals2[tmpl.params.len() + k] = c.clone();
                    }
                }
                if $slf.depth > $slf.depth_limit {
                    return Err("D0 call depth exceeded".into());
                }
                $slf.depth += 1;
                let r = $slf.exec_prepared(&tmpl, locals2, &$argv, Some(Value::Fn(cl.clone())));
                $slf.depth -= 1;
                match r {
                    Ok(v) => $stack.push(v),
                    Err(DynFlow::Throw(v)) => unwind(&mut $handlers, &mut $stack, &mut $pc, v)?,
                    Err(e) => return Err(e),
                }
            }};
        }
        loop {
            steps += 1;
            if steps > 50_000_000 {
                return Err("D0 step limit exceeded (fuel)".into());
            }
            let inst = f.code.get(pc).ok_or("D0 pc out of bounds")?.clone();
            pc += 1;
            match inst {
                ByteInst::ConstNum(n) => stack.push(Value::Num(n)),
                ByteInst::ConstBool(b) => stack.push(Value::Bool(b)),
                ByteInst::ConstStr(s) => stack.push(Value::Str(s)),
                ByteInst::ConstVoid => stack.push(Value::Void),
                // Batch PAF: literal elision hole.
                ByteInst::ConstHole => stack.push(Value::Hole),
                ByteInst::ConstNull => stack.push(Value::Null),
                ByteInst::LoadLocal(i) => {
                    let v = locals
                        .get(i as usize)
                        .cloned()
                        .ok_or("D0 local index out of bounds")?;
                    let v = if f.cell_locals.get(i as usize).copied().unwrap_or(false) {
                        match v {
                            Value::Cell(c) => c.borrow().clone(),
                            other => other,
                        }
                    } else {
                        v
                    };
                    if matches!(v, Value::Tdz) && (i as usize) >= f.params.len() {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF94,
                                &[Value::Str(
                                    "cannot access before initialization (local TDZ)".to_string(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    stack.push(v);
                }
                ByteInst::Swap => {
                    let n = stack.len();
                    if n < 2 {
                        return Err("D0 stack underflow".into());
                    }
                    stack.swap(n - 2, n - 1);
                }
                ByteInst::JumpIfNullish(target) => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    if matches!(v, Value::Void | Value::Tdz | Value::Null) {
                        pc = target as usize;
                    }
                }
                ByteInst::Typeof => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let s = match &v {
                        Value::Cell(c) => match &*c.borrow() {
                            Value::Num(_) => "number",
                            Value::Bool(_) => "boolean",
                            Value::Str(_) => "string",
                            Value::Fn(_) => "function",
                            Value::Void | Value::Tdz => "undefined",
                            Value::Null => "object",
                            Value::Arr(a)
                                if matches!(
                                    a.borrow().prop("__anagama_symbol"),
                                    Some(Value::Bool(true))
                                ) =>
                            {
                                "symbol"
                            }
                            _ => "object",
                        },
                        Value::Num(_) => "number",
                        Value::Bool(_) => "boolean",
                        Value::Str(_) => "string",
                        Value::Fn(_) => "function",
                        Value::Void | Value::Tdz => "undefined",
                        Value::Arr(a)
                            if matches!(
                                a.borrow().prop("__anagama_symbol"),
                                Some(Value::Bool(true))
                            ) =>
                        {
                            "symbol"
                        }
                        _ => "object",
                    };
                    stack.push(Value::Str(s.to_string()));
                }
                ByteInst::JumpIfUndefined(target) => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    if matches!(v, Value::Void | Value::Tdz) {
                        pc = target as usize;
                    }
                }
                ByteInst::LoadGlobal(i) => {
                    let v = self
                        .globals
                        .get(i as usize)
                        .cloned()
                        .ok_or("D0 global index out of bounds")?;
                    if matches!(v, Value::Tdz) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF94,
                                &[Value::Str(
                                    "cannot access before initialization (global TDZ)".to_string(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    stack.push(v);
                }
                ByteInst::LoadGlobalCapture(i) => {
                    let v = self
                        .globals
                        .get(i as usize)
                        .cloned()
                        .ok_or("D0 global index out of bounds")?;
                    stack.push(if matches!(v, Value::Tdz) {
                        Value::Void
                    } else {
                        v
                    });
                }
                ByteInst::StoreGlobal(i) => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let slot = self
                        .globals
                        .get_mut(i as usize)
                        .ok_or("D0 global index out of bounds")?;
                    *slot = v;
                }
                ByteInst::LoadCell(i) => {
                    let v = locals
                        .get(i as usize)
                        .cloned()
                        .ok_or("D0 local index out of bounds")?;
                    match v {
                        Value::Cell(_) => stack.push(v),
                        other => stack.push(Value::Cell(Rc::new(RefCell::new(other)))),
                    }
                }
                ByteInst::ReboxLocal(i) => {
                    let slot = locals
                        .get_mut(i as usize)
                        .ok_or("D0 local index out of bounds")?;
                    *slot = Value::Cell(Rc::new(RefCell::new(Value::Tdz)));
                }
                ByteInst::ReboxLocalKeep(i) => {
                    let slot = locals
                        .get_mut(i as usize)
                        .ok_or("D0 local index out of bounds")?;
                    let cur = match &*slot {
                        Value::Cell(c) => c.borrow().clone(),
                        other => other.clone(),
                    };
                    *slot = Value::Cell(Rc::new(RefCell::new(cur)));
                }
                ByteInst::StoreLocalDecl(i) => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    {
                        let slot = locals
                            .get_mut(i as usize)
                            .ok_or("D0 local index out of bounds")?;
                        if f.cell_locals.get(i as usize).copied().unwrap_or(false) {
                            if let Value::Cell(c) = slot {
                                *c.borrow_mut() = v;
                            } else {
                                *slot = v;
                            }
                        } else {
                            *slot = v;
                        }
                    }
                    sync_param_to_args!(i);
                }
                ByteInst::StoreLocal(i) => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let slot = locals
                        .get_mut(i as usize)
                        .ok_or("D0 local index out of bounds")?;
                    if (i as usize) >= f.params.len() {
                        let cur_tdz = match &*slot {
                            Value::Cell(c) => matches!(&*c.borrow(), Value::Tdz),
                            Value::Tdz => true,
                            _ => false,
                        };
                        if cur_tdz {
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF94,
                                    &[Value::Str(
                                        "cannot assign before initialization (TDZ write)"
                                            .to_string(),
                                    )],
                                ),
                            )?;
                            continue;
                        }
                    }
                    if f.cell_locals.get(i as usize).copied().unwrap_or(false) {
                        if let Value::Cell(c) = slot {
                            *c.borrow_mut() = v;
                        } else {
                            *slot = v;
                        }
                    } else {
                        *slot = v;
                    }
                    sync_param_to_args!(i);
                }
                ByteInst::Dup2 => {
                    let n = stack.len();
                    if n < 2 {
                        return Err("D0 stack underflow".into());
                    }
                    let a = stack[n - 2].clone();
                    let b = stack[n - 1].clone();
                    stack.push(a);
                    stack.push(b);
                }
                ByteInst::Dup => {
                    let v = stack.last().cloned().ok_or("D0 stack underflow")?;
                    stack.push(v);
                }
                ByteInst::Pop => {
                    stack.pop().ok_or("D0 stack underflow")?;
                }
                ByteInst::BinOp(op) => {
                    let y = stack.pop().ok_or("D0 stack underflow")?;
                    let x = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAE (G2): Symbol coercion throws catchably
                    // (direct -> number/string by Add domain; nested
                    // in an Arr operand -> string via join). Eq/Ne
                    // strict, In, Instanceof exempt (own branches).
                    let sym_throw: Option<String> = {
                        use anagama_syntax::BinOpKind as BK;
                        let (dx, dy) = (symbol_direct(&x), symbol_direct(&y));
                        let (nx, ny) = (symbol_nested(&x), symbol_nested(&y));
                        if matches!(op, BK::LooseEq | BK::LooseNe) {
                            if nx || ny {
                                Some("Cannot convert a Symbol value to a string".into())
                            } else {
                                None
                            }
                        } else if matches!(op, BK::Eq | BK::Ne | BK::In | BK::Instanceof) {
                            None
                        } else if nx || ny {
                            Some("Cannot convert a Symbol value to a string".into())
                        } else if dx || dy {
                            Some(
                                if matches!(op, BK::Add)
                                    && (symbol_prim_is_str(&x) || symbol_prim_is_str(&y))
                                {
                                    "Cannot convert a Symbol value to a string".into()
                                } else {
                                    "Cannot convert a Symbol value to a number".into()
                                },
                            )
                        } else {
                            None
                        }
                    };
                    if let Some(msg) = sym_throw {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg)]),
                        )?;
                    } else if op == anagama_syntax::BinOpKind::In {
                        // Batch PAE (G6): catchable Throws from in_op
                        // unwind locally (returning Err would bypass
                        // this frame's handlers).
                        match self.in_op(&x, &y) {
                            Ok(r) => stack.push(Value::Bool(r)),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    } else if op == anagama_syntax::BinOpKind::Instanceof {
                        // Batch PAH3: catchable Throws unwind locally.
                        match self.instance_of(&x, &y) {
                            Ok(r) => stack.push(Value::Bool(r)),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    } else {
                        // Batch PAG: OrdinaryToPrimitive pre-conversion
                        // (strict Eq/Ne exempt; Add/LooseEq default
                        // hint, arith/relational number hint). The
                        // IY2 null-proto guard is subsumed (to_primitive
                        // throws the same TypeError message).
                        // Batch PAG: loose-eq against null/undefined
                        // never converts (spec shortcut) — a
                        // null-proto operand must not throw here.
                        let undef_side =
                            |v: &Value| matches!(v, Value::Null | Value::Void | Value::Tdz);
                        // Batch PAH21: object-vs-object loose equality
                        // is identity - never ToPrimitive either side
                        // (both converting to "[object Object]" made
                        // distinct objects compare equal).
                        let is_obj = |v: &Value| {
                            matches!(
                                v,
                                Value::Obj { .. }
                                    | Value::ObjRt { .. }
                                    | Value::Arr(_)
                                    | Value::Fn(_)
                            )
                        };
                        let (px, py) = if matches!(
                            op,
                            anagama_syntax::BinOpKind::Eq | anagama_syntax::BinOpKind::Ne
                        ) || (matches!(
                            op,
                            anagama_syntax::BinOpKind::LooseEq | anagama_syntax::BinOpKind::LooseNe
                        ) && (undef_side(&x)
                            || undef_side(&y)
                            || (is_obj(&x) && is_obj(&y))))
                        {
                            (x, y)
                        } else {
                            let hint = if matches!(
                                op,
                                anagama_syntax::BinOpKind::Add
                                    | anagama_syntax::BinOpKind::LooseEq
                                    | anagama_syntax::BinOpKind::LooseNe
                            ) {
                                PrimHint::Default
                            } else {
                                PrimHint::Number
                            };
                            let px = match self.to_primitive(&x, hint) {
                                Ok(v) => v,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            let py = match self.to_primitive(&y, hint) {
                                Ok(v) => v,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            (px, py)
                        };
                        // Post-conversion symbol prims (valueOf returning
                        // a symbol) throw with domain wording — only in
                        // converting domains (strict/loose equality on
                        // symbol prims is false, never a throw).
                        if !matches!(
                            op,
                            anagama_syntax::BinOpKind::Eq
                                | anagama_syntax::BinOpKind::Ne
                                | anagama_syntax::BinOpKind::LooseEq
                                | anagama_syntax::BinOpKind::LooseNe
                        ) && (symbol_direct(&px) || symbol_direct(&py))
                        {
                            let domain = if matches!(op, anagama_syntax::BinOpKind::Add)
                                && (symbol_prim_is_str(&px) || symbol_prim_is_str(&py))
                            {
                                "string"
                            } else {
                                "number"
                            };
                            let e = self.symbol_type_error(domain);
                            match e {
                                DynFlow::Throw(tv) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                other => return Err(other),
                            }
                        }
                        stack.push(binop(op, px, py)?);
                    }
                }
                // Batch PAD (U2): unary minus coerces via
                // ToNumber like unary plus (was as_num-only).
                // Batch PAE (G3): symbol operands throw catchably.
                ByteInst::Neg => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    if symbol_direct(&v) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "Cannot convert a Symbol value to a number".into(),
                                )],
                            ),
                        )?;
                        continue;
                    } else if symbol_nested(&v) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "Cannot convert a Symbol value to a string".into(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    match self.to_number_vm(&v) {
                        Ok(n) => stack.push(Value::Num(-n)),
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::Not => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    stack.push(Value::Bool(!truthy(&v)));
                }
                ByteInst::Jump(t) => pc = t as usize,
                ByteInst::JumpIfFalse(t) => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    if !truthy(&v) {
                        pc = t as usize;
                    }
                }
                ByteInst::HostIo(kind) => {
                    let host = self
                        .host
                        .as_mut()
                        .ok_or("no host bound (capability unavailable)")?;
                    let v = match kind {
                        anagama_host::HOST_NOW_MS => Value::Num(host.now_ms() as f64),
                        anagama_host::HOST_RANDOM => Value::Num(host.random_f64()),
                        anagama_host::HOST_READ_FILE => {
                            let p = stack.pop().ok_or("D0 stack underflow")?;
                            let Value::Str(path) = &p else {
                                return Err(DynFlow::Error(
                                    "readTextFile path must be string".into(),
                                ));
                            };
                            Value::Str(host.read_file(path)?)
                        }
                        _ => return Err(DynFlow::Error("bad host io kind".into())),
                    };
                    stack.push(v);
                }
                ByteInst::ParseNum { mode, has_radix } => {
                    // Batch OU: delegate to the existing D0 parse
                    // helpers (single semantics with the dyn tier).
                    let radix = if has_radix {
                        stack.pop().ok_or("D0 stack underflow")?
                    } else {
                        Value::Void
                    };
                    let radix_f = to_number_js(&radix);
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAE (G3): Number()/parseInt/parseFloat on
                    // symbols throw catchably (mode 0 direct -> number
                    // wording; modes 1/2 stringify first).
                    let sym_msg = if mode == 0 {
                        if symbol_direct(&v) {
                            Some("Cannot convert a Symbol value to a number")
                        } else if symbol_nested(&v) {
                            Some("Cannot convert a Symbol value to a string")
                        } else {
                            None
                        }
                    } else if symbol_contains(&v) {
                        Some("Cannot convert a Symbol value to a string")
                    } else {
                        None
                    };
                    if let Some(msg) = sym_msg {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg.into())]),
                        )?;
                        continue;
                    }
                    // Batch PAG: mode 0 number-hint conversion;
                    // modes 1/2 string-hint first (parseInt spec).
                    let n = match mode {
                        0 => match self.to_number_vm(&v) {
                            Ok(n) => n,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                        1 => match self.to_string_vm(&v) {
                            Ok(s) => parse_float_js(&Value::Str(s)),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                        _ => match self.to_string_vm(&v) {
                            Ok(s) => parse_int_js(&Value::Str(s), radix_f),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                    };
                    stack.push(Value::Num(n));
                }
                ByteInst::ArrayIsArray => {
                    // Batch PU2: delegate to the FF30 sentinel arm
                    // (Buffer/Uint8Array exclusion comes free).
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    stack.push(Self::builtin_call(0xFFFF_FF30, &[v])?);
                }
                ByteInst::NumPred(pred) => {
                    // Batch OQ: delegate to the existing sentinel
                    // arms (strict FFBD/FF01/FF02/FF03, coercing
                    // globals FF41/FF40).
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAG Phase B: coercing globals (4/5) run
                    // ToNumber (custom valueOf); strict preds never call.
                    let v = if pred >= 4 {
                        match self.to_number_vm(&v) {
                            Ok(n) => Value::Num(n),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    } else {
                        v
                    };
                    let code = match pred {
                        0 => 0xFFFF_FFBD,
                        1 => 0xFFFF_FF01,
                        2 => 0xFFFF_FF02,
                        3 => 0xFFFF_FF03,
                        4 => 0xFFFF_FF41,
                        _ => 0xFFFF_FF40,
                    };
                    stack.push(Self::builtin_call(code, &[v])?);
                }
                ByteInst::Intrinsic(code) => {
                    let kind = anagama_std::IntrinsicKind::from_code(code)
                        .ok_or("D0 bad intrinsic kind")?;
                    // Batch PAG Phase B: operands coerce via
                    // ToNumber (was as_num — fatal on objects/strings).
                    let mut argv = Vec::new();
                    let mut thrown = false;
                    for _ in 0..kind.arity() {
                        let raw = stack.pop().ok_or("D0 stack underflow")?;
                        match self.to_number_vm(&raw) {
                            Ok(n) => argv.push(n),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                thrown = true;
                                break;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    if thrown {
                        continue;
                    }
                    argv.reverse();
                    stack.push(Value::Num(anagama_std::eval(kind, &argv)));
                }
                ByteInst::IntrinsicSpread { code, counts } => {
                    let kind = anagama_std::IntrinsicKind::from_code(code)
                        .ok_or("D0 bad intrinsic kind")?;
                    let raw = expand_spread_counts(self, &mut stack, &counts)?;
                    // Batch PAG Phase B: spread operands coerce via
                    // ToNumber (was as_num — fatal on objects).
                    let mut argv = Vec::new();
                    let mut thrown = false;
                    for v in &raw {
                        match self.to_number_vm(v) {
                            Ok(n) => argv.push(n),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                thrown = true;
                                break;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    if thrown {
                        continue;
                    }
                    stack.push(Value::Num(anagama_std::eval(kind, &argv)));
                }
                ByteInst::JsonStringify {
                    indent,
                    has_replacer,
                    space,
                } => {
                    // Space was pushed last (argument order), so pop
                    // it first; non-space calls keep the literal gap.
                    let space_v = if space {
                        Some(stack.pop().ok_or("D0 stack underflow")?)
                    } else {
                        None
                    };
                    let replacer = if has_replacer {
                        stack.pop().ok_or("D0 stack underflow")?
                    } else {
                        Value::Void
                    };
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let indent = match space_v {
                        Some(sv) => self.json_gap(&sv),
                        None => indent.clone(),
                    };
                    // Batch NK: JS-level throws (circular, replacer
                    // throws) unwind to handlers instead of aborting.
                    match self.json_stringify_top(&v, &indent, &replacer) {
                        Ok(sv) => stack.push(sv),
                        Err(DynFlow::Throw(tv)) => unwind(&mut handlers, &mut stack, &mut pc, tv)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::ObjectKeys { mode } => {
                    // Batch PW: delegate to the shared FF80-82 body
                    // (D0 semantics byte-identical to the sentinel).
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAH3: catchable Throws unwind locally.
                    let r = match self.object_keys_values_entries(mode, &v) {
                        Ok(r) => r,
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    stack.push(r);
                }
                ByteInst::ObjectIs => {
                    let b = stack.pop().ok_or("D0 stack underflow")?;
                    let a = stack.pop().ok_or("D0 stack underflow")?;
                    stack.push(Value::Bool(same_value(&a, &b)));
                }
                ByteInst::JsonParse | ByteInst::JsonParseShape { .. } => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAH25: JS ToString's the argument
                    // (JSON.parse(42) is 42; undefined parses as
                    // "undefined" -> SyntaxError).
                    let text = match self.to_string_vm(&v) {
                        Ok(s) => s,
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    let text = &text;
                    let parsed = match anagama_interp::parse_json(text) {
                        Ok(p) => p,
                        Err(e) => {
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(0xFFFF_FF93, &[Value::Str(e)]),
                            )?;
                            continue;
                        }
                    };
                    stack.push(self.dyn_json_to_value(&parsed));
                }
                ByteInst::HostIoSpread { kind, counts } => {
                    let argv = expand_spread_counts(self, &mut stack, &counts)?;
                    let host = self
                        .host
                        .as_mut()
                        .ok_or("no host bound (capability unavailable)")?;
                    let v = match kind {
                        anagama_host::HOST_NOW_MS => Value::Num(host.now_ms() as f64),
                        anagama_host::HOST_RANDOM => Value::Num(host.random_f64()),
                        anagama_host::HOST_READ_FILE => {
                            let p = argv.first().ok_or("D0 stack underflow")?;
                            let Value::Str(path) = p else {
                                return Err(DynFlow::Error(
                                    "readTextFile path must be string".into(),
                                ));
                            };
                            Value::Str(host.read_file(path)?)
                        }
                        _ => return Err(DynFlow::Error("bad host io kind".into())),
                    };
                    stack.push(v);
                }
                ByteInst::SetupTry { catch_pc } => {
                    handlers.push((catch_pc as usize, stack.len()));
                }
                ByteInst::EndTry => {
                    handlers.pop();
                }
                ByteInst::Throw => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    unwind(&mut handlers, &mut stack, &mut pc, v)?;
                }
                ByteInst::LoadExports => {
                    let idx = self
                        .active_exports
                        .or_else(|| self.exports_stack.last().copied());
                    let v = idx
                        .and_then(|i| self.exports_cells.get(i))
                        .map(|c| c.borrow().clone())
                        .unwrap_or(Value::Void);
                    stack.push(v);
                }
                ByteInst::StoreExports => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let idx = self
                        .active_exports
                        .or_else(|| self.exports_stack.last().copied());
                    match idx.and_then(|i| self.exports_cells.get(i)) {
                        Some(cell) => *cell.borrow_mut() = v,
                        None => {
                            self.exports_cells.push(Rc::new(RefCell::new(v)));
                            let i = self.exports_cells.len() - 1;
                            self.exports_stack.push(i);
                        }
                    }
                }
                ByteInst::Require => {
                    let spec_v = stack.pop().ok_or("D0 stack underflow")?;
                    let Value::Str(spec) = &spec_v else {
                        // Batch PAH3: catchable TypeError.
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str("require specifier must be a string".to_string())],
                            ),
                        )?;
                        continue;
                    };
                    let spec = spec.clone();
                    let v = self.require_module(&spec)?;
                    stack.push(v);
                }
                ByteInst::MakeRegExp { pattern, flags } => {
                    // Validate now (JS SyntaxError at literal eval).
                    // Literal failures stay fatal: a bad literal is a
                    // compile-time error, so no runtime handler can
                    // observe it (corpus outcomes pin this).
                    let flags = Self::normalize_regex_flags(&flags)?;
                    Self::compile_js_regex(&pattern, &flags)?;
                    stack.push(self.make_regex_value(&pattern, &flags));
                }
                ByteInst::BuiltinMethod { method, argc } => {
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    if let Some((pattern, flags)) = Self::regex_of(&recv) {
                        let arg0 = argv.first().cloned().unwrap_or(Value::Void);
                        let subject = match &arg0 {
                            Value::Str(s) => s.clone(),
                            other => other.to_display(),
                        };
                        // Batch GE: lastIndex read/update (g/y).
                        // Non-global, non-sticky regexes ignore it.
                        let anchored = flags.contains('g') || flags.contains('y');
                        let start_at = match &recv {
                            Value::Arr(a) if anchored => match a.borrow().prop("lastIndex") {
                                Some(Value::Num(n)) => n.max(0.0) as usize,
                                _ => 0,
                            },
                            _ => 0,
                        };
                        let (r, next) = Self::regex_exec_value(
                            &pattern,
                            &flags,
                            &subject,
                            flags.contains('g'),
                            start_at,
                            true,
                        )?;
                        if anchored && let Value::Arr(a) = &recv {
                            a.borrow_mut()
                                .set_prop("lastIndex", Value::Num(next as f64));
                        }
                        let r = match method.as_str() {
                            "test" => Value::Bool(!matches!(r, Value::Null)),
                            _ => r,
                        };
                        stack.push(r);
                    } else if let Value::Obj { shape, fields } = &recv {
                        invoke_obj_method!(
                            self, stack, method, argv, recv, shape, fields, handlers, pc
                        );
                    } else {
                        // Batch PAH3: catchable TypeError.
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(format!(
                                    "{method} called on incompatible receiver"
                                ))],
                            ),
                        )?;
                        continue;
                    }
                }
                ByteInst::LoadBuiltin { kind } => {
                    let v = match kind {
                        0 => self.builtin_number(),
                        2 => self.builtin_array(),
                        3 => Self::sentinel_fn(0xFFFF_FF40),
                        4 => Self::sentinel_fn(0xFFFF_FF41),
                        5 => Self::sentinel_fn(0xFFFF_FF42),
                        6 => Self::sentinel_fn(0xFFFF_FF43),
                        7 => Self::sentinel_fn(0xFFFF_FF44),
                        8 => Self::sentinel_fn(0xFFFF_FF45),
                        9 => Self::sentinel_fn(0xFFFF_FF46),
                        10 => Self::sentinel_fn(0xFFFF_FF47),
                        11 => self.string_ctor(),
                        12 => self.builtin_object(),
                        13..=18 => self.error_ctor(kind - 13),
                        19 => self.builtin_process(),
                        21 => self.boolean_ctor(),
                        22 => self.promise_ctor(),
                        23 => Self::sentinel_fn(0xFFFF_FFD0),
                        36 => Self::sentinel_fn(0xFFFF_FFB4),
                        40 => Self::sentinel_fn(0xFFFF_FFB8),
                        41 => Self::sentinel_fn(0xFFFF_FFB9),
                        42 => Self::sentinel_fn(0xFFFF_FFBF),
                        43 => self.builtin_crypto(),
                        44 => Self::sentinel_fn(0xFFFF_FFA8),
                        45 => self.uint8_ctor(),
                        46 => self.weakref_ctor(),
                        47 => self.fr_ctor(),
                        37 => Self::sentinel_fn(0xFFFF_FFB5),
                        38 => Self::sentinel_fn(0xFFFF_FFB6),
                        39 => Self::sentinel_fn(0xFFFF_FFB7),
                        20 => self.buffer_ctor(),
                        24 => self.regexp_ctor(),
                        25 => self.map_ctor(),
                        26 => self.set_ctor(),
                        27 => self.weakmap_ctor(),
                        28 => self.weakset_ctor(),
                        29 => self.function_ctor(),
                        30 => self.date_ctor(),
                        31 => self.builtin_reflect(),
                        32 => self.global_object(),
                        33 => Self::sentinel_fn(0xFFFF_FF0C),
                        34 => self.symbol_ctor(),
                        35 => self.arraybuffer_ctor(),
                        _ => self.builtin_math(),
                    };
                    stack.push(v);
                }
                ByteInst::BuiltinObject => {
                    let v = self.builtin_object();
                    stack.push(v);
                }
                ByteInst::Eval => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let Value::Str(src_owned) = &v else {
                        stack.push(v);
                        continue;
                    };
                    let src = src_owned.clone();
                    let expr_src = format!("function __anagama_eval__() {{ return ({}); }}", src);
                    let stmt_src = format!("function __anagama_eval__() {{ {} }}", src);
                    let tmpl_res = match self.compile_runtime_fn(&expr_src, "__anagama_eval__") {
                        Ok(t) => Ok(t),
                        Err(_) => self.compile_runtime_fn(&stmt_src, "__anagama_eval__"),
                    };
                    // Batch PAH3: catchable SyntaxErrors unwind locally.
                    let tmpl = match tmpl_res {
                        Ok(t) => t,
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    // Seed same-named caller locals (reads; cell
                    // locals stay shared) and host globals.
                    let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                    for (i, name) in tmpl.locals.iter().enumerate() {
                        let gval = self
                            .module
                            .globals
                            .iter()
                            .position(|g| g == name)
                            .and_then(|gi| self.globals.get(gi))
                            .filter(|v| !matches!(v, Value::Tdz));
                        if let Some(v) = gval {
                            locals2[i] = v.clone();
                        } else if let Some(pos) = f.locals.iter().position(|n| n == name) {
                            locals2[i] = locals.get(pos).cloned().unwrap_or(Value::Void);
                        }
                    }
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let r = self.exec_prepared(&tmpl, locals2, &[], None);
                    self.depth -= 1;
                    match r {
                        Ok(val) => stack.push(val),
                        Err(DynFlow::Throw(val)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, val)?
                        }
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::FunctionCtor { argc } => {
                    let mut parts: Vec<Value> = Vec::new();
                    for _ in 0..argc {
                        parts.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    parts.reverse();
                    let mut strs: Vec<String> = Vec::new();
                    let mut bad_arg = false;
                    for part in &parts {
                        match part {
                            Value::Str(s) => strs.push(s.clone()),
                            _ => {
                                bad_arg = true;
                                break;
                            }
                        }
                    }
                    if bad_arg {
                        // Batch PAH3: catchable TypeError.
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str("Function arguments must be strings".to_string())],
                            ),
                        )?;
                        continue;
                    }
                    let (params, body) = if strs.is_empty() {
                        (Vec::new(), String::new())
                    } else {
                        let body = strs.pop().unwrap();
                        (strs, body)
                    };
                    // Batch HN: the `Function('return this')()`
                    // global-detection idiom (sloppy-mode Function
                    // bodies see the global object as `this`).
                    if body.trim() == "return this" {
                        stack.push(Self::fn_with_captures(0xFFFF_FF08, vec![]));
                        continue;
                    }
                    let src = format!(
                        "function __anagama_anon({}) {{ {} }}",
                        params.join(","),
                        body
                    );
                    let before = self.extra_fns.len();
                    // Batch PAH3: catchable SyntaxErrors unwind locally.
                    match self.compile_runtime_fn(&src, "__anagama_anon") {
                        Ok(_) => {}
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                    let func = (self.module.functions.len() + before) as u32;
                    stack.push(Value::Fn(Rc::new(anagama_interp::ClosureVal {
                        func,
                        captures: Rc::new(RefCell::new(Vec::new())),
                        proto: Rc::new(RefCell::new(None)),
                        props: Rc::new(RefCell::new(Vec::new())),
                    })));
                }
                ByteInst::MakeClosureMemo { func } => {
                    if let Some(v) = self.closure_cache0.get(&func) {
                        stack.push(v.clone());
                        continue;
                    }
                    let clos = Value::Fn(Rc::new(anagama_interp::ClosureVal {
                        func,
                        captures: Rc::new(RefCell::new(Vec::new())),
                        proto: Rc::new(RefCell::new(None)),
                        props: Rc::new(RefCell::new(Vec::new())),
                    }));
                    self.closure_cache0.insert(func, clos.clone());
                    stack.push(clos);
                }
                ByteInst::MakeClosure { func, ncaptures } => {
                    let mut caps = Vec::new();
                    for _ in 0..ncaptures {
                        caps.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    caps.reverse();
                    stack.push(Value::Fn(Rc::new(anagama_interp::ClosureVal {
                        func,
                        captures: Rc::new(RefCell::new(caps)),
                        proto: Rc::new(RefCell::new(None)),
                        props: Rc::new(RefCell::new(Vec::new())),
                    })));
                }
                ByteInst::BindCapture {
                    target,
                    capture,
                    value_local,
                } => {
                    let v = locals
                        .get(value_local as usize)
                        .cloned()
                        .ok_or("D0 BindCapture value_local out of range")?;
                    let tv = locals
                        .get(target as usize)
                        .cloned()
                        .ok_or("D0 BindCapture target out of range")?;
                    let tv_unwrapped = match &tv {
                        Value::Cell(c) => c.borrow().clone(),
                        other => other.clone(),
                    };
                    if let Value::Fn(cl) = &tv_unwrapped {
                        let mut caps = cl.captures.borrow_mut();
                        let slot = caps
                            .get_mut(capture as usize)
                            .ok_or("D0 BindCapture capture out of range")?;
                        *slot = v;
                    } else {
                        return Err("D0 BindCapture target is non-function".into());
                    }
                }
                ByteInst::CallSpread { func, counts } => {
                    let argv = expand_spread_counts(self, &mut stack, &counts)?;
                    let callee = self
                        .tmpl_by_idx(func)
                        .ok_or_else(|| format!("D0 call func index {func} out of range"))?;
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let callee_val = self.memo_closure(func);
                    let call_res = self.exec_with_this(&callee, &argv, None, Some(callee_val));
                    self.depth -= 1;
                    match call_res {
                        Ok(v) => stack.push(v),
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::NewCallValue { argc } => {
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let fv = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAH21: `new (P.bind(...))()` unwraps to the
                    // target with preset args (bound this discarded).
                    let (fv, _bound_this, argv) = Self::unwrap_bound(fv, Value::Void, argv);
                    // Batch GB: `new Array(n)` on the Array builtin.
                    if let Some(arr_obj) = self.closure_cache0.get(&0xFFFF_FF11).cloned()
                        && dyn_eq(&fv, &arr_obj)
                    {
                        let validated = argv.iter().all(|a| matches!(a, Value::Num(_)));
                        let elems: Vec<Value> = if argv.len() == 1 && validated {
                            // Batch NH: invalid lengths are
                            // RangeErrors; >1e6 subset cap.
                            let nf = to_number_js(&argv[0]);
                            if !(nf >= 0.0 && nf == nf.trunc() && nf <= 4_294_967_295.0) {
                                unwind(
                                    &mut handlers,
                                    &mut stack,
                                    &mut pc,
                                    self.make_error(
                                        0xFFFF_FF92,
                                        &[Value::Str("Invalid array length".to_string())],
                                    ),
                                )?;
                                continue;
                            }
                            if nf > 1_000_000.0 {
                                unwind(
                                    &mut handlers,
                                    &mut stack,
                                    &mut pc,
                                    self.make_error(
                                        0xFFFF_FF92,
                                        &[Value::Str(
                                            "Invalid array length (subset cap 1000000)".to_string(),
                                        )],
                                    ),
                                )?;
                                continue;
                            }
                            // Batch PAF: new Array(n) is holey.
                            vec![Value::Hole; nf as usize]
                        } else {
                            argv.clone()
                        };
                        stack.push(Value::Arr(Rc::new(RefCell::new(
                            anagama_interp::ArrVal::new(elems),
                        ))));
                        continue;
                    }
                    let Value::Fn(cl) = &fv else {
                        // Batch PAH2: catchable TypeError.
                        let msg = format!("{} is not a constructor", fv.to_display());
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg)]),
                        )?;
                        continue;
                    };
                    // Batch FY: `new Url()` sentinel constructor.
                    if (0xFFFF_FF90..=0xFFFF_FF95).contains(&cl.func) {
                        let e = self.make_error(cl.func, &argv);
                        stack.push(e);
                        continue;
                    }
                    if cl.func == 0xFFFF_FF4F {
                        // Batch JJ: minimal Date construction.
                        let ms = Self::date_ctor_ms(self, &argv);
                        let inst = self.make_date(ms);
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFEB {
                        // Batch PAH3: catchable Throws unwind locally.
                        let inst = match self.new_map(argv.first()) {
                            Ok(v) => v,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFEC {
                        // Batch PAH3: catchable Throws unwind locally.
                        let inst = match self.new_set(argv.first()) {
                            Ok(v) => v,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FE10 {
                        let target = argv.first().cloned().unwrap_or(Value::Void);
                        // Batch PAH3: catchable Throws unwind locally.
                        match self.new_weakref(&target) {
                            Ok(inst) => {
                                stack.push(inst);
                                continue;
                            }
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    if cl.func == 0xFFFF_FE12 {
                        let cb = argv.first().cloned().unwrap_or(Value::Void);
                        // Batch PAH3: catchable Throws unwind locally.
                        match self.new_fr(&cb) {
                            Ok(inst) => {
                                stack.push(inst);
                                continue;
                            }
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    if cl.func == 0xFFFF_FFFD {
                        let inst = self.new_weakmap();
                        // Batch NZ: iterable init pairs (Stage 0).
                        if let Some(init) = argv.first().cloned()
                            && !matches!(init, Value::Null | Value::Void)
                        {
                            let id = self.coll_key(&inst, "__anagama_weakmap_id").unwrap_or(0);
                            let elems = self.iterable_elems(&init)?;
                            let mut init_err: Option<Value> = None;
                            for pair in &elems {
                                let Value::Arr(pa) = pair else {
                                    init_err = Some(self.make_error(
                                        0xFFFF_FF91,
                                        &[Value::Str(
                                            "WeakMap initializer entries must be pairs".to_string(),
                                        )],
                                    ));
                                    break;
                                };
                                let pe = pa.borrow().elems.clone();
                                let k = pe.first().cloned().unwrap_or(Value::Void);
                                let v = pe.get(1).cloned().unwrap_or(Value::Void);
                                let ok_key = matches!(
                                    k,
                                    Value::Obj { .. }
                                        | Value::ObjRt { .. }
                                        | Value::Arr(_)
                                        | Value::Fn(_)
                                );
                                if !ok_key || self.is_registered_symbol(&k) {
                                    init_err = Some(self.make_error(
                                        0xFFFF_FF91,
                                        &[Value::Str(
                                            "Invalid value used as weak map key".to_string(),
                                        )],
                                    ));
                                    break;
                                }
                                self.weakmap_insert(id, &k, v);
                            }
                            if let Some(ev) = init_err {
                                // Batch PAH3: catchable TypeError.
                                unwind(&mut handlers, &mut stack, &mut pc, ev)?;
                                continue;
                            }
                        }
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFFE {
                        let inst = self.new_weakset();
                        // Batch NZ: iterable init keys (Stage 0).
                        if let Some(init) = argv.first().cloned()
                            && !matches!(init, Value::Null | Value::Void)
                        {
                            let id = self.coll_key(&inst, "__anagama_weakset_id").unwrap_or(0);
                            let elems = self.iterable_elems(&init)?;
                            let mut init_err: Option<Value> = None;
                            for k in &elems {
                                let ok_key = matches!(
                                    k,
                                    Value::Obj { .. }
                                        | Value::ObjRt { .. }
                                        | Value::Arr(_)
                                        | Value::Fn(_)
                                );
                                if !ok_key || self.is_registered_symbol(k) {
                                    init_err = Some(self.make_error(
                                        0xFFFF_FF91,
                                        &[Value::Str("Invalid value used in weak set".to_string())],
                                    ));
                                    break;
                                }
                                self.weakset_insert(id, k);
                            }
                            if let Some(ev) = init_err {
                                // Batch PAH3: catchable TypeError.
                                unwind(&mut handlers, &mut stack, &mut pc, ev)?;
                                continue;
                            }
                        }
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFAF {
                        let b = self.buffer_alloc_dispatch(&argv);
                        stack.push(b);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFC0 {
                        let proto = self.ensure_proto(cl);
                        let inst = self.empty_obj();
                        if let Some(k) = Self::obj_key(&inst) {
                            self.proto_links.insert(k, proto);
                        }
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFC8 {
                        let pobj = self.new_promise();
                        let pk = self.promise_key(&pobj).unwrap_or(0);
                        let resolve = Self::fn_with_captures(0xFFFF_FFC9, vec![pobj.clone()]);
                        let reject = Self::fn_with_captures(0xFFFF_FFCA, vec![pobj.clone()]);
                        let exec_fn = argv.first().cloned().unwrap_or(Value::Void);
                        // Batch NO: seg0 trampoline (design option
                        // b). Desugared async executors run
                        // synchronously within budget (spec-exact
                        // sync prefix); past the budget (or near
                        // the depth cliff) execution defers to a
                        // microtask job so delegation cascades
                        // stay O(1) deep per chunk. User-written
                        // executors are never deferred.
                        let defer = self.is_desugar_executor(&exec_fn)
                            && (self.executor_depth >= MAX_SYNC_EXECUTOR_NESTING
                                || (self.executor_depth >= 1
                                    && self.depth.saturating_add(EXECUTOR_DEPTH_MARGIN)
                                        >= self.depth_limit));
                        if defer {
                            self.microtasks.push_back(Job::PromiseExecutor {
                                key: pk,
                                exec: exec_fn,
                                resolve,
                                reject,
                            });
                        } else {
                            self.executor_depth += 1;
                            let r = self.call_fn_value(&exec_fn, &[resolve, reject]);
                            self.executor_depth -= 1;
                            match r {
                                Ok(_) => {}
                                Err(DynFlow::Throw(v)) => self.reject_promise(pk, v),
                                Err(e) => return Err(e),
                            }
                        }
                        stack.push(pobj);
                        continue;
                    }
                    if matches!(
                        cl.func,
                        0xFFFF_FFE0 | 0xFFFF_FFE1 | 0xFFFF_FFE2 | 0xFFFF_FFE3 | 0xFFFF_FFE5
                    ) {
                        let inst = self.new_stream(cl.func);
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFE7 {
                        // new fs.ReadStream(): readable placeholder.
                        let inst = self.new_stream(0xFFFF_FFE0);
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FF87 {
                        let (pattern, flags) = Self::regexp_ctor_parts(&argv);
                        let built = Self::normalize_regex_flags(&flags).and_then(|flags| {
                            Self::compile_js_regex(&pattern, &flags).map(|_| flags)
                        });
                        match built {
                            Ok(flags) => stack.push(self.make_regex_value(&pattern, &flags)),
                            Err(e) => match self.throw_class_str(&e) {
                                DynFlow::Throw(tv) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?
                                }
                                other => return Err(other),
                            },
                        }
                        continue;
                    }
                    if cl.func == u32::MAX {
                        let o = self.object_call(&argv);
                        stack.push(o);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFA9 {
                        // Batch NT: new Uint8Array(...).
                        match self.uint8_ctor_dispatch(&argv) {
                            Ok(v) => stack.push(v),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?
                            }
                            Err(e) => return Err(e),
                        }
                        continue;
                    }
                    if cl.func == 0xFFFF_FF0A {
                        // Batch JH: minimal ArrayBuffer holder
                        // (byteLength-tagged Arr; DataView/typed
                        // array views remain unsupported, recorded).
                        let n = to_number_js(&argv.first().cloned().unwrap_or(Value::Num(0.0)));
                        let len = if n.is_nan() { 0.0 } else { n.trunc() };
                        if len < 0.0 || len > 16_000_000.0 {
                            // Batch PAH3: catchable RangeError.
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF92,
                                    &[Value::Str("Invalid array buffer length".to_string())],
                                ),
                            )?;
                            continue;
                        }
                        let mut av = anagama_interp::ArrVal::new(vec![Value::Void; len as usize]);
                        av.set_prop("__anagama_arraybuffer", Value::Bool(true));
                        av.set_prop("byteLength", Value::Num(len));
                        let holder = Value::Arr(Rc::new(RefCell::new(av)));
                        // Batch NT: link ArrayBuffer.prototype.
                        let proto = self.ensure_proto(cl);
                        if let Some(k) = Self::obj_key(&holder) {
                            self.proto_links.insert(k, proto);
                        }
                        stack.push(holder);
                        continue;
                    }
                    if cl.func == 0xFFFF_FF10 {
                        // Batch PAH3: catchable TypeError.
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str("Symbol is not a constructor".to_string())],
                            ),
                        )?;
                        continue;
                    }
                    if cl.func == 0xFFFF_FF00 {
                        // Batch IL: new Number(x) wrapper object
                        // (tagged __anagama_number field; toString
                        // tag reads [object Number]).
                        let n = to_number_js(&argv.first().cloned().unwrap_or(Value::Void));
                        let obj = self.empty_obj();
                        let _ = self.dyn_field_set(&obj, "__anagama_number", Value::Num(n));
                        // Batch PAF: link Number.prototype (was
                        // missing — getPrototypeOf fell back to the
                        // Object anchor; corpus is-plain-obj exposed).
                        let proto = self.ensure_proto(cl);
                        if let Some(k) = Self::obj_key(&obj) {
                            self.proto_links.insert(k, proto);
                        }
                        stack.push(obj);
                        continue;
                    }
                    if cl.func == 0xFFFF_FFC6 {
                        // Batch IF: new Boolean(x) wrapper object
                        // (tagged __anagama_bool field; toString tag
                        // reads [object Boolean]).
                        let b = truthy(&argv.first().cloned().unwrap_or(Value::Void));
                        let obj = self.empty_obj();
                        let _ = self.dyn_field_set(&obj, "__anagama_bool", Value::Bool(b));
                        // Batch PAF: link Boolean.prototype.
                        let proto = self.ensure_proto(cl);
                        if let Some(k) = Self::obj_key(&obj) {
                            self.proto_links.insert(k, proto);
                        }
                        stack.push(obj);
                        continue;
                    }
                    if cl.func == 0xFFFF_FF48 {
                        // new String(x): wrapper object with index
                        // fields + length (Batch GV).
                        let s = match argv.first() {
                            Some(Value::Str(x)) => x.clone(),
                            Some(other) => other.to_display(),
                            None => String::new(),
                        };
                        let obj = self.empty_obj();
                        for (i, ch) in s.chars().enumerate() {
                            let _ = self.dyn_field_set(
                                &obj,
                                &i.to_string(),
                                Value::Str(ch.to_string()),
                            );
                        }
                        let _ = self.dyn_field_set(
                            &obj,
                            "length",
                            Value::Num(s.chars().count() as f64),
                        );
                        // Batch PAF: link String.prototype (was
                        // missing — getPrototypeOf fell back to the
                        // Object anchor).
                        let proto = self.ensure_proto(cl);
                        if let Some(k) = Self::obj_key(&obj) {
                            self.proto_links.insert(k, proto);
                        }
                        stack.push(obj);
                        continue;
                    }
                    if cl.func == 0xFFFF_FF61 {
                        let inst = self.new_emitter();
                        stack.push(inst);
                        continue;
                    }
                    if cl.func == 0xFFFF_FF51 {
                        let proto = self.ensure_proto(cl);
                        let inst = self.empty_obj();
                        if let Some(key) = Self::obj_key(&inst) {
                            self.proto_links.insert(key, proto);
                        }
                        stack.push(inst);
                        continue;
                    }
                    let tmpl = self
                        .tmpl_by_idx(cl.func)
                        .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
                        .clone();
                    if tmpl.non_constructible {
                        // Batch PAH3: catchable TypeError.
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "arrow function is not a constructor".to_string(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    // Batch FO: link the fresh instance to the
                    // constructor's prototype object.
                    let proto = self.ensure_proto(cl);
                    if let Some(key) = Self::obj_key(&obj) {
                        self.proto_links.insert(key, proto);
                    }
                    let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                    if tmpl.this_offset == 1 && !locals2.is_empty() {
                        locals2[0] = obj.clone();
                    }
                    let ncopy = argv
                        .len()
                        .min(tmpl.params.len().saturating_sub(tmpl.this_offset));
                    for i in 0..ncopy {
                        locals2[tmpl.this_offset + i] = argv[i].clone();
                    }
                    for (k, c) in cl.captures.borrow().iter().enumerate() {
                        if tmpl.params.len() + k < locals2.len() {
                            locals2[tmpl.params.len() + k] = c.clone();
                        }
                    }
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let r = self.exec_prepared(&tmpl, locals2, &argv, Some(Value::Fn(cl.clone())));
                    self.depth -= 1;
                    match r {
                        Ok(v) => {
                            let is_obj = matches!(
                                v,
                                Value::Obj { .. }
                                    | Value::ObjRt { .. }
                                    | Value::Arr(_)
                                    | Value::Fn(_)
                            );
                            stack.push(if is_obj { v } else { obj });
                        }
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::CallValueThis { argc } => {
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let fv = stack.pop().ok_or("D0 stack underflow")?;
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    let Value::Fn(cl) = &fv else {
                        // Batch PAH2: catchable TypeError.
                        let msg = format!("{} is not a function", fv.to_display());
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg)]),
                        )?;
                        continue;
                    };
                    if cl.func >= 0xFFFF_FE00 {
                        // Batch HF: bind invocation (empty
                        // captures, recv = target, argv =
                        // [thisArg, ...preset]) vs bound-fn
                        // method call (captures present).
                        if cl.func == 0xFFFF_FF4E {
                            let caps = cl.captures.borrow().clone();
                            let r_res = if caps.is_empty() {
                                let mut a2 = vec![recv.clone()];
                                a2.extend(argv.iter().cloned());
                                self.builtin_dispatch(0xFFFF_FF4E, &a2)
                            } else {
                                let target = caps[0].clone();
                                let this_arg = caps.get(1).cloned().unwrap_or(Value::Void);
                                let preset: Vec<Value> = caps.iter().skip(2).cloned().collect();
                                self.bound_call(&target, &this_arg, &preset, &argv)
                            };
                            // Batch PAH3: catchable Throws unwind locally.
                            let r = match r_res {
                                Ok(r) => r,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            stack.push(r);
                            continue;
                        }
                        let r = if (0xFFFF_FF62..=0xFFFF_FF68).contains(&cl.func)
                            || cl.func == 0xFFFF_FF70
                            || cl.func == 0xFFFF_FF71
                            || (0xFFFF_FFA0..=0xFFFF_FFA2).contains(&cl.func)
                            || (0xFFFF_FFAA..=0xFFFF_FFAD).contains(&cl.func)
                            || cl.func == 0xFFFF_FFDF
                            || cl.func == 0xFFFF_FE11
                            || cl.func == 0xFFFF_FE13
                            || cl.func == 0xFFFF_FE14
                            || cl.func == 0xFFFF_FFDC
                            || (0xFFFF_FFB1..=0xFFFF_FFB2).contains(&cl.func)
                            || cl.func == 0xFFFF_FFC3
                            || cl.func == 0xFFFF_FFC5
                            || cl.func == 0xFFFF_FF8C
                            || cl.func == 0xFFFF_FF0D
                            || cl.func == 0xFFFF_FF1D
                            || cl.func == 0xFFFF_FF1E
                            || cl.func == 0xFFFF_FF1F
                            || cl.func == 0xFFFF_FF5F
                            || (0xFFFF_FF2A..=0xFFFF_FF2F).contains(&cl.func)
                            || cl.func == 0xFFFF_FF0F
                            || (0xFFFF_FF31..=0xFFFF_FF3F).contains(&cl.func)
                            || (0xFFFF_FE48..=0xFFFF_FE4B).contains(&cl.func)
                            || (0xFFFF_FE4D..=0xFFFF_FE51).contains(&cl.func)
                            || (0xFFFF_FF69..=0xFFFF_FF6F).contains(&cl.func)
                            || (0xFFFF_FF73..=0xFFFF_FF7B).contains(&cl.func)
                            || cl.func == 0xFFFF_FF9E
                            || cl.func == 0xFFFF_FF9F
                            || (0xFFFF_FF7C..=0xFFFF_FF7F).contains(&cl.func)
                            || (0xFFFF_FF8D..=0xFFFF_FF8F).contains(&cl.func)
                            || cl.func == 0xFFFF_FF72
                            || cl.func == 0xFFFF_FF0B
                            || (0xFFFF_FFE7..=0xFFFF_FFEA).contains(&cl.func)
                            || (0xFFFF_FFED..=0xFFFF_FFFC).contains(&cl.func)
                            || matches!(cl.func, 0xFFFF_FF86 | 0xFFFF_FF49..=0xFFFF_FF4C)
                            || (0xFFFF_FFCB..=0xFFFF_FFCD).contains(&cl.func)
                            || cl.func == 0xFFFF_FFC7
                            || cl.func == 0xFFFF_FE21
                            || cl.func == 0xFFFF_FE30
                            || cl.func == 0xFFFF_FE42
                            || (0xFFFF_FE43..=0xFFFF_FE44).contains(&cl.func)
                        {
                            let mut a2 = vec![recv.clone()];
                            a2.extend(argv.iter().cloned());
                            if cl.func == 0xFFFF_FFDF {
                                self.dispatch_sentinel(cl, &a2)
                            } else {
                                self.builtin_dispatch(cl.func, &a2)
                            }
                        } else {
                            self.dispatch_sentinel(cl, &argv)
                        };
                        // Batch NR: sentinel JS-throws unwind.
                        match r {
                            Ok(v) => stack.push(v),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?
                            }
                            Err(e) => return Err(e),
                        }
                        continue;
                    }
                    let tmpl = self
                        .tmpl_by_idx(cl.func)
                        .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
                        .clone();
                    let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                    if tmpl.this_offset == 1 && !locals2.is_empty() {
                        locals2[0] = recv.clone();
                    }
                    let ncopy = argv
                        .len()
                        .min(tmpl.params.len().saturating_sub(tmpl.this_offset));
                    for i in 0..ncopy {
                        locals2[tmpl.this_offset + i] = argv[i].clone();
                    }
                    for (k, c) in cl.captures.borrow().iter().enumerate() {
                        if tmpl.params.len() + k < locals2.len() {
                            locals2[tmpl.params.len() + k] = c.clone();
                        }
                    }
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let r = self.exec_prepared(&tmpl, locals2, &argv, Some(Value::Fn(cl.clone())));
                    self.depth -= 1;
                    match r {
                        Ok(v) => stack.push(v),
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::CallValueThisSpread { counts } => {
                    let argv = expand_spread_counts(self, &mut stack, &counts)?;
                    let fv = stack.pop().ok_or("D0 stack underflow")?;
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    let Value::Fn(cl) = &fv else {
                        // Batch PAH2: catchable TypeError.
                        let msg = format!("{} is not a function", fv.to_display());
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg)]),
                        )?;
                        continue;
                    };
                    if cl.func >= 0xFFFF_FE00 {
                        // Batch HF: bind special-case (see
                        // CallValueThis).
                        if cl.func == 0xFFFF_FF4E {
                            let caps = cl.captures.borrow().clone();
                            let r_res = if caps.is_empty() {
                                let mut a2 = vec![recv.clone()];
                                a2.extend(argv.iter().cloned());
                                self.builtin_dispatch(0xFFFF_FF4E, &a2)
                            } else {
                                let target = caps[0].clone();
                                let this_arg = caps.get(1).cloned().unwrap_or(Value::Void);
                                let preset: Vec<Value> = caps.iter().skip(2).cloned().collect();
                                self.bound_call(&target, &this_arg, &preset, &argv)
                            };
                            // Batch PAH3: catchable Throws unwind locally.
                            let r = match r_res {
                                Ok(r) => r,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            stack.push(r);
                            continue;
                        }
                        let r = if (0xFFFF_FF62..=0xFFFF_FF68).contains(&cl.func)
                            || cl.func == 0xFFFF_FF70
                            || cl.func == 0xFFFF_FF71
                            || (0xFFFF_FFA0..=0xFFFF_FFA2).contains(&cl.func)
                            || (0xFFFF_FFAA..=0xFFFF_FFAD).contains(&cl.func)
                            || cl.func == 0xFFFF_FFDF
                            || cl.func == 0xFFFF_FE11
                            || cl.func == 0xFFFF_FE13
                            || cl.func == 0xFFFF_FE14
                            || cl.func == 0xFFFF_FFDC
                            || (0xFFFF_FFB1..=0xFFFF_FFB2).contains(&cl.func)
                            || cl.func == 0xFFFF_FFC3
                            || cl.func == 0xFFFF_FFC5
                            || cl.func == 0xFFFF_FF8C
                            || cl.func == 0xFFFF_FF0D
                            || cl.func == 0xFFFF_FF1D
                            || cl.func == 0xFFFF_FF1E
                            || cl.func == 0xFFFF_FF1F
                            || cl.func == 0xFFFF_FF5F
                            || (0xFFFF_FF2A..=0xFFFF_FF2F).contains(&cl.func)
                            || cl.func == 0xFFFF_FF0F
                            || (0xFFFF_FF31..=0xFFFF_FF3F).contains(&cl.func)
                            || (0xFFFF_FE48..=0xFFFF_FE4B).contains(&cl.func)
                            || (0xFFFF_FE4D..=0xFFFF_FE51).contains(&cl.func)
                            || (0xFFFF_FF69..=0xFFFF_FF6F).contains(&cl.func)
                            || (0xFFFF_FF73..=0xFFFF_FF7B).contains(&cl.func)
                            || cl.func == 0xFFFF_FF9E
                            || cl.func == 0xFFFF_FF9F
                            || (0xFFFF_FF7C..=0xFFFF_FF7F).contains(&cl.func)
                            || (0xFFFF_FF8D..=0xFFFF_FF8F).contains(&cl.func)
                            || cl.func == 0xFFFF_FF72
                            || cl.func == 0xFFFF_FF0B
                            || (0xFFFF_FFCB..=0xFFFF_FFCD).contains(&cl.func)
                            || cl.func == 0xFFFF_FFC7
                            || cl.func == 0xFFFF_FE21
                            || cl.func == 0xFFFF_FE30
                            || cl.func == 0xFFFF_FE42
                            || (0xFFFF_FE43..=0xFFFF_FE44).contains(&cl.func)
                        {
                            let mut a2 = vec![recv.clone()];
                            a2.extend(argv.iter().cloned());
                            if cl.func == 0xFFFF_FFDF {
                                self.dispatch_sentinel(cl, &a2)
                            } else {
                                self.builtin_dispatch(cl.func, &a2)
                            }
                        } else {
                            self.dispatch_sentinel(cl, &argv)
                        };
                        // Batch NR: sentinel JS-throws unwind.
                        match r {
                            Ok(v) => stack.push(v),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?
                            }
                            Err(e) => return Err(e),
                        }
                        continue;
                    }
                    let tmpl = self
                        .tmpl_by_idx(cl.func)
                        .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
                        .clone();
                    let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                    if tmpl.this_offset == 1 && !locals2.is_empty() {
                        locals2[0] = recv.clone();
                    }
                    let ncopy = argv
                        .len()
                        .min(tmpl.params.len().saturating_sub(tmpl.this_offset));
                    for i in 0..ncopy {
                        locals2[tmpl.this_offset + i] = argv[i].clone();
                    }
                    for (k, c) in cl.captures.borrow().iter().enumerate() {
                        if tmpl.params.len() + k < locals2.len() {
                            locals2[tmpl.params.len() + k] = c.clone();
                        }
                    }
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let r = self.exec_prepared(&tmpl, locals2, &argv, Some(Value::Fn(cl.clone())));
                    self.depth -= 1;
                    match r {
                        Ok(v) => stack.push(v),
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::CallValueSpread { counts } => {
                    let argv = expand_spread_counts(self, &mut stack, &counts)?;
                    let fv = stack.pop().ok_or("D0 stack underflow")?;
                    let Value::Fn(cl) = &fv else {
                        // Batch PAH2: catchable TypeError.
                        let msg = format!("{} is not a function", fv.to_display());
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg)]),
                        )?;
                        continue;
                    };
                    if cl.func >= 0xFFFF_FE00 {
                        // Batch NR: sentinel JS-throws unwind.
                        match self.dispatch_sentinel(cl, &argv) {
                            Ok(r) => stack.push(r),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?
                            }
                            Err(e) => return Err(e),
                        }
                        continue;
                    }
                    let tmpl = self
                        .tmpl_by_idx(cl.func)
                        .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
                        .clone();
                    let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                    for (i, a) in argv
                        .iter()
                        .take(tmpl.params.len().saturating_sub(tmpl.this_offset))
                        .enumerate()
                    {
                        locals2[tmpl.this_offset + i] = a.clone();
                    }
                    for (k, c) in cl.captures.borrow().iter().enumerate() {
                        if tmpl.params.len() + k < locals2.len() {
                            locals2[tmpl.params.len() + k] = c.clone();
                        }
                    }
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let r = self.exec_prepared(&tmpl, locals2, &argv, Some(Value::Fn(cl.clone())));
                    self.depth -= 1;
                    match r {
                        Ok(v) => stack.push(v),
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::CallValue { argc } => {
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let fv = stack.pop().ok_or("D0 stack underflow")?;
                    let Value::Fn(cl) = &fv else {
                        // Batch PAH2: catchable TypeError.
                        let msg = format!("{} is not a function", fv.to_display());
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(0xFFFF_FF91, &[Value::Str(msg)]),
                        )?;
                        continue;
                    };
                    if cl.func >= 0xFFFF_FE00 {
                        // Batch NR: sentinel JS-throws unwind.
                        match self.dispatch_sentinel(cl, &argv) {
                            Ok(r) => stack.push(r),
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?
                            }
                            Err(e) => return Err(e),
                        }
                        continue;
                    }
                    let tmpl = self
                        .tmpl_by_idx(cl.func)
                        .ok_or_else(|| format!("D0 closure func index {} out of range", cl.func))?
                        .clone();
                    let mut locals2: Vec<Value> = vec![Value::Void; tmpl.locals.len()];
                    for (i, a) in argv
                        .iter()
                        .take(tmpl.params.len().saturating_sub(tmpl.this_offset))
                        .enumerate()
                    {
                        locals2[tmpl.this_offset + i] = a.clone();
                    }
                    for (k, c) in cl.captures.borrow().iter().enumerate() {
                        if tmpl.params.len() + k < locals2.len() {
                            locals2[tmpl.params.len() + k] = c.clone();
                        }
                    }
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let r = self.exec_prepared(&tmpl, locals2, &argv, Some(Value::Fn(cl.clone())));
                    self.depth -= 1;
                    match r {
                        Ok(v) => stack.push(v),
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::Call { func, argc } => {
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let callee = self
                        .tmpl_by_idx(func)
                        .ok_or_else(|| format!("D0 call func index {func} out of range"))?;
                    if self.depth > self.depth_limit {
                        return Err("D0 call depth exceeded".into());
                    }
                    self.depth += 1;
                    let callee_val = self.memo_closure(func);
                    let call_res = self.exec_with_this(&callee, &argv, None, Some(callee_val));
                    self.depth -= 1;
                    match call_res {
                        Ok(v) => stack.push(v),
                        Err(DynFlow::Throw(v)) => unwind(&mut handlers, &mut stack, &mut pc, v)?,
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::Return => {
                    return Ok(stack.pop().unwrap_or(Value::Void));
                }
                ByteInst::PrintSpread { counts } => {
                    let vals = expand_spread_counts(self, &mut stack, &counts)?;
                    self.output.push(
                        vals.iter()
                            .map(|v| self.print_display(v))
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
                ByteInst::TdzThrow => {
                    unwind(
                        &mut handlers,
                        &mut stack,
                        &mut pc,
                        self.make_error(
                            0xFFFF_FF94,
                            &[Value::Str(
                                "cannot access before initialization (TDZ)".to_string(),
                            )],
                        ),
                    )?;
                    continue;
                }
                ByteInst::Print { argc } => {
                    let mut vals = Vec::new();
                    for _ in 0..argc {
                        vals.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    vals.reverse();
                    self.output.push(
                        vals.iter()
                            .map(|v| self.print_display(v))
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
                ByteInst::ArrayNew { len } => {
                    let mut elems = Vec::new();
                    for _ in 0..len {
                        elems.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    elems.reverse();
                    stack.push(Value::Arr(Rc::new(RefCell::new(
                        anagama_interp::ArrVal::new(elems),
                    ))));
                }
                ByteInst::ArrayGet => {
                    let idx = stack.pop().ok_or("D0 stack underflow")?;
                    let arr = stack.pop().ok_or("D0 stack underflow")?;
                    // Mapped arguments: an active index reads its
                    // parameter (the authoritative side after a
                    // captured-cell write).
                    if let Some(ma) = &mapped_args
                        && local_arr_id(&arr) == Some(ma.id)
                        && let Some(i) = anagama_interp::array_index_of(&idx)
                        && i < ma.count
                        && ma.active[i]
                        && let Value::Arr(a) = &arr
                        && i < a.borrow().elems.len()
                    {
                        stack.push(local_read(&locals, ma.base + i, &f.cell_locals));
                        continue;
                    }
                    if let Value::Str(s) = &arr {
                        // Batch HH: string keys from for-in
                        // (`b[key]`) parse as indices; "length"
                        // reads the char count; other keys Void.
                        let ch = match &idx {
                            Value::Str(k) if k == "length" => Value::Num(s.chars().count() as f64),
                            // Batch PAB3: computed Str fallbacks mirror
                            // dot access (toString FFC5, hasOwnProperty,
                            // constructor String).
                            Value::Str(k) if k == "toString" => self.sentinel_cached(0xFFFF_FFC5),
                            Value::Str(k) if k == "hasOwnProperty" => {
                                self.sentinel_cached(0xFFFF_FF8C)
                            }
                            Value::Str(k) if k == "constructor" => self.string_ctor(),
                            Value::Str(k) => match k.trim().parse::<f64>() {
                                // Batch NF: canonical index only
                                // (trunc check; "1.5"/"-1" read Void).
                                Ok(n) if n >= 0.0 && n == n.trunc() && n < 4_294_967_295.0 => s
                                    .chars()
                                    .nth(n as usize)
                                    .map(|c| Value::Str(c.to_string()))
                                    .unwrap_or(Value::Void),
                                _ => Value::Void,
                            },
                            Value::Num(n)
                                if *n >= 0.0 && *n == n.trunc() && *n < 4_294_967_295.0 =>
                            {
                                s.chars()
                                    .nth(*n as usize)
                                    .map(|c| Value::Str(c.to_string()))
                                    .unwrap_or(Value::Void)
                            }
                            _ if symbol_key(&idx).is_some() => {
                                if self.is_iterator_symbol(&idx) {
                                    self.sentinel_cached(0xFFFF_FE42)
                                } else {
                                    Value::Void
                                }
                            }
                            _ => Value::Void,
                        };
                        stack.push(ch);
                        continue;
                    }
                    // A3: numeric index on an iterator object peeks
                    // the remaining items (for-of index-loop shim;
                    // recorded divergence: it[i] is undefined in JS).
                    if let Some((start, remaining)) = self.iter_state_pos(&arr) {
                        let v = match &idx {
                            Value::Str(s) if s == "length" => Value::Num(remaining as f64),
                            Value::Num(n)
                                if *n >= 0.0 && *n == n.trunc() && (*n as usize) < remaining =>
                            {
                                Self::obj_key(&arr)
                                    .and_then(|k| self.iter_states.get(&k))
                                    .and_then(|st| st.items.get(start + *n as usize))
                                    .cloned()
                                    .unwrap_or(Value::Void)
                            }
                            _ => Value::Void,
                        };
                        stack.push(v);
                        continue;
                    }
                    // Batch HE: numeric index on Map/Set reads the
                    // i-th entry/value (for-of desugar support;
                    // recorded divergence: m[i] is undefined in JS).
                    if let Some(id) = self.coll_key(&arr, "__anagama_map_id")
                        && let Value::Num(n) = &idx
                    {
                        let i = *n as usize;
                        let v = self
                            .map_states
                            .get(&id)
                            .and_then(|es| es.get(i))
                            .map(|(k, val)| Self::arr_value(vec![k.clone(), val.clone()]))
                            .unwrap_or(Value::Void);
                        stack.push(v);
                        continue;
                    }
                    if let Some(id) = self.coll_key(&arr, "__anagama_set_id")
                        && let Value::Num(n) = &idx
                    {
                        let i = *n as usize;
                        let v = self
                            .set_states
                            .get(&id)
                            .and_then(|st| st.get(i))
                            .cloned()
                            .unwrap_or(Value::Void);
                        stack.push(v);
                        continue;
                    }
                    if let Value::Obj { shape, fields } = &arr {
                        // Computed member access on objects: o[k]
                        // with a string key reads the named field
                        // (missing reads undefined, as FieldGet).
                        // Batch LB: symbol keys synthesize __sym_N.
                        let name_owned: String;
                        let name: &str = match &idx {
                            Value::Str(s) => s.as_str(),
                            // Batch NJ: numeric keys coerce via
                            // JS number-to-string (o[1] reads "1").
                            Value::Num(n) => {
                                name_owned = anagama_interp::js_num_to_string(*n);
                                &name_owned
                            }
                            other => match symbol_key(other) {
                                Some(k) => {
                                    name_owned = k;
                                    &name_owned
                                }
                                None => return Err("D0 object index with non-string key".into()),
                            },
                        };
                        // Batch PAB3: size intercept BEFORE own
                        // lookup (Map/Set proto accessor semantics,
                        // mirrors FieldGet).
                        if name == "size"
                            && let Some(v) = self.coll_size_value(&arr)
                        {
                            stack.push(v);
                            continue;
                        }
                        let names = self.shape_names(shape.get());
                        // Batch NS/PAB3: computed reads fall back to
                        // the prototype chain, then the anchor
                        // synthesis (accessors invoked below).
                        let fv = match names.iter().position(|n| n == name) {
                            Some(i) => fields.borrow().get(i).cloned().unwrap_or(Value::Void),
                            None => {
                                let v = self.proto_lookup(&arr, name, 0);
                                if matches!(v, Value::Void) {
                                    self.obj_anchor_fallback(&arr, name).unwrap_or(v)
                                } else {
                                    v
                                }
                            }
                        };
                        match accessor_parts(&fv) {
                            Some((getter, _)) if matches!(getter, Value::Fn(_)) => {
                                let recv = arr.clone();
                                match self.call_accessor(&getter, &recv, &[]) {
                                    Ok(v) => stack.push(v),
                                    Err(DynFlow::Throw(tv)) => {
                                        unwind(&mut handlers, &mut stack, &mut pc, tv)?
                                    }
                                    Err(e) => return Err(e),
                                }
                            }
                            // Batch PAD (S2): setter-only accessor
                            // reads undefined (no raw pair leak).
                            Some(_) => stack.push(Value::Void),
                            _ => stack.push(fv),
                        }
                        continue;
                    }
                    // Batch GL: string-index read on functions
                    // (copyProps idiom: `from[key]` on a ctor Fn).
                    if let Value::Fn(cl) = &arr {
                        let Value::Str(name) = &idx else {
                            return Err("D0 function index with non-string key".into());
                        };
                        let v = if name == "prototype" {
                            self.ensure_proto(cl)
                        } else {
                            cl.props
                                .borrow()
                                .iter()
                                .rev()
                                .find(|(n, _)| n == name)
                                .map(|(_, v)| v.clone())
                                .unwrap_or(Value::Void)
                        };
                        stack.push(v);
                        continue;
                    }
                    let Value::Arr(a) = &arr else {
                        // Batch PAH2: null/undefined index reads throw.
                        if matches!(arr, Value::Null | Value::Void | Value::Tdz) {
                            let word = if matches!(arr, Value::Null) {
                                "null"
                            } else {
                                "undefined"
                            };
                            let key_disp = match &idx {
                                Value::Str(s) => s.clone(),
                                Value::Num(n) => anagama_interp::js_num_to_string(*n),
                                other => other.to_display(),
                            };
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str(format!(
                                        "Cannot read properties of {word} (reading '{key_disp}')"
                                    ))],
                                ),
                            )?;
                            continue;
                        }
                        return Err("D0 index on non-array".into());
                    };
                    // Batch PAE (G4): computed reads on a symbol
                    // receiver (description/toString/valueOf only).
                    if symbol_desc(&arr).is_some() {
                        let v = match &idx {
                            Value::Str(k) if k == "description" => match a.borrow().elems.first() {
                                Some(Value::Str(s)) => Value::Str(s.clone()),
                                _ => Value::Void,
                            },
                            Value::Str(k) if k == "toString" => Self::sentinel_fn(0xFFFF_FF1D),
                            Value::Str(k) if k == "valueOf" => Self::sentinel_fn(0xFFFF_FF1E),
                            _ => Value::Void,
                        };
                        stack.push(v);
                        continue;
                    }
                    if let Value::Str(name) = &idx {
                        // Batch PAH3: canonical index string keys read
                        // elements on plain arrays too (mirrors the
                        // non-Str arm below; was props-only, so
                        // `a["0"]` read undefined while `a[0]` worked).
                        if let Some(i) = anagama_interp::array_index_of(&idx) {
                            let v = a
                                .borrow()
                                .elems
                                .get(i)
                                .cloned()
                                .map(|v| {
                                    if matches!(v, Value::Hole) {
                                        Value::Void
                                    } else {
                                        v
                                    }
                                })
                                .unwrap_or(Value::Void);
                            stack.push(v);
                            continue;
                        }
                        // Batch NT: canonical string indices read
                        // elements on byte-tagged arrays.
                        if Self::byte_bytes(&arr).is_some()
                            && let Some(i) = anagama_interp::array_index_of(&idx)
                        {
                            let v = a.borrow().elems.get(i).cloned().unwrap_or(Value::Void);
                            stack.push(v);
                            continue;
                        }
                        // Batch PAB3: computed Arr fallbacks mirror
                        // dot access (length MemberLength, hasOwnProperty
                        // sentinel, constructor Array) — own props win.
                        let (prop_v, elems_len) = {
                            let b = a.borrow();
                            (b.prop(name), b.elems.len())
                        };
                        let v = match prop_v {
                            Some(v) => v,
                            None => match name.as_str() {
                                "length" => Value::Num(elems_len as f64),
                                "hasOwnProperty" => self.sentinel_cached(0xFFFF_FF8C),
                                "constructor" => self.builtin_array(),
                                _ => Value::Void,
                            },
                        };
                        stack.push(v);
                        continue;
                    }
                    // Batch PAH24: symbol keys never ToString (that
                    // threw). Own __sym_N wins; @@iterator is the
                    // self-iterable factory; other symbols undefined.
                    if let Some(sk) = symbol_key(&idx) {
                        let own = a.borrow().prop(&sk);
                        let v = match own {
                            Some(v) => v,
                            None if self.is_iterator_symbol(&idx) => {
                                self.sentinel_cached(0xFFFF_FE42)
                            }
                            None => Value::Void,
                        };
                        stack.push(v);
                        continue;
                    }
                    // Batch NT: byte-tagged arrays read
                    // non-canonical numeric keys as undefined.
                    if Self::byte_bytes(&arr).is_some() {
                        let numeric_noncanonical = match &idx {
                            Value::Num(_) => anagama_interp::array_index_of(&idx).is_none(),
                            Value::Str(s) => {
                                s.trim().parse::<f64>().is_ok()
                                    && anagama_interp::array_index_of(&idx).is_none()
                            }
                            _ => false,
                        };
                        if numeric_noncanonical {
                            stack.push(Value::Void);
                            continue;
                        }
                    }
                    // Batch NB: non-index numeric keys read the
                    // named property, not a saturated usize cast.
                    let v = match &idx {
                        // Batch PAF: hole reads normalize to undefined.
                        Value::Num(n) if *n >= 0.0 && *n == n.trunc() && *n < 4_294_967_295.0 => a
                            .borrow()
                            .elems
                            .get(*n as usize)
                            .cloned()
                            .map(|v| {
                                if matches!(v, Value::Hole) {
                                    Value::Void
                                } else {
                                    v
                                }
                            })
                            .unwrap_or(Value::Void),
                        Value::Num(n) => a
                            .borrow()
                            .prop(&num_to_string_radix(*n, 10))
                            .unwrap_or(Value::Void),
                        other => {
                            let key = match self.to_string_vm(other) {
                                Ok(s) => s,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            // Batch PAG: canonical index keys read
                            // elements (not props).
                            match anagama_interp::array_index_of(&Value::Str(key.clone())) {
                                Some(i) => a
                                    .borrow()
                                    .elems
                                    .get(i)
                                    .cloned()
                                    .map(|v| {
                                        if matches!(v, Value::Hole) {
                                            Value::Void
                                        } else {
                                            v
                                        }
                                    })
                                    .unwrap_or(Value::Void),
                                None => a.borrow().prop(&key).unwrap_or(Value::Void),
                            }
                        }
                    };
                    stack.push(v);
                }
                ByteInst::ArraySet => {
                    let val = stack.pop().ok_or("D0 stack underflow")?;
                    let idx = stack.pop().ok_or("D0 stack underflow")?;
                    let arr = stack.pop().ok_or("D0 stack underflow")?;
                    match self.dyn_array_set(&arr, &idx, val) {
                        Ok(()) => {}
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                    sync_args_to_param!(arr, idx);
                }
                ByteInst::ArraySetKeep => {
                    let val = stack.pop().ok_or("D0 stack underflow")?;
                    let old = stack.pop().ok_or("D0 stack underflow")?;
                    let idx = stack.pop().ok_or("D0 stack underflow")?;
                    let arr = stack.pop().ok_or("D0 stack underflow")?;
                    match self.dyn_array_set(&arr, &idx, val) {
                        Ok(()) => {}
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                    sync_args_to_param!(arr, idx);
                    stack.push(old);
                }
                ByteInst::ArrayLen => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let n = match &v {
                        Value::Arr(a) => a.borrow().elems.len() as f64,
                        Value::Str(s) => s.chars().count() as f64,
                        _ => return Err("D0 length on non-array/string".into()),
                    };
                    stack.push(Value::Num(n));
                }
                ByteInst::MemberLength => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    match &v {
                        // Batch PAE (G4): symbol .length is undefined.
                        Value::Arr(a) if symbol_desc(&v).is_some() => {
                            let _ = a;
                            stack.push(Value::Void)
                        }
                        Value::Arr(a) => stack.push(Value::Num(a.borrow().elems.len() as f64)),
                        Value::Str(s) => stack.push(Value::Num(s.chars().count() as f64)),
                        Value::Obj { shape, fields } => {
                            // A3: iterator .length reads the remaining
                            // count (for-of index-loop shim; JS reads
                            // undefined — recorded divergence).
                            if let Some((_, remaining)) = self.iter_state_pos(&v) {
                                stack.push(Value::Num(remaining as f64));
                                continue;
                            }
                            // Batch HE: Map/Set .length reads size
                            // (for-of desugar support; JS reads
                            // undefined — recorded divergence).
                            if let Some(id) = self.coll_key(&v, "__anagama_map_id") {
                                let n = self.map_states.get(&id).map(|e| e.len()).unwrap_or(0);
                                stack.push(Value::Num(n as f64));
                                continue;
                            }
                            if let Some(id) = self.coll_key(&v, "__anagama_set_id") {
                                let n = self.set_states.get(&id).map(|e| e.len()).unwrap_or(0);
                                stack.push(Value::Num(n as f64));
                                continue;
                            }
                            let names = self.shape_names(shape.get());
                            match names.iter().position(|n| n == "length") {
                                Some(i) => stack
                                    .push(fields.borrow().get(i).cloned().unwrap_or(Value::Void)),
                                None => stack.push(Value::Void),
                            }
                        }
                        Value::Fn(_) => {
                            // Batch PAH22: function arity incl. bound
                            // length rule (mirrors FieldGet Fn length).
                            match self.fn_arity(&v) {
                                Some(n) => stack.push(Value::Num(n as f64)),
                                None => stack.push(Value::Void),
                            }
                        }
                        // Batch PAH2: null/undefined .length throws.
                        Value::Null | Value::Void | Value::Tdz => {
                            let word = if matches!(v, Value::Null) {
                                "null"
                            } else {
                                "undefined"
                            };
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str(format!(
                                        "Cannot read properties of {word} (reading 'length')"
                                    ))],
                                ),
                            )?;
                            continue;
                        }
                        _ => return Err("D0 .length on unsupported value".into()),
                    }
                }
                ByteInst::ToString => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAE: String([symbol]) throws (nested);
                    // direct String(symbol) stays "Symbol(desc)".
                    if symbol_nested(&v) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "Cannot convert a Symbol value to a string".into(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    // Batch LE/PAG: String(symbol) -> "Symbol(desc)";
                    // other values via ToPrimitive string hint.
                    let s = match symbol_desc(&v) {
                        Some(desc) => format!("Symbol({desc})"),
                        None => match self.to_string_vm(&v) {
                            Ok(s) => s,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                    };
                    stack.push(Value::Str(s));
                }
                // Batch PAH: template substitution — symbols throw
                // (string wording), everything else via to_string_vm.
                ByteInst::ToStringHint => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    if symbol_contains(&v) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "Cannot convert a Symbol value to a string".to_string(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    match self.to_string_vm(&v) {
                        Ok(s) => stack.push(Value::Str(s)),
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::IntToStr => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let n = as_num(&v)?;
                    stack.push(Value::Str(anagama_interp::js_num_to_string(n.trunc())));
                }
                ByteInst::ToNumber => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch PAE (G3): unary + on symbols throws.
                    if symbol_direct(&v) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "Cannot convert a Symbol value to a number".into(),
                                )],
                            ),
                        )?;
                        continue;
                    } else if symbol_nested(&v) {
                        unwind(
                            &mut handlers,
                            &mut stack,
                            &mut pc,
                            self.make_error(
                                0xFFFF_FF91,
                                &[Value::Str(
                                    "Cannot convert a Symbol value to a string".into(),
                                )],
                            ),
                        )?;
                        continue;
                    }
                    match self.to_number_vm(&v) {
                        Ok(n) => stack.push(Value::Num(n)),
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::CollLen => {
                    let v = stack.pop().ok_or("D0 stack underflow")?;
                    let n = match &v {
                        // Batch PAE (G4): for-in over a symbol
                        // enumerates nothing (CollLen 0).
                        Value::Arr(_) if symbol_desc(&v).is_some() => 0.0,
                        // Batch PAF: for-in bound = present count
                        // (ForInKey maps nth-present -> index below).
                        // D0 sweep-v3: enumerable:false elements are
                        // skipped.
                        Value::Arr(a) => {
                            let id = a.borrow().id as usize;
                            a.borrow()
                                .elems
                                .iter()
                                .enumerate()
                                .filter(|(i, v)| {
                                    !matches!(v, Value::Hole)
                                        && self
                                            .prop_attrs
                                            .get(&(id, i.to_string()))
                                            .map(|x| x.enumerable)
                                            .unwrap_or(true)
                                })
                                .count() as f64
                        }
                        Value::Str(s) => s.chars().count() as f64,
                        // Batch NS: own + inherited enumerable keys.
                        Value::Obj { .. } | Value::ObjRt { .. } | Value::Fn(_) => {
                            self.forin_names(&v).len() as f64
                        }
                        // Batch HH: for-in over primitives/null/
                        // undefined enumerates zero keys (wrapper
                        // objects carry no enumerable own props).
                        Value::Num(_) | Value::Bool(_) | Value::Void | Value::Null => 0.0,
                        _ => return Err("D0 for-in length on non-collection".into()),
                    };
                    stack.push(Value::Num(n));
                }
                ByteInst::ForInKey => {
                    let idxv = stack.pop().ok_or("D0 stack underflow")?;
                    let coll = stack.pop().ok_or("D0 stack underflow")?;
                    let idx = as_num(&idxv)? as i64;
                    let key = match &coll {
                        // Batch PAF: nth PRESENT index for arrays.
                        Value::Arr(a) => {
                            let id = a.borrow().id as usize;
                            let present: Vec<usize> = a
                                .borrow()
                                .elems
                                .iter()
                                .enumerate()
                                .filter(|(i, v)| {
                                    !matches!(v, Value::Hole)
                                        && self
                                            .prop_attrs
                                            .get(&(id, i.to_string()))
                                            .map(|x| x.enumerable)
                                            .unwrap_or(true)
                                })
                                .map(|(i, _)| i)
                                .collect();
                            match present.get(idx as usize) {
                                Some(i) => i.to_string(),
                                None => return Err("D0 for-in key index out of range".into()),
                            }
                        }
                        Value::Str(_) => idx.to_string(),
                        Value::Obj { .. } | Value::ObjRt { .. } | Value::Fn(_) => {
                            // Batch NS: own + inherited enumerable keys.
                            let names = self.forin_names(&coll);
                            match names.get(idx as usize) {
                                Some(n) => n.clone(),
                                None => return Err("D0 for-in key index out of range".into()),
                            }
                        }
                        _ => return Err("D0 for-in over non-collection".into()),
                    };
                    stack.push(Value::Str(key));
                }
                ByteInst::StrCall { method, argc } => {
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch FX: replace(regex, string|callback).
                    if (method == "replace" || method == "replaceAll")
                        && matches!(&recv, Value::Str(_))
                        && argv
                            .first()
                            .map(|a| Self::regex_of(a).is_some())
                            .unwrap_or(false)
                    {
                        let Value::Str(s) = &recv else { unreachable!() };
                        let s = s.clone();
                        let (pattern, flags) = Self::regex_of(&argv[0]).unwrap();
                        // Batch NM: replaceAll requires a
                        // global regex and acts global.
                        if method == "replaceAll" && !flags.contains('g') {
                            // Batch PAH3: catchable TypeError.
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str("String.prototype.replaceAll called with a non-global RegExp argument".to_string())],
                                ),
                            )?;
                            continue;
                        }
                        let global = flags.contains('g') || method == "replaceAll";
                        let repl = argv.get(1).cloned().unwrap_or(Value::Void);
                        // Batch PAH3: JS ToStrings non-callable
                        // primitive replacers (123 -> "123").
                        let repl = match &repl {
                            Value::Num(_) | Value::Bool(_) | Value::Null | Value::Void => {
                                Value::Str(repl.to_display())
                            }
                            other => other.clone(),
                        };
                        let re = Self::compile_js_regex(&pattern, &flags)?;
                        if pattern == r"\B(?=(\d{3})+(?!\d))"
                            && matches!(&repl, Value::Str(comma) if comma == ",")
                        {
                            // Batch GO: thousands separators into
                            // digit runs (bytes.format idiom).
                            let mut out = String::new();
                            let mut run = String::new();
                            let flush = |run: &str, out: &mut String| {
                                let chars: Vec<char> = run.chars().collect();
                                for (i, c) in chars.iter().enumerate() {
                                    if i > 0 && (chars.len() - i).is_multiple_of(3) {
                                        out.push(',');
                                    }
                                    out.push(*c);
                                }
                            };
                            for c in s.chars() {
                                if c.is_ascii_digit() {
                                    run.push(c);
                                } else {
                                    flush(&run, &mut out);
                                    run.clear();
                                    out.push(c);
                                }
                            }
                            flush(&run, &mut out);
                            stack.push(Value::Str(out));
                            continue;
                        }
                        // Sticky anchors at lastIndex (read only when
                        // not global); global resets it, then the loop
                        // leaves lastIndex at 0 after the final miss.
                        let sticky = flags.contains('y');
                        let start_at = if sticky && !global {
                            match &argv[0] {
                                Value::Arr(a) => match a.borrow().prop("lastIndex") {
                                    Some(Value::Num(n)) => n.max(0.0) as usize,
                                    _ => 0,
                                },
                                _ => 0,
                            }
                        } else {
                            0
                        };
                        let (caps_list, next_index) =
                            Self::regex_collect_caps(&re, &s, &flags, start_at);
                        if let Value::Arr(a) = &argv[0] {
                            if global {
                                a.borrow_mut().set_prop("lastIndex", Value::Num(0.0));
                            } else if sticky {
                                a.borrow_mut()
                                    .set_prop("lastIndex", Value::Num(next_index as f64));
                            }
                        }
                        let result = if matches!(repl, Value::Fn(_)) {
                            let mut out = String::new();
                            let mut last = 0usize;
                            for caps in &caps_list {
                                let m = caps.get(0).unwrap();
                                out.push_str(&s[last..m.start()]);
                                let mut cargs: Vec<Value> = Vec::new();
                                for i in 0..caps.len() {
                                    match caps.get(i) {
                                        Some(g) => cargs.push(Value::Str(g.as_str().to_string())),
                                        None => cargs.push(Value::Void),
                                    }
                                }
                                cargs.push(Value::Num(m.start() as f64));
                                cargs.push(Value::Str(s.clone()));
                                let rv = self.call_fn_value(&repl, &cargs)?;
                                out.push_str(&rv.to_display());
                                last = m.end();
                            }
                            out.push_str(&s[last..]);
                            out
                        } else if let Value::Str(tmpl) = &repl {
                            // Batch NP: per-match JS $-expansion
                            // ($$, $&, $n, $`, $', $<name>) instead
                            // of the regex-crate template.
                            let mut out = String::new();
                            let mut last = 0usize;
                            for caps in &caps_list {
                                let m = caps.get(0).unwrap();
                                out.push_str(&s[last..m.start()]);
                                out.push_str(&expand_regex_repl(
                                    tmpl,
                                    caps,
                                    &s,
                                    m.start(),
                                    m.end(),
                                )?);
                                last = m.end();
                            }
                            out.push_str(&s[last..]);
                            out
                        } else {
                            // Batch PAH3: catchable TypeError.
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str(
                                        "replace replacement must be string or function"
                                            .to_string(),
                                    )],
                                ),
                            )?;
                            continue;
                        };
                        stack.push(Value::Str(result));
                        continue;
                    }
                    // Batch GI: Buffer.prototype.slice via StrCall list.
                    if method == "slice" && Self::is_uint8(&recv) {
                        // Batch NT: Uint8Array.prototype.slice copy.
                        let mut a2 = vec![recv.clone()];
                        a2.extend(argv.iter().cloned());
                        let r = match self.builtin_dispatch(0xFFFF_FFAC, &a2) {
                            Ok(r) => r,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(r);
                        continue;
                    }
                    if method == "slice" && Self::buffer_bytes(&recv).is_some() {
                        let mut a2 = vec![recv.clone()];
                        a2.extend(argv.iter().cloned());
                        let r = match self.builtin_dispatch(0xFFFF_FFA1, &a2) {
                            Ok(r) => r,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(r);
                        continue;
                    }
                    match &recv {
                        Value::Str(s) => {
                            stack.push(str_method_value(s, &method, &argv)?);
                        }
                        Value::Arr(a)
                            if method == "includes"
                                || method == "indexOf"
                                || method == "lastIndexOf"
                                || method == "slice"
                                || method == "at" =>
                        {
                            stack.push(arr_method_value(a, &method, &argv)?);
                        }
                        Value::Obj { shape, fields } => {
                            invoke_obj_method!(
                                self, stack, method, argv, recv, shape, fields, handlers, pc
                            );
                        }
                        _ => {
                            return Err(
                                format!("D0 string method {method} on non-string value").into()
                            );
                        }
                    }
                }
                ByteInst::StrCallSpread { method, counts } => {
                    let argv = expand_spread_counts(self, &mut stack, &counts)?;
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch FX: replace(regex, string|callback).
                    if (method == "replace" || method == "replaceAll")
                        && matches!(&recv, Value::Str(_))
                        && argv
                            .first()
                            .map(|a| Self::regex_of(a).is_some())
                            .unwrap_or(false)
                    {
                        let Value::Str(s) = &recv else { unreachable!() };
                        let s = s.clone();
                        let (pattern, flags) = Self::regex_of(&argv[0]).unwrap();
                        // Batch NM: replaceAll requires a
                        // global regex and acts global.
                        if method == "replaceAll" && !flags.contains('g') {
                            // Batch PAH3: catchable TypeError.
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str("String.prototype.replaceAll called with a non-global RegExp argument".to_string())],
                                ),
                            )?;
                            continue;
                        }
                        let global = flags.contains('g') || method == "replaceAll";
                        let repl = argv.get(1).cloned().unwrap_or(Value::Void);
                        // Batch PAH3: JS ToStrings non-callable
                        // primitive replacers (123 -> "123").
                        let repl = match &repl {
                            Value::Num(_) | Value::Bool(_) | Value::Null | Value::Void => {
                                Value::Str(repl.to_display())
                            }
                            other => other.clone(),
                        };
                        let re = Self::compile_js_regex(&pattern, &flags)?;
                        if pattern == r"\B(?=(\d{3})+(?!\d))"
                            && matches!(&repl, Value::Str(comma) if comma == ",")
                        {
                            // Batch GO: thousands separators into
                            // digit runs (bytes.format idiom).
                            let mut out = String::new();
                            let mut run = String::new();
                            let flush = |run: &str, out: &mut String| {
                                let chars: Vec<char> = run.chars().collect();
                                for (i, c) in chars.iter().enumerate() {
                                    if i > 0 && (chars.len() - i).is_multiple_of(3) {
                                        out.push(',');
                                    }
                                    out.push(*c);
                                }
                            };
                            for c in s.chars() {
                                if c.is_ascii_digit() {
                                    run.push(c);
                                } else {
                                    flush(&run, &mut out);
                                    run.clear();
                                    out.push(c);
                                }
                            }
                            flush(&run, &mut out);
                            stack.push(Value::Str(out));
                            continue;
                        }
                        // Sticky anchors at lastIndex (read only when
                        // not global); global resets it, then the loop
                        // leaves lastIndex at 0 after the final miss.
                        let sticky = flags.contains('y');
                        let start_at = if sticky && !global {
                            match &argv[0] {
                                Value::Arr(a) => match a.borrow().prop("lastIndex") {
                                    Some(Value::Num(n)) => n.max(0.0) as usize,
                                    _ => 0,
                                },
                                _ => 0,
                            }
                        } else {
                            0
                        };
                        let (caps_list, next_index) =
                            Self::regex_collect_caps(&re, &s, &flags, start_at);
                        if let Value::Arr(a) = &argv[0] {
                            if global {
                                a.borrow_mut().set_prop("lastIndex", Value::Num(0.0));
                            } else if sticky {
                                a.borrow_mut()
                                    .set_prop("lastIndex", Value::Num(next_index as f64));
                            }
                        }
                        let result = if matches!(repl, Value::Fn(_)) {
                            let mut out = String::new();
                            let mut last = 0usize;
                            for caps in &caps_list {
                                let m = caps.get(0).unwrap();
                                out.push_str(&s[last..m.start()]);
                                let mut cargs: Vec<Value> = Vec::new();
                                for i in 0..caps.len() {
                                    match caps.get(i) {
                                        Some(g) => cargs.push(Value::Str(g.as_str().to_string())),
                                        None => cargs.push(Value::Void),
                                    }
                                }
                                cargs.push(Value::Num(m.start() as f64));
                                cargs.push(Value::Str(s.clone()));
                                let rv = self.call_fn_value(&repl, &cargs)?;
                                out.push_str(&rv.to_display());
                                last = m.end();
                            }
                            out.push_str(&s[last..]);
                            out
                        } else if let Value::Str(tmpl) = &repl {
                            // Batch NP: per-match JS $-expansion
                            // ($$, $&, $n, $`, $', $<name>) instead
                            // of the regex-crate template.
                            let mut out = String::new();
                            let mut last = 0usize;
                            for caps in &caps_list {
                                let m = caps.get(0).unwrap();
                                out.push_str(&s[last..m.start()]);
                                out.push_str(&expand_regex_repl(
                                    tmpl,
                                    caps,
                                    &s,
                                    m.start(),
                                    m.end(),
                                )?);
                                last = m.end();
                            }
                            out.push_str(&s[last..]);
                            out
                        } else {
                            // Batch PAH3: catchable TypeError.
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str(
                                        "replace replacement must be string or function"
                                            .to_string(),
                                    )],
                                ),
                            )?;
                            continue;
                        };
                        stack.push(Value::Str(result));
                        continue;
                    }
                    // Batch GI: Buffer.prototype.slice via StrCall list.
                    if method == "slice" && Self::is_uint8(&recv) {
                        // Batch NT: Uint8Array.prototype.slice copy.
                        let mut a2 = vec![recv.clone()];
                        a2.extend(argv.iter().cloned());
                        let r = match self.builtin_dispatch(0xFFFF_FFAC, &a2) {
                            Ok(r) => r,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(r);
                        continue;
                    }
                    if method == "slice" && Self::buffer_bytes(&recv).is_some() {
                        let mut a2 = vec![recv.clone()];
                        a2.extend(argv.iter().cloned());
                        let r = match self.builtin_dispatch(0xFFFF_FFA1, &a2) {
                            Ok(r) => r,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(r);
                        continue;
                    }
                    match &recv {
                        Value::Str(s) => {
                            stack.push(str_method_value(s, &method, &argv)?);
                        }
                        Value::Arr(a)
                            if method == "includes"
                                || method == "indexOf"
                                || method == "lastIndexOf"
                                || method == "slice"
                                || method == "at" =>
                        {
                            stack.push(arr_method_value(a, &method, &argv)?);
                        }
                        Value::Obj { shape, fields } => {
                            invoke_obj_method!(
                                self, stack, method, argv, recv, shape, fields, handlers, pc
                            );
                        }
                        _ => {
                            return Err(
                                format!("D0 string method {method} on non-string value").into()
                            );
                        }
                    }
                }
                ByteInst::ArrCall { method, argc } => {
                    // Batch GV: Array.filter(callback).
                    if method == "filter" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err("D0 filter on non-array".into());
                        };
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        // Batch HOF: capture the length once; read each
                        // index live (holes/deleted indices are skipped)
                        // and keep the pre-callback element value.
                        let len = a.borrow().elems.len();
                        let mut kept: Vec<Value> = Vec::new();
                        for i in 0..len {
                            let Some(el) = Self::arr_index_live(a, i) else {
                                continue;
                            };
                            let r = self.call_fn_value_this(
                                &cb,
                                &argv0.get(1).cloned().unwrap_or(Value::Void),
                                &[el.clone(), Value::Num(i as f64), recv.clone()],
                            )?;
                            if truthy(&r) {
                                kept.push(el);
                            }
                        }
                        stack.push(Value::Arr(Rc::new(RefCell::new(
                            anagama_interp::ArrVal::new(kept),
                        ))));
                        continue;
                    }
                    // Batch GB: Array.forEach(callback).
                    if method == "forEach" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        // Batch HE: Map/Set forEach arrive via the
                        // ArrCall method-name list; delegate.
                        if self.coll_key(&recv, "__anagama_map_id").is_some() {
                            let r = match self.builtin_dispatch(
                                0xFFFF_FFF5,
                                &[
                                    recv.clone(),
                                    cb.clone(),
                                    argv0.get(1).cloned().unwrap_or(Value::Void),
                                ],
                            ) {
                                Ok(r) => r,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            stack.push(r);
                            continue;
                        }
                        if self.coll_key(&recv, "__anagama_set_id").is_some() {
                            let r = match self.builtin_dispatch(
                                0xFFFF_FFFC,
                                &[
                                    recv.clone(),
                                    cb.clone(),
                                    argv0.get(1).cloned().unwrap_or(Value::Void),
                                ],
                            ) {
                                Ok(r) => r,
                                Err(DynFlow::Throw(tv)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                    continue;
                                }
                                Err(e) => return Err(e),
                            };
                            stack.push(r);
                            continue;
                        }
                        let Value::Arr(a) = &recv else {
                            return Err("D0 forEach on non-array".into());
                        };
                        // Batch HOF: capture the length once; read each
                        // index live (holes/deleted indices are skipped).
                        let len = a.borrow().elems.len();
                        for i in 0..len {
                            let Some(el) = Self::arr_index_live(a, i) else {
                                continue;
                            };
                            self.call_fn_value_this(
                                &cb,
                                &argv0.get(1).cloned().unwrap_or(Value::Void),
                                &[el, Value::Num(i as f64), recv.clone()],
                            )?;
                        }
                        stack.push(Value::Void);
                        continue;
                    }
                    // Batch GB: Array.sort([comparator]) — default
                    // is string conversion compare (JS default).
                    if method == "toReversed" || method == "toSpliced" {
                        // Batch NJ: immutable variants operate
                        // on a clone (splice mutates the clone).
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err("D0 toReversed/toSpliced on non-array".into());
                        };
                        // Batch PAF2: immutable variants materialize
                        // holes to present undefined (dense result).
                        let mut elems: Vec<Value> = a
                            .borrow()
                            .elems
                            .iter()
                            .map(|v| {
                                if matches!(v, Value::Hole) {
                                    Value::Void
                                } else {
                                    v.clone()
                                }
                            })
                            .collect();
                        if method == "toReversed" {
                            elems.reverse();
                        } else {
                            let rc =
                                Rc::new(RefCell::new(anagama_interp::ArrVal::new(elems.clone())));
                            let _ = arr_method_value(&rc, "splice", &argv0)?;
                            elems = rc.borrow().elems.clone();
                        }
                        stack.push(Self::arr_value(elems));
                        continue;
                    }
                    if method == "toSorted" {
                        // Batch NJ: sort a clone (default string
                        // compare or comparator insertion sort).
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err("D0 toSorted on non-array".into());
                        };
                        // Batch PAF2: partition defined values;
                        // toSorted writes dense (holes -> undefined).
                        let orig = a.borrow().elems.clone();
                        let trailing = orig
                            .iter()
                            .filter(|v| matches!(v, Value::Void | Value::Hole))
                            .count();
                        let mut elems: Vec<Value> = orig
                            .into_iter()
                            .filter(|v| !matches!(v, Value::Void | Value::Hole))
                            .collect();
                        match argv0.first() {
                            Some(Value::Fn(_)) | Some(Value::Cell(_)) => {
                                let cmp_fn = argv0[0].clone();
                                for i in 1..elems.len() {
                                    let mut j = i;
                                    while j > 0 {
                                        let r = self.call_fn_value(
                                            &cmp_fn,
                                            &[elems[j].clone(), elems[j - 1].clone()],
                                        )?;
                                        if self.to_number_vm(&r)? < 0.0 {
                                            elems.swap(j - 1, j);
                                            j -= 1;
                                        } else {
                                            break;
                                        }
                                    }
                                }
                            }
                            _ => {
                                elems.sort_by_cached_key(|x| x.to_display());
                            }
                        }
                        elems.extend(std::iter::repeat_n(Value::Void, trailing));
                        stack.push(Self::arr_value(elems));
                        continue;
                    }
                    if method == "sort" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err("D0 sort on non-array".into());
                        };
                        // Batch PAF2: partition defined/undefined/
                        // holes; comparator and default key see
                        // defined values only.
                        let orig = a.borrow().elems.clone();
                        let undef_n = orig.iter().filter(|v| matches!(v, Value::Void)).count();
                        let hole_n = orig.iter().filter(|v| matches!(v, Value::Hole)).count();
                        let mut elems: Vec<Value> = orig
                            .into_iter()
                            .filter(|v| !matches!(v, Value::Void | Value::Hole))
                            .collect();
                        match argv0.first() {
                            Some(Value::Fn(_)) | Some(Value::Cell(_)) => {
                                let cmp_fn = argv0[0].clone();
                                // Insertion sort (small arrays; stable).
                                for i in 1..elems.len() {
                                    let mut j = i;
                                    while j > 0 {
                                        let r = self.call_fn_value(
                                            &cmp_fn,
                                            &[elems[j].clone(), elems[j - 1].clone()],
                                        )?;
                                        let ord = self.to_number_vm(&r)?;
                                        if ord < 0.0 {
                                            elems.swap(j - 1, j);
                                            j -= 1;
                                        } else {
                                            break;
                                        }
                                    }
                                }
                            }
                            _ => {
                                elems.sort_by_cached_key(|x| x.to_display());
                            }
                        }
                        elems.extend(std::iter::repeat_n(Value::Void, undef_n));
                        elems.extend(std::iter::repeat_n(Value::Hole, hole_n));
                        // Batch HOF: write back per index over the range
                        // captured at entry; a length change during the
                        // comparator (push/splice/length=) leaves the tail
                        // untouched instead of being discarded.
                        {
                            let mut cur = a.borrow_mut();
                            for (i, v) in elems.into_iter().enumerate() {
                                if i < cur.elems.len() {
                                    cur.elems[i] = v;
                                } else {
                                    cur.elems.push(v);
                                }
                            }
                        }
                        stack.push(recv);
                        continue;
                    }
                    // Batch IH: Array.flatMap = map + flat(1)
                    // (non-array results kept as single elements).
                    if method == "flatMap" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err("D0 flatMap on non-array".into());
                        };
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        // Batch HOF: capture the length once; read each
                        // index live (hole sources are skipped).
                        let len = a.borrow().elems.len();
                        let mut out: Vec<Value> = Vec::new();
                        for i in 0..len {
                            let Some(el) = Self::arr_index_live(a, i) else {
                                continue;
                            };
                            let r = self.call_fn_value_this(
                                &cb,
                                &argv0.get(1).cloned().unwrap_or(Value::Void),
                                &[el, Value::Num(i as f64), recv.clone()],
                            )?;
                            match &r {
                                Value::Arr(inner) => out.extend(
                                    inner
                                        .borrow()
                                        .elems
                                        .iter()
                                        .filter(|v| !matches!(v, Value::Hole))
                                        .cloned(),
                                ),
                                other => out.push(other.clone()),
                            }
                        }
                        stack.push(Value::Arr(Rc::new(RefCell::new(
                            anagama_interp::ArrVal::new(out),
                        ))));
                        continue;
                    }
                    // Batch IT: Array.reduce/reduceRight.
                    if method == "reduce" || method == "reduceRight" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err(format!("D0 {method} on non-array").into());
                        };
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        let backwards = method == "reduceRight";
                        // Batch HOF: capture the length once; read each
                        // index live. Absent indices are skipped with
                        // `continue` (never `break`); indices appended
                        // past the captured length are never visited.
                        let len = a.borrow().elems.len();
                        let mut order: Box<dyn Iterator<Item = usize>> = if backwards {
                            Box::new((0..len).rev())
                        } else {
                            Box::new(0..len)
                        };
                        let mut acc = match argv0.get(1) {
                            Some(init) => init.clone(),
                            None => {
                                // Seed is the first present index in
                                // direction (present undefined counts),
                                // scanned live.
                                let mut seed = None;
                                for i in order.by_ref() {
                                    if let Some(v) = Self::arr_index_live(a, i) {
                                        seed = Some(v);
                                        break;
                                    }
                                }
                                match seed {
                                    Some(v) => v,
                                    None => {
                                        // Batch PAH3: catchable TypeError.
                                        unwind(
                                            &mut handlers,
                                            &mut stack,
                                            &mut pc,
                                            self.make_error(
                                                0xFFFF_FF91,
                                                &[Value::Str(
                                                    "Reduce of empty array with no initial value"
                                                        .to_string(),
                                                )],
                                            ),
                                        )?;
                                        continue;
                                    }
                                }
                            }
                        };
                        for i in order {
                            let Some(v) = Self::arr_index_live(a, i) else {
                                continue;
                            };
                            acc = self.call_fn_value(
                                &cb,
                                &[acc, v, Value::Num(i as f64), recv.clone()],
                            )?;
                        }
                        stack.push(acc);
                        continue;
                    }
                    // Batch IQ: Array.some/every (short-circuit).
                    if method == "some" || method == "every" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err(format!("D0 {method} on non-array").into());
                        };
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        // Batch HOF: capture the length once; read each
                        // index live (holes/deleted indices are skipped).
                        let len = a.borrow().elems.len();
                        let is_some = method == "some";
                        let mut result = !is_some;
                        for i in 0..len {
                            let Some(el) = Self::arr_index_live(a, i) else {
                                continue;
                            };
                            let r = self.call_fn_value_this(
                                &cb,
                                &argv0.get(1).cloned().unwrap_or(Value::Void),
                                &[el, Value::Num(i as f64), recv.clone()],
                            )?;
                            if truthy(&r) == is_some {
                                result = truthy(&r);
                                break;
                            }
                        }
                        stack.push(Value::Bool(result));
                        continue;
                    }
                    // Batch IK/IN: Array.find/findIndex and
                    // findLast/findLastIndex (direction by name).
                    if matches!(
                        method.as_str(),
                        "find" | "findIndex" | "findLast" | "findLastIndex"
                    ) {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err(format!("D0 {method} on non-array").into());
                        };
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        // Batch HOF: capture the length once; read each
                        // index live. Unlike the other HOFs, find visits
                        // absent indices as undefined and returns the
                        // pre-callback value.
                        let len = a.borrow().elems.len();
                        let backwards = method.ends_with("Last") || method.ends_with("LastIndex");
                        let order: Box<dyn Iterator<Item = usize>> = if backwards {
                            Box::new((0..len).rev())
                        } else {
                            Box::new(0..len)
                        };
                        let mut found: Option<(usize, Value)> = None;
                        for i in order {
                            let el = Self::arr_index_live(a, i).unwrap_or(Value::Void);
                            let r = self.call_fn_value_this(
                                &cb,
                                &argv0.get(1).cloned().unwrap_or(Value::Void),
                                &[el.clone(), Value::Num(i as f64), recv.clone()],
                            )?;
                            if truthy(&r) {
                                found = Some((i, el));
                                break;
                            }
                        }
                        let out = if method.ends_with("Index") {
                            found
                                .map(|(i, _)| Value::Num(i as f64))
                                .unwrap_or(Value::Num(-1.0))
                        } else {
                            found.map(|(_, el)| el).unwrap_or(Value::Void)
                        };
                        stack.push(out);
                        continue;
                    }
                    // Batch FX: Array.map(callback) via call_fn_value.
                    if method == "map" {
                        let mut argv0 = Vec::new();
                        for _ in 0..argc {
                            argv0.push(stack.pop().ok_or("D0 stack underflow")?);
                        }
                        argv0.reverse();
                        let recv = stack.pop().ok_or("D0 stack underflow")?;
                        let Value::Arr(a) = &recv else {
                            return Err("D0 map on non-array".into());
                        };
                        let cb = argv0.first().cloned().unwrap_or(Value::Void);
                        // Batch HOF: capture the length once; read each
                        // index live. Holes/deleted indices stay holes in
                        // the pre-sized result; only visited indices
                        // assign.
                        let len = a.borrow().elems.len();
                        let mut mapped: Vec<Value> = vec![Value::Hole; len];
                        #[allow(clippy::needless_range_loop)] // index is the cb arg + live read
                        for i in 0..len {
                            let Some(el) = Self::arr_index_live(a, i) else {
                                continue;
                            };
                            let r = self.call_fn_value_this(
                                &cb,
                                &argv0.get(1).cloned().unwrap_or(Value::Void),
                                &[el, Value::Num(i as f64), recv.clone()],
                            )?;
                            mapped[i] = r;
                        }
                        stack.push(Value::Arr(Rc::new(RefCell::new(
                            anagama_interp::ArrVal::new(mapped),
                        ))));
                        continue;
                    }
                    let mut argv = Vec::new();
                    for _ in 0..argc {
                        argv.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    argv.reverse();
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch GI: Buffer.concat([...]) arrives via
                    // the ArrCall list (method-name collision).
                    if method == "concat"
                        && matches!(&recv, Value::Fn(cl) if cl.func == 0xFFFF_FFAF)
                    {
                        let r = match self.builtin_dispatch(0xFFFF_FF9A, &argv) {
                            Ok(r) => r,
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        stack.push(r);
                        continue;
                    }
                    match &recv {
                        Value::Arr(a) => {
                            stack.push(arr_method_value(a, &method, &argv)?);
                        }
                        Value::Str(s) if method == "includes" => {
                            stack.push(str_method_value(s, &method, &argv)?);
                        }
                        Value::Str(s) if method == "indexOf" => {
                            if !(1..=2).contains(&argv.len()) {
                                return Err("D0 string indexOf bad arity".into());
                            }
                            let Value::Str(needle) = &argv[0] else {
                                return Err("D0 string indexOf arg must be string".into());
                            };
                            let from_char = if argv.len() > 1 {
                                to_number_js(&argv[1]).max(0.0) as usize
                            } else {
                                0
                            };
                            let byte_from = s
                                .char_indices()
                                .nth(from_char)
                                .map(|(b, _)| b)
                                .unwrap_or(s.len());
                            let n = match s[byte_from..].find(needle.as_str()) {
                                Some(byte) => s[..byte_from + byte].chars().count() as f64,
                                None => -1.0,
                            };
                            stack.push(Value::Num(n));
                        }
                        Value::Obj { shape, fields } => {
                            invoke_obj_method!(
                                self, stack, method, argv, recv, shape, fields, handlers, pc
                            );
                        }
                        _ => {
                            return Err(
                                format!("D0 array method {method} on non-array value").into()
                            );
                        }
                    }
                }
                ByteInst::ArrCallSpread { method, counts } => {
                    let argv = expand_spread_counts(self, &mut stack, &counts)?;
                    let recv = stack.pop().ok_or("D0 stack underflow")?;
                    match &recv {
                        Value::Arr(a) => {
                            stack.push(arr_method_value(a, &method, &argv)?);
                        }
                        Value::Str(s) if method == "indexOf" => {
                            if !(1..=2).contains(&argv.len()) {
                                return Err("D0 string indexOf bad arity".into());
                            }
                            let Value::Str(needle) = &argv[0] else {
                                return Err("D0 string indexOf arg must be string".into());
                            };
                            let from_char = if argv.len() > 1 {
                                to_number_js(&argv[1]).max(0.0) as usize
                            } else {
                                0
                            };
                            let byte_from = s
                                .char_indices()
                                .nth(from_char)
                                .map(|(b, _)| b)
                                .unwrap_or(s.len());
                            let n = match s[byte_from..].find(needle.as_str()) {
                                Some(byte) => s[..byte_from + byte].chars().count() as f64,
                                None => -1.0,
                            };
                            stack.push(Value::Num(n));
                        }
                        Value::Obj { shape, fields } => {
                            invoke_obj_method!(
                                self, stack, method, argv, recv, shape, fields, handlers, pc
                            );
                        }
                        _ => {
                            return Err(
                                format!("D0 array method {method} on non-array value").into()
                            );
                        }
                    }
                }
                ByteInst::ObjectNew { shape } => {
                    // Runtime shape table (Batch FU): required
                    // modules append their shapes with remapped
                    // indices; host module shapes are the prefix.
                    let n = self
                        .shapes
                        .borrow()
                        .get(shape as usize)
                        .map(|s| s.len())
                        .ok_or("D0 bad shape")?;
                    let mut vals = Vec::new();
                    for _ in 0..n {
                        vals.push(stack.pop().ok_or("D0 stack underflow")?);
                    }
                    vals.reverse();
                    stack.push(Value::Obj {
                        shape: Rc::new(Cell::new(shape)),
                        fields: Rc::new(RefCell::new(vals)),
                    });
                }
                ByteInst::FieldGet(name) => {
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    if matches!(obj, Value::Arr(_) | Value::Str(_)) {
                        // JS: missing property on array/string reads
                        // arguments.callee: strict code carries the
                        // poison-accessor marker (Bool) and throws;
                        // sloppy code carries the function itself.
                        // arguments.caller has no own property in
                        // modern engines, so it falls through to
                        // undefined.
                        if name == "callee"
                            && let Value::Arr(a) = &obj
                            && let Some(marker) = a.borrow().prop("callee")
                        {
                            if matches!(marker, Value::Bool(true)) {
                                // Batch PAH3: catchable TypeError.
                                unwind(
                                    &mut handlers,
                                    &mut stack,
                                    &mut pc,
                                    self.make_error(
                                        0xFFFF_FF91,
                                        &[Value::Str(format!(
                                            "'{name}' is a poisoned accessor (strict)"
                                        ))],
                                    ),
                                )?;
                                continue;
                            }
                            stack.push(marker);
                            continue;
                        }
                        if name == "toString" && matches!(obj, Value::Str(_)) {
                            let v = self.sentinel_cached(0xFFFF_FFC5);
                            stack.push(v);
                            continue;
                        }
                        // Batch HH: hasOwnProperty sentinel on
                        // Str/Arr receivers (own Arr props win via
                        // the prop check below for splice etc.).
                        if name == "hasOwnProperty" && matches!(obj, Value::Str(_) | Value::Arr(_))
                        {
                            let v = self.sentinel_cached(0xFFFF_FF8C);
                            stack.push(v);
                            continue;
                        }
                        // Batch NT: byteLength/byteOffset/buffer
                        // accessors on byte-tagged arrays.
                        if Self::byte_bytes(&obj).is_some() {
                            match name.as_str() {
                                "byteLength" => {
                                    let n = match &obj {
                                        Value::Arr(a) => a.borrow().elems.len(),
                                        _ => 0,
                                    };
                                    stack.push(Value::Num(n as f64));
                                    continue;
                                }
                                "byteOffset" => {
                                    let v = match &obj {
                                        Value::Arr(a) => a
                                            .borrow()
                                            .prop("__anagama_u8_byteOffset")
                                            .unwrap_or(Value::Num(0.0)),
                                        _ => Value::Num(0.0),
                                    };
                                    stack.push(v);
                                    continue;
                                }
                                "buffer" => {
                                    let existing = match &obj {
                                        Value::Arr(a) => a.borrow().prop("__anagama_u8_buffer"),
                                        _ => None,
                                    };
                                    let v = match existing {
                                        Some(v) => v,
                                        None => {
                                            let len = match &obj {
                                                Value::Arr(a) => a.borrow().elems.len(),
                                                _ => 0,
                                            };
                                            let mut av =
                                                anagama_interp::ArrVal::new(vec![Value::Void; len]);
                                            av.set_prop("__anagama_arraybuffer", Value::Bool(true));
                                            av.set_prop("byteLength", Value::Num(len as f64));
                                            let holder = Value::Arr(Rc::new(RefCell::new(av)));
                                            let ab_ctor = self.arraybuffer_ctor();
                                            if let Value::Fn(ab_cl) = &ab_ctor {
                                                let proto = self.ensure_proto(ab_cl);
                                                if let Some(k) = Self::obj_key(&holder) {
                                                    self.proto_links.insert(k, proto);
                                                }
                                            }
                                            if let Value::Arr(a) = &obj {
                                                a.borrow_mut().set_prop(
                                                    "__anagama_u8_buffer",
                                                    holder.clone(),
                                                );
                                            }
                                            holder
                                        }
                                    };
                                    stack.push(v);
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        // Batch D0-missing: Buffer.prototype.write
                        // read off a Buffer instance.
                        if name == "write" && Self::buffer_bytes(&obj).is_some() {
                            stack.push(Self::sentinel_fn(0xFFFF_FE4B));
                            continue;
                        }
                        // Batch LE: Symbol.prototype surface
                        // (description/toString/valueOf on tagged
                        // symbol values).
                        if symbol_key(&obj).is_some() {
                            match name.as_str() {
                                "description" => {
                                    let d = match &obj {
                                        Value::Arr(a) => match a.borrow().elems.first() {
                                            Some(Value::Str(s)) => Value::Str(s.clone()),
                                            _ => Value::Void,
                                        },
                                        _ => Value::Void,
                                    };
                                    stack.push(d);
                                    continue;
                                }
                                "toString" => {
                                    stack.push(Self::sentinel_fn(0xFFFF_FF1D));
                                    continue;
                                }
                                "valueOf" => {
                                    stack.push(Self::sentinel_fn(0xFFFF_FF1E));
                                    continue;
                                }
                                // Batch PAE (G5): s.constructor === Symbol.
                                "constructor" => {
                                    let v = self.symbol_ctor();
                                    stack.push(v);
                                    continue;
                                }
                                _ => {}
                            }
                        }
                        // Batch PAE (G5): other fields on a symbol
                        // receiver read undefined (no splice sentinels,
                        // no Array constructor fallback, no prop leak).
                        if symbol_desc(&obj).is_some() {
                            stack.push(Value::Void);
                            continue;
                        }
                        // Batch HF: splice/slice/shift/unshift/
                        // reverse sentinels (own props win).
                        if let Value::Arr(aa) = &obj
                            && !Self::is_uint8(&obj)
                            && aa.borrow().prop(&name).is_none()
                        {
                            let code = match name.as_str() {
                                "splice" => Some(0xFFFF_FF86u32),
                                "slice" => Some(0xFFFF_FF49),
                                "shift" => Some(0xFFFF_FF4A),
                                "unshift" => Some(0xFFFF_FF4B),
                                "reverse" => Some(0xFFFF_FF4C),
                                // Batch D0-missing: Array.prototype
                                // methods read off an array value.
                                "fill" => Some(0xFFFF_FE4D),
                                "copyWithin" => Some(0xFFFF_FE4E),
                                "keys" => Some(0xFFFF_FE4F),
                                "values" => Some(0xFFFF_FE50),
                                "entries" => Some(0xFFFF_FE51),
                                _ => None,
                            };
                            if let Some(code) = code {
                                stack.push(Self::sentinel_fn(code));
                                continue;
                            }
                        }
                        let v = if let Value::Arr(a) = &obj {
                            match a.borrow().prop(&name) {
                                Some(v) => v,
                                None => self.proto_lookup(&obj, &name, 0),
                            }
                        } else if is_str_method_name(&name) {
                            // String method as a value (typeof
                            // s.split === "function", dlv/dset
                            // guards); dispatch FE30 applies it.
                            Self::fn_with_captures(0xFFFF_FE30, vec![Value::Str(name.clone())])
                        } else {
                            Value::Void
                        };
                        // Batch HZ: [].constructor === Array,
                        // "x".constructor === String (after own/proto
                        // lookup so tagged protos like Buffer win).
                        let v = if matches!(v, Value::Void) && name == "constructor" {
                            match &obj {
                                Value::Arr(_) => self.builtin_array(),
                                Value::Str(_) => self.string_ctor(),
                                _ => v,
                            }
                        } else if matches!(v, Value::Void) {
                            // Batch KQ: RegExp source/flags accessors
                            // on tagged regex values.
                            match Self::regex_of(&obj) {
                                Some((pat, flags)) => match name.as_str() {
                                    "source" => Value::Str(pat),
                                    "flags" => Value::Str(flags),
                                    "global" => Value::Bool(flags.contains('g')),
                                    "ignoreCase" => Value::Bool(flags.contains('i')),
                                    "multiline" => Value::Bool(flags.contains('m')),
                                    "sticky" => Value::Bool(flags.contains('y')),
                                    "unicode" => Value::Bool(flags.contains('u')),
                                    "dotAll" => Value::Bool(flags.contains('s')),
                                    "hasIndices" => Value::Bool(flags.contains('d')),
                                    "unicodeSets" => Value::Bool(flags.contains('v')),
                                    _ => v,
                                },
                                None => v,
                            }
                        } else {
                            v
                        };
                        stack.push(v);
                        continue;
                    }
                    if name == "toFixed" && matches!(obj, Value::Num(_)) {
                        stack.push(Self::sentinel_fn(0xFFFF_FFC7));
                        continue;
                    }
                    if name == "toPrecision" && matches!(obj, Value::Num(_)) {
                        stack.push(Self::sentinel_fn(0xFFFF_FE21));
                        continue;
                    }
                    if name == "toString" && matches!(obj, Value::Num(_) | Value::Bool(_)) {
                        stack.push(Self::sentinel_fn(0xFFFF_FFC5));
                        continue;
                    }
                    if let Value::Fn(cl) = &obj {
                        if name == "prototype" {
                            let p = self.ensure_proto(cl);
                            stack.push(p);
                            continue;
                        }
                        if name == "length"
                            && let Some(n) = self.fn_arity(&obj)
                        {
                            stack.push(Value::Num(n as f64));
                            continue;
                        }
                        if name == "__proto__" {
                            let k = Rc::as_ptr(cl) as usize;
                            let v = self.proto_links.get(&k).cloned().unwrap_or(Value::Void);
                            stack.push(v);
                            continue;
                        }
                        if name == "name"
                            && let Some(nm) = self.fn_display_name(&obj)
                        {
                            stack.push(Value::Str(nm));
                            continue;
                        }
                        if name == "groupBy" && cl.func == 0xFFFF_FFEB {
                            // Batch NP: Map.groupBy static.
                            stack.push(Self::sentinel_fn(0xFFFF_FFA7));
                            continue;
                        }
                        if matches!(
                            name.as_str(),
                            "keys"
                                | "values"
                                | "entries"
                                | "assign"
                                | "create"
                                | "defineProperty"
                                | "getOwnPropertyNames"
                                | "getOwnPropertyDescriptor"
                                | "getPrototypeOf"
                                | "setPrototypeOf"
                                | "hasOwn"
                                | "fromEntries"
                                | "groupBy"
                        ) {
                            let code = match name.as_str() {
                                "keys" => 0xFFFF_FF80u32,
                                "values" => 0xFFFF_FF81,
                                "entries" => 0xFFFF_FF82,
                                "assign" => 0xFFFF_FF83,
                                "defineProperty" => 0xFFFF_FF85,
                                "getOwnPropertyNames" => 0xFFFF_FF88,
                                "getOwnPropertyDescriptor" => 0xFFFF_FF05,
                                "getPrototypeOf" => 0xFFFF_FF89,
                                "setPrototypeOf" => 0xFFFF_FF8A,
                                "hasOwn" => 0xFFFF_FFBA,
                                "fromEntries" => 0xFFFF_FFC4,
                                "groupBy" => 0xFFFF_FFA5,
                                _ => 0xFFFF_FF84,
                            };
                            stack.push(Self::sentinel_fn(code));
                            continue;
                        }
                        if name == "fromCodePoint" && cl.func == 0xFFFF_FF48 {
                            stack.push(Self::sentinel_fn(0xFFFF_FF0E));
                            continue;
                        }
                        if name == "fromCharCode" && cl.func == 0xFFFF_FF48 {
                            stack.push(Self::sentinel_fn(0xFFFF_FF8B));
                            continue;
                        }
                        if name == "raw" && cl.func == 0xFFFF_FF48 {
                            stack.push(Self::sentinel_fn(0xFFFF_FE36));
                            continue;
                        }
                        if name == "escape" && cl.func == 0xFFFF_FF87 {
                            stack.push(Self::sentinel_fn(0xFFFF_FFBE));
                            continue;
                        }
                        if name == "from" && cl.func == 0xFFFF_FF11 {
                            stack.push(Self::sentinel_fn(0xFFFF_FFBB));
                            continue;
                        }
                        if name == "hasOwnProperty" {
                            let v = self.sentinel_cached(0xFFFF_FF8C);
                            stack.push(v);
                            continue;
                        }
                        if name == "apply" {
                            stack.push(Self::sentinel_fn(0xFFFF_FF70));
                            continue;
                        }
                        if name == "call" {
                            stack.push(Self::sentinel_fn(0xFFFF_FF71));
                            continue;
                        }
                        // Batch JJ: Date.now/parse/UTC statics.
                        if cl.func == 0xFFFF_FF4F {
                            let code = match name.as_str() {
                                "now" => Some(0xFFFF_FF3Eu32),
                                "parse" => Some(0xFFFF_FF3F),
                                "UTC" => Some(0xFFFF_FF0B),
                                _ => None,
                            };
                            if let Some(code) = code {
                                stack.push(Self::sentinel_fn(code));
                                continue;
                            }
                        }
                        // Batch LH: Symbol.for/keyFor statics.
                        if cl.func == 0xFFFF_FF10 {
                            let code = match name.as_str() {
                                "for" => Some(0xFFFF_FF9Eu32),
                                "keyFor" => Some(0xFFFF_FF9F),
                                _ => None,
                            };
                            if let Some(code) = code {
                                stack.push(Self::sentinel_fn(code));
                                continue;
                            }
                        }
                        if name == "bind" {
                            // Batch HF: bound-function sentinel.
                            stack.push(Self::sentinel_fn(0xFFFF_FF4E));
                            continue;
                        }
                        let v = cl
                            .props
                            .borrow()
                            .iter()
                            .rev()
                            .find(|(n, _)| n == &name)
                            .map(|(_, v)| v.clone())
                            .unwrap_or(Value::Void);
                        stack.push(v);
                        continue;
                    }
                    // Batch PAB3: shared size intercept (helper).
                    if name == "size"
                        && let Some(v) = self.coll_size_value(&obj)
                    {
                        stack.push(v);
                        continue;
                    }
                    let Value::Obj { shape, fields } = &obj else {
                        // Batch PAH2: null/undefined field reads throw
                        // catchable TypeErrors (other kinds keep the
                        // fatal subset Err).
                        if matches!(obj, Value::Null | Value::Void | Value::Tdz) {
                            let word = if matches!(obj, Value::Null) {
                                "null"
                            } else {
                                "undefined"
                            };
                            unwind(
                                &mut handlers,
                                &mut stack,
                                &mut pc,
                                self.make_error(
                                    0xFFFF_FF91,
                                    &[Value::Str(format!(
                                        "Cannot read properties of {word} (reading '{name}')"
                                    ))],
                                ),
                            )?;
                            continue;
                        }
                        // JS boxes primitives on property reads:
                        // unknown names read undefined (methods are
                        // intercepted earlier by name).
                        if matches!(obj, Value::Num(_) | Value::Bool(_) | Value::Str(_)) {
                            stack.push(Value::Void);
                            continue;
                        }
                        return Err("D0 field access on non-object".into());
                    };
                    let names = self.shape_names(shape.get());
                    match names.iter().position(|n| n.as_str() == name) {
                        Some(idx) => {
                            let fv = fields.borrow().get(idx).cloned().unwrap_or(Value::Void);
                            match accessor_parts(&fv) {
                                Some((getter, _)) if matches!(getter, Value::Fn(_)) => {
                                    let recv = obj.clone();
                                    match self.call_accessor(&getter, &recv, &[]) {
                                        Ok(v) => stack.push(v),
                                        Err(DynFlow::Throw(v)) => {
                                            unwind(&mut handlers, &mut stack, &mut pc, v)?
                                        }
                                        Err(e) => return Err(e),
                                    }
                                }
                                // Batch PAD (S2): setter-only -> Void.
                                Some(_) => stack.push(Value::Void),
                                _ => stack.push(fv),
                            }
                        }
                        None => {
                            // JS: inherited prototype property, else
                            // missing property reads undefined.
                            // Plain literals carry no Object.prototype
                            // link (Batch HF): the anchor's
                            // hasOwnProperty/toString still read
                            // through (`{}.hasOwnProperty` idiom).
                            let v = self.proto_lookup(&obj, &name, 0);
                            // Batch PAB3: shared anchor fallback
                            // (PAB2 canonical singletons).
                            let v = if matches!(v, Value::Void) {
                                self.obj_anchor_fallback(&obj, &name).unwrap_or(v)
                            } else {
                                v
                            };
                            // Batch HY/PAD: inherited accessor getter;
                            // setter-only inherited reads Void.
                            match accessor_parts(&v) {
                                Some((getter, _)) if matches!(getter, Value::Fn(_)) => {
                                    let recv = obj.clone();
                                    match self.call_accessor(&getter, &recv, &[]) {
                                        Ok(out) => stack.push(out),
                                        Err(DynFlow::Throw(tv)) => {
                                            unwind(&mut handlers, &mut stack, &mut pc, tv)?
                                        }
                                        Err(e) => return Err(e),
                                    }
                                }
                                Some(_) => stack.push(Value::Void),
                                _ => stack.push(v),
                            }
                        }
                    }
                }
                ByteInst::FieldSetDup(name) => {
                    let val = stack.pop().ok_or("D0 stack underflow")?;
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch IB: handler-aware accessor setter.
                    match self.find_accessor_setter(&obj, &name) {
                        Some(Value::Fn(_)) => {
                            let setter = self.find_accessor_setter(&obj, &name).unwrap();
                            match self.call_accessor(&setter, &obj, std::slice::from_ref(&val)) {
                                Ok(_) => {}
                                Err(DynFlow::Throw(v)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, v)?
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        Some(_) => {}
                        None => match self.dyn_field_set(&obj, &name, val.clone()) {
                            Ok(()) => {}
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                    }
                    stack.push(val);
                }
                ByteInst::ArraySetDup => {
                    let val = stack.pop().ok_or("D0 stack underflow")?;
                    let idx = stack.pop().ok_or("D0 stack underflow")?;
                    let arr = stack.pop().ok_or("D0 stack underflow")?;
                    match self.dyn_array_set(&arr, &idx, val.clone()) {
                        Ok(()) => {}
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                    sync_args_to_param!(arr, idx);
                    stack.push(val);
                }
                ByteInst::FieldSet(name) => {
                    let val = stack.pop().ok_or("D0 stack underflow")?;
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch IB: handler-aware accessor setter.
                    match self.find_accessor_setter(&obj, &name) {
                        Some(Value::Fn(_)) => {
                            let setter = self.find_accessor_setter(&obj, &name).unwrap();
                            match self.call_accessor(&setter, &obj, std::slice::from_ref(&val)) {
                                Ok(_) => {}
                                Err(DynFlow::Throw(v)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, v)?
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        Some(_) => {}
                        None => match self.dyn_field_set(&obj, &name, val) {
                            Ok(()) => {}
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                    }
                }
                ByteInst::DeleteField(name) => {
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    match self.dyn_delete_field(&obj, &name) {
                        Ok(ok) => stack.push(Value::Bool(ok)),
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::DeleteIndex => {
                    let idx = stack.pop().ok_or("D0 stack underflow")?;
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    unmap_args_index!(obj, idx);
                    match self.dyn_delete_index(&obj, &idx) {
                        Ok(ok) => stack.push(Value::Bool(ok)),
                        Err(DynFlow::Throw(tv)) => {
                            unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                            continue;
                        }
                        Err(e) => return Err(e),
                    }
                }
                ByteInst::FieldSetKeep(name) => {
                    let val = stack.pop().ok_or("D0 stack underflow")?;
                    let old = stack.pop().ok_or("D0 stack underflow")?;
                    let obj = stack.pop().ok_or("D0 stack underflow")?;
                    // Batch IB: handler-aware accessor setter.
                    match self.find_accessor_setter(&obj, &name) {
                        Some(Value::Fn(_)) => {
                            let setter = self.find_accessor_setter(&obj, &name).unwrap();
                            match self.call_accessor(&setter, &obj, std::slice::from_ref(&val)) {
                                Ok(_) => {}
                                Err(DynFlow::Throw(v)) => {
                                    unwind(&mut handlers, &mut stack, &mut pc, v)?
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        Some(_) => {}
                        None => match self.dyn_field_set(&obj, &name, val) {
                            Ok(()) => {}
                            Err(DynFlow::Throw(tv)) => {
                                unwind(&mut handlers, &mut stack, &mut pc, tv)?;
                                continue;
                            }
                            Err(e) => return Err(e),
                        },
                    }
                    stack.push(old);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(src: &str) -> (Value, Vec<String>) {
        let out = anagama_syntax::parse_source(src);
        let hard: Vec<_> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{:?}", hard);
        let m = lower_dyn(&out.module).unwrap_or_else(|e| panic!("{e:?}"));
        let mut vm = DynVm::new(&m);
        let v = vm.call("main", &[]).unwrap_or_else(|e| panic!("{e}"));
        (v, vm.output)
    }
    #[test]
    fn d0_object_proto_method_identity() {
        // Batch PAB2: synthesized Object.prototype methods are
        // canonical singletons — identity holds across reads and
        // against the anchor's own fields (is-empty guard), while
        // null-proto objects still read undefined.
        let (_v, out) = run(
            "console.log(({}).toString === Object.prototype.toString);\nconsole.log(({}).toString === ({}).toString);\nconsole.log(new Map().toString === Object.prototype.toString);\nconsole.log(({}).hasOwnProperty === Object.prototype.hasOwnProperty);\nconst np = Object.create(null);\nconsole.log(typeof np.toString);\nconsole.log(({}).toString === Object.prototype.toString);\n",
        );
        assert_eq!(
            out,
            vec!["true", "true", "true", "true", "undefined", "true"]
        );
    }

    #[test]
    fn d0_json_stringify_space_matrix() {
        // Gap step: numeric space clamps to 0..10 via
        // ToIntegerOrInfinity, string space truncates to 10 chars,
        // Number/String wrappers unwrap, everything else is no indent.
        // Expected output verified against Node.
        let (_v, out) = run(
            "const o = {a: 1};\nconsole.log(JSON.stringify(o, null, 2));\nconsole.log(JSON.stringify(o, null, 0));\nconsole.log(JSON.stringify(o, null, -1));\nconsole.log(JSON.stringify(o, null, 11));\nconsole.log(JSON.stringify(o, null, 2.5));\nconsole.log(JSON.stringify(o, null, 'abcd'));\nconsole.log(JSON.stringify(o, null, 'abcdefghijklmn'));\nconsole.log(JSON.stringify(o, null, null));\nconsole.log(JSON.stringify(o, null, undefined));\nconsole.log(JSON.stringify(o, null, true));\nconsole.log(JSON.stringify(o, null, {}));\nconsole.log(JSON.stringify(o, null, new Number(2)));\nconsole.log(JSON.stringify(o, null, new String('ab')));\nconst n = 1;\nconsole.log(JSON.stringify(o, null, n + 1));\n",
        );
        assert_eq!(
            out,
            vec![
                "{\n  \"a\": 1\n}",
                "{\"a\":1}",
                "{\"a\":1}",
                "{\n          \"a\": 1\n}",
                "{\n  \"a\": 1\n}",
                "{\nabcd\"a\": 1\n}",
                "{\nabcdefghij\"a\": 1\n}",
                "{\"a\":1}",
                "{\"a\":1}",
                "{\"a\":1}",
                "{\"a\":1}",
                "{\n  \"a\": 1\n}",
                "{\nab\"a\": 1\n}",
                "{\n  \"a\": 1\n}",
            ]
        );
    }

    #[test]
    fn d0_date_local_semantics() {
        // Batch D0: constructor components and zone-less ISO
        // date-times are LOCAL; Date.UTC defaults the month; the
        // toString GMT token matches getTimezoneOffset. Written to
        // hold in any host zone (the exact Paris matrix is pinned
        // in d0_date_paris_matrix).
        let (_v, out) = run(
            "const d = new Date(2020,0,1);\nconst tz = d.getTimezoneOffset();\nconsole.log(d.getFullYear() + '-' + d.getMonth() + '-' + d.getDate() + ' ' + d.getHours());\nconsole.log(d.getTime() === Date.UTC(2020,0,1) + tz*60000);\nconst s = new Date(2020,6,1);\nconsole.log(s.getHours());\nconsole.log(Date.parse('2020-01-01T12:00:00') === Date.UTC(2020,0,1,12) + tz*60000);\nconsole.log(new Date('2020-01-01T12:00:00').getHours());\nconsole.log(Date.UTC(2020) === Date.UTC(2020,0));\nconsole.log(Date.UTC(2020) === 1577836800000);\nconst str = d.toString();\nconst sign = tz <= 0 ? '+' : '-';\nconst pad = n => String(n).padStart(2,'0');\nconst zone = 'GMT' + sign + pad(Math.floor(Math.abs(tz)/60)) + pad(Math.abs(tz)%60);\nconsole.log(str.slice(0,33) === 'Wed Jan 01 2020 00:00:00 ' + zone);\nconsole.log(str.indexOf(zone) >= 0);\n",
        );
        assert_eq!(
            out,
            vec![
                "2020-0-1 0",
                "true",
                "0",
                "true",
                "12",
                "true",
                "true",
                "true",
                "true"
            ]
        );
    }

    #[test]
    fn d0_date_paris_matrix() {
        // Exact matrix Node-verified with TZ=Europe/Paris (winter
        // GMT+0100, summer GMT+0200, both DST edges). Guarded so a
        // host in another zone only asserts the skip sentinel.
        let (_v, out) = run(
            "if (new Date(2020,0,1).getTimezoneOffset() !== -60) { console.log('skip'); } else {\nfunction p(l, v) { console.log(l + '=' + v); }\np('ctor-winter', new Date(2020,0,1).getTime());\np('ctor-summer', new Date(2020,6,1).getTime());\np('ctor-full', new Date(2020,0,1,12,34,56,789).getTime());\np('ctor-two', new Date(2020,0).getTime());\np('ctor-y99', new Date(99,0,1).getTime());\np('ctor-overflow', new Date(2020,12,1).getTime());\np('ctor-underflow', new Date(2020,-1,1).getTime());\np('ctor-num-single', new Date(2020).getTime());\np('ctor-hours', new Date(2020,0,1).getHours());\np('ctor-minutes', new Date(2020,0,1,12,34,56,789).getMinutes());\np('parse-local-winter', Date.parse('2020-01-01T12:00:00'));\np('parse-local-summer', Date.parse('2020-07-01T12:00:00'));\np('parse-z', Date.parse('2020-01-01T12:00:00Z'));\np('parse-offset', Date.parse('2020-01-01T12:00:00+01:00'));\np('parse-date-only', Date.parse('2020-01-01'));\np('parse-year-month', Date.parse('2020-01'));\np('new-parse-local', new Date('2020-01-01T12:00:00').getHours());\np('utc-one', Date.UTC(2020));\np('utc-eq', Date.UTC(2020) === Date.UTC(2020,0));\np('utc-full', Date.UTC(2020,0,1,12,34,56,789));\np('utc-y20', Date.UTC(20));\np('utc-empty-nan', isNaN(Date.UTC()));\np('tzo-winter', new Date(2020,0,1).getTimezoneOffset());\np('tzo-summer', new Date(2020,6,1).getTimezoneOffset());\np('tostring-prefix-winter', new Date(2020,0,1,5,6,7).toString().slice(0,33));\np('tostring-prefix-summer', new Date(2020,6,1,5,6,7).toString().slice(0,33));\np('dst-spring', new Date(2020,2,29,2,30).getTime());\np('dst-fall', new Date(2020,9,25,2,30).getTime());\np('dst-spring-parse', Date.parse('2020-03-29T02:30:00'));\np('dst-fall-parse', Date.parse('2020-10-25T02:30:00'));\np('set-hours-gap', new Date(2020,2,29,1,30,0).setHours(2,30));\np('set-hours-overlap', new Date(2020,9,25,3,30,0).setHours(2,30));\n}\n",
        );
        if out.len() == 1 && out[0] == "skip" {
            return;
        }
        assert_eq!(
            out,
            vec![
                "ctor-winter=1577833200000",
                "ctor-summer=1593554400000",
                "ctor-full=1577878496789",
                "ctor-two=1577833200000",
                "ctor-y99=915145200000",
                "ctor-overflow=1609455600000",
                "ctor-underflow=1575154800000",
                "ctor-num-single=2020",
                "ctor-hours=0",
                "ctor-minutes=34",
                "parse-local-winter=1577876400000",
                "parse-local-summer=1593597600000",
                "parse-z=1577880000000",
                "parse-offset=1577876400000",
                "parse-date-only=1577836800000",
                "parse-year-month=1577836800000",
                "new-parse-local=12",
                "utc-one=1577836800000",
                "utc-eq=true",
                "utc-full=1577882096789",
                "utc-y20=-1577923200000",
                "utc-empty-nan=true",
                "tzo-winter=-60",
                "tzo-summer=-120",
                "tostring-prefix-winter=Wed Jan 01 2020 05:06:07 GMT+0100",
                "tostring-prefix-summer=Wed Jul 01 2020 05:06:07 GMT+0200",
                "dst-spring=1585445400000",
                "dst-fall=1603585800000",
                "dst-spring-parse=1585445400000",
                "dst-fall-parse=1603585800000",
                "set-hours-gap=1585445400000",
                "set-hours-overlap=1603585800000"
            ]
        );
    }

    #[test]
    fn d0_map_set_iterator_objects() {
        // A3: Map/Set keys()/values()/entries() return real
        // iterator objects (empty-shaped Obj + shared proto with
        // next/@@iterator); spread, for-of, Array.from,
        // Object.fromEntries and Map/Set init drain them.
        // Expected output verified against Node.
        let (_v, out) = run(
            "const m = new Map([['a', 1], ['b', 2]]);\nconsole.log(typeof m.entries().next);\nconsole.log(typeof m[Symbol.iterator]);\nconsole.log(m[Symbol.iterator] === m.entries);\nconsole.log(JSON.stringify(m.entries()));\nconsole.log(JSON.stringify(Object.keys(m.entries())));\nconst it = m.entries();\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify(it.next()));\nconsole.log(JSON.stringify([...m.keys()]));\nconsole.log(JSON.stringify([...new Set([1, 2]).values()]));\nfor (const e of m.entries()) { console.log(JSON.stringify(e)); }\nconsole.log(JSON.stringify(Array.from(m.values())));\nconsole.log(JSON.stringify(Object.fromEntries(m.entries())));\nconsole.log(JSON.stringify([...new Map(m.entries())]));\nconsole.log(JSON.stringify([...new Set(m.values())]));\n",
        );
        assert_eq!(
            out,
            vec![
                "function",
                "function",
                "true",
                "{}",
                "[]",
                "{\"value\":[\"a\",1],\"done\":false}",
                "{\"value\":[\"b\",2],\"done\":false}",
                "{\"done\":true}",
                "[\"a\",\"b\"]",
                "[1,2]",
                "[\"a\",1]",
                "[\"b\",2]",
                "[1,2]",
                "{\"a\":1,\"b\":2}",
                "[[\"a\",1],[\"b\",2]]",
                "[1,2]",
            ]
        );
    }

    #[test]
    fn d0_array_holes_presence() {
        // Batch PAF: holes distinct from explicit undefined —
        // indexOf/in/keys/for-in see presence; reads normalize.
        let (_v, out) = run(
            "const a = [1, , 3];\nconsole.log(a.length);\nconsole.log(Object.keys(a).join(','));\nconsole.log(1 in a);\nconsole.log(a[1]);\nconsole.log(a.indexOf(undefined));\nconsole.log(a.includes(undefined));\nconst b = [1, undefined, 3];\nconsole.log(b.indexOf(undefined));\nconst c = [1, 2];\nc.length = 4;\nconsole.log(Object.keys(c).join(','));\nconsole.log([...c].length);\nconsole.log(Object.keys([...c]).join(','));\nlet n = 0;\nfor (const k in c) { n++; }\nconsole.log(n);\ndelete c[0];\nconsole.log(Object.keys(c).join(','));\nconsole.log(c.join('-'));\nconst d = new Array(3);\nconsole.log(Object.keys(d).length);\nconsole.log(d.indexOf(undefined));\n",
        );
        assert_eq!(
            out,
            vec![
                "3",
                "0,2",
                "false",
                "undefined",
                "-1",
                "true",
                "1",
                "0,1",
                "4",
                "0,1,2,3",
                "2",
                "1",
                "-2--",
                "0",
                "-1"
            ]
        );
    }

    #[test]
    fn d0_catchable_spec_errors() {
        // Batch PAH2: field/index/length on nullish, call/new of
        // non-function, JSON.parse SyntaxError class, TDZ reads —
        // all catchable TypeErrors/ReferenceErrors with names.
        let (_v, out) = run(
            "function show(label, fn) { try { console.log(label + ':' + String(fn())); } catch (e) { console.log(label + ':CAUGHT:' + e.name); } }\nshow('nullfoo', () => null.foo);\nshow('undfoo', () => undefined.foo);\nshow('nullidx', () => null['foo']);\nshow('nulllen', () => null.length);\nshow('callnum', () => (123)());\nshow('newnum', () => new (123)());\nshow('jsonbad', () => JSON.parse('{bad'));\nshow('tdz', () => { return x; let x = 1; });\nconsole.log('done');\n",
        );
        assert_eq!(
            out,
            vec![
                "nullfoo:CAUGHT:TypeError",
                "undfoo:CAUGHT:TypeError",
                "nullidx:CAUGHT:TypeError",
                "nulllen:CAUGHT:TypeError",
                "callnum:CAUGHT:TypeError",
                "newnum:CAUGHT:TypeError",
                "jsonbad:CAUGHT:SyntaxError",
                "tdz:CAUGHT:ReferenceError",
                "done"
            ]
        );
    }

    #[test]
    fn d0_catchable_phase_b() {
        // Batch PAH3 (Phase B): builtin_dispatch prefixed fatal
        // strings + exec-inline sites become catchable Throws of
        // the named class (throw_class_str / make_error+unwind),
        // paired at every bare-`?` exec site. Also pins:
        // Object.keys(42) == [] (primitive boxing), plain-array
        // .callee reads undefined (poison only on arguments),
        // primitive replacer ToString, require/eval/Function
        // by-name lowering inside arrows (no TDZ capture), and
        // the FF4D sentinel-value Function arm. delete a.length
        // stays a catchable TypeError (strict divergence vs
        // Node sloppy false, recorded).
        let (_v, out) = run(
            "function show(label, fn) { try { console.log(label + ':OK:' + String(fn())); } catch (e) { console.log(label + ':CAUGHT:' + e.name); } }\nshow('assign', () => Object.assign(null, {}));\nshow('keys', () => Object.keys(null));\nshow('entries42', () => Object.entries(42));\nshow('iso', () => new Date('x').toISOString());\nshow('toFixed', () => (1).toFixed(-1));\nshow('radix', () => (10).toString(37));\nshow('arrlen', () => { const a = [1]; a.length = -1; });\nshow('arrlen2', () => { const a = [1]; a['length'] = -1; });\nshow('newarr', () => new Array(-1));\nshow('instof', () => ({} instanceof 123));\nshow('inop', () => 'x' in 123);\nshow('decodeURI', () => decodeURI('%'));\nshow('weakrefnew', () => new WeakRef(1));\nshow('frnew', () => new FinalizationRegistry(1));\nshow('bufferfrom', () => Buffer.from());\nshow('mapbad', () => new Map([1]));\nshow('setbad', () => new Set(123));\nshow('timerbad', () => setTimeout('x', 1));\nshow('reqbad', () => require(123));\nshow('funcbad', () => Function(123));\nshow('symctor', () => new Symbol('x'));\nshow('arrowctor', () => { const f = () => 1; new f(); });\nshow('abbuf', () => new ArrayBuffer(-1));\nshow('reduceempty', () => [].reduce((a, b) => a + b));\nshow('poisoned', () => { const a = [1]; return a.callee; });\nshow('argpoison', () => { function g() { try { return arguments.callee; } catch (e) { return 'CAUGHT:' + e.name; } } return g(); });\nshow('replall', () => 'aaa'.replaceAll(/a/, 'b'));\nshow('replbad', () => 'aaa'.replace(/a/, 123));\nshow('wm-initbad', () => new WeakMap([[1, 2]]));\nshow('ws-initbad', () => new WeakSet([1]));\nshow('del-len', () => { const a = [1]; return delete a.length; });\nshow('nested-assign', () => { function g() { Object.assign(null, {}); } g(); });\nshow('nested-arrlen', () => { function g() { const a = [1]; a.length = -1; } g(); });\nshow('arrow-require-type', () => { const g = () => { try { require(123); } catch (e) { return e.name; } }; return g(); });\nconsole.log('done');\n",
        );
        assert_eq!(
            out,
            vec![
                "assign:CAUGHT:TypeError",
                "keys:CAUGHT:TypeError",
                "entries42:OK:",
                "iso:CAUGHT:RangeError",
                "toFixed:CAUGHT:RangeError",
                "radix:CAUGHT:RangeError",
                "arrlen:CAUGHT:RangeError",
                "arrlen2:CAUGHT:RangeError",
                "newarr:CAUGHT:RangeError",
                "instof:CAUGHT:TypeError",
                "inop:CAUGHT:TypeError",
                "decodeURI:CAUGHT:URIError",
                "weakrefnew:CAUGHT:TypeError",
                "frnew:CAUGHT:TypeError",
                "bufferfrom:CAUGHT:TypeError",
                "mapbad:CAUGHT:TypeError",
                "setbad:CAUGHT:TypeError",
                "timerbad:CAUGHT:TypeError",
                "reqbad:CAUGHT:TypeError",
                "funcbad:CAUGHT:TypeError",
                "symctor:CAUGHT:TypeError",
                "arrowctor:CAUGHT:TypeError",
                "abbuf:CAUGHT:RangeError",
                "reduceempty:CAUGHT:TypeError",
                "poisoned:OK:undefined",
                "argpoison:OK:function",
                "replall:CAUGHT:TypeError",
                "replbad:OK:123aa",
                "wm-initbad:CAUGHT:TypeError",
                "ws-initbad:CAUGHT:TypeError",
                "del-len:CAUGHT:TypeError",
                "nested-assign:CAUGHT:TypeError",
                "nested-arrlen:CAUGHT:RangeError",
                "arrow-require-type:OK:TypeError",
                "done"
            ]
        );
    }

    #[test]
    fn d0_arguments_mapping_and_callee() {
        // D0 arguments semantics: a sloppy function with a simple
        // parameter list maps arguments[i] to the i-th parameter in
        // both directions (delete breaks one index; strict/rest/
        // default disable mapping), and arguments.callee is the
        // function itself in sloppy code while strict keeps the
        // poison accessor. Expected output verified against Node 26.
        let (_v, out) = run(r#"
function show(label, fn) {
  try { console.log(label + ':OK:' + String(fn())); }
  catch (e) { console.log(label + ':CAUGHT:' + e.name); }
}
show('param-to-args', () => { function f(a) { a = 9; return arguments[0]; } return f(1); });
show('args-to-param', () => { function g(a) { arguments[0] = 8; return a; } return g(1); });
show('param-to-args-strict', () => { function f(a) { 'use strict'; a = 9; return arguments[0]; } return f(1); });
show('args-to-param-strict', () => { function g(a) { 'use strict'; arguments[0] = 8; return a; } return g(1); });
show('callee-self', () => { function h() { return arguments.callee === h; } return h(); });
show('callee-self-strict', () => { function h() { 'use strict'; return arguments.callee === h; } return h(); });
show('extra-arg-unmapped', () => { function f(a) { a = 9; return arguments[1]; } return f(1, 2); });
show('param-beyond-args', () => { function f(a, b) { b = 9; return arguments[1]; } return f(1); });
show('args-beyond-params', () => { function f(a) { arguments[1] = 8; return arguments[1]; } return f(1); });
show('args-index-beyond-params-to-param', () => { function f(a) { arguments[1] = 8; return a; } return f(1); });
show('no-arg-param-set', () => { function f(a) { arguments[0] = 8; return a; } return f(); });
show('no-arg-param-to-args', () => { function f(a) { a = 9; return arguments[0]; } return f(); });
show('delete-args-then-param', () => { function f(a) { delete arguments[0]; a = 9; return arguments[0]; } return f(1); });
show('delete-args-then-args', () => { function f(a) { delete arguments[0]; arguments[0] = 8; return a; } return f(1); });
show('delete-then-param-write', () => { function f(a) { delete arguments[0]; a = 5; return [a, arguments[0]].join(','); } return f(1); });
show('rest-no-map', () => { function f(a, ...r) { a = 9; return arguments[0]; } return f(1, 2); });
show('default-no-map', () => { function f(a = 3) { a = 9; return arguments[0]; } return f(1); });
show('callee-is-fn', () => { function h() { return typeof arguments.callee; } return h(); });
show('callee-strict-typeof', () => { function h() { 'use strict'; return typeof arguments.callee; } return h(); });
show('caller-sloppy', () => { function h() { return String(arguments.caller); } return h(); });
show('has-own-callee', () => { function h() { return Object.prototype.hasOwnProperty.call(arguments, 'callee'); } return h(); });
show('callee-named-fn-expr', () => { const k = function myself(n) { return n <= 0 ? arguments.callee === myself : myself(n - 1); }; return k(1); });
show('callee-nested-call', () => { function h() { function inner() { return arguments.callee === inner; } return inner(); } return h(); });
show('mapped-length', () => { function f(a, b) { return arguments.length + ':' + (a = 7, arguments[0]); } return f(1); });
"#);
        assert_eq!(
            out,
            vec![
                "param-to-args:OK:9",
                "args-to-param:OK:8",
                "param-to-args-strict:OK:1",
                "args-to-param-strict:OK:1",
                "callee-self:OK:true",
                "callee-self-strict:CAUGHT:TypeError",
                "extra-arg-unmapped:OK:2",
                "param-beyond-args:OK:undefined",
                "args-beyond-params:OK:8",
                "args-index-beyond-params-to-param:OK:1",
                "no-arg-param-set:OK:undefined",
                "no-arg-param-to-args:OK:undefined",
                "delete-args-then-param:OK:undefined",
                "delete-args-then-args:OK:1",
                "delete-then-param-write:OK:5,",
                "rest-no-map:OK:1",
                "default-no-map:OK:1",
                "callee-is-fn:OK:function",
                "callee-strict-typeof:CAUGHT:TypeError",
                "caller-sloppy:OK:undefined",
                "has-own-callee:OK:true",
                "callee-named-fn-expr:OK:true",
                "callee-nested-call:OK:true",
                "mapped-length:OK:1:7",
            ]
        );
    }

    #[test]
    fn d0_promise_thenable_assimilation() {
        // Batch PAH23: a callable `then` is assimilated on a later
        // microtask (spec NewPromiseResolveThenableJob), which fixes
        // adoption ordering; direct self-resolution rejects with the
        // Node message instead of hanging.
        let (_v, out) = run(
            "const log = [];\nPromise.resolve(5).then(() => Promise.resolve('inner')).then(v => log.push('adopted:' + v));\nPromise.resolve().then(() => log.push('a')).then(() => log.push('b'));\nsetTimeout(() => console.log(log.join(' ')), 0);\nlet resolve;\nconst p = new Promise((r) => { resolve = r; });\nresolve(p);\np.then(() => console.log('ok'), (e) => console.log(e.name + ':' + e.message));\n",
        );
        assert_eq!(
            out,
            vec![
                "TypeError:Chaining cycle detected for promise #<Promise>",
                "a b adopted:inner"
            ]
        );
    }

    #[test]
    fn d0_bound_function_metadata() {
        // Batch PAH22: bound length = max(0, target - presets),
        // name = "bound " + target name (recursive); bind itself
        // has length 1 / name "bind".
        let (_v, out) = run(
            "function f(a, b, c) {}\nconst g = f.bind(null, 7);\nconsole.log(g.length);\nconsole.log(g.name);\nconst h = g.bind(null, 8);\nconsole.log(h.length);\nconsole.log(h.name);\nconsole.log(f.bind.length);\nconsole.log(f.bind.name);\nconsole.log(f.length);\nconsole.log(f.name);\n",
        );
        assert_eq!(
            out,
            vec!["2", "bound f", "1", "bound bound f", "1", "bind", "3", "f"]
        );
    }

    #[test]
    fn d0_this_semantics() {
        // Batch PAH21: plain calls get sloppy globalThis, call/apply
        // forward thisArg, bound fns keep theirs (incl. as ctors),
        // array/Map/Set callbacks receive thisArg, toplevel this is
        // module.exports (Node CJS mode).
        let (_v, out) = run(
            "function f() { return typeof this; }\nconsole.log(f.call({x:1}));\nconsole.log(f());\nconst o = {v: 5, m: function() { return this.v; }};\nconsole.log(o.m.call({v: 7}));\nconsole.log(o.m.apply({v: 8}));\nfunction g() { return this === globalThis; }\nconsole.log(g());\nfunction P(x) { this.x = x; }\nconsole.log(new (P.bind(null, 5))().x);\nconst c = {tag: 't'};\nconsole.log([1,2].map(function(x){return this.tag+x;}, c).join());\nnew Map([['k',1]]).forEach(function(v,k){ console.log(this.tag+k+v); }, c);\nconsole.log(this === module.exports);\nconst a = () => this;\nconsole.log(a() === module.exports);\n",
        );
        assert_eq!(
            out,
            vec![
                "object", "object", "7", "8", "true", "5", "t1,t2", "tk1", "true", "true"
            ]
        );
    }

    #[test]
    fn d0_strict_this_not_coerced() {
        // Strict-mode functions keep this as undefined (plain call) and
        // null (call/apply(null)); sloppy functions still get globalThis.
        // Strictness is inherited by nested functions and lexical arrows.
        // Expected output verified against Node (CJS).
        let (_v, out) = run(
            "function s() { 'use strict'; return this === undefined ? 'undef' : this === null ? 'null' : this === globalThis ? 'global' : 'other'; }\nconsole.log(s());\nconsole.log(s.call(null));\nconsole.log(s.call(undefined));\nconsole.log(s.apply(null));\nfunction sl() { return this === undefined ? 'undef' : this === null ? 'null' : this === globalThis ? 'global' : 'other'; }\nconsole.log(sl());\nconsole.log(sl.call(null));\nfunction outer() { 'use strict'; function inner() { return this === undefined ? 'undef' : this === globalThis ? 'global' : 'other'; } return inner(); }\nconsole.log(outer());\nfunction outer2() { 'use strict'; const a = () => this === undefined ? 'undef' : this === globalThis ? 'global' : 'other'; return a.call(null); }\nconsole.log(outer2());\nfunction after() { return this === globalThis ? 'global' : 'other'; }\nconsole.log(after());\nfunction st() { 'use strict'; return typeof this; }\nconsole.log(st());\nconsole.log(st.call(null));\nconsole.log(st.call(undefined));\nfunction stl() { return typeof this; }\nconsole.log(stl());\nconsole.log(stl.call(null));\nconst fe = function() { 'use strict'; return this === undefined ? 'undef' : 'other'; };\nconsole.log(fe());\nconst om = { m: function() { 'use strict'; return this; } };\nconst dm = om.m;\nconsole.log(dm() === undefined);\nconsole.log(om.m() === om);\nconst o2 = { m() { 'use strict'; return this === undefined ? 'undef' : 'other'; } };\nconst d2 = o2.m;\nconsole.log(d2());\n",
        );
        assert_eq!(
            out,
            vec![
                "undef",
                "null",
                "undef",
                "null",
                "global",
                "global",
                "undef",
                "undef",
                "global",
                "undefined",
                "object",
                "undefined",
                "object",
                "object",
                "undef",
                "true",
                "true",
                "undef",
            ]
        );
    }

    #[test]
    fn d0_path_relative_equal_is_empty() {
        // Batch PAH3: equal paths give "" (was "."), which made
        // is-path-inside report a path as inside itself.
        let (_v, out) = run(
            "const path = require('path');\nconsole.log(JSON.stringify(path.relative('/a/b', '/a/b')));\nconsole.log(path.relative('/a', '/a/../a/b'));\nconsole.log(JSON.stringify(path.relative('/a/b/c', '/a')));\n",
        );
        assert_eq!(out, vec!["\"\"", "b", "\"../..\""]);
    }

    #[test]
    fn d0_custom_valueof_tostring() {
        // Batch PAG: OrdinaryToPrimitive at exec sites — hints,
        // fallthrough, throwing methods (catchable), inherited
        // methods with this, Date default->string, loose-eq
        // null shortcut (no conversion), key conversion.
        let (_v, out) = run(
            "const o = {valueOf: () => 42};\nconsole.log(o + 1);\nconsole.log(Number(o));\nconsole.log(o == 42);\nconst p = {toString: () => 'hi'};\nconsole.log(p + '!');\nconsole.log(String(p));\nlet calls = '';\nconst b = {valueOf: () => { calls += 'v'; return 7; }, toString: () => { calls += 't'; return 'seven'; }};\nconsole.log(b + 1);\nconsole.log(calls);\nconsole.log(String(b));\nconsole.log(calls);\nconst f1 = {valueOf: () => ({}), toString: () => 'fb'};\nconsole.log(f1 + 1);\ntry { console.log(Number({valueOf: () => ({}), toString: () => ({})})); } catch (e) { console.log('E1:' + e.name); }\nconst d = new Date(0);\nconsole.log(d - 0);\nconsole.log(Number(d) === 0);\nconsole.log(d + 1 === String(d) + '1');\nlet cnt = 0;\nconst th = {valueOf: () => { cnt++; throw new TypeError('boom'); }};\ntry { console.log(th + 1); } catch (e) { console.log('caught:' + cnt); }\nconst ko = {toString: () => '1'};\nconst arr = [10, 20, 30];\nconsole.log(arr[ko]);\narr[ko] = 99;\nconsole.log(arr[1]);\nconst np = Object.create(null);\nconsole.log(np != null);\nconsole.log({} + 1);\nconsole.log([3] == 3);\n",
        );
        assert_eq!(
            out,
            vec![
                "43",
                "42",
                "true",
                "hi!",
                "hi",
                "8",
                "v",
                "seven",
                "vt",
                "fb1",
                "E1:TypeError",
                "0",
                "true",
                "true",
                "caught:1",
                "20",
                "99",
                "true",
                "[object Object]1",
                "true"
            ]
        );
    }

    #[test]
    fn d0_valueof_sentinel_phase_b() {
        // Batch PAG Phase B: sentinel-targeted coercion —
        // Math intrinsics direct, Number/String indirect,
        // coercing global predicates call valueOf, strict
        // Number.isNaN never does.
        let (_v, out) = run(
            "const o = {valueOf: () => 42};\nconsole.log(Math.floor(o));\nconsole.log(Math.max(o, 1));\nconst S = String;\nconsole.log(S({toString: () => 'ind'}));\nconsole.log(S(Symbol('s')));\nlet called = false;\nconst th = {valueOf: () => { called = true; throw new TypeError('x'); }};\nconsole.log(Number.isNaN(th));\nconsole.log('called=' + called);\nconsole.log(isNaN(o));\nconsole.log(parseInt({toString: () => '42px'}));\n",
        );
        assert_eq!(
            out,
            vec![
                "42",
                "42",
                "ind",
                "Symbol(s)",
                "false",
                "called=false",
                "false",
                "42"
            ]
        );
    }

    #[test]
    fn d0_array_holes_phase2() {
        // Batch PAF2: sort partitioning (defined only to cmp/default
        // keys), callback hole-skipping, find visits holes as
        // undefined, flat drops holes, toSorted dense, with dense,
        // Object.assign skips holes.
        let (_v, out) = run(
            "const a = [3, , 1, undefined, 2];\na.sort();\nconsole.log(a.join('|'));\nconsole.log(Object.keys(a).join(','));\nconst b = [3, , 1, undefined, 2];\nconst log = [];\nb.sort((x, y) => { log.push(String(x) + ',' + String(y)); return x - y; });\nconsole.log(b.join('|'));\nconsole.log(log.join(';'));\nconst c = [3, , 1, , 2];\nconsole.log(c.map(x => x * 10).join('|'));\nconsole.log(Object.keys(c.map(x => x * 10)).join(','));\nconsole.log(c.filter(x => x > 1).join('|'));\nconsole.log(c.reduce((acc, x) => acc + x, 0));\nconsole.log(c.flat().join('|'));\nconsole.log(c.find(x => x === undefined));\nconsole.log([undefined, , 5].reduceRight((acc, x) => acc + '|' + String(x), 'init'));\nconst orig = [3, , 1, undefined, 2];\nconst ts = orig.toSorted();\nconsole.log(ts.join('|') + ':' + Object.keys(ts).length);\nconsole.log(orig.join('|'));\nconsole.log([1, , 2].with(0, 9).join('|'));\nconst tgt = {};\ntgt[1] = 'keep';\nObject.assign(tgt, [9, , 8]);\nconsole.log(tgt[1]);\n",
        );
        assert_eq!(
            out,
            vec![
                "1|2|3||",
                "0,1,2,3",
                "1|2|3||",
                "1,3;2,3;2,1",
                "30||10||20",
                "0,2,4",
                "3|2",
                "6",
                "3|1|2",
                "undefined",
                "init|5|undefined",
                "1|2|3||:5",
                "3||1||2",
                "9||2",
                "keep"
            ]
        );
    }

    #[test]
    fn d0_symbol_leak_guards() {
        // Batch PAE: JSON omission/null, catchable coercion
        // TypeErrors, symbol-receiver reads, loose-eq, for-in.
        let (_v, out) = run(
            "const s = Symbol('s');\nconsole.log(JSON.stringify({a: s, b: 1}));\nconsole.log(JSON.stringify([s, 1]));\nconsole.log(JSON.stringify(s));\nconsole.log(s.length);\nconsole.log(s[0]);\nconsole.log(s['description']);\nconsole.log(s['toString']());\nconsole.log(s.constructor === Symbol);\nconsole.log(Object.keys(s).length);\nconsole.log(s.length = 99);\nconsole.log(s.length);\ntry { console.log(s + 1); } catch (e) { console.log('E1:' + e.name); }\ntry { console.log(s + ''); } catch (e) { console.log('E2:' + e.name); }\ntry { console.log(Number(s)); } catch (e) { console.log('E3:' + e.message); }\ntry { console.log('length' in s); } catch (e) { console.log('E4:' + e.message); }\nconsole.log(s == 's,12');\nconsole.log(String(s));\nlet n = 0;\nfor (const k in s) { n++; }\nconsole.log(n);\ntry { console.log(String([s])); } catch (e) { console.log('E5:' + e.name); }\ntry { console.log(-s); } catch (e) { console.log('E6:' + e.name); }\n",
        );
        assert_eq!(
            out,
            vec![
                "{\"b\":1}",
                "[null,1]",
                "undefined",
                "undefined",
                "undefined",
                "s",
                "Symbol(s)",
                "true",
                "0",
                "99",
                "undefined",
                "E1:TypeError",
                "E2:TypeError",
                "E3:Cannot convert a Symbol value to a number",
                "E4:Cannot use 'in' operator to search for 'length' in Symbol(s)",
                "false",
                "Symbol(s)",
                "0",
                "E5:TypeError",
                "E6:TypeError"
            ]
        );
    }

    #[test]
    fn d0_sweep_s_fixes() {
        // Batch PAD: Error proto chain, accessor leak fixes
        // (JSON/assign/setter-only), Neg coercion, in_op numeric
        // keys, radix number parsing, toFixed rounding, -0 print.
        let (_v, out) = run(
            "console.log(new TypeError('x') instanceof Error);\nconsole.log(Object.getPrototypeOf(TypeError.prototype) === Error.prototype);\nconst o = {get x() { return 42; }};\nconsole.log(JSON.stringify(o));\nlet cnt = 0;\nconst src = {get y() { cnt++; return 7; }};\nconst tgt = {};\nObject.assign(tgt, src);\nconsole.log(cnt);\nconsole.log(tgt.y);\nconsole.log(cnt);\nconst so = {};\nObject.defineProperty(so, 'x', {set: function(v) {}});\nconsole.log(so.x);\nconsole.log(-'3');\nconsole.log(-null);\nconsole.log(0 in [10, 20]);\nconsole.log(Number('0b11'));\nconsole.log(Number('0xFFFFFFFFFFFFFFFF'));\nconsole.log((-2.5).toFixed(0));\nconsole.log((1e21).toFixed(2));\nconsole.log(Infinity.toFixed(2));\nconsole.log(-0);\n",
        );
        assert_eq!(
            out,
            vec![
                "true",
                "true",
                "{\"x\":42}",
                "1",
                "7",
                "1",
                "undefined",
                "-3",
                "-0",
                "true",
                "3",
                "18446744073709552000",
                "-3",
                "1e+21",
                "Infinity",
                "-0"
            ]
        );
    }

    #[test]
    fn d0_sweep_v3_instanceof_imul_descriptors() {
        // D0 sweep-v3 findings: Array/Function instanceof via their
        // intrinsic prototypes, Math.imul with JS ToInt32 (wrapping),
        // and the property-descriptor subset (attributes honored on
        // reads/writes/deletes/redefinition, enumerable filtering,
        // accessor descriptors). Expected output verified against Node.
        let (_v, out) = run(r#"console.log([] instanceof Array);
console.log(new Array(1) instanceof Array);
console.log((function(){}) instanceof Function);
console.log((()=>1) instanceof Function);
console.log({} instanceof Object);
console.log(Object.create(Array.prototype) instanceof Array);
console.log(5 instanceof Number);
console.log([] instanceof Object);
console.log((function(){}) instanceof Object);
function A(){}
function B(){}
B.prototype = Object.create(A.prototype);
B.prototype.constructor = B;
const b = new B();
console.log(b instanceof A);
console.log(b instanceof B);
console.log(b instanceof Object);
console.log(Math.imul(0xffffffff, 5));
console.log(Math.imul(3, 4));
console.log(Math.imul(-5, 12));
console.log(Math.imul(2**31, 2));
console.log(Math.imul(0.5, 2.5));
console.log(typeof Math.imul);
const im = Math.imul;
console.log(im(0xffffffff, 5));
const o = {};
Object.defineProperty(o, "x", { value: 1, writable: false, enumerable: false, configurable: false });
o.x = 2;
console.log(o.x);
console.log(delete o.x);
try { Object.defineProperty(o, "x", { value: 3 }); } catch (e) { console.log("redef:" + e.name); }
console.log(Object.keys(o).length);
console.log(JSON.stringify(o));
console.log(JSON.stringify(Object.getOwnPropertyDescriptor(o, "x")));
const a = [];
Object.defineProperty(a, "0", { value: 5, writable: false, enumerable: false, configurable: false });
a[0] = 9;
console.log(a[0], a.length);
console.log(delete a[0]);
console.log(JSON.stringify(a));
console.log(JSON.stringify(Object.keys(a)));
console.log(JSON.stringify(Object.getOwnPropertyDescriptor([1], "0")));
const fa = [1, 2];
Object.defineProperty(fa, "0", { enumerable: false });
let fs = "";
for (const k in fa) fs += k;
console.log(fs);
const ad = {};
Object.defineProperty(ad, "x", { get(){ return 1; }, configurable: true });
Object.defineProperty(ad, "x", { value: 2 });
ad.x = 3;
console.log(ad.x);
const p = {};
Object.defineProperty(p, "y", { get: function(){ return 42; }, enumerable: false, configurable: true });
const d = Object.getOwnPropertyDescriptor(p, "y");
console.log(typeof d.get, d.set, d.enumerable, d.configurable, "value" in d, "writable" in d);
console.log(p.y);
const q = {};
Object.defineProperty(q, "z", { value: 7, writable: true, enumerable: true, configurable: true });
q.z = 8;
console.log(q.z);
console.log(delete q.z);
let seen = "";
const e = {};
Object.defineProperty(e, "hidden", { value: 1, enumerable: false });
Object.defineProperty(e, "shown", { value: 2, enumerable: true });
for (const k in e) seen += k;
console.log(seen);
console.log(JSON.stringify(e));
console.log(Object.keys(e).join(","));
const r = {};
Object.defineProperty(r, "w", { value: 1, writable: false, configurable: false });
Object.defineProperty(r, "w", { value: 1 });
console.log(r.w);
"#);
        assert_eq!(
            out,
            vec![
                "true",
                "true",
                "true",
                "true",
                "true",
                "true",
                "false",
                "true",
                "true",
                "true",
                "true",
                "true",
                "-5",
                "12",
                "-60",
                "0",
                "0",
                "function",
                "-5",
                "1",
                "false",
                "redef:TypeError",
                "0",
                "{}",
                "{\"value\":1,\"writable\":false,\"enumerable\":false,\"configurable\":false}",
                "5 1",
                "false",
                "[5]",
                "[]",
                "{\"value\":1,\"writable\":true,\"enumerable\":true,\"configurable\":true}",
                "1",
                "2",
                "function undefined false true false false",
                "42",
                "8",
                "true",
                "shown",
                "{\"shown\":2}",
                "shown",
                "1"
            ]
        );
    }

    #[test]
    fn d0_array_join_null_elems() {
        // Batch PAC: JS join rendering — Null/Void elems -> "",
        // nested arrays recurse with ",".
        let (_v, out) = run(
            "console.log([1, null, 2].join(','));\nconsole.log([1, undefined, 2].join(','));\nconsole.log([[null, undefined], 3].join(';'));\nconsole.log([null].join());\nconsole.log([null, null].join('-'));\n",
        );
        assert_eq!(out, vec!["1,,2", "1,,2", ",;3", "", "-"]);
    }

    #[test]
    fn d0_array_isarray_exclusions() {
        // Batch PAB: FF30 excludes every non-array Arr-tagged
        // holder (RegExp/Buffer/Uint8Array/ArrayBuffer/Symbol)
        // and arguments objects (is-array corpus divergence).
        let (_v, out) = run(
            "console.log(Array.isArray([1]));\nconsole.log(Array.isArray(/x/));\nconsole.log(Array.isArray(Buffer.from('a')));\nconsole.log(Array.isArray(new Uint8Array(2)));\nconsole.log(Array.isArray((function() { return arguments; })(1, 2)));\nconsole.log(Array.isArray(Symbol('s')));\n",
        );
        assert_eq!(
            out,
            vec!["true", "false", "false", "false", "false", "false"]
        );
    }

    #[test]
    fn d0_tostring_tag_spoof() {
        // Batch PX: Object.prototype.toString honors a string
        // @@toStringTag (own or inherited); non-string tags fall
        // back to the builtin; intrinsic holders (Map) keep their
        // builtin tag despite assignment (non-writable proto tag).
        let (_v, out) = run(
            "const ots = Object.prototype.toString;\nconst fake = {};\nfake[Symbol.toStringTag] = 'Function';\nconsole.log(ots.call(fake));\nconst foo = {};\nfoo[Symbol.toStringTag] = 'Foo';\nconsole.log(ots.call(foo));\nconst num = {};\nnum[Symbol.toStringTag] = 42;\nconsole.log(ots.call(num));\nconst m = new Map();\nm[Symbol.toStringTag] = 'Foo';\nconsole.log(ots.call(m));\nconst proto = {};\nproto[Symbol.toStringTag] = 'Inherited';\nconsole.log(ots.call(Object.create(proto)));\nconsole.log(ots.call(Promise.resolve(1)));\n",
        );
        assert_eq!(
            out,
            vec![
                "[object Function]",
                "[object Foo]",
                "[object Object]",
                "[object Map]",
                "[object Inherited]",
                "[object Promise]"
            ]
        );
    }

    #[test]
    fn d0_weakmap_stage2_mark_prune() {
        // Batch OR: at quiescence, a cyclic key (k.self = k) and a
        // value->key chain die even though Stage-1 Rc::Weak tokens
        // stay alive through the self-cycle / the stored value.
        // The live (global-rooted) key's entry is retained.
        let out = anagama_syntax::parse_source(
            "const wm = new WeakMap();\nconst live = {};\nwm.set(live, 1);\n(function() { const k = {}; k.self = k; wm.set(k, 2); })();\n(function() { const k2 = {}; wm.set(k2, { ref: k2 }); })();\n",
        );
        let hard: Vec<_> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{:?}", hard);
        let m = lower_dyn(&out.module).unwrap();
        let mut vm = DynVm::new(&m);
        vm.call("main", &[]).unwrap();
        let total: usize = vm.weakmap_states.values().map(|es| es.len()).sum();
        assert_eq!(total, 1, "only the live-key entry survives mark-prune");
    }

    #[test]
    fn d0_eval_function_prototype_wedge() {
        // Batch FO: eval / Function / prototype constructs run in
        // D0 (the competitor rejects them); byte-parity vs Node is
        // pinned via D0_CASES in anagama-driver's test262 skeleton.
        let (_v, out) = run("let x = 10;\nconsole.log(eval(\"x+5\"));\nconsole.log(eval(5));\n");
        assert_eq!(out, vec!["15", "5"]);
        let (_v, out) =
            run("const f = new Function(\"x\", \"return x+1;\");\nconsole.log(f(41));\n");
        assert_eq!(out, vec!["42"]);
        let (_v, out) = run(
            "function F() {}\nF.prototype.greet = \"hi\";\nconsole.log(new F().greet);\nconsole.log(F === F);\n",
        );
        assert_eq!(out, vec!["hi", "true"]);
        // Syntax errors inside eval strings are explicit Errs,
        // never silent misexecutions.
        let out2 = anagama_syntax::parse_source("console.log(eval(\"1 +\"));\n");
        let m = lower_dyn(&out2.module).unwrap();
        let mut vm = DynVm::new(&m);
        assert!(vm.call("main", &[]).is_err());
    }

    #[test]
    fn d0_require_module_loading() {
        // Batch FR: relative require + module.exports in D0,
        // resolved through the host file map (SimHost).
        let out = anagama_syntax::parse_source(
            "const triple = require(\"./triple.js\");\nconsole.log(triple(14));\nconsole.log(Number.isInteger(3));\nconsole.log(Math.abs(-5));\n",
        );
        let m = lower_dyn(&out.module).unwrap();
        let host = anagama_host::SimHost::new(0).with_file(
            "/modtest/triple.js",
            "module.exports = function(x) { return x * 3; };\n",
        );
        let mut vm = DynVm::new(&m)
            .with_host(Box::new(host))
            .with_base_dir(std::path::PathBuf::from("/modtest"));
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["42", "true", "5"]);
        // Missing module is an explicit Err, never a silent Void.
        let out = anagama_syntax::parse_source("console.log(require(\"nope-xyz\"));\n");
        let m = lower_dyn(&out.module).unwrap();
        let host = anagama_host::SimHost::new(0);
        let mut vm = DynVm::new(&m).with_host(Box::new(host));
        let e = vm.call("main", &[]).unwrap_err();
        assert!(e.contains("Cannot find module"), "{e}");
    }

    #[test]
    fn d0_import_declarations() {
        // Batch FU: named/default/namespace imports desugar onto
        // the require substrate in the converter.
        let out = anagama_syntax::parse_source(
            "import { dbl } from \"./dep.js\";\nimport triple from \"./triple.js\";\nimport * as ns from \"./dep.js\";\nconsole.log(dbl(21));\nconsole.log(triple(14));\nconsole.log(ns.dbl(10));\n",
        );
        let m = lower_dyn(&out.module).unwrap();
        let host = anagama_host::SimHost::new(0)
            .with_file(
                "/modtest/dep.js",
                "module.exports = { dbl: function(x) { return x * 2; } };\n",
            )
            .with_file(
                "/modtest/triple.js",
                "module.exports = function(x) { return x * 3; };\n",
            );
        let mut vm = DynVm::new(&m)
            .with_host(Box::new(host))
            .with_base_dir(std::path::PathBuf::from("/modtest"));
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["42", "42", "20"]);
    }

    #[test]
    fn d0_esm_named_exports() {
        // Batch FW: ESM named exports (function declaration,
        // export const, export list) materialize on
        // module.exports in the converter, so importers via
        // require() see them.
        let out = anagama_syntax::parse_source(
            "import { dbl, k, seven } from \"./esmdep.js\";\nconsole.log(dbl(21));\nconsole.log(k);\nconsole.log(seven);\n",
        );
        let m = lower_dyn(&out.module).unwrap();
        let host = anagama_host::SimHost::new(0).with_file(
            "/modtest/esmdep.js",
            "export function dbl(x) { return x * 2; }\nexport const k = 5;\nconst hidden = 7;\nexport { hidden as seven };\n",
        );
        let mut vm = DynVm::new(&m)
            .with_host(Box::new(host))
            .with_base_dir(std::path::PathBuf::from("/modtest"));
        vm.call("main", &[]).unwrap();
        assert_eq!(vm.output, vec!["42", "5", "7"]);
    }

    #[test]
    fn d0_instanceof_rhs_must_be_callable() {
        let out = anagama_syntax::parse_source("console.log(5 instanceof 6);\n");
        let m = lower_dyn(&out.module).unwrap();
        let mut vm = DynVm::new(&m);
        let e = vm.call("main", &[]).unwrap_err();
        assert!(e.contains("RHS of instanceof is not callable"), "{e}");
    }

    #[test]
    fn d0_oob_local_is_err_not_panic() {
        // Hand-built malformed module: LoadLocal past the locals vec must
        // surface as a coded Err, not a panic (index-hardening audit).
        let m = DynModule {
            functions: vec![DynFn {
                name: "main".into(),
                params: vec![],
                locals: vec![],
                cell_locals: vec![],
                rest_index: None,
                this_offset: 0,
                non_constructible: false,
                strict: false,
                home_exports: None,
                code: vec![ByteInst::LoadLocal(3), ByteInst::Return],
            }],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
        };
        let mut vm = DynVm::new(&m);
        let err = vm.call("main", &[]).unwrap_err();
        assert!(err.contains("out of bounds"), "{err}");

        let m = DynModule {
            functions: vec![DynFn {
                name: "main".into(),
                params: vec!["x".into()],
                locals: vec!["x".into()],
                cell_locals: vec![],
                rest_index: None,
                this_offset: 0,
                non_constructible: false,
                strict: false,
                home_exports: None,
                code: vec![
                    ByteInst::ConstNum(1.0),
                    ByteInst::StoreLocal(2),
                    ByteInst::Return,
                ],
            }],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
        };
        let mut vm = DynVm::new(&m);
        let err = vm.call("main", &[Value::Num(9.0)]).unwrap_err();
        assert!(err.contains("out of bounds"), "{err}");

        // Excess call arguments are ignored (JS-like), not a panic.
        let m = DynModule {
            functions: vec![DynFn {
                name: "main".into(),
                params: vec!["x".into()],
                locals: vec!["x".into()],
                cell_locals: vec![],
                rest_index: None,
                this_offset: 0,
                non_constructible: false,
                strict: false,
                home_exports: None,
                code: vec![ByteInst::LoadLocal(0), ByteInst::Return],
            }],
            globals: vec![],
            globals_var: vec![],
            shapes: vec![],
            shape_kinds: Default::default(),
        };
        let mut vm = DynVm::new(&m);
        let v = vm
            .call("main", &[Value::Num(7.0), Value::Num(8.0), Value::Num(9.0)])
            .unwrap();
        assert!(matches!(v, Value::Num(x) if x == 7.0), "{v:?}");
    }

    #[test]
    fn d0_fib_and_loops() {
        let (_, lines) = run(
            "function fib(n) { if (n < 2) { return n; } return fib(n - 1) + fib(n - 2); }\nconsole.log(fib(15));\n",
        );
        assert_eq!(lines, vec!["610"]);
    }

    #[test]
    fn d0_call_depth_and_fuel_pins() {
        // Unbounded recursion Errs with call-depth (never a
        // native stack-overflow abort — Batch DV regression pin:
        // the guard used to sit above the overflow threshold).
        let out = anagama_syntax::parse_source("function f() { return f(); }\nconsole.log(f());\n");
        let m = lower_dyn(&out.module).unwrap();
        let mut vm = DynVm::new(&m);
        let e = vm.call("main", &[]).unwrap_err();
        assert!(e.contains("call depth"), "got: {e}");
        // Infinite loop trips the step fuel deterministically.
        let out = anagama_syntax::parse_source("while (true) {}\n");
        let m = lower_dyn(&out.module).unwrap();
        let mut vm = DynVm::new(&m);
        let e = vm.call("main", &[]).unwrap_err();
        assert!(e.contains("step limit"), "got: {e}");
        // Depth just under the limit still computes.
        let (_, lines) =
            run("function f(n) { return n <= 0 ? 0 : f(n - 1) + 1; }\nconsole.log(f(100));\n");
        assert_eq!(lines, vec!["100"]);
    }

    #[test]
    fn d0_big_stack_deep_recursion() {
        // Default thread: depth >128 Errs cleanly (DV pin).
        // On the big-stack helper the same program recurses
        // thousands deep and returns the exact count.
        let out = anagama_syntax::parse_source(
            "function f(n) { return n <= 0 ? 0 : f(n - 1) + 1; }\nconsole.log(f(5000));\n",
        );
        let m = lower_dyn(&out.module).unwrap();
        let lines: Vec<String> = on_big_stack(&m, |mut vm| {
            let r = vm.call("main", &[]);
            let out = vm.output.clone();
            match r {
                Ok(_) => out,
                Err(e) => vec![format!("ERR {e}")],
            }
        });
        assert_eq!(lines, vec!["5000"]);
        // Just under the 20000 limit succeeds; beyond it Errs.
        let out = anagama_syntax::parse_source(
            "function f(n) { return n <= 0 ? 0 : f(n - 1) + 1; }\nconsole.log(f(15000));\n",
        );
        let m = lower_dyn(&out.module).unwrap();
        let lines: Vec<String> = on_big_stack(&m, |mut vm| {
            let r = vm.call("main", &[]);
            let out = vm.output.clone();
            match r {
                Ok(_) => out,
                Err(e) => vec![format!("ERR {e}")],
            }
        });
        assert_eq!(lines, vec!["15000"]);
        let out = anagama_syntax::parse_source(
            "function f(n) { return n <= 0 ? 0 : f(n - 1) + 1; }\nconsole.log(f(25000));\n",
        );
        let m = lower_dyn(&out.module).unwrap();
        let lines: Vec<String> = on_big_stack(&m, |mut vm| {
            let r = vm.call("main", &[]);
            let out = vm.output.clone();
            match r {
                Ok(_) => out,
                Err(e) => vec![format!("ERR {e}")],
            }
        });
        assert_eq!(lines, vec!["ERR D0 call depth exceeded"]);
    }

    #[test]
    fn d0_lowering_error_pins() {
        // Every errors.push site in D0 lowering Errs explicitly
        // (never a silent drop): JSON.parse arity, break to
        // unknown label, break outside loop, continue to a
        // non-loop label.
        let err_of = |src: &str| -> String {
            let out = anagama_syntax::parse_source(src);
            lower_dyn(&out.module).unwrap_err().join(";")
        };
        let e = err_of("function f() { return JSON.parse(\"{}\", null); }\n");
        assert!(e.contains("JSON.parse arity"), "got: {e}");
        let e = err_of("foo: while (true) { break bar; }\n");
        assert!(e.contains("unknown label"), "got: {e}");
        let e = err_of("function f() { break; }\n");
        assert!(e.contains("break outside loop"), "got: {e}");
        let e = err_of("foo: { continue foo; }\n");
        assert!(e.contains("non-loop label"), "got: {e}");
    }

    #[test]
    fn d0_array_hof_live_iteration() {
        // HOFs capture length once and read each index live; a callback
        // may mutate (or re-enter) the array. find visits absent indices
        // as undefined and returns the pre-callback value; filter keeps
        // the pre-callback element; sort writes back per index and keeps
        // a tail appended by the comparator.
        let (_v, out) = run(
            "let a = [1, 2, 3];\nconst m = a.map(function (x, i) { if (i === 0) a[2] = 99; return x; });\nconsole.log('map=' + m.join(','));\nlet h = [1, , 3];\nconst hm = h.map(function (x, i) { if (i === 0) h[1] = 22; return x; });\nconsole.log('hole=' + hm.join(',') + ':' + (1 in hm));\nlet b = [1, 2, 3, 4];\nconst seen = [];\nb.forEach(function (x, i) { seen.push(x); if (i === 1) b.length = 2; });\nconsole.log('forEach=' + seen.join(','));\nlet c = [1, 2, 3];\nconst f = c.filter(function (x, i) { if (i === 0) c[0] = 99; return true; });\nconsole.log('filter=' + f.join(',') + ':' + c.join(','));\nlet d = [1, 2, 3];\nconst found = d.find(function (x, i) { if (i === 0) delete d[1]; return x === undefined; });\nconsole.log('find=' + found);\nlet e = [1, 2, 3];\nconst sum = e.reduce(function (acc, x, i) { if (i === 0) delete e[2]; return acc + x; }, 0);\nconsole.log('reduce=' + sum);\nlet g = [1, 2, 3];\nconst nested = [];\ng.forEach(function (x, i) { nested.push(x); g.forEach(function () { if (i === 0) g[2] = 99; }); });\nconsole.log('nested=' + nested.join(','));\nlet s = [3, 1, 2];\nlet pushed = false;\ns.sort(function (p, q) { if (!pushed) { pushed = true; s.push(7); } return p - q; });\nconsole.log('sort=' + s.join(','));\n",
        );
        assert_eq!(
            out,
            vec![
                "map=1,2,99",
                "hole=1,22,3:true",
                "forEach=1,2",
                "filter=1,2,3:99,2,3",
                "find=undefined",
                "reduce=3",
                "nested=1,2,99",
                "sort=1,2,3,7",
            ]
        );
    }

    #[test]
    fn d0_as_any_cast() {
        // TS `as any` casts convert away in anagama-syntax; D0 then
        // executes the underlying value dynamically. (Node .mjs
        // cannot parse `as`, so this pin is DynVm vs recorded
        // oracle; oracle verified via node -e on the cast-free
        // equivalent: 42 / number.)
        let (_, lines) = run(
            "function f() { const x = 41 as any; console.log(x + 1); console.log(typeof x); }\nconsole.log(f());\n",
        );
        assert_eq!(lines, vec!["42", "number", "undefined"]);
    }

    #[test]
    fn d0_sweep_v3_fixes() {
        // D0 sweep v3: var hoisting, numeric delete key, Array.of,
        // inverse-hyperbolic Math, ++/-- ToNumeric, native log10/log2.
        let (_v, out) = run(
            r#"console.log((function(){ var r = typeof x + ':' + x; var x = 5; return r + ':' + x; })());
var u = {}; u[1] = 'a'; u[2] = 'b';
console.log(delete u[1], Object.keys(u).join(','));
console.log(JSON.stringify(Array.of(1, 'x', undefined)), Array.of().length, Array.of(3).length);
console.log(Math.asinh(0), Math.acosh(1), Math.atanh(0));
console.log(Object.is(Math.asinh(-0), -0));
console.log(Math.acosh(0.5), Math.atanh(1), Math.atanh(-1));
console.log(Math.asinh(1), Math.acosh(2), Math.atanh(0.9));
var s = '5'; var r = s++; console.log(r, s, typeof s);
var t = '5'; var q = ++t; console.log(q, t, typeof t);
var z = '5'; var w = z--; console.log(w, z, typeof z);
var bad = 'x'; bad++; console.log(bad, typeof bad);
var o = { x: '5' }; o.x++; console.log(o.x, typeof o.x);
var a = [1]; a[0]++; console.log(a[0], typeof a[0]);
var b = true; b++; console.log(b, typeof b);
var nn = null; nn++; console.log(nn, typeof nn);
console.log((function(){ var x = '5'; var y = x++; return y + ':' + x + ':' + typeof x; })());
console.log((function(){ var x = '5'; var y = ++x; return y + ':' + x; })());
console.log(Math.log10(1e21), Math.log10(0.5), Math.log10(2));
console.log(Math.log2(3), Math.log2(5));
"#,
        );
        assert_eq!(
            out,
            vec![
                "undefined:undefined:5",
                "true 2",
                "[1,\"x\",null] 0 1",
                "0 0 0",
                "true",
                "NaN Infinity -Infinity",
                "0.881373587019543 1.3169578969248166 1.4722194895832204",
                "5 6 number",
                "6 6 number",
                "5 4 number",
                "NaN number",
                "6 number",
                "2 number",
                "2 number",
                "1 number",
                "5:6:number",
                "6:6",
                "21 -0.3010299956639812 0.3010299956639812",
                "1.584962500721156 2.321928094887362",
            ]
        );
    }

    #[test]
    fn d0_regexp_sticky_and_flags() {
        // Sticky `y` anchors at lastIndex; flags are validated and
        // normalized to canonical order. Expected output from Node.
        let (_v, out) = run(r#"const r = /a/y;
console.log(r.test("ba") + ":" + r.lastIndex);
r.lastIndex = 1;
console.log(r.test("ba") + ":" + r.lastIndex);
console.log(r.test("ba") + ":" + r.lastIndex);
const rg = /a/gy;
let m;
const hits = [];
while ((m = rg.exec("aaba")) !== null) { hits.push(m[0] + "@" + m.index + ":" + rg.lastIndex); }
console.log(hits.join(","));
console.log("baaa".replace(/a/y, "X"));
console.log("aaa".replace(/a/y, "X"));
console.log("aaba".replace(/a/gy, "X"));
console.log(new RegExp("a", "ig").flags);
console.log(new RegExp("a", "ygim").flags);
console.log(/a/ygi.flags);
function t(f) { try { f(); return "no"; } catch (e) { return e.name; } }
console.log(t(() => new RegExp("a", "z")));
console.log(t(() => new RegExp("a", "gg")));
console.log(t(() => new RegExp("a", "uv")));
console.log(t(() => new RegExp("[", "u")));
console.log(new RegExp(/a/gi, undefined).flags);
console.log(new RegExp(/a/gi, "").flags);
console.log(new RegExp("a", "u").flags);
console.log(new RegExp("\\p{L}", "u").test("x"));
"#);
        assert_eq!(
            out,
            vec![
                "false:0",
                "true:2",
                "false:0",
                "a@0:1,a@1:2",
                "baaa",
                "Xaa",
                "XXba",
                "gi",
                "gimy",
                "giy",
                "SyntaxError",
                "SyntaxError",
                "SyntaxError",
                "SyntaxError",
                "gi",
                "",
                "u",
                "true",
            ]
        );
    }

    #[test]
    fn d0_tagged_template_raw_and_string_raw() {
        let (v, out) = run(r#"
function tag(s, x) {
  return [s.raw[0], s[0] === "a\nb", s.length, s.raw.length, Array.isArray(s), Array.isArray(s.raw), x].join(",");
}
console.log(tag`a\nb${7}c`);
console.log(String.raw`a\nb${1}c`);
console.log(String.raw`\u0041`);
function bad(s) {
  return [s[0] === undefined, s.raw[0]].join(",");
}
console.log(bad`\unicode`);
console.log(String.raw({ raw: ["x", "y"] }, 5));
console.log(String.raw`plain`);
"#);
        assert!(matches!(v, Value::Void), "{v:?}");
        assert_eq!(
            out,
            vec![
                r"a\nb,true,2,2,true,true,7",
                r"a\nb1c",
                r"\u0041",
                r"true,\unicode",
                "x5y",
                "plain",
            ]
        );
    }

    #[test]
    fn d0_map_set_foreach_live_and_object_assign_matrix() {
        // D0 collection/object semantics. Map/Set forEach iterate the
        // live internal list (delete current/future, add, clear); thisArg
        // is forwarded and sloppy callees box primitive this values.
        // Object.assign ToObjects primitive targets and copies string
        // index properties. Expected output verified against Node 26.
        let (_v, out) = run(
            r#"function show(label, fn) { try { console.log(label + ':OK:' + String(fn())); } catch (e) { console.log(label + ':CAUGHT:' + e.name); } }
const m1 = new Map([['a',1],['b',2],['c',3]]);
const seen1 = [];
m1.forEach(function(v,k){ seen1.push(k); if (k === 'a') m1.delete('b'); });
console.log('map-del-future:' + seen1.join(','));
const m2 = new Map([['a',1],['b',2],['c',3]]);
const seen2 = [];
m2.forEach(function(v,k){ seen2.push(k); if (k === 'a') m2.delete('a'); });
console.log('map-del-current:' + seen2.join(','));
const m3 = new Map([['a',1]]);
const seen3 = [];
m3.forEach(function(v,k){ seen3.push(k); if (k === 'a') m3.set('b',2); });
console.log('map-add:' + seen3.join(','));
const m4 = new Map([['a',1],['b',2],['c',3]]);
const seen4 = [];
m4.forEach(function(v,k){ seen4.push(k); if (k === 'a') m4.clear(); });
console.log('map-clear:' + seen4.join(','));
const s1 = new Set([1,2,3]);
const sseen = []; s1.forEach(function(v){ sseen.push(v); if (v === 1) s1.delete(2); });
console.log('set-del-future:' + sseen.join(','));
const s2 = new Set([1]);
const sseen2 = []; s2.forEach(function(v){ sseen2.push(v); if (v === 1) s2.add(2); });
console.log('set-add:' + sseen2.join(','));
new Map([['a',1]]).forEach(function(){ console.log('map-this-obj:' + this.tag); }, {tag:'T'});
new Set([1]).forEach(function(){ console.log('set-this-obj:' + this.tag); }, {tag:'S'});
new Map([['a',1]]).forEach(function(){ console.log('map-this-num-sloppy:' + typeof this); }, 5);
new Map([['a',1]]).forEach(function(){ 'use strict'; console.log('map-this-num-strict:' + typeof this + ':' + this); }, 5);
const n = Object.assign(5, {a:1});
console.log('assign-num:' + typeof n + ':' + n.a + ':' + (n == 5) + ':' + String(n));
const st = Object.assign('x', {a:1});
console.log('assign-str:' + typeof st + ':' + st[0] + ':' + st.length + ':' + st.a);
const b = Object.assign(true, {a:1});
console.log('assign-bool:' + typeof b + ':' + b.a + ':' + (b == true) + ':' + String(b));
console.log('assign-str-src:' + JSON.stringify(Object.assign({}, 'ab')));
console.log('assign-arr-src:' + JSON.stringify(Object.assign({}, [7,8])));
console.log('assign-num-src:' + JSON.stringify(Object.assign({}, 42)));
console.log('assign-order:' + JSON.stringify(Object.assign({}, 'ab', [1])));
show('assign-null', () => Object.assign(null, {a:1}));
show('assign-undef', () => Object.assign(undefined, {a:1}));
console.log('assign-target-only:' + typeof Object.assign(7) + ':' + String(Object.assign(7)));
"#,
        );
        assert_eq!(
            out,
            vec![
                "map-del-future:a,c",
                "map-del-current:a,b,c",
                "map-add:a,b",
                "map-clear:a",
                "set-del-future:1,3",
                "set-add:1,2",
                "map-this-obj:T",
                "set-this-obj:S",
                "map-this-num-sloppy:object",
                "map-this-num-strict:number:5",
                "assign-num:object:1:true:5",
                "assign-str:object:x:1:1",
                "assign-bool:object:1:true:true",
                "assign-str-src:{\"0\":\"a\",\"1\":\"b\"}",
                "assign-arr-src:{\"0\":7,\"1\":8}",
                "assign-num-src:{}",
                "assign-order:{\"0\":1,\"1\":\"b\"}",
                "assign-null:CAUGHT:TypeError",
                "assign-undef:CAUGHT:TypeError",
                "assign-target-only:object:7",
            ]
        );
    }
}
