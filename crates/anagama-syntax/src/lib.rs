//! `anagama-syntax`: wraps real oxc_parser + oxc_semantic (ADR-31 pipeline front).
//! Converts the sealed M1 subset to an owned AST with stable NodeIds and
//! computes the ADR-30 interface hash from explicit export types.

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write as _;

/// Encode an oxc string literal value into the internal JS string
/// encoding: literal `U+E000` doubles as the escape, and a lone
/// surrogate unit becomes `U+E000` followed by `U+E800 + d`.
macro_rules! encode_js_literal {
    ($chars:expr) => {{
        let mut out = String::new();
        for c in $chars {
            match c.to_char() {
                Some('\u{E000}') => {
                    out.push('\u{E000}');
                    out.push('\u{E000}');
                }
                Some(ch) => out.push(ch),
                None => {
                    out.push('\u{E000}');
                    out.push(char::from_u32(0xE800 + (c.to_u32() - 0xD800)).unwrap_or('\u{FFFD}'));
                }
            }
        }
        out
    }};
}

fn encode_js_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        out.push(c);
        if c == '\u{E000}' {
            out.push(c);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TyExpr {
    Num,
    Bool,
    Str,
    Void,
    Any,
    Named(String),
    Obj(Vec<(String, TyExpr)>),
    Union(Vec<TyExpr>),
    Arr(Box<TyExpr>),
    /// Function type carrying its return type; parameter types are not
    /// needed by the sealed/T0 tiers (calls are dynamically dispatched).
    Fn(Box<TyExpr>),
    /// String/numeric literal type, e.g. `"a"` in a tag field.
    Literal(String),
}

impl std::fmt::Display for TyExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TyExpr::Num => write!(f, "number"),
            TyExpr::Bool => write!(f, "boolean"),
            TyExpr::Str => write!(f, "string"),
            TyExpr::Void => write!(f, "void"),
            TyExpr::Any => write!(f, "any"),
            TyExpr::Named(n) => write!(f, "{n}"),
            TyExpr::Literal(s) => write!(f, "\"{s}\""),
            TyExpr::Arr(t) => match **t {
                TyExpr::Fn(_) | TyExpr::Union(_) => write!(f, "({t})[]"),
                _ => write!(f, "{t}[]"),
            },
            TyExpr::Fn(ret) => write!(f, "(...) => {ret}"),
            TyExpr::Union(ts) => {
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        write!(f, " | ")?;
                    }
                    if matches!(t, TyExpr::Fn(_)) {
                        write!(f, "({t})")?;
                    } else {
                        write!(f, "{t}")?;
                    }
                }
                Ok(())
            }
            TyExpr::Obj(fields) => {
                write!(f, "{{")?;
                for (n, t) in fields {
                    write!(f, " {n}: {t};")?;
                }
                write!(f, " }}")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOpKind {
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
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Pow,
    Instanceof,
    LooseEq,
    LooseNe,
    In,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogAssignOp {
    And,
    Or,
    Nullish,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MemberKey {
    Field(String),
    Index(Box<Expr>),
}

/// One step of an optional chain (`a?.b`, `a?.[k]`, `a?.()`,
/// plus the regular `.b` / `[k]` / `()` links that follow an
/// optional link before the chain ends).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ChainStep {
    /// `.name` / `?.name`. `keep_recv` preserves the receiver
    /// below the property value for an immediately following call
    /// (`obj?.m()` keeps `obj` as `this`).
    Field {
        name: String,
        optional: bool,
        keep_recv: bool,
    },
    /// `[idx]` / `?.[idx]`.
    Index {
        index: Box<Expr>,
        optional: bool,
        keep_recv: bool,
    },
    /// `(args)` / `?.(args)`.
    Call {
        args: Vec<Expr>,
        optional: bool,
        has_recv: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Num(f64),
    /// BigInt literal `123n` (decimal digits of the exact value;
    /// parsed by the lowering tiers that support BigInt).
    BigInt(String),
    Str(String),
    Bool(bool),
    Ident(String),
    BinOp(BinOpKind, Box<Expr>, Box<Expr>),
    UnaryNeg(Box<Expr>),
    UnaryPlus(Box<Expr>),
    UnaryNot(Box<Expr>),
    /// `~x` (BigInt-aware: ToNumeric then bitwise NOT).
    UnaryBitNot(Box<Expr>),
    /// `x++` / `++x` / `x--` / `--x` (delta +-1.0, prefix flag).
    IncDec {
        name: String,
        delta: f64,
        prefix: bool,
    },
    /// Member update: `obj.field++`, `obj[idx]--`, prefix forms.
    IncDecMember {
        obj: Box<Expr>,
        key: MemberKey,
        delta: f64,
        prefix: bool,
    },
    Call(Box<Expr>, Vec<Expr>),
    /// Spread element inside a call argument list (dynamic spreads;
    /// static array-literal spreads expand at conversion).
    Spread(Box<Expr>),
    /// `new callee(args)` — user constructors (D0).
    New(Box<Expr>, Vec<Expr>),
    /// `delete expr` (D0).
    Delete(Box<Expr>),
    /// Assignment as an expression: target = value (value result).
    AssignVal(Box<Expr>, Box<Expr>),
    /// Array-literal elision hole `[1,,3]` (Batch PAF).
    Hole,
    /// Template substitution with string-hint coercion
    /// (Batch PAH; only from convert_template, never tagged).
    TemplateString(Box<Expr>),
    /// `await expr` (Batch GS): only inside async functions,
    /// desugared at conversion; dyn lowering Errs leftovers.
    Await(Box<Expr>),
    /// `yield expr` / `yield* expr` (PAH57 generator functions):
    /// suspends the frame, evaluating to the value sent by the next
    /// `next(v)`; `delegate` forwards to a nested iterator.
    Yield {
        argument: Option<Box<Expr>>,
        delegate: bool,
    },
    /// RegExp literal (Batch FT): pattern + flags source text.
    RegExp {
        pattern: String,
        flags: String,
    },
    /// Comma/sequence expression (Batch FT): evaluates each,
    /// yields the last.
    Sequence(Vec<Expr>),
    /// Logical assignment as an expression (single-eval lowering):
    /// target &&= v / target ||= v / target ??= v.
    LogicalAssign {
        target: Box<Expr>,
        op: LogAssignOp,
        value: Box<Expr>,
    },
    /// `typeof expr`.
    Typeof(Box<Expr>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    ObjectLit(Vec<(String, Expr)>),
    ArrayLit(Vec<Expr>),
    /// `expr as T`
    TypeCast(Box<Expr>, TyExpr),
    /// Ternary `c ? a : b`
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `left && right` / `left || right` (`and` is true for `&&`).
    /// Lowered with single evaluation of `left` (no ternary desugar).
    Logical {
        and: bool,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// `left ?? right` (nullish coalescing): keeps `left` unless it
    /// is null/undefined, otherwise evaluates `right`.
    Nullish {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// Optional chain `base?.a.b(...)`: a chain of member/index/call
    /// steps where any `optional` step short-circuits the remaining
    /// chain to `undefined` when its receiver is nullish.
    OptionalChain {
        base: Box<Expr>,
        steps: Vec<ChainStep>,
    },
    /// Function expression / arrow: params (names only) + body statements.
    /// Concise arrow bodies become a synthetic single Return.
    FnExpr {
        params: Vec<String>,
        body: Vec<Stmt>,
        rest: Option<usize>,
        defaults: Vec<Option<Expr>>,
        /// True for arrow functions (lexical `this`, not constructible).
        arrow: bool,
        /// Strict-mode code (own `'use strict'` prologue or inherited
        /// from an enclosing strict function/module): `this` is not
        /// coerced to the global object.
        strict: bool,
        /// Explicit `name` for Function.prototype.name (class methods;
        /// None lets the tier infer or fall back to an anonymous name).
        name: Option<String>,
        /// Original source slice (Function.prototype.toString), None
        /// for synthetic functions produced by desugaring.
        source: Option<String>,
    },
    /// Generator function expression (`function* () {}`, `method*`
    /// shorthand): wraps the ordinary [`Expr::FnExpr`] the converter
    /// built; D0 lowers it to a resumable frame.
    GeneratorFnExpr(Box<Expr>),
    /// Async function expression kept with its `await`s (async-frame
    /// lowering): wraps the [`Expr::FnExpr`] the converter built.
    AsyncFnExpr(Box<Expr>),
    /// Identifier lookup inside a `with` body (D0): check `obj` (a
    /// synthetic local holding the ToObject with-binding) for `name`
    /// first, otherwise evaluate `fallback` (a lexical reference or the
    /// next enclosing with lookup). Serves as both a read and an
    /// assignment target.
    WithRef {
        name: String,
        obj: String,
        fallback: Box<Expr>,
    },
    /// `x++` / `--x` inside a `with` body over a dynamic [`Expr::WithRef`]
    /// target (single-eval read/update/write).
    WithUpdate {
        target: Box<Expr>,
        delta: f64,
        prefix: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StmtKind {
    VarDecl {
        name: String,
        ty: Option<TyExpr>,
        init: Expr,
        /// True for `var` declarations (hoisted: reads before
        /// the declaration statement yield undefined, not TDZ).
        is_var: bool,
    },
    Assign {
        target: Expr,
        value: Expr,
    },
    ExprStmt(Expr),
    Return(Option<Expr>),
    If {
        cond: Expr,
        then: Vec<Stmt>,
        els: Vec<Stmt>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    For {
        init: Box<Stmt>,
        cond: Expr,
        update: Box<Stmt>,
        body: Vec<Stmt>,
    },
    /// `for (const k in coll) body` — binds `name` to each key (string
    /// index for arrays). Desugared per-tier (D0 lowers to an index
    /// loop with IntToStr; sealed TIR rejects it explicitly).
    ForIn {
        name: String,
        /// True for a `var` head (or an existing assignment target):
        /// one shared binding, no per-iteration capture. False for
        /// `let`/`const` heads (per-iteration binding, TDZ before the
        /// loop).
        is_var: bool,
        coll: Box<Expr>,
        body: Vec<Stmt>,
    },
    Block(Vec<Stmt>),
    Break,
    Continue,
    /// `label: stmt` — labels resolve at lowering time (D0 named
    /// contexts; D1 inherits via bytecode jumps).
    Labeled {
        label: String,
        body: Box<Stmt>,
    },
    LabeledBreak(String),
    /// Nested function declaration `function name(params) { body }`
    /// (hoisted to block entry in D0 lowering; recursion through the
    /// declared name is unsupported — see STATUS Batch BA).
    FnDecl {
        name: String,
        params: Vec<String>,
        body: Vec<Stmt>,
        rest: Option<usize>,
        defaults: Vec<Option<Expr>>,
        /// Strict-mode code (see [`Expr::FnExpr`]).
        strict: bool,
        /// Generator declaration (`function* name(...)`).
        #[serde(default)]
        generator: bool,
        /// Async function kept with its `await`s (async-frame lowering).
        #[serde(default)]
        is_async: bool,
        /// Original source slice (`function name(...) {...}`).
        source: Option<String>,
    },
    LabeledContinue(String),
    Throw(Expr),
    /// Initialize an already-predeclared shared cell (async segment
    /// desugar). Unlike `Assign` this is a declaration store: it clears
    /// the TDZ without the TDZ-write check, so a read before it throws.
    SharedInit {
        name: String,
        value: Expr,
    },
    TryCatch {
        body: Vec<Stmt>,
        param: Option<String>,
        catch_body: Vec<Stmt>,
    },
    /// `try { body } finally { finalizer }` (D0). try/catch/finally nests:
    /// the body is a single TryCatch statement and the finalizer runs on
    /// every exit (normal, throw, return, break, continue).
    TryFinally {
        body: Vec<Stmt>,
        finalizer: Vec<Stmt>,
    },
    /// `with (obj) body` (D0, sloppy mode only). `name` is a synthetic
    /// local holding the ToObject view of `obj`; identifier references
    /// converted inside the body carry [`Expr::WithRef`] chains against
    /// it. Strict-mode code rejects the syntax before conversion.
    With {
        obj: Expr,
        name: String,
        body: Vec<Stmt>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stmt {
    pub id: u32,
    pub kind: StmtKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FunctionDecl {
    pub node_id: u32,
    pub name: String,
    pub params: Vec<(String, Option<TyExpr>)>,
    /// Index of the rest parameter in params, if any.
    pub rest: Option<usize>,
    /// Per-param default expressions (parallel to params).
    pub defaults: Vec<Option<Expr>>,
    pub ret: Option<TyExpr>,
    pub body: Vec<Stmt>,
    pub exported: bool,
    /// Strict-mode function code (`'use strict'` prologue or an
    /// enclosing strict context).
    pub strict: bool,
    /// Generator function (`function*`): D0 runs it as a resumable
    /// frame; other tiers reject it.
    #[serde(default)]
    pub generator: bool,
    /// Async function kept with its `await`s (async-frame lowering).
    #[serde(default)]
    pub is_async: bool,
    /// Original source slice (Function.prototype.toString).
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeAlias {
    pub node_id: u32,
    pub name: String,
    pub ty: TyExpr,
    pub exported: bool,
}

/// 1-based source position (line, UTF-16 column), matching V8 stack
/// frame positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLoc {
    pub line: u32,
    pub column: u32,
}

/// Source positions for D0 `Error.stack` frames: function declarations
/// keyed by their (declared) name, and call/new sites keyed by the
/// enclosing function name and callee display label in source order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SourceSpanTable {
    pub functions: Vec<(String, SourceLoc)>,
    pub calls: Vec<(String, String, SourceLoc)>,
    /// Statement id -> start position, for D0 line coverage.
    #[serde(default)]
    pub statements: Vec<(u32, SourceLoc)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SyntaxModule {
    pub functions: Vec<FunctionDecl>,
    pub aliases: Vec<TypeAlias>,
    /// Top-level statements (lowered into synthetic `main`).
    pub toplevel: Vec<Stmt>,
    /// Module toplevel is strict (`'use strict'` directive, or ESM
    /// source type inferred from module syntax).
    pub strict: bool,
    /// The module has an `export default` (D0 desugars it to a
    /// `module.exports` assignment; dynamic import uses this to build
    /// the `{ default }` namespace).
    #[serde(default)]
    pub has_default_export: bool,
    /// The default export coexists with named value exports, so it is
    /// materialized as the `module.exports.default` property instead of
    /// replacing the whole exports surface.
    #[serde(default)]
    pub default_export_named: bool,
    /// oxc resolved this source as module code (ESM), as opposed to a
    /// script/CommonJS source. Dynamic import uses it to choose between
    /// the ESM namespace and the CJS `{ default, ...named }` synthesis.
    #[serde(default)]
    pub is_module: bool,
    /// Module top-level contains `await` outside any function (ESM TLA);
    /// the synthetic toplevel entry runs as an async frame.
    #[serde(default)]
    pub has_tla: bool,
    /// Filesystem path of the module when parsed from a file (import.meta).
    #[serde(default)]
    pub module_path: Option<String>,
    /// Live ESM import bindings for D0 (unique local -> namespace temp,
    /// imported property; None for a namespace import).
    #[serde(default)]
    pub live_imports: Vec<(String, String, Option<String>)>,
    /// Static ESM dependency specifiers (import / export-from / export *),
    /// used by require()'s transitive top-level-await graph check.
    #[serde(default)]
    pub static_imports: Vec<String>,
    /// Source positions for D0 stack frames (function declarations and
    /// call sites; recorded during conversion, spans only where oxc
    /// gives them).
    #[serde(default)]
    pub source_spans: SourceSpanTable,
}

impl SyntaxModule {
    pub fn function(&self, name: &str) -> Option<&FunctionDecl> {
        self.functions.iter().find(|f| f.name == name)
    }
    pub fn alias(&self, name: &str) -> Option<&TypeAlias> {
        self.aliases.iter().find(|a| a.name == name)
    }
    /// ADR-30: syntactic hash of the declaration surface (explicit export types).
    pub fn interface_hash(&self) -> String {
        let mut canon = String::new();
        for f in self.functions.iter().filter(|f| f.exported) {
            let _ = write!(canon, "fn {}(", f.name);
            for (i, (n, t)) in f.params.iter().enumerate() {
                if i > 0 {
                    canon.push(';');
                }
                match t {
                    Some(t) => {
                        let _ = write!(canon, "{n}:{t}");
                    }
                    None => {
                        let _ = write!(canon, "{n}:<implicit>");
                    }
                }
            }
            match &f.ret {
                Some(t) => {
                    let _ = writeln!(canon, "):{t}");
                }
                None => canon.push_str("):<implicit>\n"),
            }
        }
        for a in self.aliases.iter().filter(|a| a.exported) {
            let _ = writeln!(canon, "type {} = {};", a.name, a.ty);
        }
        fnv1a_hex(canon.as_bytes())
    }
}

pub fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

pub struct ParseOutcome {
    pub module: SyntaxModule,
    pub semantic_diagnostics: Vec<String>,
    pub errors: Vec<String>,
}

/// How `for-of` is desugared. D0 runs the iterator protocol
/// (`Symbol.iterator`/`next`/`done`/`value`, with IteratorClose);
/// the D1/LIR subset still lowers the legacy index loop (PAH51).
/// T0 has no Symbol/method-call surface but does have a native
/// iterator value, so it drives the same steps through dedicated ops
/// (`NativeProtocol`, PAH52).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ForOfLowering {
    #[default]
    IteratorProtocol,
    IndexLoop,
    NativeProtocol,
}

/// How `async` functions are lowered. `Desugar` is the promise-chain CPS
/// transform; `KeepAwait` leaves `await` nodes and marks the function
/// async so the D0 VM runs it as a promise-backed frame.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum AsyncLowering {
    #[default]
    Desugar,
    KeepAwait,
}

struct Ctx {
    next_id: u32,
    for_of: ForOfLowering,
    async_lowering: AsyncLowering,
    /// Converter recursion depth (Batch DY): deeply nested
    /// expressions/statements (e.g. 3000-term binop chains)
    /// overflowed the native stack before this guard existed.
    depth: usize,
    errors: Vec<String>,
    /// Lexical scopes for shadow-renaming (Batch BG): each scope maps
    /// original -> unique name; only names shadowing an enclosing
    /// binding are renamed (`x__s<N>`), everything else is identity.
    scopes: Vec<Vec<(String, String)>>,
    scope_seq: u32,
    /// Current code is strict (module directive, enclosing function
    /// directive, or an enclosing strict function).
    strict: bool,
    /// Innermost class element context (Batch PAH51): while converting
    /// a method body or field initializer, `super` desugars through the
    /// top entry into ordinary member/call expressions (D0 lowers
    /// classes to constructor functions, so there is no class op).
    class_stack: Vec<ClassCtx>,
    /// Number of `super(...)` constructor calls emitted so far (Batch
    /// PAH51): lets class lowering place field initializers right after
    /// the super call in a derived constructor.
    super_calls: usize,
    /// Lexically-scoped private names of the classes being converted
    /// (Batch PAH52), innermost class last. Each entry maps `#x` to the
    /// hidden property name that stores it; nested classes can read an
    /// enclosing class's private members, and inner names shadow outer.
    private_stack: Vec<Vec<(String, String)>>,
    /// Original source text, for Function.prototype.toString slices.
    source: String,
    /// T0 method-shorthand hoist: the sealed TIR tier has no function-value
    /// expression, so object-literal methods become top-level functions plus
    /// a function reference. Drained into the module after conversion.
    hoisted: Vec<FunctionDecl>,
    /// Live ESM import bindings for D0: unique local name ->
    /// (namespace temp name, imported property, None for namespace).
    /// Reads of a live binding are rewritten to member reads on the
    /// namespace temp, so mutations in the exporting module stay live
    /// (Node's module namespace accessors).
    live_imports: Vec<(String, String, Option<String>)>,
    /// Hoisted function declaration names (module + default function
    /// declarations), so `typeof f` before the declaration does not
    /// fold to "undefined".
    fn_decls: Vec<String>,
    /// Path of the module being converted (import.meta.url/dirname).
    module_path: Option<String>,
    /// Recorded source positions for D0 stack frames.
    source_spans: SourceSpanTable,
    /// Enclosing source function names (innermost last), for attributing
    /// call sites to the frame that contains them.
    fn_ctx: Vec<String>,
    /// Active `with` environments (innermost last): (synthetic object
    /// local, lexical-scope depth at entry). Identifier conversions check
    /// these before resolving outer bindings.
    with_stack: Vec<(String, usize)>,
    /// Binding metadata keyed by unique local name: (declaring scope
    /// depth, lexical binding that shadows an enclosing `with`). `var`
    /// bindings live in the variable environment outside a `with`
    /// object, so they are marked non-lexical here.
    binding_info: HashMap<String, (usize, bool)>,
    /// Later parameter bindings while converting a parameter pattern's
    /// default expressions: references to them are TDZ at runtime.
    destr_tdz: Vec<String>,
}

/// Class element context for `super` desugar (Batch PAH51): the local
/// bound to the superclass value (None for a class without `extends`)
/// and whether the current element is static.
struct ClassCtx {
    super_name: Option<String>,
    is_static: bool,
    /// Object-literal method home object: `super` base is the home
    /// object's prototype rather than a superclass prototype.
    home_object: bool,
}

impl Ctx {
    fn id(&mut self) -> u32 {
        let i = self.next_id;
        self.next_id += 1;
        i
    }
    /// Source text covered by an oxc span, for
    /// Function.prototype.toString. None when the span is empty or not
    /// on UTF-8 boundaries.
    fn span_text(&self, span: oxc_span::Span) -> Option<String> {
        let s = self
            .source
            .get(span.start as usize..span.end as usize)?
            .to_string();
        if s.is_empty() { None } else { Some(s) }
    }
    fn err(&mut self, msg: impl Into<String>) {
        self.errors.push(msg.into());
    }
    /// 1-based line and UTF-16 column of a byte offset in the source.
    fn loc_of(&self, span: oxc_span::Span) -> SourceLoc {
        let upto = &self.source.as_bytes()[..span.start.min(self.source.len() as u32) as usize];
        let mut line = 1u32;
        let mut line_start = 0usize;
        for (i, b) in upto.iter().enumerate() {
            if *b == b'\n' {
                line += 1;
                line_start = i + 1;
            }
        }
        let column = self
            .source
            .get(line_start..(span.start as usize).min(self.source.len()))
            .map(|s| s.chars().map(|c| c.len_utf16()).sum::<usize>() as u32 + 1)
            .unwrap_or(1);
        SourceLoc { line, column }
    }
    fn push_fn_ctx(&mut self, name: &str) {
        self.fn_ctx.push(name.to_string());
    }
    fn pop_fn_ctx(&mut self) {
        self.fn_ctx.pop();
    }
    fn record_fn_loc(&mut self, name: &str, span: oxc_span::Span) {
        let loc = self.loc_of(span);
        self.source_spans.functions.push((name.to_string(), loc));
    }
    /// Record a call/new site under the nearest enclosing named
    /// function (or the module toplevel). Unknown callee shapes are
    /// skipped; the table is a hint for D0 stack positions only.
    fn record_call_site(&mut self, callee: &Expression<'_>, span: oxc_span::Span) {
        let label = match callee {
            Expression::Identifier(id) => id.name.to_string(),
            Expression::StaticMemberExpression(m) => m.property.name.to_string(),
            Expression::PrivateFieldExpression(m) => m.field.name.to_string(),
            Expression::Super(_) => "super".to_string(),
            _ => return,
        };
        let caller = self
            .fn_ctx
            .last()
            .cloned()
            .unwrap_or_else(|| "__anagama_toplevel__".to_string());
        let loc = self.loc_of(span);
        self.source_spans.calls.push((caller, label, loc));
    }
    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }
    fn pop_scope(&mut self) {
        self.scopes.pop();
    }
    /// Is `name` declared in any live scope? (Batch GL:
    /// distinguishes declared TDZ bindings from undeclared
    /// references for the typeof guard desugar.)
    fn is_declared(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.iter().any(|(o, _)| o == name))
    }

    fn resolve(&self, name: &str) -> String {
        for scope in self.scopes.iter().rev() {
            if let Some((_, unique)) = scope.iter().find(|(o, _)| o == name) {
                return unique.clone();
            }
        }
        name.to_string()
    }
    /// Live import binding for a resolved (unique) local name, if any.
    fn live_import(&self, unique: &str) -> Option<(String, Option<String>)> {
        self.live_imports
            .iter()
            .find(|(u, _, _)| u == unique)
            .map(|(_, tmp, field)| (tmp.clone(), field.clone()))
    }
    /// Make `name` visible in the current scope without shadow-renaming.
    /// `var` is function-scoped: a declaration in a try body is visible to
    /// its catch/finally and after the statement, sharing one binding.
    fn ensure_visible(&mut self, name: &str) {
        if self.is_declared(name) {
            return;
        }
        if let Some(cur) = self.scopes.last_mut() {
            cur.push((name.to_string(), name.to_string()));
        }
    }
    /// Declare `name` in the current scope; renames only when an
    /// enclosing scope already binds the name (shadowing).
    fn declare(&mut self, name: &str) -> String {
        if let Some(cur) = self.scopes.last()
            && let Some((_, unique)) = cur.iter().find(|(o, _)| o == name)
        {
            return unique.clone();
        }
        let shadowed = self.scopes[..self.scopes.len().saturating_sub(1)]
            .iter()
            .any(|s| s.iter().any(|(o, _)| o == name));
        // Also rename when `name` collides with an existing UNIQUE
        // (generated) name in any live scope — e.g. the user writes
        // `x__s0` after a shadowed `x` was renamed to `x__s0`.
        let collides_unique = self
            .scopes
            .iter()
            .any(|s| s.iter().any(|(_, uniq)| uniq == name));
        // Batch FR: user-declared `module`/`Number`/`Math`
        // always rename away, reserving the plain names for the
        // CJS pseudo-global and builtin globals in dyn lowering.
        let forced = name == "undefined"
            || name == "Infinity"
            || name == "NaN"
            || name == "module"
            || name == "Number"
            || name == "Math"
            || name == "Array"
            || name == "isFinite"
            || name == "isNaN"
            || name == "parseFloat"
            || name == "parseInt"
            || name == "encodeURIComponent"
            || name == "decodeURIComponent"
            || name == "encodeURI"
            || name == "decodeURI"
            || name == "String"
            || name == "Object"
            || name == "Error"
            || name == "AggregateError"
            || name == "TypeError"
            || name == "RangeError"
            || name == "SyntaxError"
            || name == "ReferenceError"
            || name == "URIError"
            || name == "Boolean"
            || name == "BigInt"
            || name == "process"
            || name == "Buffer"
            || name == "RegExp"
            || name == "Promise"
            || name == "Map"
            || name == "Set"
            || name == "WeakMap"
            || name == "WeakSet"
            || name == "WeakRef"
            || name == "Iterator"
            || name == "FinalizationRegistry"
            || name == "Function"
            || name == "Date"
            || name == "Reflect"
            || name == "global"
            || name == "globalThis"
            || name == "Symbol"
            || name == "ArrayBuffer"
            || name == "ArrayBuffer"
            || name == "queueMicrotask"
            || name == "crypto"
            || name == "structuredClone"
            || name == "Uint8Array"
            || name == "Int8Array"
            || name == "Uint8ClampedArray"
            || name == "Int16Array"
            || name == "Uint16Array"
            || name == "Int32Array"
            || name == "Uint32Array"
            || name == "Float32Array"
            || name == "Float64Array"
            || name == "escape"
            || name == "unescape"
            || name == "setTimeout"
            || name == "setImmediate"
            || name == "clearImmediate"
            || name == "clearTimeout"
            || name == "setInterval"
            || name == "clearInterval"
            || name == "EventTarget"
            || name == "Event"
            || name == "exports";
        let unique = if forced && !collides_unique {
            format!("{name}__user")
        } else if shadowed || collides_unique || forced {
            // Skip suffixes already taken by any original or unique
            // name in scope (a user variable literally named
            // `x__s0` must never collide with a generated rename).
            loop {
                let u = format!("{name}__s{}", self.scope_seq);
                self.scope_seq += 1;
                let taken = self
                    .scopes
                    .iter()
                    .any(|s| s.iter().any(|(o, uniq)| o == &u || uniq == &u));
                if !taken {
                    break u;
                }
            }
        } else {
            name.to_string()
        };
        if let Some(cur) = self.scopes.last_mut() {
            cur.push((name.to_string(), unique.clone()));
        }
        let depth = self.scopes.len().saturating_sub(1);
        self.binding_info
            .entry(unique.clone())
            .or_insert((depth, true));
        unique
    }
    /// Mark a declared binding as `var`/function-scoped: a `with` object
    /// on the scope chain shadows it (the binding lives in the variable
    /// environment outside the with environment).
    fn mark_var(&mut self, unique: &str) {
        if let Some(info) = self.binding_info.get_mut(unique) {
            info.1 = false;
        }
    }
    /// Build a dynamic lookup chain for `name` when `with` scopes are
    /// active and no lexical binding introduced inside those with bodies
    /// shadows them. `for_read` maps live ESM imports to their namespace
    /// member expression; assignment targets use the plain binding.
    fn with_lookup(&self, name: &str, for_read: bool) -> Option<Expr> {
        if self.with_stack.is_empty() {
            return None;
        }
        let found = self.scopes.iter().enumerate().rev().find_map(|(i, s)| {
            s.iter()
                .find(|(orig, _)| orig == name)
                .map(|(_, unique)| (i, unique.clone()))
        });
        let mut objs: Vec<String> = Vec::new();
        for (obj, depth) in self.with_stack.iter().rev() {
            if let Some((scope_idx, unique)) = &found {
                let (decl_depth, lexical) = self
                    .binding_info
                    .get(unique)
                    .copied()
                    .unwrap_or((*scope_idx, true));
                if lexical && decl_depth >= *depth {
                    break;
                }
            }
            objs.push(obj.clone());
        }
        if objs.is_empty() {
            return None;
        }
        let fallback = match &found {
            Some((_, unique)) if for_read => {
                if let Some((tmp, field)) = self.live_import(unique) {
                    match field {
                        Some(f) => Expr::Member(Box::new(Expr::Ident(tmp)), f.clone()),
                        None => Expr::Ident(tmp),
                    }
                } else {
                    Expr::Ident(unique.clone())
                }
            }
            Some((_, unique)) => Expr::Ident(unique.clone()),
            None => Expr::Ident(name.to_string()),
        };
        let mut expr = fallback;
        for obj in objs.iter().rev() {
            expr = Expr::WithRef {
                name: name.to_string(),
                obj: obj.clone(),
                fallback: Box::new(expr),
            };
        }
        Some(expr)
    }
    /// Resolve an identifier or assignment target, honoring active
    /// `with` scopes before lexical resolution.
    fn resolve_ident(&self, name: &str, for_read: bool) -> Expr {
        if let Some(e) = self.with_lookup(name, for_read) {
            return e;
        }
        if for_read {
            let unique = self.resolve(name);
            if let Some((tmp, field)) = self.live_import(&unique) {
                return match field {
                    Some(f) => Expr::Member(Box::new(Expr::Ident(tmp)), f.clone()),
                    None => Expr::Ident(tmp),
                };
            }
            Expr::Ident(unique)
        } else {
            Expr::Ident(self.resolve(name))
        }
    }
}

/// Parse + convert TS/JS source to the syntax IR.
///
/// Stack contract: the oxc parser and this converter recurse
/// with AST nesting depth. The converter Errs cleanly past
/// 512 nesting levels (MAX_NESTING_DEPTH), and a lexical pre-scan
/// rejects sources whose delimiter/prefix/ternary nesting exceeds
/// the same bound before oxc runs, so deep inputs cannot overflow
/// the caller's stack. Statements with huge flat expression trees
/// (e.g. very long left-deep binop chains) are still bounded by the
/// converter's depth guard; callers on constrained threads may also
/// use a large stack (the CLI does; see anagama_lower_dyn::on_big_stack
/// for the D0 execution analogue).
/// `module.exports.<exported> = <local>` statement (Batch FW:
/// ESM named exports materialize on the CJS exports object so
/// importers via require() see them).
fn exports_assign_stmt(ctx: &mut Ctx, exported: &str, local: Expr) -> Stmt {
    Stmt {
        id: ctx.id(),
        kind: StmtKind::ExprStmt(Expr::AssignVal(
            Box::new(Expr::Member(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident("module".to_string())),
                    "exports".to_string(),
                )),
                exported.to_string(),
            )),
            Box::new(local),
        )),
    }
}

/// Does this module have named value exports (not just type-only ones)?
/// `export default` uses it to decide whether the default must live as a
/// `default` property beside the named exports or may replace the surface.
fn has_named_value_exports(body: &[Statement<'_>]) -> bool {
    body.iter().any(|s| match s {
        Statement::ExportDeclaration(e) => matches!(
            &e.declaration,
            Declaration::FunctionDeclaration(_)
                | Declaration::VariableDeclaration(_)
                | Declaration::ClassDeclaration(_)
        ),
        Statement::ExportNamedDeclaration(d) => !d.specifiers.is_empty(),
        Statement::ExportFromDeclaration(d) => !d.specifiers.is_empty(),
        Statement::ExportAllDeclaration(_) => true,
        _ => false,
    })
}

/// `export default value`: a plain `module.exports = value`, or the
/// `module.exports.default = value` property when named exports also
/// exist (so they survive on the exports surface).
fn default_export_stmt(ctx: &mut Ctx, value: Expr, merged_with_named: bool) -> Stmt {
    if merged_with_named {
        return exports_assign_stmt(ctx, "default", value);
    }
    Stmt {
        id: ctx.id(),
        kind: StmtKind::ExprStmt(Expr::AssignVal(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("module".to_string())),
                "exports".to_string(),
            )),
            Box::new(value),
        )),
    }
}

fn module_export_name(n: &ModuleExportName<'_>) -> String {
    match n {
        ModuleExportName::IdentifierName(id) => id.name.to_string(),
        ModuleExportName::IdentifierReference(r) => r.name.to_string(),
        ModuleExportName::StringLiteral(l) => encode_js_literal!(l.value.chars()),
    }
}

/// Tokens the CJS named-export scanner cares about. Numbers and other
/// literals exist only to give the regex/division heuristic a context.
#[derive(Debug, Clone, PartialEq)]
enum CjsTok {
    Ident(String),
    Str(String),
    Num,
    Punct(char),
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$' || (!c.is_ascii() && c.is_alphabetic())
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || (!c.is_ascii() && c.is_alphanumeric())
}

/// Very small JS tokenizer for CJS export detection. It skips comments,
/// strings, template text and regex literals so patterns inside them
/// never count as exports, but tokenizes `${ ... }` substitutions: their
/// code is real JS and cjs-module-lexer sees exports inside it.
fn cjs_tokens(src: &str) -> Vec<CjsTok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out: Vec<CjsTok> = Vec::new();
    let mut i = 0;
    cjs_scan(&chars, &mut i, &mut out, false);
    out
}

/// Scan tokens until EOF, or (inside a template substitution) the `}`
/// that closes it. `brace_depth` tracks nested `{}` so an object literal
/// inside `${ ... }` does not end the substitution early.
fn cjs_scan(chars: &[char], i: &mut usize, out: &mut Vec<CjsTok>, in_subst: bool) {
    let mut brace_depth = 0usize;
    while *i < chars.len() {
        let c = chars[*i];
        if in_subst && c == '}' && brace_depth == 0 {
            *i += 1;
            return;
        }
        if c.is_whitespace() {
            *i += 1;
            continue;
        }
        if c == '/' && chars.get(*i + 1) == Some(&'/') {
            while *i < chars.len() && chars[*i] != '\n' {
                *i += 1;
            }
            continue;
        }
        if c == '/' && chars.get(*i + 1) == Some(&'*') {
            *i += 2;
            while *i + 1 < chars.len() && !(chars[*i] == '*' && chars[*i + 1] == '/') {
                *i += 1;
            }
            *i = (*i + 2).min(chars.len());
            continue;
        }
        if c == '\'' || c == '"' {
            let quote = c;
            *i += 1;
            let mut s = String::new();
            while *i < chars.len() {
                let ch = chars[*i];
                if ch == '\\' {
                    if let Some(&n) = chars.get(*i + 1) {
                        s.push(n);
                    }
                    *i += 2;
                } else if ch == quote {
                    *i += 1;
                    break;
                } else {
                    s.push(ch);
                    *i += 1;
                }
            }
            out.push(CjsTok::Str(s));
            continue;
        }
        if c == '`' {
            *i += 1;
            while *i < chars.len() {
                match chars[*i] {
                    '\\' => *i += 2,
                    '`' => {
                        *i += 1;
                        break;
                    }
                    '$' if chars.get(*i + 1) == Some(&'{') => {
                        *i += 2;
                        cjs_scan(chars, i, out, true);
                    }
                    _ => *i += 1,
                }
            }
            continue;
        }
        if c == '/' && regex_can_start(out.last()) {
            *i += 1;
            let mut in_class = false;
            while *i < chars.len() {
                match chars[*i] {
                    '\\' => *i += 2,
                    '[' => {
                        in_class = true;
                        *i += 1;
                    }
                    ']' => {
                        in_class = false;
                        *i += 1;
                    }
                    '/' if !in_class => {
                        *i += 1;
                        while *i < chars.len() && is_ident_continue(chars[*i]) {
                            *i += 1;
                        }
                        break;
                    }
                    '\n' => break,
                    _ => *i += 1,
                }
            }
            continue;
        }
        if is_ident_start(c) {
            let start = *i;
            *i += 1;
            while *i < chars.len() && is_ident_continue(chars[*i]) {
                *i += 1;
            }
            out.push(CjsTok::Ident(chars[start..*i].iter().collect()));
            continue;
        }
        if c.is_ascii_digit() {
            *i += 1;
            while *i < chars.len()
                && (chars[*i].is_ascii_alphanumeric() || chars[*i] == '.' || chars[*i] == '_')
            {
                *i += 1;
            }
            out.push(CjsTok::Num);
            continue;
        }
        if in_subst {
            match c {
                '{' => brace_depth += 1,
                '}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
        out.push(CjsTok::Punct(c));
        *i += 1;
    }
}

/// `/` starts a regex literal (not division) after an operator, opening
/// delimiter, keyword or at the start of the source.
fn regex_can_start(prev: Option<&CjsTok>) -> bool {
    match prev {
        None => true,
        Some(CjsTok::Punct(p)) => "=(:,[{;!&|?+-*%^~<>".contains(*p),
        Some(CjsTok::Ident(id)) => matches!(
            id.as_str(),
            "return"
                | "typeof"
                | "case"
                | "delete"
                | "void"
                | "new"
                | "in"
                | "of"
                | "instanceof"
                | "do"
                | "else"
                | "yield"
                | "await"
        ),
        _ => false,
    }
}

fn tok_ident(t: Option<&CjsTok>, name: &str) -> bool {
    matches!(t, Some(CjsTok::Ident(n)) if n == name)
}

fn tok_punct(t: Option<&CjsTok>, p: char) -> bool {
    matches!(t, Some(CjsTok::Punct(c)) if *c == p)
}

fn push_cjs_name(names: &mut Vec<String>, name: &str) {
    if !name.is_empty() && !names.iter().any(|n| n == name) {
        names.push(name.to_string());
    }
}

/// `.<name> =` / `["<name>"] =` after an exports base. Returns the name.
fn cjs_member_target(toks: &[CjsTok], j: usize) -> Option<String> {
    if tok_punct(toks.get(j), '.')
        && let Some(CjsTok::Ident(name)) = toks.get(j + 1)
        && tok_punct(toks.get(j + 2), '=')
        && !tok_punct(toks.get(j + 3), '=')
        && !tok_punct(toks.get(j + 3), '>')
    {
        return Some(name.clone());
    }
    if tok_punct(toks.get(j), '[')
        && let Some(CjsTok::Str(name)) = toks.get(j + 1)
        && tok_punct(toks.get(j + 2), ']')
        && tok_punct(toks.get(j + 3), '=')
        && !tok_punct(toks.get(j + 4), '=')
    {
        return Some(name.clone());
    }
    None
}

/// Leading shorthand properties of `module.exports = { ... }`:
/// `{ a, b, method() {} }` yields a, b, method; parsing stops at the
/// first non-shorthand property, matching cjs-module-lexer.
fn cjs_object_shorthand(toks: &[CjsTok], mut j: usize, names: &mut Vec<String>) {
    loop {
        let Some(CjsTok::Ident(name)) = toks.get(j) else {
            return;
        };
        match toks.get(j + 1) {
            Some(CjsTok::Punct(',')) => {
                push_cjs_name(names, name);
                j += 2;
            }
            Some(CjsTok::Punct('}')) => {
                push_cjs_name(names, name);
                return;
            }
            Some(CjsTok::Punct('(')) => {
                push_cjs_name(names, name);
                return;
            }
            Some(CjsTok::Punct(':')) => {
                // cjs-module-lexer reports a leading `name: function`
                // property (and stops at the first property it does
                // not recognize as a named export).
                if matches!(toks.get(j + 2), Some(CjsTok::Ident(f)) if f == "function") {
                    push_cjs_name(names, name);
                }
                return;
            }
            Some(CjsTok::Ident(_)) => {
                // cjs-module-lexer quirk for method prefixes:
                // `{ async m() {} }` reports `async` and `{ set x(v) {} }`
                // reports `set`, while `{ get x() {} }` reports nothing.
                // Match it so import() names agree with Node.
                if name == "async" || name == "set" {
                    push_cjs_name(names, name);
                }
                return;
            }
            _ => return,
        }
    }
}

/// Static named exports of a CommonJS module, in the spirit of Node's
/// `cjs-module-lexer`: `exports.name =`, `module.exports.name =`,
/// `exports["name"] =`, and the leading shorthand properties of
/// `module.exports = { name, method() {} }`. The values are read from the
/// final `module.exports` surface by the caller.
pub fn cjs_named_exports(source: &str) -> Vec<String> {
    let toks = cjs_tokens(source);
    let mut names: Vec<String> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if tok_ident(toks.get(i), "exports") {
            if let Some(name) = cjs_member_target(&toks, i + 1) {
                push_cjs_name(&mut names, &name);
            }
        } else if tok_ident(toks.get(i), "Object")
            && tok_punct(toks.get(i + 1), '.')
            && tok_ident(toks.get(i + 2), "defineProperty")
            && tok_punct(toks.get(i + 3), '(')
        {
            // cjs-module-lexer also sees
            // `Object.defineProperty(exports, "name", ...)` (and the
            // module.exports receiver).
            let mut j = i + 4;
            let receiver = if tok_ident(toks.get(j), "exports") {
                j += 1;
                true
            } else if tok_ident(toks.get(j), "module")
                && tok_punct(toks.get(j + 1), '.')
                && tok_ident(toks.get(j + 2), "exports")
            {
                j += 3;
                true
            } else {
                false
            };
            if receiver
                && tok_punct(toks.get(j), ',')
                && let Some(CjsTok::Str(name)) = toks.get(j + 1)
            {
                push_cjs_name(&mut names, name);
            }
        } else if tok_ident(toks.get(i), "module")
            && tok_punct(toks.get(i + 1), '.')
            && tok_ident(toks.get(i + 2), "exports")
        {
            if tok_punct(toks.get(i + 3), '=') && tok_punct(toks.get(i + 4), '{') {
                cjs_object_shorthand(&toks, i + 5, &mut names);
            } else if let Some(name) = cjs_member_target(&toks, i + 3) {
                push_cjs_name(&mut names, &name);
            }
        }
        i += 1;
    }
    names
}

/// The directive prologue contains `'use strict'` (string identity,
/// not just any expression statement). oxc hoists directives out of
/// `statements` into their own list.
fn has_use_strict(directives: &[Directive<'_>]) -> bool {
    directives
        .iter()
        .any(|d| d.directive.as_str() == "use strict")
}

pub fn parse_source(source: &str) -> ParseOutcome {
    parse_source_with_for_of(source, ForOfLowering::IteratorProtocol)
}

/// Parse keeping `async` functions as async frames (`await` nodes kept)
/// for the D0 VM's native frame driver.
pub fn parse_source_keep_await(source: &str) -> ParseOutcome {
    parse_source_with_type_opts(
        source,
        SourceType::ts(),
        ForOfLowering::IteratorProtocol,
        AsyncLowering::KeepAwait,
        None,
    )
}

/// Parse with an explicit `for-of` desugar flavor (PAH51): the D1/LIR
/// subset passes [`ForOfLowering::IndexLoop`] to keep the legacy index
/// loop it can lower.
pub fn parse_source_with_for_of(source: &str, for_of: ForOfLowering) -> ParseOutcome {
    parse_source_with_type(source, SourceType::ts(), for_of)
}

/// Module kind implied by a path and its nearest package.json.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathModuleKind {
    /// No explicit extension or package.json `type`: oxc infers module vs
    /// script from the source text.
    Unambiguous,
    /// ESM: module code, strict even without a directive.
    Module,
    /// CommonJS: script code, sloppy unless directed.
    CommonJs,
}

/// Nearest package.json `type` for `path`, walking up from its directory.
/// The nearest package.json wins even when it has no `type` (Node stops
/// there; it does not keep climbing).
pub fn nearest_package_type(path: &std::path::Path) -> Option<String> {
    const MAX_PACKAGE_JSON_BYTES: u64 = 8 * 1024 * 1024;
    let mut dir = path.parent();
    while let Some(d) = dir {
        let pj = d.join("package.json");
        let small = std::fs::metadata(&pj)
            .ok()
            .is_some_and(|m| m.len() <= MAX_PACKAGE_JSON_BYTES);
        if small && let Ok(text) = std::fs::read_to_string(&pj) {
            let parsed: serde_json::Value = serde_json::from_str(&text).ok()?;
            return match parsed.get("type") {
                Some(serde_json::Value::String(t)) => Some(t.clone()),
                _ => None,
            };
        }
        dir = d.parent();
    }
    None
}

/// Extension wins (`.mjs`/`.mts` module, `.cjs`/`.cts` script); otherwise
/// the nearest package.json `type` decides.
pub fn module_kind(path: &std::path::Path, package_type: Option<&str>) -> PathModuleKind {
    match path.extension().and_then(std::ffi::OsStr::to_str) {
        Some("mjs" | "mts") => return PathModuleKind::Module,
        Some("cjs" | "cts") => return PathModuleKind::CommonJs,
        _ => {}
    }
    match package_type {
        Some("module") => PathModuleKind::Module,
        Some("commonjs") => PathModuleKind::CommonJs,
        _ => PathModuleKind::Unambiguous,
    }
}

/// Path-implied module kind, reading the nearest package.json from disk.
pub fn module_kind_for_path(path: &std::path::Path) -> PathModuleKind {
    module_kind(path, nearest_package_type(path).as_deref())
}

/// Parse a file whose module kind is implied by its path: `.mjs`/`.mts`
/// are always modules (ESM is strict even without import/export) and
/// `.cjs`/`.cts` are always scripts. Other extensions read the nearest
/// package.json `type`, keeping oxc's unambiguous inference when absent.
pub fn parse_source_with_path(source: &str, path: &std::path::Path) -> ParseOutcome {
    parse_source_with_path_for_of(source, path, ForOfLowering::IteratorProtocol)
}

/// Path-implied source type plus an explicit `for-of` desugar flavor.
pub fn parse_source_with_path_for_of(
    source: &str,
    path: &std::path::Path,
    for_of: ForOfLowering,
) -> ParseOutcome {
    parse_source_with_module_kind_opts(
        source,
        module_kind_for_path(path),
        for_of,
        AsyncLowering::Desugar,
        Some(path.to_string_lossy().to_string()),
    )
}

/// Parse with an explicit module kind (used by callers whose filesystem is
/// behind a host capability rather than `std::fs`, e.g. D0 `require`).
pub fn parse_source_with_module_kind(
    source: &str,
    kind: PathModuleKind,
    for_of: ForOfLowering,
) -> ParseOutcome {
    parse_source_with_module_kind_opts(source, kind, for_of, AsyncLowering::Desugar, None)
}

/// Module-kind parse keeping `async` functions as frames (D0 loaders),
/// carrying the module's path for `import.meta`.
pub fn parse_source_with_module_kind_keep_await(
    source: &str,
    kind: PathModuleKind,
    for_of: ForOfLowering,
    path: Option<&std::path::Path>,
) -> ParseOutcome {
    parse_source_with_module_kind_opts(
        source,
        kind,
        for_of,
        AsyncLowering::KeepAwait,
        path.map(|p| p.to_string_lossy().to_string()),
    )
}

fn parse_source_with_module_kind_opts(
    source: &str,
    kind: PathModuleKind,
    for_of: ForOfLowering,
    async_lowering: AsyncLowering,
    module_path: Option<String>,
) -> ParseOutcome {
    let source_type = match kind {
        PathModuleKind::Unambiguous => SourceType::ts(),
        PathModuleKind::Module => SourceType::ts().with_module(true),
        PathModuleKind::CommonJs => SourceType::ts().with_commonjs(true),
    };
    parse_source_with_type_opts(source, source_type, for_of, async_lowering, module_path)
}

/// Path-implied source type keeping `async` functions as frames (D0).
pub fn parse_source_with_path_keep_await(source: &str, path: &std::path::Path) -> ParseOutcome {
    parse_source_with_module_kind_opts(
        source,
        module_kind_for_path(path),
        ForOfLowering::IteratorProtocol,
        AsyncLowering::KeepAwait,
        Some(path.to_string_lossy().to_string()),
    )
}

fn parse_source_with_type(
    source: &str,
    source_type: SourceType,
    for_of: ForOfLowering,
) -> ParseOutcome {
    parse_source_with_type_opts(source, source_type, for_of, AsyncLowering::Desugar, None)
}

/// Conservative lexical pre-scan for constructs that make the oxc
/// parser recurse deeply before the converter's depth guard can run:
/// nested delimiters, unary/prefix chains and conditional chains.
/// Runs in O(source length); any bracket or operator inside strings,
/// comments and template raw text is ignored.
fn source_nesting_exceeds(src: &str, limit: usize) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum ScanMode {
        Code(Option<usize>),
        Template,
    }
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut prefix = 0usize;
    let mut ternary = 0usize;
    let mut modes = vec![ScanMode::Code(None)];
    while i < n {
        let c = b[i];
        match *modes.last().unwrap() {
            ScanMode::Template => {
                if c == b'\\' {
                    i = (i + 2).min(n);
                } else if c == b'`' {
                    modes.pop();
                    i += 1;
                } else if c == b'$' && i + 1 < n && b[i + 1] == b'{' {
                    modes.push(ScanMode::Code(Some(depth)));
                    i += 2;
                } else {
                    i += 1;
                }
            }
            ScanMode::Code(expr_base) => {
                if c == b'/' && i + 1 < n && b[i + 1] == b'/' {
                    i += 2;
                    while i < n && b[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
                    i += 2;
                    while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                        i += 1;
                    }
                    i = (i + 2).min(n);
                    continue;
                }
                if c == b'\'' || c == b'"' {
                    let q = c;
                    i += 1;
                    while i < n {
                        if b[i] == b'\\' {
                            i = (i + 2).min(n);
                        } else if b[i] == q {
                            i += 1;
                            break;
                        } else if b[i] == b'\n' {
                            break;
                        } else {
                            i += 1;
                        }
                    }
                    prefix = 0;
                    continue;
                }
                if c == b'`' {
                    modes.push(ScanMode::Template);
                    i += 1;
                    prefix = 0;
                    continue;
                }
                if c.is_ascii_whitespace() {
                    i += 1;
                    continue;
                }
                if c == b'(' || c == b'[' || c == b'{' {
                    depth += 1;
                    if depth > limit {
                        return true;
                    }
                    prefix = 0;
                    i += 1;
                    continue;
                }
                if c == b')' || c == b']' || c == b'}' {
                    if c == b'}'
                        && let Some(base) = expr_base
                        && depth == base
                    {
                        modes.pop();
                        i += 1;
                        prefix = 0;
                        continue;
                    }
                    depth = depth.saturating_sub(1);
                    prefix = 0;
                    i += 1;
                    continue;
                }
                if c.is_ascii_alphabetic() || c == b'_' || c == b'$' || c >= 0x80 {
                    let start = i;
                    i += 1;
                    while i < n {
                        let d = b[i];
                        if d.is_ascii_alphanumeric() || d == b'_' || d == b'$' || d >= 0x80 {
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    let w = &src[start..i];
                    if matches!(w, "typeof" | "void" | "delete" | "await" | "yield" | "new") {
                        prefix += 1;
                        if prefix > limit {
                            return true;
                        }
                    } else {
                        prefix = 0;
                    }
                    continue;
                }
                if c.is_ascii_digit() {
                    while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                        i += 1;
                    }
                    prefix = 0;
                    continue;
                }
                if c == b'!' || c == b'~' || c == b'+' || c == b'-' {
                    prefix += 1;
                    if prefix > limit {
                        return true;
                    }
                    i += 1;
                    continue;
                }
                if c == b'?' {
                    if i + 1 < n && b[i + 1] == b'?' {
                        i += 2;
                        continue;
                    }
                    if i + 1 < n && b[i + 1] == b'.' {
                        i += 2;
                        continue;
                    }
                    ternary += 1;
                    if ternary > limit {
                        return true;
                    }
                    i += 1;
                    continue;
                }
                if c == b';' || c == b',' {
                    ternary = 0;
                }
                prefix = 0;
                i += 1;
            }
        }
    }
    false
}

fn parse_source_with_type_opts(
    source: &str,
    source_type: SourceType,
    for_of: ForOfLowering,
    async_lowering: AsyncLowering,
    module_path: Option<String>,
) -> ParseOutcome {
    if source_nesting_exceeds(source, MAX_NESTING_DEPTH) {
        return ParseOutcome {
            module: SyntaxModule {
                module_path: module_path.clone(),
                ..SyntaxModule::default()
            },
            semantic_diagnostics: Vec::new(),
            errors: vec![format!(
                "parse: source nested too deeply (max {MAX_NESTING_DEPTH})"
            )],
        };
    }
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, source, source_type).parse();
    let mut ctx = Ctx {
        next_id: 0,
        for_of,
        async_lowering,
        errors: Vec::new(),
        scopes: vec![Vec::new()],
        scope_seq: 0,
        depth: 0,
        // ESM is strict by default: oxc resolves the source type to
        // module when the text contains module syntax (import/export),
        // so inheritance into functions starts from the module level.
        strict: has_use_strict(&ret.program.directives) || ret.program.source_type.is_module(),
        class_stack: Vec::new(),
        super_calls: 0,
        private_stack: Vec::new(),
        source: source.to_string(),
        hoisted: Vec::new(),
        live_imports: Vec::new(),
        fn_decls: Vec::new(),
        module_path: module_path.clone(),
        source_spans: SourceSpanTable::default(),
        fn_ctx: Vec::new(),
        with_stack: Vec::new(),
        binding_info: HashMap::new(),
        destr_tdz: Vec::new(),
    };
    for d in &ret.diagnostics {
        ctx.err(format!("parse: {d}"));
    }
    let program = ret.program;
    let semantic = SemanticBuilder::new().build(&program);
    let semantic_diagnostics: Vec<String> = semantic
        .diagnostics
        .iter()
        .map(|e| format!("{e:?}"))
        .collect();
    let mut module = SyntaxModule {
        is_module: program.source_type.is_module(),
        module_path,
        ..SyntaxModule::default()
    };
    let default_merged = has_named_value_exports(&program.body);
    predeclare_var_decls(&mut ctx, &program.body);
    for stmt in &program.body {
        let name = match stmt {
            Statement::FunctionDeclaration(f) => f.id.as_ref().map(|i| i.name.to_string()),
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::FunctionDeclaration(f) => f.id.as_ref().map(|i| i.name.to_string()),
                _ => None,
            },
            Statement::ExportDefaultDeclaration(d) => match &d.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                    f.id.as_ref().map(|id| id.name.to_string())
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(n) = name {
            ctx.fn_decls.push(n);
        }
    }
    // ESM function declarations are initialized during module
    // instantiation, before any dependency is evaluated. Hoist their
    // export assignments ahead of the body (imports included) so a
    // circular import observes the function while its module is still
    // evaluating (Node's module namespace binding).
    let mut hoisted_exports: Vec<Stmt> = Vec::new();
    // Static imports and re-exports evaluate dependencies before any
    // body statement, regardless of where they sit in the source.
    let mut hoisted_imports: Vec<Stmt> = Vec::new();
    for stmt in &program.body {
        match stmt {
            Statement::FunctionDeclaration(f) => {
                if let Some(fd) = convert_function(&mut ctx, f) {
                    module.functions.push(fd);
                }
            }
            Statement::TSTypeAliasDeclaration(a) => {
                module.aliases.push(TypeAlias {
                    node_id: ctx.id(),
                    name: a.id.name.to_string(),
                    ty: convert_ty(&mut ctx, &a.type_annotation),
                    exported: true,
                });
            }
            Statement::TSInterfaceDeclaration(iface) => {
                let fields = iface_ty_fields(&mut ctx, iface);
                module.aliases.push(TypeAlias {
                    node_id: ctx.id(),
                    name: iface.id.name.to_string(),
                    ty: TyExpr::Obj(fields),
                    exported: true,
                });
            }
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::FunctionDeclaration(f) => {
                    if let Some(mut fd) = convert_function(&mut ctx, f) {
                        fd.exported = true;
                        let nm = fd.name.clone();
                        module.functions.push(fd);
                        let local = Expr::Ident(nm.clone());
                        hoisted_exports.push(exports_assign_stmt(&mut ctx, &nm, local));
                    }
                }
                Declaration::TSInterfaceDeclaration(iface) => {
                    module.aliases.push(TypeAlias {
                        node_id: ctx.id(),
                        name: iface.id.name.to_string(),
                        ty: TyExpr::Obj(iface_ty_fields(&mut ctx, iface)),
                        exported: true,
                    });
                }
                Declaration::TSTypeAliasDeclaration(a) => {
                    module.aliases.push(TypeAlias {
                        node_id: ctx.id(),
                        name: a.id.name.to_string(),
                        ty: convert_ty(&mut ctx, &a.type_annotation),
                        exported: true,
                    });
                }
                Declaration::VariableDeclaration(v) => {
                    // Batch FW: `export const x = ...` converts as
                    // plain declarations + exports assignments
                    // (inline version of the VariableDeclaration
                    // statement conversion).
                    let mut decl_stmts: Vec<Stmt> = Vec::new();
                    let mut names: Vec<String> = Vec::new();
                    let mut ok = true;
                    for d in v.declarations.iter() {
                        let raw = match &d.id {
                            BindingPattern::BindingIdentifier(mi) => mi.name.to_string(),
                            _ => {
                                ctx.err("unsupported binding pattern in variable declarator");
                                ok = false;
                                break;
                            }
                        };
                        let ty = d
                            .type_annotation
                            .as_ref()
                            .map(|a| convert_ty(&mut ctx, &a.type_annotation));
                        let name = ctx.declare(&raw);
                        let init = match &d.init {
                            Some(e) => match convert_expr(&mut ctx, e) {
                                Some(e) => e,
                                None => {
                                    ok = false;
                                    break;
                                }
                            },
                            None => Expr::Ident("undefined".to_string()),
                        };
                        names.push(raw);
                        decl_stmts.push(Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                name,
                                ty,
                                init,
                                is_var: v.kind == VariableDeclarationKind::Var,
                            },
                        });
                    }
                    if ok {
                        if decl_stmts.len() == 1 {
                            module.toplevel.push(decl_stmts.pop().unwrap());
                        } else {
                            module.toplevel.push(Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Block(decl_stmts),
                            });
                        }
                        for n in names {
                            let local = Expr::Ident(ctx.resolve(&n));
                            module
                                .toplevel
                                .push(exports_assign_stmt(&mut ctx, &n, local));
                        }
                    }
                }
                Declaration::ClassDeclaration(c) => {
                    // Batch PAH51: `export class A {}` converts like a
                    // plain class declaration plus an exports write.
                    let nm =
                        c.id.as_ref()
                            .map(|i| i.name.to_string())
                            .unwrap_or_default();
                    if let Some(st) = convert_class_decl(&mut ctx, c) {
                        module.toplevel.push(st);
                        let local = Expr::Ident(ctx.resolve(&nm));
                        module
                            .toplevel
                            .push(exports_assign_stmt(&mut ctx, &nm, local));
                    }
                }
                _ => ctx.err("unsupported export declaration in M1 subset"),
            },
            Statement::ImportDeclaration(d) => {
                // ESM imports go through the import-mode namespace
                // helper (Node's module namespace shape for both ESM
                // and CJS). Named/default bindings are live reads of
                // namespace properties (module namespace accessors),
                // not snapshots taken at the import statement.
                let raw_src = d.source.value.as_str().unwrap_or("").to_string();
                module.static_imports.push(raw_src);
                let src = encode_js_literal!(d.source.value.chars());
                let tmp_raw = format!("__import_{}", ctx.id());
                let tmp = ctx.declare(&tmp_raw);
                hoisted_imports.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: tmp.clone(),
                        ty: None,
                        init: Expr::Call(
                            Box::new(Expr::Ident("__anagama_import_namespace__".to_string())),
                            vec![Expr::Str(src)],
                        ),
                    },
                });
                if let Some(specs) = &d.specifiers {
                    for spec in specs.iter() {
                        let (local_raw, field) = match spec {
                            ImportDeclarationSpecifier::ImportSpecifier(s) => {
                                let imported = match &s.imported {
                                    ModuleExportName::IdentifierName(n) => n.name.to_string(),
                                    ModuleExportName::IdentifierReference(r) => r.name.to_string(),
                                    ModuleExportName::StringLiteral(l) => {
                                        encode_js_literal!(l.value.chars())
                                    }
                                };
                                (s.local.name.to_string(), Some(imported))
                            }
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                                (s.local.name.to_string(), Some("default".to_string()))
                            }
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                                (s.local.name.to_string(), None)
                            }
                        };
                        let local = ctx.declare(&local_raw);
                        ctx.live_imports.push((local, tmp.clone(), field));
                    }
                }
            }
            Statement::ExportNamedDeclaration(d) => {
                for spec in d.specifiers.iter() {
                    let exported = module_export_name(&spec.exported);
                    let local_name = module_export_name(&spec.local);
                    let resolved = ctx.resolve(&local_name);
                    let local = match ctx.live_import(&resolved) {
                        Some((tmp, Some(f))) => Expr::Member(Box::new(Expr::Ident(tmp)), f),
                        Some((tmp, None)) => Expr::Ident(tmp),
                        None => Expr::Ident(resolved),
                    };
                    module
                        .toplevel
                        .push(exports_assign_stmt(&mut ctx, &exported, local));
                }
            }
            Statement::ExportFromDeclaration(d) => {
                let raw_src = d.source.value.as_str().unwrap_or("").to_string();
                module.static_imports.push(raw_src);
                let src = encode_js_literal!(d.source.value.chars());
                if d.specifiers.is_empty() {
                    hoisted_imports.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::ExprStmt(Expr::Call(
                            Box::new(Expr::Ident("__anagama_import_namespace__".to_string())),
                            vec![Expr::Str(src.clone())],
                        )),
                    });
                }
                for spec in d.specifiers.iter() {
                    let exported = module_export_name(&spec.exported);
                    let imported = module_export_name(&spec.local);
                    hoisted_imports.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::ExprStmt(Expr::Call(
                            Box::new(Expr::Ident("__anagama_export_from__".to_string())),
                            vec![
                                Expr::Str(src.clone()),
                                Expr::Str(exported),
                                Expr::Str(imported),
                            ],
                        )),
                    });
                }
            }
            Statement::ExportAllDeclaration(d) => {
                let raw_src = d.source.value.as_str().unwrap_or("").to_string();
                module.static_imports.push(raw_src);
                let src = encode_js_literal!(d.source.value.chars());
                let call = match &d.exported {
                    Some(n) => Expr::Call(
                        Box::new(Expr::Ident("__anagama_export_ns__".to_string())),
                        vec![Expr::Str(src), Expr::Str(module_export_name(n))],
                    ),
                    None => Expr::Call(
                        Box::new(Expr::Ident("__anagama_export_star__".to_string())),
                        vec![Expr::Str(src)],
                    ),
                };
                hoisted_imports.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::ExprStmt(call),
                });
            }
            Statement::ExportDefaultDeclaration(d) => {
                // Batch FT: `export default expr` desugars to a
                // `module.exports = expr` assignment (D0 CJS
                // interop surface); declarations also register
                // the named function.
                module.has_default_export = true;
                module.default_export_named = default_merged;
                match &d.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        if let Some(fd) = convert_function(&mut ctx, f) {
                            let nm = fd.name.clone();
                            module.functions.push(fd);
                            let st = default_export_stmt(&mut ctx, Expr::Ident(nm), default_merged);
                            hoisted_exports.push(st);
                        }
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        // Batch PAH51: a named default class binds in
                        // module scope; the anonymous one is a class
                        // expression named "default" (Node's name).
                        match &c.id {
                            Some(id) => {
                                let nm = id.name.to_string();
                                if let Some(st) = convert_class_decl(&mut ctx, c) {
                                    module.toplevel.push(st);
                                    let local = Expr::Ident(ctx.resolve(&nm));
                                    let st = default_export_stmt(&mut ctx, local, default_merged);
                                    module.toplevel.push(st);
                                }
                            }
                            None => {
                                if let Some(e) = convert_class(&mut ctx, c, "default", true) {
                                    let st = default_export_stmt(&mut ctx, e, default_merged);
                                    module.toplevel.push(st);
                                }
                            }
                        }
                    }
                    other => {
                        let e = other.as_expression();
                        if e.is_none() {
                            ctx.err("unsupported export default declaration in M1 subset");
                        }
                        if let Some(e) = e.and_then(|e| convert_expr(&mut ctx, e)) {
                            let st = default_export_stmt(&mut ctx, e, default_merged);
                            module.toplevel.push(st);
                        }
                    }
                }
            }
            other => {
                if let Some(s) = convert_stmt(&mut ctx, other) {
                    module.toplevel.push(s);
                }
            }
        }
    }
    if !hoisted_imports.is_empty() || !hoisted_exports.is_empty() {
        hoisted_exports.extend(hoisted_imports);
        hoisted_exports.extend(std::mem::take(&mut module.toplevel));
        module.toplevel = hoisted_exports;
    }
    module.strict = ctx.strict;
    module.has_tla = module.is_module && stmts_have_tla(&module.toplevel);
    module.live_imports = std::mem::take(&mut ctx.live_imports);
    module.functions.append(&mut ctx.hoisted);
    module.source_spans = std::mem::take(&mut ctx.source_spans);
    ParseOutcome {
        module,
        semantic_diagnostics,
        errors: ctx.errors,
    }
}

/// True when a top-level statement list contains `await` outside any
/// nested function (ESM top-level await).
fn stmts_have_tla(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        StmtKind::VarDecl { init, .. } | StmtKind::SharedInit { value: init, .. } => {
            expr_has_tla(init)
        }
        StmtKind::Assign { target, value } => expr_has_tla(target) || expr_has_tla(value),
        StmtKind::ExprStmt(e) | StmtKind::Throw(e) => expr_has_tla(e),
        StmtKind::Return(e) => e.as_ref().is_some_and(expr_has_tla),
        StmtKind::If { cond, then, els } => {
            expr_has_tla(cond) || stmts_have_tla(then) || stmts_have_tla(els)
        }
        StmtKind::While { cond, body } => expr_has_tla(cond) || stmts_have_tla(body),
        StmtKind::For {
            init,
            cond,
            update,
            body,
        } => {
            stmts_have_tla(std::slice::from_ref(init.as_ref()))
                || expr_has_tla(cond)
                || stmts_have_tla(std::slice::from_ref(update.as_ref()))
                || stmts_have_tla(body)
        }
        StmtKind::ForIn { coll, body, .. } => expr_has_tla(coll) || stmts_have_tla(body),
        StmtKind::Block(inner) => stmts_have_tla(inner),
        StmtKind::Labeled { body, .. } => stmts_have_tla(std::slice::from_ref(body.as_ref())),
        StmtKind::TryCatch {
            body, catch_body, ..
        } => stmts_have_tla(body) || stmts_have_tla(catch_body),
        StmtKind::TryFinally { body, finalizer } => {
            stmts_have_tla(body) || stmts_have_tla(finalizer)
        }
        StmtKind::With { obj, body, .. } => expr_has_tla(obj) || stmts_have_tla(body),
        StmtKind::FnDecl { .. }
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::LabeledBreak(_)
        | StmtKind::LabeledContinue(_) => false,
    })
}

fn expr_has_tla(e: &Expr) -> bool {
    match e {
        Expr::Await(_) => true,
        Expr::FnExpr { .. }
        | Expr::GeneratorFnExpr(_)
        | Expr::AsyncFnExpr(_)
        | Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Ident(_)
        | Expr::Hole
        | Expr::RegExp { .. } => false,
        Expr::BinOp(_, a, b) | Expr::AssignVal(a, b) | Expr::Index(a, b) => {
            expr_has_tla(a) || expr_has_tla(b)
        }
        Expr::Logical { left, right, .. } => expr_has_tla(left) || expr_has_tla(right),
        Expr::Nullish { left, right } => expr_has_tla(left) || expr_has_tla(right),
        Expr::OptionalChain { base, steps } => {
            expr_has_tla(base)
                || steps.iter().any(|st| match st {
                    ChainStep::Field { .. } => false,
                    ChainStep::Index { index, .. } => expr_has_tla(index),
                    ChainStep::Call { args, .. } => args.iter().any(expr_has_tla),
                })
        }
        Expr::LogicalAssign { target, value, .. } => expr_has_tla(target) || expr_has_tla(value),
        Expr::Ternary(a, b, c) => expr_has_tla(a) || expr_has_tla(b) || expr_has_tla(c),
        Expr::UnaryNeg(x)
        | Expr::UnaryPlus(x)
        | Expr::UnaryNot(x)
        | Expr::UnaryBitNot(x)
        | Expr::Spread(x)
        | Expr::Delete(x)
        | Expr::Typeof(x)
        | Expr::TemplateString(x)
        | Expr::Member(x, _)
        | Expr::TypeCast(x, _) => expr_has_tla(x),
        Expr::IncDecMember { obj, key, .. } => {
            expr_has_tla(obj)
                || match key {
                    MemberKey::Field(_) => false,
                    MemberKey::Index(i) => expr_has_tla(i),
                }
        }
        Expr::Call(callee, args) | Expr::New(callee, args) => {
            expr_has_tla(callee) || args.iter().any(expr_has_tla)
        }
        Expr::Sequence(es) | Expr::ArrayLit(es) => es.iter().any(expr_has_tla),
        Expr::ObjectLit(fields) => fields.iter().any(|(_, v)| expr_has_tla(v)),
        Expr::Yield { argument, .. } => argument.as_ref().is_some_and(|a| expr_has_tla(a)),
        Expr::WithRef { fallback, .. } => expr_has_tla(fallback),
        Expr::WithUpdate { target, .. } => expr_has_tla(target),
        Expr::IncDec { .. } => false,
    }
}

fn iface_ty_fields(ctx: &mut Ctx, iface: &TSInterfaceDeclaration<'_>) -> Vec<(String, TyExpr)> {
    let mut fields = Vec::new();
    for m in &iface.body.body {
        if let TSSignature::TSPropertySignature(p) = m {
            let name = match &p.key {
                PropertyKey::StaticIdentifier(id) => id.name.to_string(),
                PropertyKey::StaticStringLiteral(s) => encode_js_literal!(s.value.chars()),
                other => {
                    fields.push(("?".into(), TyExpr::Any));
                    let _ = other;
                    continue;
                }
            };
            let ty = p
                .type_annotation
                .as_ref()
                .map(|a| convert_ty(ctx, &a.type_annotation))
                .unwrap_or(TyExpr::Any);
            fields.push((name, ty));
        } else {
            ctx.err("unsupported interface member");
        }
    }
    fields
}

/// Replace `await e` with Ident(temp), recording e (Batch GS).
/// FnExpr bodies are opaque (nested async handled separately).
fn replace_awaits_expr(e: &Expr, temp: &str, found: &mut Vec<Expr>) -> Expr {
    match e {
        Expr::Await(inner) => {
            found.push((**inner).clone());
            Expr::Ident(temp.to_string())
        }
        Expr::FnExpr { .. } => e.clone(),
        Expr::BinOp(op, a, b) => Expr::BinOp(
            *op,
            Box::new(replace_awaits_expr(a, temp, found)),
            Box::new(replace_awaits_expr(b, temp, found)),
        ),
        Expr::UnaryNeg(x) => Expr::UnaryNeg(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::UnaryPlus(x) => Expr::UnaryPlus(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::UnaryNot(x) => Expr::UnaryNot(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::UnaryBitNot(x) => Expr::UnaryBitNot(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::IncDecMember {
            obj,
            key,
            delta,
            prefix,
        } => Expr::IncDecMember {
            obj: Box::new(replace_awaits_expr(obj, temp, found)),
            key: match key {
                MemberKey::Index(i) => {
                    MemberKey::Index(Box::new(replace_awaits_expr(i, temp, found)))
                }
                other => other.clone(),
            },
            delta: *delta,
            prefix: *prefix,
        },
        Expr::Call(c, args) => Expr::Call(
            Box::new(replace_awaits_expr(c, temp, found)),
            args.iter()
                .map(|a| replace_awaits_expr(a, temp, found))
                .collect(),
        ),
        Expr::Spread(x) => Expr::Spread(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::New(c, args) => Expr::New(
            Box::new(replace_awaits_expr(c, temp, found)),
            args.iter()
                .map(|a| replace_awaits_expr(a, temp, found))
                .collect(),
        ),
        Expr::Delete(x) => Expr::Delete(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::AssignVal(t, v) => Expr::AssignVal(
            Box::new(replace_awaits_expr(t, temp, found)),
            Box::new(replace_awaits_expr(v, temp, found)),
        ),
        Expr::Sequence(es) => Expr::Sequence(
            es.iter()
                .map(|e| replace_awaits_expr(e, temp, found))
                .collect(),
        ),
        Expr::LogicalAssign { target, op, value } => Expr::LogicalAssign {
            target: Box::new(replace_awaits_expr(target, temp, found)),
            op: *op,
            value: Box::new(replace_awaits_expr(value, temp, found)),
        },
        Expr::Typeof(x) => Expr::Typeof(Box::new(replace_awaits_expr(x, temp, found))),
        Expr::TemplateString(x) => {
            Expr::TemplateString(Box::new(replace_awaits_expr(x, temp, found)))
        }
        Expr::Member(o, f) => {
            Expr::Member(Box::new(replace_awaits_expr(o, temp, found)), f.clone())
        }
        Expr::Index(o, i) => Expr::Index(
            Box::new(replace_awaits_expr(o, temp, found)),
            Box::new(replace_awaits_expr(i, temp, found)),
        ),
        Expr::ObjectLit(fs) => Expr::ObjectLit(
            fs.iter()
                .map(|(k, v)| (k.clone(), replace_awaits_expr(v, temp, found)))
                .collect(),
        ),
        Expr::ArrayLit(es) => Expr::ArrayLit(
            es.iter()
                .map(|e| replace_awaits_expr(e, temp, found))
                .collect(),
        ),
        Expr::TypeCast(x, ty) => {
            Expr::TypeCast(Box::new(replace_awaits_expr(x, temp, found)), ty.clone())
        }
        Expr::Ternary(a, b, c) => Expr::Ternary(
            Box::new(replace_awaits_expr(a, temp, found)),
            Box::new(replace_awaits_expr(b, temp, found)),
            Box::new(replace_awaits_expr(c, temp, found)),
        ),
        Expr::Logical { and, left, right } => Expr::Logical {
            and: *and,
            left: Box::new(replace_awaits_expr(left, temp, found)),
            right: Box::new(replace_awaits_expr(right, temp, found)),
        },
        Expr::Nullish { left, right } => Expr::Nullish {
            left: Box::new(replace_awaits_expr(left, temp, found)),
            right: Box::new(replace_awaits_expr(right, temp, found)),
        },
        Expr::OptionalChain { base, steps } => Expr::OptionalChain {
            base: Box::new(replace_awaits_expr(base, temp, found)),
            steps: steps
                .iter()
                .map(|st| match st {
                    ChainStep::Field { .. } => st.clone(),
                    ChainStep::Index {
                        index,
                        optional,
                        keep_recv,
                    } => ChainStep::Index {
                        index: Box::new(replace_awaits_expr(index, temp, found)),
                        optional: *optional,
                        keep_recv: *keep_recv,
                    },
                    ChainStep::Call {
                        args,
                        optional,
                        has_recv,
                    } => ChainStep::Call {
                        args: args
                            .iter()
                            .map(|a| replace_awaits_expr(a, temp, found))
                            .collect(),
                        optional: *optional,
                        has_recv: *has_recv,
                    },
                })
                .collect(),
        },
        other => other.clone(),
    }
}

/// Does this expr contain await outside nested FnExpr bodies?
fn expr_contains_await(e: &Expr) -> bool {
    let mut found: Vec<Expr> = Vec::new();
    let _ = replace_awaits_expr(e, "__probe__", &mut found);
    !found.is_empty()
}

/// Await under a ternary branch (Batch NX, agent5 S2):
/// segment splitting evaluates the awaited expression
/// unconditionally, so an await in a consequent/alternate
/// would fire even when the branch is not taken. Logical
/// &&/|| short-circuit their right operand, so an await there
/// is covered too. FnExpr bodies are opaque.
fn expr_await_in_branch(e: &Expr) -> bool {
    match e {
        Expr::FnExpr { .. } => false,
        Expr::Ternary(a, b, c) => {
            expr_contains_await(b)
                || expr_contains_await(c)
                || expr_await_in_branch(a)
                || expr_await_in_branch(b)
                || expr_await_in_branch(c)
        }
        Expr::Logical { left, right, .. } => {
            expr_contains_await(right) || expr_await_in_branch(left) || expr_await_in_branch(right)
        }
        Expr::Nullish { left, right } => {
            expr_contains_await(right) || expr_await_in_branch(left) || expr_await_in_branch(right)
        }
        Expr::OptionalChain { base, steps } => {
            expr_await_in_branch(base)
                || steps.iter().any(|st| match st {
                    ChainStep::Field { .. } => false,
                    ChainStep::Index { index, .. } => expr_await_in_branch(index),
                    ChainStep::Call { args, .. } => args.iter().any(expr_await_in_branch),
                })
        }
        Expr::BinOp(_, a, b) => expr_await_in_branch(a) || expr_await_in_branch(b),
        Expr::UnaryNeg(x)
        | Expr::UnaryPlus(x)
        | Expr::UnaryNot(x)
        | Expr::UnaryBitNot(x)
        | Expr::Typeof(x)
        | Expr::TemplateString(x)
        | Expr::Delete(x)
        | Expr::Spread(x) => expr_await_in_branch(x),
        Expr::IncDecMember { obj, key, .. } => {
            expr_await_in_branch(obj)
                || match key {
                    MemberKey::Index(i) => expr_await_in_branch(i),
                    _ => false,
                }
        }
        Expr::Call(c, args) => expr_await_in_branch(c) || args.iter().any(expr_await_in_branch),
        Expr::New(c, args) => expr_await_in_branch(c) || args.iter().any(expr_await_in_branch),
        Expr::AssignVal(t, v) => expr_await_in_branch(t) || expr_await_in_branch(v),
        Expr::Sequence(es) => es.iter().any(expr_await_in_branch),
        Expr::LogicalAssign { target, value, .. } => {
            expr_await_in_branch(target) || expr_await_in_branch(value)
        }
        Expr::Member(o, _) => expr_await_in_branch(o),
        Expr::Index(o, i) => expr_await_in_branch(o) || expr_await_in_branch(i),
        Expr::ObjectLit(fs) => fs.iter().any(|(_, v)| expr_await_in_branch(v)),
        Expr::ArrayLit(es) => es.iter().any(expr_await_in_branch),
        Expr::TypeCast(x, _) => expr_await_in_branch(x),
        _ => false,
    }
}

fn stmt_await_in_branch(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::VarDecl { init, .. } => expr_await_in_branch(init),
        StmtKind::Assign { target, value } => {
            expr_await_in_branch(target) || expr_await_in_branch(value)
        }
        StmtKind::ExprStmt(e) => expr_await_in_branch(e),
        StmtKind::Return(Some(e)) => expr_await_in_branch(e),
        StmtKind::Throw(e) => expr_await_in_branch(e),
        _ => false,
    }
}

/// Does this statement contain await anywhere (excl. FnExpr bodies)?
fn stmt_contains_await(s: &Stmt) -> bool {
    fn in_stmts(ss: &[Stmt]) -> bool {
        ss.iter().any(stmt_contains_await)
    }
    match &s.kind {
        StmtKind::VarDecl { init, .. } => expr_contains_await(init),
        StmtKind::Assign { target, value } => {
            expr_contains_await(target) || expr_contains_await(value)
        }
        StmtKind::ExprStmt(e) => expr_contains_await(e),
        StmtKind::Return(Some(e)) => expr_contains_await(e),
        StmtKind::Return(None) => false,
        StmtKind::If { cond, then, els } => {
            expr_contains_await(cond) || in_stmts(then) || in_stmts(els)
        }
        StmtKind::While { cond, body } => expr_contains_await(cond) || in_stmts(body),
        StmtKind::For {
            init,
            cond,
            update,
            body,
        } => {
            stmt_contains_await(init)
                || expr_contains_await(cond)
                || stmt_contains_await(update)
                || in_stmts(body)
        }
        StmtKind::ForIn { coll, body, .. } => expr_contains_await(coll) || in_stmts(body),
        StmtKind::Block(ss) => in_stmts(ss),
        StmtKind::TryCatch {
            body, catch_body, ..
        } => in_stmts(body) || in_stmts(catch_body),
        StmtKind::TryFinally { body, finalizer } => in_stmts(body) || in_stmts(finalizer),
        StmtKind::Throw(e) => expr_contains_await(e),
        StmtKind::Labeled { body, .. } => stmt_contains_await(body),
        StmtKind::FnDecl { .. } => false,
        _ => false,
    }
}

/// Switch-case suffix truncation (Batch HS): scans a case body,
/// stopping at a top-level break/return/throw (recursing into
/// braced Block bodies so `{ ...; break; }` cases truncate).
/// Returns the kept statements and whether control falls through.
fn switch_suffix(stmts: &[Stmt]) -> (Vec<Stmt>, bool) {
    let mut out: Vec<Stmt> = Vec::new();
    let mut falls = true;
    for s in stmts {
        match &s.kind {
            StmtKind::Break => {
                falls = false;
                break;
            }
            StmtKind::Return(_) | StmtKind::Throw(_) => {
                out.push(s.clone());
                falls = false;
                break;
            }
            StmtKind::Block(inner) => {
                let (inner_trunc, inner_falls) = switch_suffix(inner);
                out.push(Stmt {
                    id: s.id,
                    kind: StmtKind::Block(inner_trunc),
                });
                if !inner_falls {
                    falls = false;
                    break;
                }
            }
            _ => out.push(s.clone()),
        }
    }
    (out, falls)
}

fn stmt_assigns_flag(s: &Stmt, flags: &[String]) -> bool {
    match &s.kind {
        StmtKind::Assign {
            target: Expr::Ident(n),
            ..
        } => flags.contains(n),
        StmtKind::If { then, els, .. } => {
            then.iter().any(|x| stmt_assigns_flag(x, flags))
                || els.iter().any(|x| stmt_assigns_flag(x, flags))
        }
        StmtKind::Block(inner) => inner.iter().any(|x| stmt_assigns_flag(x, flags)),
        StmtKind::TryCatch {
            body, catch_body, ..
        } => {
            body.iter().any(|x| stmt_assigns_flag(x, flags))
                || catch_body.iter().any(|x| stmt_assigns_flag(x, flags))
        }
        StmtKind::TryFinally { body, finalizer } => {
            body.iter().any(|x| stmt_assigns_flag(x, flags))
                || finalizer.iter().any(|x| stmt_assigns_flag(x, flags))
        }
        StmtKind::Labeled { body, .. } => stmt_assigns_flag(body, flags),
        // A labeled jump to this loop from a nested loop assigns the
        // flag inside that loop; the guard after it must still apply.
        StmtKind::While { body, .. } => body.iter().any(|x| stmt_assigns_flag(x, flags)),
        StmtKind::For {
            init, update, body, ..
        } => {
            stmt_assigns_flag(init, flags)
                || stmt_assigns_flag(update, flags)
                || body.iter().any(|x| stmt_assigns_flag(x, flags))
        }
        StmtKind::ForIn { body, .. } => body.iter().any(|x| stmt_assigns_flag(x, flags)),
        _ => false,
    }
}

/// Batch HP flag desugar for unlabeled break/continue in
/// awaited loop bodies: break/continue become flag assigns and
/// the remainder of each affected statement list is guarded by
/// `if (!brk) { if (!cont) { ... } }`. Nested loops/fns are not
/// descended into (their breaks are their own).
fn xform_flag_list(ctx: &mut Ctx, stmts: Vec<Stmt>, brk: &str, cont: Option<&str>) -> Vec<Stmt> {
    fn assign_true(ctx: &mut Ctx, name: &str) -> Stmt {
        Stmt {
            id: ctx.id(),
            kind: StmtKind::Assign {
                target: Expr::Ident(name.to_string()),
                value: Expr::Bool(true),
            },
        }
    }
    fn xform_stmt(ctx: &mut Ctx, s: Stmt, brk: &str, cont: Option<&str>) -> Stmt {
        match s.kind {
            StmtKind::Break => assign_true(ctx, brk),
            StmtKind::Continue => match cont {
                Some(c) => assign_true(ctx, c),
                None => Stmt {
                    id: s.id,
                    kind: StmtKind::Continue,
                },
            },
            StmtKind::If { cond, then, els } => Stmt {
                id: s.id,
                kind: StmtKind::If {
                    cond,
                    then: xform_flag_list(ctx, then, brk, cont),
                    els: xform_flag_list(ctx, els, brk, cont),
                },
            },
            StmtKind::Block(inner) => Stmt {
                id: s.id,
                kind: StmtKind::Block(xform_flag_list(ctx, inner, brk, cont)),
            },
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => Stmt {
                id: s.id,
                kind: StmtKind::TryCatch {
                    body: xform_flag_list(ctx, body, brk, cont),
                    param,
                    catch_body: xform_flag_list(ctx, catch_body, brk, cont),
                },
            },
            StmtKind::TryFinally { body, finalizer } => Stmt {
                id: s.id,
                kind: StmtKind::TryFinally {
                    body: xform_flag_list(ctx, body, brk, cont),
                    finalizer: xform_flag_list(ctx, finalizer, brk, cont),
                },
            },
            other => Stmt {
                id: s.id,
                kind: other,
            },
        }
    }
    let mut flags = vec![brk.to_string()];
    if let Some(c) = cont {
        flags.push(c.to_string());
    }
    let mut out: Vec<Stmt> = Vec::new();
    let mut iter = stmts.into_iter();
    while let Some(s) = iter.next() {
        let t = xform_stmt(ctx, s, brk, cont);
        let may = stmt_assigns_flag(&t, &flags);
        out.push(t);
        if may {
            let rest: Vec<Stmt> = iter.collect();
            if !rest.is_empty() {
                let guarded = xform_flag_list(ctx, rest, brk, cont);
                let then_body = match cont {
                    Some(c) => vec![Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::UnaryNot(Box::new(Expr::Ident(c.to_string()))),
                            then: guarded,
                            els: Vec::new(),
                        },
                    }],
                    None => guarded,
                };
                out.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::UnaryNot(Box::new(Expr::Ident(brk.to_string()))),
                        then: then_body,
                        els: Vec::new(),
                    },
                });
            }
            break;
        }
    }
    out
}

/// `let <flag> = false;` initializer for loop-arrow frames.
fn flag_init_stmt(ctx: &mut Ctx, name: &str) -> Stmt {
    Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name: name.to_string(),
            ty: None,
            init: Expr::Bool(false),
            is_var: false,
        },
    }
}

/// `return Promise.resolve();` statement (loop-exit path).
fn resolved_return_stmt(ctx: &mut Ctx) -> Stmt {
    Stmt {
        id: ctx.id(),
        kind: StmtKind::Return(Some(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Promise".to_string())),
                "resolve".to_string(),
            )),
            vec![],
        ))),
    }
}

/// Build the promise chain for async segments.
///
/// Segment 0 runs synchronously (inside an arrow invoked immediately,
/// with try/catch turning a synchronous throw into a rejection). Each
/// later segment is attached as `Promise.resolve(awaited).then(next)`
/// from inside the previous segment's continuation. That shape matters:
/// resolving a *new* promise with the awaited value adopts it and costs
/// an extra microtask when the value is itself a promise, while
/// `Promise.resolve(v)` returns a native promise unchanged. Node's
/// `await` costs exactly one microtask for a native promise or a plain
/// value, and this nesting matches it.
fn chain_from_segments(
    ctx: &mut Ctx,
    segments: Vec<Vec<Stmt>>,
    temps: Vec<String>,
    ret: &AsyncReturn,
) -> Expr {
    fn promise_call(method: &str, args: Vec<Expr>) -> Expr {
        Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Promise".to_string())),
                method.to_string(),
            )),
            args,
        )
    }
    // Replace the awaited `return v;` at the end of a segment with
    // `return Promise.resolve(v).then(next);` so the continuation is a
    // reaction on the awaited value itself.
    fn attach(ctx: &mut Ctx, body: &mut Vec<Stmt>, next: Expr) {
        let awaited = matches!(
            body.last().map(|s| &s.kind),
            Some(StmtKind::Return(Some(_)))
        );
        let v = if awaited {
            match body.pop() {
                Some(Stmt {
                    kind: StmtKind::Return(Some(v)),
                    ..
                }) => v,
                _ => unreachable!(),
            }
        } else {
            Expr::Ident("undefined".to_string())
        };
        let resolved = Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Promise".to_string())),
                "resolve".to_string(),
            )),
            vec![v],
        );
        body.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::Return(Some(Expr::Call(
                Box::new(Expr::Member(Box::new(resolved), "then".to_string())),
                vec![next],
            ))),
        });
    }

    let mut iter = segments.into_iter();
    let seg0 = iter.next().unwrap_or_default();
    let later: Vec<Vec<Stmt>> = iter.collect();
    // Build the continuation arrows from the last segment backwards.
    let mut next: Option<Expr> = None;
    for (i, seg) in later.into_iter().enumerate().rev() {
        let mut body = vec![ret.guard(ctx)];
        body.extend(seg);
        if let Some(n) = next.take() {
            attach(ctx, &mut body, n);
        }
        next = Some(Expr::FnExpr {
            params: vec![temps[i].clone()],
            body,
            rest: None,
            defaults: vec![None],
            arrow: true,
            name: None,
            strict: ctx.strict,
            source: None,
        });
    }
    let mut seg0_body = vec![ret.guard(ctx)];
    seg0_body.extend(seg0);
    // The first parameter is a marker only (the arrow is called with no
    // arguments): the D0 VM recognizes `__await_seg0_` and trampolines a
    // deeply nested seg0 invocation as a microtask job instead of
    // recursing on the native stack. Without it a long await-delegation
    // chain (e.g. `await down(n - 1)`) hits MAX_CALL_DEPTH synchronously.
    let seg0_arrow = Expr::FnExpr {
        params: vec![format!("__await_seg0_{}", ctx.id())],
        body: seg0_body,
        rest: None,
        defaults: vec![None],
        arrow: true,
        name: None,
        strict: ctx.strict,
        source: None,
    };
    let mut chain = promise_call("resolve", vec![Expr::Call(Box::new(seg0_arrow), vec![])]);
    if let Some(n) = next {
        chain = Expr::Call(
            Box::new(Expr::Member(Box::new(chain), "then".to_string())),
            vec![n],
        );
    }
    let err_name = format!("__await_err_{}", ctx.id());
    let iife = Expr::FnExpr {
        params: Vec::new(),
        body: vec![Stmt {
            id: ctx.id(),
            kind: StmtKind::TryCatch {
                body: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(chain)),
                }],
                param: Some(err_name.clone()),
                catch_body: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(promise_call(
                        "reject",
                        vec![Expr::Ident(err_name)],
                    ))),
                }],
            },
        }],
        rest: None,
        defaults: Vec::new(),
        arrow: true,
        name: None,
        strict: ctx.strict,
        source: None,
    };
    Expr::Call(Box::new(iife), vec![])
}

/// Chain expression executing a statement list (Batch HA).
fn chain_from_stmts(
    ctx: &mut Ctx,
    name: &str,
    stmts: Vec<Stmt>,
    top_decls: Option<&Vec<String>>,
    ret: &AsyncReturn,
) -> Option<(Expr, Vec<String>)> {
    let (segments, temps, frame_decls) = build_segments(ctx, name, stmts, top_decls, ret, false)?;
    Some((chain_from_segments(ctx, segments, temps, ret), frame_decls))
}

/// Like [`chain_from_stmts`], but appends `tail` to the chain's last
/// segment. Loop continuation goes in the same microtask as the
/// awaited body's continuation; an extra `.then` link would add a
/// tick Node does not have.
fn chain_from_stmts_tail(
    ctx: &mut Ctx,
    name: &str,
    stmts: Vec<Stmt>,
    top_decls: Option<&Vec<String>>,
    ret: &AsyncReturn,
    tail: Vec<Stmt>,
) -> Option<(Expr, Vec<String>)> {
    let (mut segments, temps, frame_decls) =
        build_segments(ctx, name, stmts, top_decls, ret, true)?;
    match segments.last_mut() {
        Some(last) => last.extend(tail),
        None => segments.push(tail),
    }
    Some((chain_from_segments(ctx, segments, temps, ret), frame_decls))
}

/// Declare `rest_name = () => <chain for rest>` in the current segment.
/// A converted loop calls it on exit (condition false or break) so the
/// statements after the loop run in the same microtask as the loop's
/// last continuation, as in Node, instead of through one more promise
/// boundary. Shared cells of the rest chain are added to
/// `frame_decls` (predeclared where the thunk lives).
fn rest_thunk(
    ctx: &mut Ctx,
    name: &str,
    rest: Vec<Stmt>,
    top_decls: Option<&Vec<String>>,
    frame_decls: &mut Vec<String>,
    rest_name: &str,
    ret: &AsyncReturn,
) -> Option<Stmt> {
    // Without awaits, run the rest directly in the thunk: returning the
    // chain's promise would adopt the completion value an extra time and
    // settle the function promise a tick late.
    let body = if rest.iter().any(stmt_contains_await) {
        let (rest_chain, rest_frame) = chain_from_stmts(ctx, name, rest, top_decls, ret)?;
        frame_decls.extend(rest_frame);
        vec![Stmt {
            id: ctx.id(),
            kind: StmtKind::Return(Some(rest_chain)),
        }]
    } else {
        rest
    };
    Some(Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name: rest_name.to_string(),
            ty: None,
            init: Expr::FnExpr {
                params: Vec::new(),
                body,
                rest: None,
                defaults: Vec::new(),
                arrow: true,
                name: None,
                strict: ctx.strict,
                source: None,
            },
            is_var: false,
        },
    })
}

/// Top-level VarDecl names of a statement list (Batch HJ segment
/// sharing: nested chains predeclare these in the enclosing
/// segment/frame so later segment arrows capture shared cells).
fn stmts_toplevel_decls(stmts: &[Stmt]) -> Vec<String> {
    stmts
        .iter()
        .filter_map(|s| match &s.kind {
            StmtKind::VarDecl { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// `let <name> = undefined;` predeclares for segment sharing.
fn predeclare_stmts(ctx: &mut Ctx, names: &[String]) -> Vec<Stmt> {
    names
        .iter()
        .map(|n| Stmt {
            id: ctx.id(),
            kind: StmtKind::VarDecl {
                name: n.clone(),
                ty: None,
                init: Expr::Ident("undefined".to_string()),
                is_var: false,
            },
        })
        .collect()
}

/// Return-completion plumbing for async segment chains (PAH57).
///
/// A `return` inside any segment records its value in two shared
/// cells and exits that segment arrow. Every segment arrow starts
/// with `if (done) return;`, so the remaining links of the chain
/// become no-ops, and the chain's tail resolves the recorded value.
/// try/finally handlers save/clear the pending completion around
/// the finalizer and restore it only when the finalizer completes
/// normally (a finalizer `return` overrides); loops stop recursing
/// once `done` is set, so a for-of's close finalizer still runs.
struct AsyncReturn {
    done: String,
    value: String,
}

impl AsyncReturn {
    fn new(ctx: &mut Ctx) -> Self {
        let id = ctx.id();
        Self {
            done: format!("__await_ret_{id}"),
            value: format!("__await_val_{id}"),
        }
    }

    /// `if (done) return;` at the top of a segment arrow.
    /// `if (done) return value;` at the top of a segment arrow. The
    /// pending completion value is returned so the chain resolves with
    /// it (no trailing mapping link is needed).
    fn guard(&self, ctx: &mut Ctx) -> Stmt {
        Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::Ident(self.done.clone()),
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Ident(self.value.clone()))),
                }],
                els: Vec::new(),
            },
        }
    }

    fn clear(&self, ctx: &mut Ctx) -> Vec<Stmt> {
        vec![
            Stmt {
                id: ctx.id(),
                kind: StmtKind::Assign {
                    target: Expr::Ident(self.done.clone()),
                    value: Expr::Bool(false),
                },
            },
            Stmt {
                id: ctx.id(),
                kind: StmtKind::Assign {
                    target: Expr::Ident(self.value.clone()),
                    value: Expr::Ident("undefined".to_string()),
                },
            },
        ]
    }
}

/// Rewrite every `return e;` (outside nested functions) into
/// `done/value` assignments plus a bare `return;`, so the completion
/// crosses segment arrows through the shared cells. Runs before
/// segment splitting, so `return await x` still splits at the await.
fn rewrite_returns(ctx: &mut Ctx, stmts: &mut [Stmt], ret: &AsyncReturn) {
    for s in stmts.iter_mut() {
        let awaited = stmt_contains_await(s);
        match &mut s.kind {
            StmtKind::Return(e) => {
                let value = match e.take() {
                    Some(e) => e,
                    None => Expr::Ident("undefined".to_string()),
                };
                let id = s.id;
                s.kind = StmtKind::Block(vec![
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Assign {
                            target: Expr::Ident(ret.value.clone()),
                            value,
                        },
                    },
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Assign {
                            target: Expr::Ident(ret.done.clone()),
                            value: Expr::Bool(true),
                        },
                    },
                    Stmt {
                        id,
                        kind: StmtKind::Return(Some(Expr::Ident(ret.value.clone()))),
                    },
                ]);
            }
            StmtKind::If { then, els, .. } => {
                rewrite_returns(ctx, then, ret);
                rewrite_returns(ctx, els, ret);
            }
            StmtKind::While { body, .. } => rewrite_returns(ctx, body, ret),
            StmtKind::For {
                init, update, body, ..
            } => {
                rewrite_returns(ctx, std::slice::from_mut(init), ret);
                rewrite_returns(ctx, std::slice::from_mut(update), ret);
                rewrite_returns(ctx, body, ret);
            }
            StmtKind::ForIn { body, .. } => rewrite_returns(ctx, body, ret),
            StmtKind::Block(inner) => rewrite_returns(ctx, inner, ret),
            StmtKind::Labeled { body, .. } => rewrite_returns(ctx, std::slice::from_mut(body), ret),
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                rewrite_returns(ctx, body, ret);
                rewrite_returns(ctx, catch_body, ret);
            }
            StmtKind::TryFinally { body, finalizer } => {
                rewrite_returns(ctx, body, ret);
                rewrite_returns(ctx, finalizer, ret);
                // A synchronous try/finally keeps native completion
                // semantics, so a throw from the finalizer must discard
                // a pending return (and a finalizer that catches its own
                // throw must let it resume). Save/clear around the
                // finalizer and restore only on normal completion; a
                // finalizer return or throw exits before the restore.
                // Awaited try/finally gets the same shape from its
                // promise handlers, so only the native form is wrapped.
                if !awaited {
                    let saved_done = format!("__await_sd_{}", ctx.id());
                    let saved_val = format!("__await_sv_{}", ctx.id());
                    let mut wrapped = vec![
                        Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                name: saved_done.clone(),
                                ty: None,
                                init: Expr::Ident(ret.done.clone()),
                                is_var: false,
                            },
                        },
                        Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                name: saved_val.clone(),
                                ty: None,
                                init: Expr::Ident(ret.value.clone()),
                                is_var: false,
                            },
                        },
                    ];
                    wrapped.extend(ret.clear(ctx));
                    wrapped.append(finalizer);
                    wrapped.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::UnaryNot(Box::new(Expr::Ident(ret.done.clone()))),
                            then: vec![
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Assign {
                                        target: Expr::Ident(ret.done.clone()),
                                        value: Expr::Ident(saved_done),
                                    },
                                },
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Assign {
                                        target: Expr::Ident(ret.value.clone()),
                                        value: Expr::Ident(saved_val),
                                    },
                                },
                            ],
                            els: Vec::new(),
                        },
                    });
                    *finalizer = wrapped;
                }
            }
            // FnDecl / other statements: nested function returns
            // belong to that function, and expressions are opaque.
            _ => {}
        }
    }
}

/// Fresh synthetic name for branch-await lowering.
fn fresh_await_name(ctx: &mut Ctx, prefix: &str) -> String {
    format!("__{prefix}_{}", ctx.id())
}

fn assign_to(ctx: &mut Ctx, target: Expr, value: Expr) -> Stmt {
    Stmt {
        id: ctx.id(),
        kind: StmtKind::Assign { target, value },
    }
}

/// Evaluate `e` into a fresh temporary in `out`, preserving evaluation
/// order. When `e` has an await in a conditional position the
/// temporary is predeclared and filled by [`normalize_await_expr`].
fn normalize_await_child(
    ctx: &mut Ctx,
    e: Expr,
    out: &mut Vec<Stmt>,
    frame: &mut Vec<String>,
) -> Option<Expr> {
    let name = fresh_await_name(ctx, "aw");
    // Declared in the enclosing frame: a nested branch arrow (a later
    // segment of the chain built from `e`) reads it, and arrows do not
    // see bindings declared in a sibling arrow.
    frame.push(name.clone());
    if expr_await_in_branch(&e) {
        normalize_await_expr(ctx, e, out, &name, frame)?;
    } else {
        out.push(assign_to(ctx, Expr::Ident(name.clone()), e));
    }
    Some(Expr::Ident(name))
}

/// Rewrite an expression containing an await in a ternary/logical
/// branch into statements that evaluate it lazily: the conditional
/// part becomes an `if` whose branches fill `result` (a predeclared
/// cell). Child expressions are evaluated into temporaries in
/// JavaScript evaluation order, so the branch is never taken eagerly.
fn normalize_await_expr(
    ctx: &mut Ctx,
    e: Expr,
    out: &mut Vec<Stmt>,
    result: &str,
    frame: &mut Vec<String>,
) -> Option<()> {
    if !expr_await_in_branch(&e) {
        out.push(assign_to(ctx, Expr::Ident(result.to_string()), e));
        return Some(());
    }
    match e {
        Expr::Ternary(c, a, b) => {
            let cond = normalize_await_child(ctx, *c, out, frame)?;
            let mut then = Vec::new();
            normalize_await_expr(ctx, *a, &mut then, result, frame)?;
            let mut els = Vec::new();
            normalize_await_expr(ctx, *b, &mut els, result, frame)?;
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::If { cond, then, els },
            });
        }
        Expr::Logical { and, left, right } => {
            let l = normalize_await_child(ctx, *left, out, frame)?;
            let mut then = Vec::new();
            let mut els = Vec::new();
            if and {
                normalize_await_expr(ctx, *right, &mut then, result, frame)?;
                els.push(assign_to(ctx, Expr::Ident(result.to_string()), l.clone()));
            } else {
                then.push(assign_to(ctx, Expr::Ident(result.to_string()), l.clone()));
                normalize_await_expr(ctx, *right, &mut els, result, frame)?;
            }
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::If { cond: l, then, els },
            });
        }
        Expr::Nullish { left, right } => {
            let l = normalize_await_child(ctx, *left, out, frame)?;
            let mut then = Vec::new();
            let mut els = Vec::new();
            normalize_await_expr(ctx, *right, &mut then, result, frame)?;
            els.push(assign_to(ctx, Expr::Ident(result.to_string()), l.clone()));
            let cond = Expr::BinOp(
                BinOpKind::LooseEq,
                Box::new(l),
                Box::new(Expr::Ident("null".to_string())),
            );
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::If { cond, then, els },
            });
        }
        Expr::BinOp(op, a, b) => {
            let a = normalize_await_child(ctx, *a, out, frame)?;
            let b = normalize_await_child(ctx, *b, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::BinOp(op, Box::new(a), Box::new(b)),
            ));
        }
        Expr::UnaryNeg(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::UnaryNeg(Box::new(x)),
            ));
        }
        Expr::UnaryPlus(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::UnaryPlus(Box::new(x)),
            ));
        }
        Expr::UnaryNot(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::UnaryNot(Box::new(x)),
            ));
        }
        Expr::UnaryBitNot(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::UnaryBitNot(Box::new(x)),
            ));
        }
        Expr::IncDecMember {
            obj,
            key,
            delta,
            prefix,
        } => {
            let obj = normalize_await_child(ctx, *obj, out, frame)?;
            let key = match key {
                MemberKey::Field(f) => MemberKey::Field(f),
                MemberKey::Index(i) => {
                    MemberKey::Index(Box::new(normalize_await_child(ctx, *i, out, frame)?))
                }
            };
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::IncDecMember {
                    obj: Box::new(obj),
                    key,
                    delta,
                    prefix,
                },
            ));
        }
        Expr::Call(c, args) => {
            let c = normalize_await_child(ctx, *c, out, frame)?;
            let mut targs = Vec::new();
            for a in args {
                targs.push(normalize_await_child(ctx, a, out, frame)?);
            }
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Call(Box::new(c), targs),
            ));
        }
        Expr::Spread(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Spread(Box::new(x)),
            ));
        }
        Expr::New(c, args) => {
            let c = normalize_await_child(ctx, *c, out, frame)?;
            let mut targs = Vec::new();
            for a in args {
                targs.push(normalize_await_child(ctx, a, out, frame)?);
            }
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::New(Box::new(c), targs),
            ));
        }
        Expr::Delete(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Delete(Box::new(x)),
            ));
        }
        Expr::AssignVal(target, value) => {
            let target = match *target {
                Expr::Ident(n) => Expr::Ident(n),
                Expr::Member(o, f) => {
                    Expr::Member(Box::new(normalize_await_child(ctx, *o, out, frame)?), f)
                }
                Expr::Index(o, i) => {
                    let o = normalize_await_child(ctx, *o, out, frame)?;
                    let i = normalize_await_child(ctx, *i, out, frame)?;
                    Expr::Index(Box::new(o), Box::new(i))
                }
                other => {
                    if expr_await_in_branch(&other) {
                        ctx.err("await in assignment target unsupported in subset");
                        return None;
                    }
                    other
                }
            };
            let value = normalize_await_child(ctx, *value, out, frame)?;
            out.push(assign_to(ctx, target, value.clone()));
            out.push(assign_to(ctx, Expr::Ident(result.to_string()), value));
        }
        Expr::TemplateString(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::TemplateString(Box::new(x)),
            ));
        }
        Expr::Await(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Await(Box::new(x)),
            ));
        }
        Expr::Yield { argument, delegate } => {
            let argument = match argument {
                Some(a) => Some(Box::new(normalize_await_child(ctx, *a, out, frame)?)),
                None => None,
            };
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Yield { argument, delegate },
            ));
        }
        Expr::Sequence(es) => {
            let mut last = Expr::Ident("undefined".to_string());
            for e in es {
                last = normalize_await_child(ctx, e, out, frame)?;
            }
            out.push(assign_to(ctx, Expr::Ident(result.to_string()), last));
        }
        Expr::LogicalAssign { .. } => {
            ctx.err("await in logical assignment unsupported in subset");
            return None;
        }
        Expr::Typeof(x) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Typeof(Box::new(x)),
            ));
        }
        Expr::Member(o, f) => {
            let o = normalize_await_child(ctx, *o, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Member(Box::new(o), f),
            ));
        }
        Expr::Index(o, i) => {
            let o = normalize_await_child(ctx, *o, out, frame)?;
            let i = normalize_await_child(ctx, *i, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::Index(Box::new(o), Box::new(i)),
            ));
        }
        Expr::ObjectLit(fs) => {
            let mut fields = Vec::new();
            for (k, v) in fs {
                fields.push((k, normalize_await_child(ctx, v, out, frame)?));
            }
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::ObjectLit(fields),
            ));
        }
        Expr::ArrayLit(es) => {
            let mut elems = Vec::new();
            for e in es {
                elems.push(normalize_await_child(ctx, e, out, frame)?);
            }
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::ArrayLit(elems),
            ));
        }
        Expr::TypeCast(x, ty) => {
            let x = normalize_await_child(ctx, *x, out, frame)?;
            out.push(assign_to(
                ctx,
                Expr::Ident(result.to_string()),
                Expr::TypeCast(Box::new(x), ty),
            ));
        }
        other => {
            if expr_await_in_branch(&other) {
                ctx.err("await in branch position unsupported in subset");
                return None;
            }
            out.push(assign_to(ctx, Expr::Ident(result.to_string()), other));
        }
    }
    Some(())
}

/// Lower one statement whose expression has an await in a ternary or
/// logical branch into equivalent statements: the branch becomes an
/// `if` and the value is carried through a temporary cell.
fn lower_branch_await_stmt(
    ctx: &mut Ctx,
    stmt: Stmt,
    frame: &mut Vec<String>,
) -> Option<Vec<Stmt>> {
    match stmt.kind {
        StmtKind::VarDecl {
            name,
            ty,
            init,
            is_var,
        } => {
            let r = fresh_await_name(ctx, "val");
            frame.push(r.clone());
            let mut out = Vec::new();
            normalize_await_expr(ctx, init, &mut out, &r, frame)?;
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::VarDecl {
                    name,
                    ty,
                    init: Expr::Ident(r),
                    is_var,
                },
            });
            Some(out)
        }
        StmtKind::Assign { target, value } => {
            let mut out = Vec::new();
            let target = match target {
                Expr::Ident(n) => Expr::Ident(n),
                Expr::Member(o, f) => Expr::Member(
                    Box::new(normalize_await_child(ctx, *o, &mut out, frame)?),
                    f,
                ),
                Expr::Index(o, i) => {
                    let o = normalize_await_child(ctx, *o, &mut out, frame)?;
                    let i = normalize_await_child(ctx, *i, &mut out, frame)?;
                    Expr::Index(Box::new(o), Box::new(i))
                }
                other => {
                    if expr_await_in_branch(&other) {
                        ctx.err("await in assignment target unsupported in subset");
                        return None;
                    }
                    other
                }
            };
            let r = fresh_await_name(ctx, "val");
            frame.push(r.clone());
            normalize_await_expr(ctx, value, &mut out, &r, frame)?;
            out.push(assign_to(ctx, target, Expr::Ident(r)));
            Some(out)
        }
        StmtKind::ExprStmt(e) => {
            let r = fresh_await_name(ctx, "val");
            frame.push(r.clone());
            let mut out = Vec::new();
            normalize_await_expr(ctx, e, &mut out, &r, frame)?;
            Some(out)
        }
        StmtKind::Throw(e) => {
            let r = fresh_await_name(ctx, "val");
            frame.push(r.clone());
            let mut out = Vec::new();
            normalize_await_expr(ctx, e, &mut out, &r, frame)?;
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::Throw(Expr::Ident(r)),
            });
            Some(out)
        }
        StmtKind::Return(e) => {
            let r = fresh_await_name(ctx, "val");
            frame.push(r.clone());
            let mut out = Vec::new();
            match e {
                Some(e) => normalize_await_expr(ctx, e, &mut out, &r, frame)?,
                None => out.push(assign_to(
                    ctx,
                    Expr::Ident(r.clone()),
                    Expr::Ident("undefined".to_string()),
                )),
            }
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::Return(Some(Expr::Ident(r))),
            });
            Some(out)
        }
        _ => {
            ctx.err("await in branch unsupported in subset");
            None
        }
    }
}

/// Rewrite labeled break/continue that target the loop currently being
/// converted into the loop's break/continue flags. Unlike the plain
/// flag desugar this descends into nested loops: `continue outer` from
/// inside an inner loop must set the outer flag and then unwind out of
/// every intervening loop, so the jump becomes `{ flag = true; break; }`
/// and each enclosing loop breaks again while the flag is set. A jump
/// that is not inside a nested loop (or `in_loop == false`) just
/// assigns the flag; the loop's own flag desugar guards the rest.
/// Returns the rewritten list and whether a jump to `label` was found.
fn rewrite_loop_label_flags(
    ctx: &mut Ctx,
    stmts: Vec<Stmt>,
    label: &str,
    brk: &str,
    cont: &str,
    in_loop: bool,
) -> (Vec<Stmt>, bool) {
    fn assign(ctx: &mut Ctx, name: &str) -> Stmt {
        Stmt {
            id: ctx.id(),
            kind: StmtKind::Assign {
                target: Expr::Ident(name.to_string()),
                value: Expr::Bool(true),
            },
        }
    }
    fn propagate(ctx: &mut Ctx, brk: &str, cont: &str) -> Stmt {
        Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::Logical {
                    and: false,
                    left: Box::new(Expr::Ident(brk.to_string())),
                    right: Box::new(Expr::Ident(cont.to_string())),
                },
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Break,
                }],
                els: Vec::new(),
            },
        }
    }
    fn one(
        ctx: &mut Ctx,
        s: Stmt,
        label: &str,
        brk: &str,
        cont: &str,
        in_loop: bool,
    ) -> (Vec<Stmt>, bool) {
        let id = s.id;
        match s.kind {
            StmtKind::LabeledBreak(l) if l == label => {
                let a = assign(ctx, brk);
                if in_loop {
                    (
                        vec![Stmt {
                            id,
                            kind: StmtKind::Block(vec![
                                a,
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Break,
                                },
                            ]),
                        }],
                        true,
                    )
                } else {
                    (vec![a], true)
                }
            }
            StmtKind::LabeledContinue(l) if l == label => {
                let a = assign(ctx, cont);
                if in_loop {
                    (
                        vec![Stmt {
                            id,
                            kind: StmtKind::Block(vec![
                                a,
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Break,
                                },
                            ]),
                        }],
                        true,
                    )
                } else {
                    (vec![a], true)
                }
            }
            StmtKind::If { cond, then, els } => {
                let (then, f1) = list(ctx, then, label, brk, cont, in_loop);
                let (els, f2) = list(ctx, els, label, brk, cont, in_loop);
                (
                    vec![Stmt {
                        id,
                        kind: StmtKind::If { cond, then, els },
                    }],
                    f1 || f2,
                )
            }
            StmtKind::Block(inner) => {
                let (inner, f) = list(ctx, inner, label, brk, cont, in_loop);
                (
                    vec![Stmt {
                        id,
                        kind: StmtKind::Block(inner),
                    }],
                    f,
                )
            }
            StmtKind::TryCatch {
                body,
                param,
                catch_body,
            } => {
                let (body, f1) = list(ctx, body, label, brk, cont, in_loop);
                let (catch_body, f2) = list(ctx, catch_body, label, brk, cont, in_loop);
                (
                    vec![Stmt {
                        id,
                        kind: StmtKind::TryCatch {
                            body,
                            param,
                            catch_body,
                        },
                    }],
                    f1 || f2,
                )
            }
            StmtKind::TryFinally { body, finalizer } => {
                let (body, f1) = list(ctx, body, label, brk, cont, in_loop);
                let (finalizer, f2) = list(ctx, finalizer, label, brk, cont, in_loop);
                (
                    vec![Stmt {
                        id,
                        kind: StmtKind::TryFinally { body, finalizer },
                    }],
                    f1 || f2,
                )
            }
            StmtKind::Labeled { label: l, body } => {
                // Keep the label on its body; a propagation break after
                // an inner loop must stay outside that label.
                let (mut inner, f) = one(ctx, *body, label, brk, cont, in_loop);
                let first = inner.remove(0);
                let mut out = vec![Stmt {
                    id,
                    kind: StmtKind::Labeled {
                        label: l,
                        body: Box::new(first),
                    },
                }];
                out.extend(inner);
                (out, f)
            }
            StmtKind::While { cond, body } => {
                let (body, f) = list(ctx, body, label, brk, cont, true);
                let mut out = vec![Stmt {
                    id,
                    kind: StmtKind::While { cond, body },
                }];
                if f && in_loop {
                    out.push(propagate(ctx, brk, cont));
                }
                (out, f)
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                let (body, f) = list(ctx, body, label, brk, cont, true);
                let mut out = vec![Stmt {
                    id,
                    kind: StmtKind::For {
                        init,
                        cond,
                        update,
                        body,
                    },
                }];
                if f && in_loop {
                    out.push(propagate(ctx, brk, cont));
                }
                (out, f)
            }
            StmtKind::ForIn {
                name,
                is_var,
                coll,
                body,
            } => {
                let (body, f) = list(ctx, body, label, brk, cont, true);
                let mut out = vec![Stmt {
                    id,
                    kind: StmtKind::ForIn {
                        name,
                        is_var,
                        coll,
                        body,
                    },
                }];
                if f && in_loop {
                    out.push(propagate(ctx, brk, cont));
                }
                (out, f)
            }
            other => (vec![Stmt { id, kind: other }], false),
        }
    }
    fn list(
        ctx: &mut Ctx,
        stmts: Vec<Stmt>,
        label: &str,
        brk: &str,
        cont: &str,
        in_loop: bool,
    ) -> (Vec<Stmt>, bool) {
        let mut found = false;
        let mut out = Vec::with_capacity(stmts.len());
        for s in stmts {
            let (mut ss, f) = one(ctx, s, label, brk, cont, in_loop);
            found |= f;
            out.append(&mut ss);
        }
        (out, found)
    }
    list(ctx, stmts, label, brk, cont, in_loop)
}

/// Rewrite an awaited for-in into key collection plus an index loop
/// whose body can await (the index loop is handled by the loop-arrow
/// path). The collection expression is evaluated once; the key
/// enumeration reuses the synchronous ForIn lowering. Keys are
/// snapshotted before the body runs, but each key is re-checked for
/// existence when visited (JS skips keys deleted in the meantime; keys
/// added later are not visited).
fn rewrite_awaited_forin(
    ctx: &mut Ctx,
    name: String,
    is_var: bool,
    coll: Expr,
    body: Vec<Stmt>,
    label: Option<&str>,
    frame: &mut Vec<String>,
) -> Option<Vec<Stmt>> {
    let mut out = Vec::new();
    // Evaluate the collection once: the enumeration loop and the
    // per-key liveness check both read it.
    let coll_t = fresh_await_name(ctx, "coll");
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name: coll_t.clone(),
            ty: None,
            init: coll,
            is_var: false,
        },
    });
    let coll = Expr::Ident(coll_t.clone());
    let keys = fresh_await_name(ctx, "keys");
    let idx = fresh_await_name(ctx, "idx");
    // A `var` head is function-scoped. Declare it in the enclosing
    // frame (the enumeration loop uses a fresh head) so statements
    // after the loop still see it.
    if is_var {
        frame.push(name.clone());
    }
    let enum_key = fresh_await_name(ctx, "key");
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name: keys.clone(),
            ty: None,
            init: Expr::ArrayLit(Vec::new()),
            is_var: false,
        },
    });
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::ForIn {
            name: enum_key.clone(),
            is_var: false,
            coll: Box::new(coll),
            body: vec![Stmt {
                id: ctx.id(),
                kind: StmtKind::ExprStmt(Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident(keys.clone())),
                        "push".to_string(),
                    )),
                    vec![Expr::Ident(enum_key)],
                )),
            }],
        },
    });
    let elem = Expr::Index(
        Box::new(Expr::Ident(keys.clone())),
        Box::new(Expr::Ident(idx.clone())),
    );
    let bind = if is_var {
        Stmt {
            id: ctx.id(),
            kind: StmtKind::Assign {
                target: Expr::Ident(name),
                value: elem,
            },
        }
    } else {
        Stmt {
            id: ctx.id(),
            kind: StmtKind::VarDecl {
                name,
                ty: None,
                init: elem,
                is_var: false,
            },
        }
    };
    // JS for-in is live at visit time: a key deleted before it is
    // reached is skipped (the snapshot alone would still visit it).
    // Primitives (string indices) are exempt: `in` needs an object.
    let key_val = Expr::Index(
        Box::new(Expr::Ident(keys.clone())),
        Box::new(Expr::Ident(idx.clone())),
    );
    let coll_val = Expr::Ident(coll_t);
    let mut for_body = vec![
        Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::Logical {
                    and: true,
                    left: Box::new(Expr::BinOp(
                        BinOpKind::Eq,
                        Box::new(Expr::Typeof(Box::new(coll_val.clone()))),
                        Box::new(Expr::Str("object".to_string())),
                    )),
                    right: Box::new(Expr::Logical {
                        and: true,
                        left: Box::new(Expr::BinOp(
                            BinOpKind::Ne,
                            Box::new(coll_val.clone()),
                            Box::new(Expr::Ident("null".to_string())),
                        )),
                        right: Box::new(Expr::UnaryNot(Box::new(Expr::BinOp(
                            BinOpKind::In,
                            Box::new(key_val),
                            Box::new(coll_val),
                        )))),
                    }),
                },
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Continue,
                }],
                els: Vec::new(),
            },
        },
        bind,
    ];
    for_body.extend(body);
    let mut for_stmt = Stmt {
        id: ctx.id(),
        kind: StmtKind::For {
            init: Box::new(Stmt {
                id: ctx.id(),
                kind: StmtKind::VarDecl {
                    name: idx.clone(),
                    ty: None,
                    init: Expr::Num(0.0),
                    is_var: false,
                },
            }),
            cond: Expr::BinOp(
                BinOpKind::Lt,
                Box::new(Expr::Ident(idx.clone())),
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(keys)),
                    "length".to_string(),
                )),
            ),
            update: Box::new(Stmt {
                id: ctx.id(),
                kind: StmtKind::ExprStmt(Expr::IncDec {
                    name: idx,
                    delta: 1.0,
                    prefix: false,
                }),
            }),
            body: for_body,
        },
    };
    // Keep the label on the index loop: build_segments' loop-arrow
    // conversion turns jumps targeting it (from nested loops too)
    // into the loop's flags.
    if let Some(l) = label {
        for_stmt = Stmt {
            id: for_stmt.id,
            kind: StmtKind::Labeled {
                label: l.to_string(),
                body: Box::new(for_stmt),
            },
        };
    }
    out.push(for_stmt);
    Some(out)
}

/// Async segment output: (segments, awaited temporaries, frame cells).
type AsyncSegments = (Vec<Vec<Stmt>>, Vec<String>, Vec<String>);

/// Split a statement list into async segments at await points.
/// If/Block statements containing await become nested chains
/// (Batch HA); loops/try with await remain explicit Errs.
fn build_segments(
    ctx: &mut Ctx,
    name: &str,
    body: Vec<Stmt>,
    top_decls: Option<&Vec<String>>,
    ret: &AsyncReturn,
    tail_follows: bool,
) -> Option<AsyncSegments> {
    let mut segments: Vec<Vec<Stmt>> = vec![Vec::new()];
    let mut temps: Vec<String> = Vec::new();
    // Cells introduced by branch lowering that later segments of this
    // list read: the caller declares them in the enclosing frame.
    let mut frame_decls: Vec<String> = Vec::new();
    // Rewrites below can expand one statement into several, so the
    // input is processed as a worklist (rewritten statements go back
    // to the front and are handled by the same pipeline).
    let mut queue: std::collections::VecDeque<Stmt> = body.into();
    while let Some(stmt) = queue.pop_front() {
        let sid = stmt.id;
        // Batch HP: a labeled loop desugars as its loop. A label on an
        // awaited loop is kept for the loop-arrow conversion (labeled
        // jumps targeting it become the loop's break/continue flags);
        // a synchronous labeled loop keeps its label (D0 resolves it
        // natively), so jumps into it are never orphaned.
        let (mut stmt, loop_label) = match stmt.kind {
            StmtKind::Labeled { label, body }
                if matches!(
                    &body.kind,
                    StmtKind::While { .. } | StmtKind::For { .. } | StmtKind::ForIn { .. }
                ) && stmt_contains_await(&body) =>
            {
                (*body, Some(label))
            }
            other => (
                Stmt {
                    id: sid,
                    kind: other,
                },
                None,
            ),
        };
        // Await in a for-init: the init runs once before the first
        // condition, so hoist it ahead of the loop and leave an empty
        // init behind. The awaited loop lowering then only has to
        // sequence the body/update.
        if let StmtKind::For {
            init,
            cond,
            update,
            body,
        } = &stmt.kind
            && stmt_contains_await(init)
        {
            let init_stmt = (**init).clone();
            let for_stmt = Stmt {
                id: sid,
                kind: StmtKind::For {
                    init: Box::new(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Block(Vec::new()),
                    }),
                    cond: cond.clone(),
                    update: update.clone(),
                    body: body.clone(),
                },
            };
            queue.push_front(for_stmt);
            queue.push_front(init_stmt);
            continue;
        }
        // Await in a loop condition: move the condition into the body
        // (`let c = <cond>; if (!c) break;`) so the loop-arrow path
        // sequences it before each iteration (continue still reaches
        // the update/condition on the next iteration).
        stmt = match stmt.kind {
            StmtKind::While { cond, body } if expr_contains_await(&cond) => {
                let c = fresh_await_name(ctx, "cond");
                let mut new_body = vec![
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            name: c.clone(),
                            ty: None,
                            init: cond,
                            is_var: false,
                        },
                    },
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::UnaryNot(Box::new(Expr::Ident(c))),
                            then: vec![Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Break,
                            }],
                            els: Vec::new(),
                        },
                    },
                ];
                new_body.extend(body);
                Stmt {
                    id: sid,
                    kind: StmtKind::While {
                        cond: Expr::Bool(true),
                        body: new_body,
                    },
                }
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } if expr_contains_await(&cond) => {
                let c = fresh_await_name(ctx, "cond");
                let mut new_body = vec![
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            name: c.clone(),
                            ty: None,
                            init: cond,
                            is_var: false,
                        },
                    },
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::UnaryNot(Box::new(Expr::Ident(c))),
                            then: vec![Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Break,
                            }],
                            els: Vec::new(),
                        },
                    },
                ];
                new_body.extend(body);
                Stmt {
                    id: sid,
                    kind: StmtKind::For {
                        init,
                        cond: Expr::Bool(true),
                        update,
                        body: new_body,
                    },
                }
            }
            other => Stmt {
                id: sid,
                kind: other,
            },
        };
        // Awaited for-in: collect keys with the synchronous ForIn
        // lowering, then run an index loop whose body can await.
        if let StmtKind::ForIn {
            name,
            is_var,
            coll,
            body,
        } = stmt.kind
        {
            let body_awaits = body.iter().any(stmt_contains_await);
            if expr_contains_await(&coll) || body_awaits {
                let stmts = rewrite_awaited_forin(
                    ctx,
                    name,
                    is_var,
                    *coll,
                    body,
                    loop_label.as_deref(),
                    &mut frame_decls,
                )?;
                for s in stmts.into_iter().rev() {
                    queue.push_front(s);
                }
                continue;
            }
            stmt = Stmt {
                id: sid,
                kind: StmtKind::ForIn {
                    name,
                    is_var,
                    coll,
                    body,
                },
            };
        }
        // Await in a ternary/logical branch: lower the branch to an if
        // so it is evaluated lazily (the old eager split would have
        // evaluated the untaken branch).
        if stmt_await_in_branch(&stmt) {
            let stmts = lower_branch_await_stmt(ctx, stmt, &mut frame_decls)?;
            for s in stmts.into_iter().rev() {
                queue.push_front(s);
            }
            continue;
        }
        // Await in an if condition: bind the condition first, then
        // branch on the temporary. An eager `if (await p)` needs no
        // branch lowering (the await is unconditional); a ternary or
        // logical condition still goes through the lazy normalization
        // so the untaken branch is not evaluated.
        let if_branch = match &stmt.kind {
            StmtKind::If { cond, then, els } if expr_contains_await(cond) => {
                Some((cond.clone(), then.clone(), els.clone()))
            }
            _ => None,
        };
        if let Some((cond, then, els)) = if_branch {
            let c = fresh_await_name(ctx, "ifcond");
            frame_decls.push(c.clone());
            let mut stmts = Vec::new();
            normalize_await_expr(ctx, cond, &mut stmts, &c, &mut frame_decls)?;
            stmts.push(Stmt {
                id: sid,
                kind: StmtKind::If {
                    cond: Expr::Ident(c),
                    then,
                    els,
                },
            });
            for s in stmts.into_iter().rev() {
                queue.push_front(s);
            }
            continue;
        }
        // While/For with awaited body: recursive loop arrow
        // (Batch HD). Conditions/returns/breaks stay Errs.
        match &stmt.kind {
            StmtKind::While { cond, body: wbody } if stmt_contains_await(&stmt) => {
                if expr_contains_await(cond) {
                    ctx.err(format!(
                        "await in while condition unsupported in subset in {name}"
                    ));
                    return None;
                }
                let mut wbody = wbody.clone();
                let loop_name = format!("__loop_{}", ctx.id());
                // Batch HP: unlabeled break/continue flag-desugar.
                let brk_name = format!("__brk_{}", ctx.id());
                let cont_name = format!("__cont_{}", ctx.id());
                if let Some(l) = &loop_label {
                    wbody = rewrite_loop_label_flags(ctx, wbody, l, &brk_name, &cont_name, false).0;
                }
                let wbody_x = xform_flag_list(ctx, wbody, &brk_name, Some(&cont_name));
                let body_decls = stmts_toplevel_decls(&wbody_x);
                // Statements after the loop run from the loop's exit path
                // (same microtask as the last body continuation).
                let rest_name = format!("__rest_{}", ctx.id());
                let inline_rest = !queue.is_empty() && !tail_follows;
                if inline_rest {
                    let rest: Vec<Stmt> = queue.drain(..).collect();
                    let thunk = rest_thunk(
                        ctx,
                        name,
                        rest,
                        top_decls,
                        &mut frame_decls,
                        &rest_name,
                        ret,
                    )?;
                    segments.last_mut().unwrap().push(thunk);
                }
                let brk_exit = if inline_rest {
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Return(Some(Expr::Call(
                            Box::new(Expr::Ident(rest_name.clone())),
                            vec![],
                        ))),
                    }
                } else {
                    resolved_return_stmt(ctx)
                };
                let else_exit = if inline_rest {
                    Expr::Call(Box::new(Expr::Ident(rest_name.clone())), vec![])
                } else {
                    Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident("Promise".to_string())),
                            "resolve".to_string(),
                        )),
                        vec![],
                    )
                };
                // Continuation appended to the body chain's last segment
                // (same microtask as the awaited continuation).
                let recurse_body = vec![
                    ret.guard(ctx),
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::Ident(brk_name.clone()),
                            then: vec![brk_exit],
                            els: Vec::new(),
                        },
                    },
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Return(Some(Expr::Call(
                            Box::new(Expr::Ident(loop_name.clone())),
                            vec![],
                        ))),
                    },
                ];
                let (body_chain, body_frame) = chain_from_stmts_tail(
                    ctx,
                    name,
                    wbody_x,
                    Some(&body_decls),
                    ret,
                    recurse_body,
                )?;
                let mut arrow_body = vec![
                    flag_init_stmt(ctx, &brk_name),
                    flag_init_stmt(ctx, &cont_name),
                ];
                arrow_body.extend(predeclare_stmts(ctx, &body_decls));
                arrow_body.extend(predeclare_stmts(ctx, &body_frame));
                arrow_body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Ternary(
                        Box::new(cond.clone()),
                        Box::new(body_chain),
                        Box::new(else_exit),
                    ))),
                });
                let arrow = Expr::FnExpr {
                    params: Vec::new(),
                    body: arrow_body,
                    rest: None,
                    defaults: Vec::new(),
                    arrow: true,
                    name: None,
                    strict: ctx.strict,
                    source: None,
                };
                segments.last_mut().unwrap().push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        name: loop_name.clone(),
                        ty: None,
                        init: arrow,
                        is_var: false,
                    },
                });
                segments.last_mut().unwrap().push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Call(
                        Box::new(Expr::Ident(loop_name)),
                        vec![],
                    ))),
                });
                if !inline_rest {
                    temps.push(format!("__await_{}", ctx.id()));
                    segments.push(Vec::new());
                }
                continue;
            }
            StmtKind::For {
                init,
                cond,
                update,
                body: fbody,
            } if stmt_contains_await(&stmt) => {
                if expr_contains_await(cond) {
                    ctx.err(format!(
                        "await in for condition unsupported in subset in {name}"
                    ));
                    return None;
                }
                if stmt_contains_await(init) {
                    ctx.err(format!("await in for init unsupported in subset in {name}"));
                    return None;
                }
                let mut fbody = fbody.clone();
                let loop_name = format!("__loop_{}", ctx.id());
                // Batch HP: unlabeled break/continue flag-desugar.
                let brk_name = format!("__brk_{}", ctx.id());
                let cont_name = format!("__cont_{}", ctx.id());
                if let Some(l) = &loop_label {
                    fbody = rewrite_loop_label_flags(ctx, fbody, l, &brk_name, &cont_name, false).0;
                }
                let fbody_x = xform_flag_list(ctx, fbody, &brk_name, Some(&cont_name));
                let body_decls = stmts_toplevel_decls(&fbody_x);
                // Statements after the loop run from the loop's exit path
                // (same microtask as the last body continuation).
                let rest_name = format!("__rest_{}", ctx.id());
                let inline_rest = !queue.is_empty() && !tail_follows;
                if inline_rest {
                    let rest: Vec<Stmt> = queue.drain(..).collect();
                    let thunk = rest_thunk(
                        ctx,
                        name,
                        rest,
                        top_decls,
                        &mut frame_decls,
                        &rest_name,
                        ret,
                    )?;
                    segments.last_mut().unwrap().push(thunk);
                }
                let brk_exit = if inline_rest {
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Return(Some(Expr::Call(
                            Box::new(Expr::Ident(rest_name.clone())),
                            vec![],
                        ))),
                    }
                } else {
                    resolved_return_stmt(ctx)
                };
                let else_exit = if inline_rest {
                    Expr::Call(Box::new(Expr::Ident(rest_name.clone())), vec![])
                } else {
                    Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident("Promise".to_string())),
                            "resolve".to_string(),
                        )),
                        vec![],
                    )
                };
                // for-update runs unless broken or returned; break
                // exits without recursing (continue still updates).
                let mut after_body: Vec<Stmt> = vec![
                    ret.guard(ctx),
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::UnaryNot(Box::new(Expr::Ident(brk_name.clone()))),
                            then: vec![(**update).clone()],
                            els: Vec::new(),
                        },
                    },
                ];
                after_body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::Ident(brk_name.clone()),
                        then: vec![brk_exit],
                        els: Vec::new(),
                    },
                });
                after_body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Call(
                        Box::new(Expr::Ident(loop_name.clone())),
                        vec![],
                    ))),
                });
                // Await in the update: the recursive tail is itself a
                // statement list, so chain it - the update sequences
                // between iterations, before the next condition.
                let (recurse_body, update_frame) = if stmt_contains_await(update) {
                    let decls = stmts_toplevel_decls(&after_body);
                    let (chain, frame) =
                        chain_from_stmts(ctx, name, after_body, Some(&decls), ret)?;
                    (
                        vec![Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Return(Some(chain)),
                        }],
                        frame,
                    )
                } else {
                    (after_body, Vec::new())
                };
                let (body_chain, body_frame) = chain_from_stmts_tail(
                    ctx,
                    name,
                    fbody_x,
                    Some(&body_decls),
                    ret,
                    recurse_body,
                )?;
                let mut arrow_body = vec![
                    flag_init_stmt(ctx, &brk_name),
                    flag_init_stmt(ctx, &cont_name),
                ];
                arrow_body.extend(predeclare_stmts(ctx, &body_decls));
                arrow_body.extend(predeclare_stmts(ctx, &body_frame));
                arrow_body.extend(predeclare_stmts(ctx, &update_frame));
                arrow_body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Ternary(
                        Box::new(cond.clone()),
                        Box::new(body_chain),
                        Box::new(else_exit),
                    ))),
                });
                let arrow = Expr::FnExpr {
                    params: Vec::new(),
                    body: arrow_body,
                    rest: None,
                    defaults: Vec::new(),
                    arrow: true,
                    name: None,
                    strict: ctx.strict,
                    source: None,
                };
                segments.last_mut().unwrap().push((**init).clone());
                segments.last_mut().unwrap().push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        name: loop_name.clone(),
                        ty: None,
                        init: arrow,
                        is_var: false,
                    },
                });
                segments.last_mut().unwrap().push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Call(
                        Box::new(Expr::Ident(loop_name)),
                        vec![],
                    ))),
                });
                if !inline_rest {
                    temps.push(format!("__await_{}", ctx.id()));
                    segments.push(Vec::new());
                }
                continue;
            }
            _ => {}
        }
        // If/Block with nested awaits: whole statement becomes
        // the segment's awaited expression (Batch HA).
        let nested_chain = match &stmt.kind {
            StmtKind::If { cond, then, els } if stmt_contains_await(&stmt) => {
                if expr_contains_await(cond) {
                    ctx.err(format!(
                        "await in if condition unsupported in subset in {name}"
                    ));
                    return None;
                }
                let mut decls = stmts_toplevel_decls(then);
                decls.extend(stmts_toplevel_decls(els));
                let (then_chain, then_frame) =
                    chain_from_stmts(ctx, name, then.clone(), Some(&decls), ret)?;
                let else_decls = stmts_toplevel_decls(els);
                let (else_chain, else_frame) = if els.is_empty() {
                    (
                        Expr::Call(
                            Box::new(Expr::Member(
                                Box::new(Expr::Ident("Promise".to_string())),
                                "resolve".to_string(),
                            )),
                            vec![],
                        ),
                        Vec::new(),
                    )
                } else {
                    chain_from_stmts(ctx, name, els.clone(), Some(&else_decls), ret)?
                };
                decls.extend(then_frame);
                decls.extend(else_frame);
                Some((
                    Expr::Ternary(
                        Box::new(cond.clone()),
                        Box::new(then_chain),
                        Box::new(else_chain),
                    ),
                    decls,
                ))
            }
            StmtKind::Block(inner) if stmt_contains_await(&stmt) => {
                let mut decls = stmts_toplevel_decls(inner);
                let (chain, frame) = chain_from_stmts(ctx, name, inner.clone(), Some(&decls), ret)?;
                decls.extend(frame);
                Some((chain, decls))
            }
            // Batch HJ: try/catch with awaited body (or catch)
            // becomes try_chain.then(undefined, (err) => catch_chain);
            // the rejection handler binds the catch param from the
            // `err` temp before running the catch segments.
            StmtKind::TryCatch {
                body: tbody,
                param,
                catch_body,
            } if stmt_contains_await(&stmt) => {
                let mut decls = stmts_toplevel_decls(tbody);
                decls.extend(stmts_toplevel_decls(catch_body));
                if let Some(p) = param
                    && !decls.contains(p)
                {
                    decls.push(p.clone());
                }
                let try_decls = stmts_toplevel_decls(tbody);
                let (try_chain, try_frame) =
                    chain_from_stmts(ctx, name, tbody.clone(), Some(&try_decls), ret)?;
                let err_temp = format!("__await_err_{}", ctx.id());
                let mut catch_stmts: Vec<Stmt> = Vec::new();
                if let Some(p) = param {
                    catch_stmts.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            name: p.clone(),
                            ty: None,
                            init: Expr::Ident(err_temp.clone()),
                            is_var: false,
                        },
                    });
                }
                catch_stmts.extend(catch_body.clone());
                let catch_decls = stmts_toplevel_decls(&catch_stmts);
                let (catch_chain, catch_frame) =
                    chain_from_stmts(ctx, name, catch_stmts, Some(&catch_decls), ret)?;
                decls.extend(try_frame);
                decls.extend(catch_frame);
                let on_rejected = Expr::FnExpr {
                    params: vec![err_temp],
                    body: vec![Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Return(Some(catch_chain)),
                    }],
                    rest: None,
                    defaults: vec![None],
                    arrow: true,
                    name: None,
                    strict: ctx.strict,
                    source: None,
                };
                Some((
                    Expr::Call(
                        Box::new(Expr::Member(Box::new(try_chain), "then".to_string())),
                        vec![Expr::Ident("undefined".to_string()), on_rejected],
                    ),
                    decls,
                ))
            }
            // PAH54: try/finally with await. The finalizer runs on both
            // normal and abrupt completion, so the body and the finalizer
            // each become a chain: the body chain settles, `$fin` runs,
            // then a rejection rethrows. `$fin` is a local arrow in this
            // segment, so both handlers (and the finalizer's own await
            // segments) stay nested inside the same frame and share the
            // enclosing bindings - e.g. a for-of iterator and its done
            // flag, which is what keeps IteratorClose on `break`.
            // PAH57: a pending `return` from the body is saved and cleared
            // before the finalizer runs, then restored if the finalizer
            // completes normally; a finalizer return (or throw) overrides.
            StmtKind::TryFinally {
                body: tbody,
                finalizer,
            } if stmt_contains_await(&stmt) => {
                let try_decls = stmts_toplevel_decls(tbody);
                let (try_chain, try_frame) =
                    chain_from_stmts(ctx, name, tbody.clone(), Some(&try_decls), ret)?;
                let fin_decls = stmts_toplevel_decls(finalizer);
                let (fin_chain, fin_frame) =
                    chain_from_stmts(ctx, name, finalizer.clone(), Some(&fin_decls), ret)?;
                let mut decls = try_frame;
                decls.extend(fin_frame);
                let fin_name = format!("__await_fin_{}", ctx.id());
                segments.last_mut().unwrap().push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        name: fin_name.clone(),
                        ty: None,
                        init: Expr::FnExpr {
                            params: Vec::new(),
                            body: vec![Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Return(Some(fin_chain)),
                            }],
                            rest: None,
                            defaults: Vec::new(),
                            arrow: true,
                            name: None,
                            strict: ctx.strict,
                            source: None,
                        },
                        is_var: false,
                    },
                });
                let saved_done = format!("__await_sd_{}", ctx.id());
                let saved_val = format!("__await_sv_{}", ctx.id());
                let restore = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::UnaryNot(Box::new(Expr::Ident(ret.done.clone()))),
                        then: vec![
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Assign {
                                    target: Expr::Ident(ret.done.clone()),
                                    value: Expr::Ident(saved_done.clone()),
                                },
                            },
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Assign {
                                    target: Expr::Ident(ret.value.clone()),
                                    value: Expr::Ident(saved_val.clone()),
                                },
                            },
                        ],
                        els: Vec::new(),
                    },
                };
                let restore_value = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Ident(ret.value.clone()))),
                };
                let mut fulfilled_body = vec![
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            name: saved_done,
                            ty: None,
                            init: Expr::Ident(ret.done.clone()),
                            is_var: false,
                        },
                    },
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            name: saved_val,
                            ty: None,
                            init: Expr::Ident(ret.value.clone()),
                            is_var: false,
                        },
                    },
                ];
                fulfilled_body.extend(ret.clear(ctx));
                fulfilled_body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Call(Box::new(Expr::Ident(fin_name.clone())), vec![])),
                            "then".to_string(),
                        )),
                        vec![Expr::FnExpr {
                            params: Vec::new(),
                            body: vec![restore, restore_value],
                            rest: None,
                            defaults: Vec::new(),
                            arrow: true,
                            name: None,
                            strict: ctx.strict,
                            source: None,
                        }],
                    ))),
                });
                let on_fulfilled = Expr::FnExpr {
                    params: Vec::new(),
                    body: fulfilled_body,
                    rest: None,
                    defaults: Vec::new(),
                    arrow: true,
                    name: None,
                    strict: ctx.strict,
                    source: None,
                };
                let err_name = format!("__await_e_{}", ctx.id());
                let rethrow = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::UnaryNot(Box::new(Expr::Ident(ret.done.clone()))),
                        then: vec![Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Throw(Expr::Ident(err_name.clone())),
                        }],
                        els: Vec::new(),
                    },
                };
                let mut rejected_body = ret.clear(ctx);
                rejected_body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Return(Some(Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Call(Box::new(Expr::Ident(fin_name)), vec![])),
                            "then".to_string(),
                        )),
                        vec![Expr::FnExpr {
                            params: Vec::new(),
                            body: vec![
                                rethrow,
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Return(Some(Expr::Ident(ret.value.clone()))),
                                },
                            ],
                            rest: None,
                            defaults: Vec::new(),
                            arrow: true,
                            name: None,
                            strict: ctx.strict,
                            source: None,
                        }],
                    ))),
                });
                let on_rejected = Expr::FnExpr {
                    params: vec![err_name],
                    body: rejected_body,
                    rest: None,
                    defaults: vec![None],
                    arrow: true,
                    name: None,
                    strict: ctx.strict,
                    source: None,
                };
                Some((
                    Expr::Call(
                        Box::new(Expr::Member(Box::new(try_chain), "then".to_string())),
                        vec![on_fulfilled, on_rejected],
                    ),
                    decls,
                ))
            }
            _ => None,
        };
        if let Some((awaited, decls)) = nested_chain {
            // Batch HJ: predeclare branch locals in the current
            // segment so every nested segment arrow captures the
            // shared cells.
            for s in predeclare_stmts(ctx, &decls) {
                segments.last_mut().unwrap().push(s);
            }
            segments.last_mut().unwrap().push(Stmt {
                id: ctx.id(),
                kind: StmtKind::Return(Some(awaited)),
            });
            temps.push(format!("__await_{}", ctx.id()));
            segments.push(Vec::new());
            continue;
        }
        let temp = format!("__await_{}", ctx.id());
        let mut found: Vec<Expr> = Vec::new();
        let new_stmt = match &stmt.kind {
            StmtKind::VarDecl {
                name: n,
                ty,
                init,
                is_var,
            } => {
                let new_init = replace_awaits_expr(init, &temp, &mut found);
                if top_decls.map(|d| d.contains(n)).unwrap_or(false) {
                    Stmt {
                        id: stmt.id,
                        kind: StmtKind::SharedInit {
                            name: n.clone(),
                            value: new_init,
                        },
                    }
                } else {
                    Stmt {
                        id: stmt.id,
                        kind: StmtKind::VarDecl {
                            name: n.clone(),
                            ty: ty.clone(),
                            init: new_init,
                            is_var: *is_var,
                        },
                    }
                }
            }
            StmtKind::Assign { target, value } => Stmt {
                id: stmt.id,
                kind: StmtKind::Assign {
                    target: replace_awaits_expr(target, &temp, &mut found),
                    value: replace_awaits_expr(value, &temp, &mut found),
                },
            },
            StmtKind::ExprStmt(e) => Stmt {
                id: stmt.id,
                kind: StmtKind::ExprStmt(replace_awaits_expr(e, &temp, &mut found)),
            },
            StmtKind::Return(Some(e)) => Stmt {
                id: stmt.id,
                kind: StmtKind::Return(Some(replace_awaits_expr(e, &temp, &mut found))),
            },
            _ => {
                if stmt_contains_await(&stmt) {
                    ctx.err(format!(
                        "await in control flow unsupported in subset (straight-line async only) in {name}"
                    ));
                    return None;
                }
                stmt.clone()
            }
        };
        if found.len() > 1 {
            ctx.err(format!(
                "multiple awaits in one statement unsupported in subset in {name}"
            ));
            return None;
        }
        if found.is_empty() {
            segments.last_mut().unwrap().push(new_stmt);
        } else {
            segments.last_mut().unwrap().push(Stmt {
                id: ctx.id(),
                kind: StmtKind::Return(Some(found[0].clone())),
            });
            temps.push(temp);
            segments.push(vec![new_stmt]);
        }
    }
    Some((segments, temps, frame_decls))
}

/// Async desugar (Batch GS/HA): segment chains via
/// Promise.resolve().then(fn); straight-line, If/Block, loops and
/// try statements with await are segmented. PAH57: returns cross
/// segments through completion cells, so a return from an awaited
/// branch/loop runs its finally and resolves the chain with its
/// value. Conditions with await remain explicit Errs.
fn async_desugar(ctx: &mut Ctx, name: &str, body: Vec<Stmt>) -> Option<Vec<Stmt>> {
    // PAH57: returns cross segment arrows through shared completion
    // cells. Rewrite them before splitting so `return await x` still
    // splits at its await, and guard every segment afterwards.
    let ret = AsyncReturn::new(ctx);
    // Function declarations are initialized at scope entry. Segments run
    // the body across arrows, so a declaration that lands in a later
    // segment would still be in its TDZ for seg0 (`typeof g` before an
    // `await` used to reject the async function). Rewrite top-level
    // declarations as shared-cell assignments initialized ahead of the
    // first await, preserving their order; block-scoped declarations
    // stay where they are.
    let mut hoisted: Vec<Stmt> = Vec::new();
    let mut rest: Vec<Stmt> = Vec::new();
    for s in body {
        match s.kind {
            StmtKind::FnDecl {
                name,
                params,
                body,
                rest: r,
                defaults,
                strict,
                generator,
                is_async: _,
                source,
            } => {
                let fe = Expr::FnExpr {
                    params,
                    body,
                    rest: r,
                    defaults,
                    arrow: false,
                    name: Some(name.clone()),
                    strict,
                    source,
                };
                let init = if generator {
                    Expr::GeneratorFnExpr(Box::new(fe))
                } else {
                    fe
                };
                hoisted.push(Stmt {
                    id: s.id,
                    kind: StmtKind::VarDecl {
                        name,
                        ty: None,
                        init,
                        is_var: false,
                    },
                });
            }
            _ => rest.push(s),
        }
    }
    let mut body = hoisted;
    body.extend(rest);
    rewrite_returns(ctx, &mut body, &ret);
    // Batch HA fix: top-level VarDecl names are predeclared in
    // the function frame (shared cells across segments); segment
    // VarDecls for those names become declaration stores. Lexical
    // bindings start uninitialized (TDZ), `var` bindings as undefined.
    let mut top_decls: Vec<(String, bool)> = Vec::new();
    for s in &body {
        if let StmtKind::VarDecl { name, is_var, .. } = &s.kind {
            match top_decls.iter_mut().find(|(n, _)| n == name) {
                Some(e) => e.1 &= *is_var,
                None => top_decls.push((name.clone(), *is_var)),
            }
        }
    }
    let top_names: Vec<String> = top_decls.iter().map(|(n, _)| n.clone()).collect();
    let (segments, temps, frame_decls) =
        build_segments(ctx, name, body, Some(&top_names), &ret, false)?;
    let acc = chain_from_segments(ctx, segments, temps, &ret);
    let mut out: Vec<Stmt> = Vec::new();
    for (n, is_var) in &top_decls {
        out.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::VarDecl {
                name: n.clone(),
                ty: None,
                init: if *is_var {
                    Expr::Ident("undefined".to_string())
                } else {
                    Expr::Ident("__anagama_tdz__".to_string())
                },
                is_var: false,
            },
        });
    }
    for n in &frame_decls {
        out.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::VarDecl {
                name: n.clone(),
                ty: None,
                init: Expr::Ident("undefined".to_string()),
                is_var: false,
            },
        });
    }
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name: ret.done.clone(),
            ty: None,
            init: Expr::Bool(false),
            is_var: false,
        },
    });
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name: ret.value.clone(),
            ty: None,
            init: Expr::Ident("undefined".to_string()),
            is_var: false,
        },
    });
    // The chain itself resolves with the completion value: every return
    // site returns `ret.value`, guards return it on early exits, and the
    // try/finally handlers return it after restoring. A trailing
    // `.then(() => ret.value)` mapping would settle the function's
    // promise one microtask later than Node.
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::Return(Some(acc)),
    });
    Some(out)
}

fn convert_function(ctx: &mut Ctx, f: &Function<'_>) -> Option<FunctionDecl> {
    let name = f.id.as_ref().map(|i| i.name.to_string())?;
    if f.generator && f.r#async && ctx.async_lowering != AsyncLowering::KeepAwait {
        // Recorded PAH58: an async generator needs await-suspension
        // inside the resumable generator frame. `await` is desugared
        // here into promise-chain segments (async_desugar), while a
        // generator suspends only at Yield; a yield inside a desugared
        // segment would land in a nested arrow and lose the frame.
        // Composing both state machines (plus the AsyncGenerator
        // request queue and `for await`) is a driver redesign, not a
        // subset extension.
        ctx.err("async generator functions unsupported in subset");
        return None;
    }
    let node_id = ctx.id();
    // Register the top-level name in the module scope (identity
    // unless redeclared) so nested same-name declarations shadow
    // it instead of resolving to this function.
    ctx.declare(&name);
    let outer_strict = ctx.strict;
    let strict = outer_strict
        || f.body
            .as_ref()
            .map(|b| has_use_strict(&b.directives))
            .unwrap_or(false);
    ctx.strict = strict;
    ctx.push_scope();
    ctx.record_fn_loc(&name, f.span);
    ctx.push_fn_ctx(&name);
    let (mut params, mut rest, mut defaults, prologue) = convert_formal_params(ctx, &f.params)?;
    let this_name = if ctx.for_of == ForOfLowering::NativeProtocol {
        let raw = format!("__this_{}", ctx.id());
        let name = ctx.declare(&raw);
        params.insert(0, (name.clone(), None));
        defaults.insert(0, None);
        if let Some(r) = rest.as_mut() {
            *r += 1;
        }
        Some(name)
    } else {
        None
    };
    let ret = f
        .return_type
        .as_ref()
        .map(|a| convert_ty(ctx, &a.type_annotation));
    let mut body = prologue;
    body.extend(match &f.body {
        Some(b) => {
            predeclare_fn_decls(ctx, &b.statements);
            // A function body is a block scope: predeclare `let`/`const`
            // names too, so `typeof x` before `let x` keeps TDZ instead
            // of folding to "undefined" as an undeclared global.
            predeclare_var_decls(ctx, &b.statements);
            b.statements
                .iter()
                .filter_map(|s| convert_stmt(ctx, s))
                .collect()
        }
        None => Vec::new(),
    });
    ctx.pop_fn_ctx();
    let is_async = f.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
    if f.r#async && !is_async {
        body = async_desugar(ctx, &name, body)?;
    }
    if let Some(this_name) = &this_name {
        for s in body.iter_mut() {
            rewrite_this_stmt(s, this_name);
        }
        for d in defaults.iter_mut().flatten() {
            rewrite_this_expr(d, this_name);
        }
    }
    if ret.is_none() {
        ctx.err(format!(
            "function {name} lacks explicit return type (ADR-30)"
        ));
    }
    ctx.pop_scope();
    ctx.strict = outer_strict;
    let source = ctx.span_text(f.span);
    Some(FunctionDecl {
        node_id,
        name,
        params,
        rest,
        defaults,
        ret,
        body,
        exported: false,
        strict,
        generator: f.generator,
        is_async,
        source,
    })
}

pub(crate) fn convert_ty(ctx: &mut Ctx, t: &TSType<'_>) -> TyExpr {
    match t {
        // Upstream oxc variant names (not brand mentions): these
        // two contain the former brand as a substring of TS+word.
        TSType::TSNumberKeyword(_) => TyExpr::Num,
        TSType::TSStringKeyword(_) => TyExpr::Str,
        TSType::TSBooleanKeyword(_) => TyExpr::Bool,
        TSType::TSVoidKeyword(_) => TyExpr::Void,
        TSType::TSAnyKeyword(_) | TSType::TSUnknownKeyword(_) => TyExpr::Any,
        TSType::TSUndefinedKeyword(_) => TyExpr::Named("undefined".into()),
        TSType::TSNullKeyword(_) => TyExpr::Named("null".into()),
        TSType::TSArrayType(a) => TyExpr::Arr(Box::new(convert_ty(ctx, &a.element_type))),
        TSType::TSUnionType(u) => {
            TyExpr::Union(u.types.iter().map(|x| convert_ty(ctx, x)).collect())
        }
        TSType::TSParenthesizedType(p) => convert_ty(ctx, &p.type_annotation),
        TSType::TSFunctionType(f) => {
            TyExpr::Fn(Box::new(convert_ty(ctx, &f.return_type.type_annotation)))
        }
        TSType::TSConstructorType(c) => {
            TyExpr::Fn(Box::new(convert_ty(ctx, &c.return_type.type_annotation)))
        }
        TSType::TSTypeReference(r) => TyExpr::Named(match &r.type_name {
            TSTypeName::IdentifierReference(i) => i.name.to_string(),
            _ => "<qualified>".into(),
        }),
        TSType::TSLiteralType(l) => match &l.literal {
            TSLiteral::StringLiteral(s) => TyExpr::Literal(encode_js_literal!(s.value.chars())),
            TSLiteral::NumericLiteral(n) => TyExpr::Literal(n.value.to_string()),
            TSLiteral::BooleanLiteral(b) => TyExpr::Literal(b.value.to_string()),
            _ => {
                ctx.err("unsupported literal type");
                TyExpr::Any
            }
        },
        TSType::TSTypeLiteral(lit) => {
            if lit.members.len() == 1 {
                let call_ret = match &lit.members[0] {
                    TSSignature::TSCallSignatureDeclaration(c) => Some(
                        c.return_type
                            .as_ref()
                            .map(|a| convert_ty(ctx, &a.type_annotation))
                            .unwrap_or(TyExpr::Any),
                    ),
                    TSSignature::TSConstructSignatureDeclaration(c) => Some(
                        c.return_type
                            .as_ref()
                            .map(|a| convert_ty(ctx, &a.type_annotation))
                            .unwrap_or(TyExpr::Any),
                    ),
                    _ => None,
                };
                if let Some(ret) = call_ret {
                    return TyExpr::Fn(Box::new(ret));
                }
            }
            let mut fields = Vec::new();
            for m in &lit.members {
                match m {
                    TSSignature::TSPropertySignature(p) => {
                        let name = match &p.key {
                            PropertyKey::StaticIdentifier(id) => id.name.to_string(),
                            PropertyKey::StaticStringLiteral(s) => {
                                encode_js_literal!(s.value.chars())
                            }
                            _ => "?".into(),
                        };
                        let ty = p
                            .type_annotation
                            .as_ref()
                            .map(|a| convert_ty(ctx, &a.type_annotation))
                            .unwrap_or(TyExpr::Any);
                        fields.push((name, ty));
                    }
                    TSSignature::TSMethodSignature(m) => {
                        let name = match &m.key {
                            PropertyKey::StaticIdentifier(id) => id.name.to_string(),
                            PropertyKey::StaticStringLiteral(s) => {
                                encode_js_literal!(s.value.chars())
                            }
                            _ => "?".into(),
                        };
                        let ty = m
                            .return_type
                            .as_ref()
                            .map(|a| TyExpr::Fn(Box::new(convert_ty(ctx, &a.type_annotation))))
                            .unwrap_or(TyExpr::Fn(Box::new(TyExpr::Any)));
                        fields.push((name, ty));
                    }
                    TSSignature::TSCallSignatureDeclaration(_)
                    | TSSignature::TSConstructSignatureDeclaration(_) => {
                        ctx.err("mixed call-signature type literal unsupported");
                    }
                    _ => ctx.err("unsupported type-literal member"),
                }
            }
            TyExpr::Obj(fields)
        }
        other => {
            ctx.err(format!("unsupported type construct: {other:?}"));
            TyExpr::Any
        }
    }
}

/// Pre-declare direct function declarations in a statement
/// list (Batch GV): JS instantiates them at block entry, so
/// name resolution must see them regardless of textual order.
fn predeclare_fn_decls(ctx: &mut Ctx, stmts: &[Statement<'_>]) {
    for s in stmts {
        if let Statement::FunctionDeclaration(f) = s
            && let Some(id) = &f.id
        {
            ctx.declare(&id.name);
        }
    }
}

/// Batch NI: predeclare direct variable declarator names in
/// the current scope before converting any statement, so
/// inner locals shadowing them (params, catch bindings in
/// earlier-declared functions) rename consistently instead
/// of colliding with the later global slot in dyn lowering
/// (which resolves globals before locals).
fn predeclare_var_decls(ctx: &mut Ctx, stmts: &[Statement<'_>]) {
    fn declare_decl(ctx: &mut Ctx, v: &oxc_ast::ast::VariableDeclaration<'_>) {
        let is_var = v.kind == VariableDeclarationKind::Var;
        for d in v.declarations.iter() {
            predeclare_binding_pattern(ctx, &d.id);
            if is_var {
                let mut names = Vec::new();
                binding_pattern_names(ctx, &d.id, &mut names);
                for n in &names {
                    ctx.mark_var(n);
                }
            }
        }
    }
    for s in stmts {
        match s {
            Statement::VariableDeclaration(v) => declare_decl(ctx, v),
            // Class declarations bind like `let` (TDZ): predeclare so
            // `typeof` before the declaration keeps TDZ instead of
            // reading as an undeclared global (Batch PAH51).
            Statement::ClassDeclaration(c) => {
                if let Some(id) = &c.id {
                    ctx.declare(&id.name);
                }
            }
            Statement::ExportDeclaration(e) => match &e.declaration {
                Declaration::VariableDeclaration(v) => declare_decl(ctx, v),
                Declaration::ClassDeclaration(c) => {
                    if let Some(id) = &c.id {
                        ctx.declare(&id.name);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// Converted `var` declaration names in a statement list, recursively
/// through nested blocks but not into nested functions. Used to make a
/// try region's function-scoped vars visible to catch/finally.
fn var_decl_names(stmts: &[Stmt]) -> Vec<String> {
    fn walk(stmts: &[Stmt], out: &mut Vec<String>) {
        for s in stmts {
            match &s.kind {
                StmtKind::VarDecl {
                    name, is_var: true, ..
                } => {
                    if !out.iter().any(|n| n == name) {
                        out.push(name.clone());
                    }
                }
                StmtKind::Block(ss) => walk(ss, out),
                StmtKind::If { then, els, .. } => {
                    walk(then, out);
                    walk(els, out);
                }
                StmtKind::While { body, .. } => walk(body, out),
                StmtKind::For { init, body, .. } => {
                    walk(std::slice::from_ref(init.as_ref()), out);
                    walk(body, out);
                }
                StmtKind::TryCatch {
                    body, catch_body, ..
                } => {
                    walk(body, out);
                    walk(catch_body, out);
                }
                StmtKind::TryFinally { body, finalizer } => {
                    walk(body, out);
                    walk(finalizer, out);
                }
                StmtKind::Labeled { body, .. } => walk(std::slice::from_ref(body.as_ref()), out),
                StmtKind::FnDecl { .. } => {}
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(stmts, &mut out);
    out
}

/// Predeclare every name bound by a binding pattern into the current
/// scope, so default expressions inside the pattern resolve to the
/// pattern's own bindings (TDZ at runtime) rather than an outer scope.
fn predeclare_object_pattern(ctx: &mut Ctx, op: &ObjectPattern<'_>) {
    for p in &op.properties {
        predeclare_binding_pattern(ctx, &p.value);
    }
    if let Some(r) = &op.rest {
        predeclare_binding_pattern(ctx, &r.argument);
    }
}

fn predeclare_array_pattern(ctx: &mut Ctx, ap: &ArrayPattern<'_>) {
    for el in &ap.elements {
        if let Some(p) = el.as_binding_pattern() {
            predeclare_binding_pattern(ctx, p);
        }
    }
    if let Some(r) = &ap.rest {
        predeclare_binding_pattern(ctx, &r.argument);
    }
}

fn predeclare_binding_pattern(ctx: &mut Ctx, pat: &BindingPattern<'_>) {
    match pat {
        BindingPattern::BindingIdentifier(id) => {
            ctx.declare(&id.name);
        }
        BindingPattern::AssignmentPattern(a) => predeclare_binding_pattern(ctx, &a.left),
        BindingPattern::ObjectPattern(op) => predeclare_object_pattern(ctx, op),
        BindingPattern::ArrayPattern(ap) => predeclare_array_pattern(ctx, ap),
    }
}

/// Resolved bound names of a binding pattern, in binding order.
fn binding_pattern_names(ctx: &Ctx, pat: &BindingPattern<'_>, out: &mut Vec<String>) {
    match pat {
        BindingPattern::BindingIdentifier(id) => out.push(ctx.resolve(&id.name)),
        BindingPattern::AssignmentPattern(a) => binding_pattern_names(ctx, &a.left, out),
        BindingPattern::ObjectPattern(op) => {
            for p in &op.properties {
                binding_pattern_names(ctx, &p.value, out);
            }
            if let Some(r) = &op.rest {
                binding_pattern_names(ctx, &r.argument, out);
            }
        }
        BindingPattern::ArrayPattern(ap) => {
            for el in &ap.elements {
                if let Some(p) = el.as_binding_pattern() {
                    binding_pattern_names(ctx, p, out);
                }
            }
            if let Some(r) = &ap.rest {
                binding_pattern_names(ctx, &r.argument, out);
            }
        }
    }
}

fn destr_local(ctx: &mut Ctx, name: String, init: Expr) -> Stmt {
    Stmt {
        id: ctx.id(),
        kind: StmtKind::VarDecl {
            name,
            ty: None,
            init,
            is_var: false,
        },
    }
}

/// Object destructuring requires an object-coercible source. Member reads
/// already throw for null/undefined, but empty and rest-only patterns
/// would not, so emit the explicit guard.
fn destr_object_nullish_guard(ctx: &mut Ctx, src: &str, out: &mut Vec<Stmt>) {
    let null = Expr::Ident("null".to_string());
    let undef = Expr::Ident("undefined".to_string());
    let cond = Expr::Logical {
        and: false,
        left: Box::new(Expr::BinOp(
            BinOpKind::Eq,
            Box::new(Expr::Ident(src.to_string())),
            Box::new(null),
        )),
        right: Box::new(Expr::BinOp(
            BinOpKind::Eq,
            Box::new(Expr::Ident(src.to_string())),
            Box::new(undef),
        )),
    };
    let ty = ctx.resolve("TypeError");
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::If {
            cond,
            then: vec![Stmt {
                id: ctx.id(),
                kind: StmtKind::Throw(Expr::New(
                    Box::new(Expr::Ident(ty)),
                    vec![Expr::Str(
                        "Cannot destructure null or undefined".to_string(),
                    )],
                )),
            }],
            els: Vec::new(),
        },
    });
}

/// Build the member read for one object-pattern property, evaluating a
/// computed key once into a temp. `excluded` collects the key values for
/// a following object rest element.
fn destr_object_member(
    ctx: &mut Ctx,
    key: &PropertyKey<'_>,
    src: &str,
    excluded: &mut Vec<Expr>,
    out: &mut Vec<Stmt>,
) -> Option<Expr> {
    match static_prop_key_name(key) {
        Some(k) => {
            excluded.push(Expr::Str(k.clone()));
            Some(Expr::Member(Box::new(Expr::Ident(src.to_string())), k))
        }
        None => {
            let ke = match key.as_expression() {
                Some(e) => convert_expr(ctx, e)?,
                None => {
                    ctx.err("unsupported destructuring key");
                    return None;
                }
            };
            let uid = ctx.id();
            let kt = ctx.declare(&format!("__destr_key_{uid}"));
            out.push(destr_local(ctx, kt.clone(), ke));
            excluded.push(Expr::Ident(kt.clone()));
            Some(Expr::Index(
                Box::new(Expr::Ident(src.to_string())),
                Box::new(Expr::Ident(kt)),
            ))
        }
    }
}

/// Build the object-rest result: a fresh object with the source's own
/// enumerable properties, minus the destructured keys. The excluded keys
/// are deleted after the copy (Node's CopyDataProperties skips them; the
/// observable copy/delete order matches for plain objects).
fn destr_object_rest(ctx: &mut Ctx, src: &str, excluded: Vec<Expr>, out: &mut Vec<Stmt>) -> String {
    let uid = ctx.id();
    let rest = ctx.declare(&format!("__destr_rest_{uid}"));
    out.push(destr_local(ctx, rest.clone(), Expr::ObjectLit(Vec::new())));
    out.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::ExprStmt(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Object".to_string())),
                "assign".to_string(),
            )),
            vec![Expr::Ident(rest.clone()), Expr::Ident(src.to_string())],
        )),
    });
    for key in excluded {
        let target = match key {
            Expr::Str(k) => Expr::Member(Box::new(Expr::Ident(rest.clone())), k),
            other => Expr::Index(Box::new(Expr::Ident(rest.clone())), Box::new(other)),
        };
        out.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::ExprStmt(Expr::Delete(Box::new(target))),
        });
    }
    rest
}

/// Desugar an object binding pattern against an already-converted
/// initializer: `const $tmp = init;` followed by one value read per
/// property (defaults, computed keys, nested patterns and object rest).
fn desugar_object_pattern(
    ctx: &mut Ctx,
    op: &ObjectPattern<'_>,
    init_expr: Expr,
    is_var: bool,
) -> Option<Vec<Stmt>> {
    predeclare_object_pattern(ctx, op);
    let uid = ctx.id();
    let tmp = ctx.declare(&format!("__destr_{uid}"));
    let mut out_stmts: Vec<Stmt> = vec![destr_local(ctx, tmp.clone(), init_expr)];
    if op.properties.is_empty() {
        destr_object_nullish_guard(ctx, &tmp, &mut out_stmts);
    }
    let mut excluded: Vec<Expr> = Vec::new();
    for prop in op.properties.iter() {
        let member = destr_object_member(ctx, &prop.key, &tmp, &mut excluded, &mut out_stmts)?;
        out_stmts.extend(desugar_binding_pattern(ctx, &prop.value, member, is_var)?);
    }
    if let Some(rest_el) = &op.rest {
        let rest_obj = destr_object_rest(ctx, &tmp, excluded, &mut out_stmts);
        out_stmts.extend(desugar_binding_pattern(
            ctx,
            &rest_el.argument,
            Expr::Ident(rest_obj),
            is_var,
        )?);
    }
    Some(out_stmts)
}

/// Desugar an array binding pattern (Batch PAH13 shape, shared with
/// for-of/for-in heads). Under IteratorProtocol (D0) the source goes
/// through @@iterator, so generators and other iterables work and
/// elisions advance the iterator. T0/T1 keep the legacy index reads.
fn desugar_array_pattern(
    ctx: &mut Ctx,
    ap: &ArrayPattern<'_>,
    init_expr: Expr,
    is_var: bool,
) -> Option<Vec<Stmt>> {
    predeclare_array_pattern(ctx, ap);
    if ctx.for_of != ForOfLowering::IteratorProtocol {
        return desugar_array_pattern_indexed(ctx, ap, init_expr, is_var);
    }
    let uid = ctx.id();
    let src = ctx.declare(&format!("__destr_src_{uid}"));
    let method = ctx.declare(&format!("__destr_m_{uid}"));
    let iter = ctx.declare(&format!("__destr_iter_{uid}"));
    let mut out_stmts: Vec<Stmt> = vec![
        destr_local(ctx, src.clone(), init_expr),
        destr_local(
            ctx,
            method.clone(),
            Expr::Index(
                Box::new(Expr::Ident(src.clone())),
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(ctx.resolve("Symbol"))),
                    "iterator".to_string(),
                )),
            ),
        ),
        destr_local(
            ctx,
            iter.clone(),
            Expr::Call(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(method)),
                    "call".to_string(),
                )),
                vec![Expr::Ident(src)],
            ),
        ),
    ];
    for (i, el) in ap.elements.iter().enumerate() {
        let step = Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident(iter.clone())),
                "next".to_string(),
            )),
            vec![],
        );
        let Some(pat) = el.as_binding_pattern() else {
            out_stmts.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::ExprStmt(step),
            });
            continue;
        };
        let val_name = ctx.declare(&format!("__destr_val_{uid}_{i}"));
        out_stmts.push(destr_local(
            ctx,
            val_name.clone(),
            Expr::Member(Box::new(step), "value".to_string()),
        ));
        out_stmts.extend(desugar_binding_pattern(
            ctx,
            pat,
            Expr::Ident(val_name),
            is_var,
        )?);
    }
    if ap.rest.is_none() {
        let close = ctx.declare(&format!("__destr_close_{uid}"));
        out_stmts.push(destr_local(
            ctx,
            close.clone(),
            Expr::Member(Box::new(Expr::Ident(iter.clone())), "return".to_string()),
        ));
        out_stmts.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::BinOp(
                    BinOpKind::Eq,
                    Box::new(Expr::Typeof(Box::new(Expr::Ident(close.clone())))),
                    Box::new(Expr::Str("function".to_string())),
                ),
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::ExprStmt(Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident(close)),
                            "call".to_string(),
                        )),
                        vec![Expr::Ident(iter.clone())],
                    )),
                }],
                els: Vec::new(),
            },
        });
    }
    if let Some(rest_el) = &ap.rest {
        let rest_arr = ctx.declare(&format!("__destr_rest_{uid}"));
        out_stmts.push(destr_local(
            ctx,
            rest_arr.clone(),
            Expr::ArrayLit(Vec::new()),
        ));
        let st = ctx.declare(&format!("__destr_st_{uid}"));
        let step = Stmt {
            id: ctx.id(),
            kind: StmtKind::VarDecl {
                is_var: false,
                name: st.clone(),
                ty: None,
                init: Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident(iter.clone())),
                        "next".to_string(),
                    )),
                    vec![],
                ),
            },
        };
        let done_check = Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::Member(Box::new(Expr::Ident(st.clone())), "done".to_string()),
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Break,
                }],
                els: Vec::new(),
            },
        };
        let push = Stmt {
            id: ctx.id(),
            kind: StmtKind::ExprStmt(Expr::Call(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(rest_arr.clone())),
                    "push".to_string(),
                )),
                vec![Expr::Member(Box::new(Expr::Ident(st)), "value".to_string())],
            )),
        };
        out_stmts.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::While {
                cond: Expr::Bool(true),
                body: vec![step, done_check, push],
            },
        });
        out_stmts.extend(desugar_binding_pattern(
            ctx,
            &rest_el.argument,
            Expr::Ident(rest_arr),
            is_var,
        )?);
    }
    Some(out_stmts)
}

/// Legacy index-read array destructuring for the tiers without the
/// iterator-protocol surface (T0 native protocol, D1 index loop).
fn desugar_array_pattern_indexed(
    ctx: &mut Ctx,
    ap: &ArrayPattern<'_>,
    init_expr: Expr,
    is_var: bool,
) -> Option<Vec<Stmt>> {
    predeclare_array_pattern(ctx, ap);
    let uid = ctx.id();
    let tmp = ctx.declare(&format!("__destr_{uid}"));
    let mut out_stmts: Vec<Stmt> = vec![destr_local(ctx, tmp.clone(), init_expr)];
    for (i, el) in ap.elements.iter().enumerate() {
        let Some(pat) = el.as_binding_pattern() else {
            continue;
        };
        let idx = Expr::Index(
            Box::new(Expr::Ident(tmp.clone())),
            Box::new(Expr::Num(i as f64)),
        );
        out_stmts.extend(desugar_binding_pattern(ctx, pat, idx, is_var)?);
    }
    if let Some(rest_el) = &ap.rest {
        let start = ap.elements.len();
        let rest = Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident(tmp.clone())),
                "slice".to_string(),
            )),
            vec![Expr::Num(start as f64)],
        );
        out_stmts.extend(desugar_binding_pattern(
            ctx,
            &rest_el.argument,
            rest,
            is_var,
        )?);
    }
    Some(out_stmts)
}

/// Desugar any supported binding pattern against a converted value.
fn desugar_binding_pattern(
    ctx: &mut Ctx,
    pat: &BindingPattern<'_>,
    init_expr: Expr,
    is_var: bool,
) -> Option<Vec<Stmt>> {
    match pat {
        BindingPattern::BindingIdentifier(mi) => {
            let name = ctx.declare(&mi.name);
            Some(vec![Stmt {
                id: ctx.id(),
                kind: StmtKind::VarDecl {
                    is_var,
                    name,
                    ty: None,
                    init: init_expr,
                },
            }])
        }
        BindingPattern::ObjectPattern(op) => desugar_object_pattern(ctx, op, init_expr, is_var),
        BindingPattern::ArrayPattern(ap) => desugar_array_pattern(ctx, ap, init_expr, is_var),
        BindingPattern::AssignmentPattern(asg) => {
            predeclare_binding_pattern(ctx, &asg.left);
            let uid = ctx.id();
            let tmp = ctx.declare(&format!("__destr_def_{uid}"));
            let mut out = vec![destr_local(ctx, tmp.clone(), init_expr)];
            let def = convert_expr(ctx, &asg.right)?;
            if expr_mentions_any(&def, &ctx.destr_tdz) {
                let ty = ctx.resolve("ReferenceError");
                out.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(Expr::Ident(tmp.clone())),
                            Box::new(Expr::Ident("undefined".to_string())),
                        ),
                        then: vec![Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Throw(Expr::New(
                                Box::new(Expr::Ident(ty)),
                                vec![Expr::Str(
                                    "Cannot access parameter before initialization".to_string(),
                                )],
                            )),
                        }],
                        els: Vec::new(),
                    },
                });
                out.extend(desugar_binding_pattern(
                    ctx,
                    &asg.left,
                    Expr::Ident(tmp),
                    is_var,
                )?);
            } else {
                let cond = Expr::Ternary(
                    Box::new(Expr::BinOp(
                        BinOpKind::Eq,
                        Box::new(Expr::Ident(tmp.clone())),
                        Box::new(Expr::Ident("undefined".to_string())),
                    )),
                    Box::new(def),
                    Box::new(Expr::Ident(tmp)),
                );
                out.extend(desugar_binding_pattern(ctx, &asg.left, cond, is_var)?);
            }
            Some(out)
        }
    }
}

/// Target expression for a simple assignment target in destructuring
/// assignment. Private fields and TS wrapper targets stay explicit Errs.
fn assignment_target_expr(ctx: &mut Ctx, t: &AssignmentTarget<'_>) -> Option<Expr> {
    match t {
        AssignmentTarget::AssignmentTargetIdentifier(id) => {
            Some(Expr::Ident(ctx.resolve(&id.name)))
        }
        AssignmentTarget::StaticMemberExpression(m) => Some(Expr::Member(
            Box::new(convert_expr(ctx, &m.object)?),
            m.property.name.to_string(),
        )),
        AssignmentTarget::ComputedMemberExpression(m) => Some(Expr::Index(
            Box::new(convert_expr(ctx, &m.object)?),
            Box::new(convert_expr(ctx, &m.expression)?),
        )),
        _ => {
            ctx.err("unsupported destructuring assignment target");
            None
        }
    }
}

/// Desugar an object assignment target against a value expression.
fn desugar_object_assignment(
    ctx: &mut Ctx,
    oap: &ObjectAssignmentTarget<'_>,
    init_expr: Expr,
    out: &mut Vec<Stmt>,
) -> Option<()> {
    let uid = ctx.id();
    let tmp = ctx.declare(&format!("__destr_a_{uid}"));
    out.push(destr_local(ctx, tmp.clone(), init_expr));
    if oap.properties.is_empty() {
        destr_object_nullish_guard(ctx, &tmp, out);
    }
    let mut excluded: Vec<Expr> = Vec::new();
    for prop in oap.properties.iter() {
        match prop {
            AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                let key = p.binding.name.to_string();
                excluded.push(Expr::Str(key.clone()));
                let member = Expr::Member(Box::new(Expr::Ident(tmp.clone())), key);
                let target = Expr::Ident(ctx.resolve(&p.binding.name));
                if let Some(init) = &p.init {
                    let uid = ctx.id();
                    let v = ctx.declare(&format!("__destr_av_{uid}"));
                    out.push(destr_local(ctx, v.clone(), member));
                    let def = convert_expr(ctx, init)?;
                    let cond = Expr::Ternary(
                        Box::new(Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(Expr::Ident(v.clone())),
                            Box::new(Expr::Ident("undefined".to_string())),
                        )),
                        Box::new(def),
                        Box::new(Expr::Ident(v)),
                    );
                    out.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Assign {
                            target,
                            value: cond,
                        },
                    });
                } else {
                    out.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Assign {
                            target,
                            value: member,
                        },
                    });
                }
            }
            AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                let member = destr_object_member(ctx, &p.name, &tmp, &mut excluded, out)?;
                desugar_maybe_default_assignment(ctx, &p.binding, member, out)?;
            }
        }
    }
    if let Some(rest_el) = &oap.rest {
        let rest_obj = destr_object_rest(ctx, &tmp, excluded, out);
        desugar_assignment_pattern(ctx, &rest_el.target, Expr::Ident(rest_obj), out)?;
    }
    Some(())
}

/// Desugar an array assignment target against a value expression.
fn desugar_array_assignment(
    ctx: &mut Ctx,
    aap: &ArrayAssignmentTarget<'_>,
    init_expr: Expr,
    out: &mut Vec<Stmt>,
) -> Option<()> {
    if ctx.for_of != ForOfLowering::IteratorProtocol {
        let uid = ctx.id();
        let tmp = ctx.declare(&format!("__destr_a_{uid}"));
        out.push(destr_local(ctx, tmp.clone(), init_expr));
        for (i, el) in aap.elements.iter().enumerate() {
            let Some(md) = el.as_assignment_target_maybe_default() else {
                continue;
            };
            let idx = Expr::Index(
                Box::new(Expr::Ident(tmp.clone())),
                Box::new(Expr::Num(i as f64)),
            );
            desugar_maybe_default_assignment(ctx, md, idx, out)?;
        }
        if let Some(rest_el) = &aap.rest {
            let start = aap.elements.len();
            let rest = Expr::Call(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(tmp.clone())),
                    "slice".to_string(),
                )),
                vec![Expr::Num(start as f64)],
            );
            desugar_assignment_pattern(ctx, &rest_el.target, rest, out)?;
        }
        return Some(());
    }
    let uid = ctx.id();
    let src = ctx.declare(&format!("__destr_src_{uid}"));
    let method = ctx.declare(&format!("__destr_m_{uid}"));
    let iter = ctx.declare(&format!("__destr_iter_{uid}"));
    out.push(destr_local(ctx, src.clone(), init_expr));
    out.push(destr_local(
        ctx,
        method.clone(),
        Expr::Index(
            Box::new(Expr::Ident(src.clone())),
            Box::new(Expr::Member(
                Box::new(Expr::Ident(ctx.resolve("Symbol"))),
                "iterator".to_string(),
            )),
        ),
    ));
    out.push(destr_local(
        ctx,
        iter.clone(),
        Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident(method)),
                "call".to_string(),
            )),
            vec![Expr::Ident(src)],
        ),
    ));
    for (i, el) in aap.elements.iter().enumerate() {
        let step = Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident(iter.clone())),
                "next".to_string(),
            )),
            vec![],
        );
        let Some(md) = el.as_assignment_target_maybe_default() else {
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::ExprStmt(step),
            });
            continue;
        };
        let val_name = ctx.declare(&format!("__destr_val_{uid}_{i}"));
        out.push(destr_local(
            ctx,
            val_name.clone(),
            Expr::Member(Box::new(step), "value".to_string()),
        ));
        desugar_maybe_default_assignment(ctx, md, Expr::Ident(val_name), out)?;
    }
    if aap.rest.is_none() {
        let close = ctx.declare(&format!("__destr_close_{uid}"));
        out.push(destr_local(
            ctx,
            close.clone(),
            Expr::Member(Box::new(Expr::Ident(iter.clone())), "return".to_string()),
        ));
        out.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::BinOp(
                    BinOpKind::Eq,
                    Box::new(Expr::Typeof(Box::new(Expr::Ident(close.clone())))),
                    Box::new(Expr::Str("function".to_string())),
                ),
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::ExprStmt(Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident(close)),
                            "call".to_string(),
                        )),
                        vec![Expr::Ident(iter.clone())],
                    )),
                }],
                els: Vec::new(),
            },
        });
    }
    if let Some(rest_el) = &aap.rest {
        let rest_arr = ctx.declare(&format!("__destr_rest_{uid}"));
        out.push(destr_local(
            ctx,
            rest_arr.clone(),
            Expr::ArrayLit(Vec::new()),
        ));
        let st = ctx.declare(&format!("__destr_st_{uid}"));
        let step = Stmt {
            id: ctx.id(),
            kind: StmtKind::VarDecl {
                is_var: false,
                name: st.clone(),
                ty: None,
                init: Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident(iter.clone())),
                        "next".to_string(),
                    )),
                    vec![],
                ),
            },
        };
        let done_check = Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::Member(Box::new(Expr::Ident(st.clone())), "done".to_string()),
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Break,
                }],
                els: Vec::new(),
            },
        };
        let push = Stmt {
            id: ctx.id(),
            kind: StmtKind::ExprStmt(Expr::Call(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(rest_arr.clone())),
                    "push".to_string(),
                )),
                vec![Expr::Member(Box::new(Expr::Ident(st)), "value".to_string())],
            )),
        };
        out.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::While {
                cond: Expr::Bool(true),
                body: vec![step, done_check, push],
            },
        });
        desugar_assignment_pattern(ctx, &rest_el.target, Expr::Ident(rest_arr), out)?;
    }
    Some(())
}

fn desugar_maybe_default_assignment(
    ctx: &mut Ctx,
    t: &AssignmentTargetMaybeDefault<'_>,
    value: Expr,
    out: &mut Vec<Stmt>,
) -> Option<()> {
    match t {
        AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
            let uid = ctx.id();
            let v = ctx.declare(&format!("__destr_av_{uid}"));
            out.push(destr_local(ctx, v.clone(), value));
            let def = convert_expr(ctx, &d.init)?;
            let cond = Expr::Ternary(
                Box::new(Expr::BinOp(
                    BinOpKind::Eq,
                    Box::new(Expr::Ident(v.clone())),
                    Box::new(Expr::Ident("undefined".to_string())),
                )),
                Box::new(def),
                Box::new(Expr::Ident(v)),
            );
            desugar_assignment_pattern(ctx, &d.binding, cond, out)
        }
        other => {
            let Some(target) = other.as_assignment_target() else {
                ctx.err("unsupported destructuring assignment target");
                return None;
            };
            desugar_assignment_pattern(ctx, target, value, out)
        }
    }
}

/// Desugar an assignment-target pattern (`[a, b] = x`, `({a} = x)`).
fn desugar_assignment_pattern(
    ctx: &mut Ctx,
    t: &AssignmentTarget<'_>,
    value: Expr,
    out: &mut Vec<Stmt>,
) -> Option<()> {
    match t {
        AssignmentTarget::ObjectAssignmentTarget(oap) => {
            desugar_object_assignment(ctx, oap, value, out)
        }
        AssignmentTarget::ArrayAssignmentTarget(aap) => {
            desugar_array_assignment(ctx, aap, value, out)
        }
        other => {
            let target = assignment_target_expr(ctx, other)?;
            out.push(Stmt {
                id: ctx.id(),
                kind: StmtKind::Assign { target, value },
            });
            Some(())
        }
    }
}

/// Collect the identifier names referenced by an expression (used for
/// parameter default TDZ checks). Nested function bodies are skipped:
/// they are not evaluated when the default runs.
fn expr_idents(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Ident(n) => out.push(n.clone()),
        Expr::IncDec { name, .. } => out.push(name.clone()),
        Expr::BinOp(_, a, b)
        | Expr::Logical {
            left: a, right: b, ..
        }
        | Expr::Index(a, b)
        | Expr::AssignVal(a, b) => {
            expr_idents(a, out);
            expr_idents(b, out);
        }
        Expr::LogicalAssign { target, value, .. } => {
            expr_idents(target, out);
            expr_idents(value, out);
        }
        Expr::UnaryNeg(x)
        | Expr::UnaryPlus(x)
        | Expr::UnaryNot(x)
        | Expr::UnaryBitNot(x)
        | Expr::Delete(x)
        | Expr::Typeof(x)
        | Expr::Member(x, _)
        | Expr::Spread(x)
        | Expr::Await(x)
        | Expr::TemplateString(x)
        | Expr::TypeCast(x, _) => expr_idents(x, out),
        Expr::Call(f, args) | Expr::New(f, args) => {
            expr_idents(f, out);
            for a in args {
                expr_idents(a, out);
            }
        }
        Expr::Ternary(c, a, b) => {
            expr_idents(c, out);
            expr_idents(a, out);
            expr_idents(b, out);
        }
        Expr::Sequence(xs) | Expr::ArrayLit(xs) => {
            for x in xs {
                expr_idents(x, out);
            }
        }
        Expr::ObjectLit(fs) => {
            for (_, v) in fs {
                expr_idents(v, out);
            }
        }
        Expr::IncDecMember { obj, key, .. } => {
            expr_idents(obj, out);
            if let MemberKey::Index(i) = key {
                expr_idents(i, out);
            }
        }
        Expr::Yield { argument, .. } => {
            if let Some(a) = argument {
                expr_idents(a, out);
            }
        }
        Expr::Nullish { left, right } => {
            expr_idents(left, out);
            expr_idents(right, out);
        }
        Expr::OptionalChain { base, steps } => {
            expr_idents(base, out);
            for step in steps {
                match step {
                    ChainStep::Index { index, .. } => expr_idents(index, out),
                    ChainStep::Call { args, .. } => {
                        for a in args {
                            expr_idents(a, out);
                        }
                    }
                    ChainStep::Field { .. } => {}
                }
            }
        }
        Expr::WithRef { fallback, .. } => expr_idents(fallback, out),
        Expr::WithUpdate { target, .. } => expr_idents(target, out),
        Expr::FnExpr { .. }
        | Expr::GeneratorFnExpr(_)
        | Expr::AsyncFnExpr(_)
        | Expr::Num(_)
        | Expr::BigInt(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Hole
        | Expr::RegExp { .. } => {}
    }
}

/// `[a, b] = rhs` / `({a} = rhs)`: evaluate the RHS once, run the
/// assignment-pattern statements, and yield the RHS value.
fn convert_destructuring_assignment(ctx: &mut Ctx, a: &AssignmentExpression<'_>) -> Option<Expr> {
    let rhs = convert_expr(ctx, &a.right)?;
    ctx.push_scope();
    let uid = ctx.id();
    let tmp = ctx.declare(&format!("__destr_res_{uid}"));
    let mut stmts: Vec<Stmt> = Vec::new();
    if desugar_assignment_pattern(ctx, &a.left, Expr::Ident(tmp.clone()), &mut stmts).is_none() {
        ctx.pop_scope();
        return None;
    }
    stmts.push(Stmt {
        id: ctx.id(),
        kind: StmtKind::Return(Some(Expr::Ident(tmp.clone()))),
    });
    let strict = ctx.strict;
    ctx.pop_scope();
    Some(Expr::Call(
        Box::new(Expr::FnExpr {
            params: vec![tmp],
            body: stmts,
            rest: None,
            defaults: vec![None],
            arrow: true,
            name: None,
            strict,
            source: None,
        }),
        vec![rhs],
    ))
}

fn expr_mentions_any(e: &Expr, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    let mut refs = Vec::new();
    expr_idents(e, &mut refs);
    refs.iter().any(|r| names.iter().any(|n| n == r))
}

/// Put `label` on the first loop inside `stmt`, for statements whose
/// desugar hides the original loop (a labeled `for-of` becomes a block
/// with try/finally around a while). Without this, `continue label`
/// targets a non-loop label and is rejected.
fn label_inner_loop(ctx: &mut Ctx, stmt: Stmt, label: &str) -> Stmt {
    fn walk(ctx: &mut Ctx, s: &mut Stmt, label: &str) -> bool {
        match &mut s.kind {
            StmtKind::While { .. } | StmtKind::For { .. } | StmtKind::ForIn { .. } => {
                let inner = Stmt {
                    id: ctx.id(),
                    kind: std::mem::replace(&mut s.kind, StmtKind::Break),
                };
                s.kind = StmtKind::Labeled {
                    label: label.to_string(),
                    body: Box::new(inner),
                };
                true
            }
            StmtKind::Block(ss) => ss.iter_mut().any(|x| walk(ctx, x, label)),
            StmtKind::TryFinally { body, .. } => body.iter_mut().any(|x| walk(ctx, x, label)),
            StmtKind::TryCatch { body, .. } => body.iter_mut().any(|x| walk(ctx, x, label)),
            _ => false,
        }
    }
    let mut stmt = stmt;
    if !walk(ctx, &mut stmt, label) {
        let id = stmt.id;
        stmt = Stmt {
            id,
            kind: StmtKind::Labeled {
                label: label.to_string(),
                body: Box::new(stmt),
            },
        };
    }
    stmt
}

fn convert_block(ctx: &mut Ctx, b: &BlockStatement<'_>) -> Vec<Stmt> {
    ctx.push_scope();
    predeclare_fn_decls(ctx, &b.body);
    predeclare_var_decls(ctx, &b.body);
    let out: Vec<Stmt> = b.body.iter().filter_map(|s| convert_stmt(ctx, s)).collect();
    ctx.pop_scope();
    out
}

fn stmt_as_block(ctx: &mut Ctx, s: &Statement<'_>) -> Vec<Stmt> {
    match s {
        Statement::BlockStatement(b) => convert_block(ctx, b),
        other => match convert_stmt(ctx, other) {
            Some(st) => vec![st],
            None => Vec::new(),
        },
    }
}

fn synth_stmt(ctx: &mut Ctx, kind: StmtKind) -> Stmt {
    Stmt { id: ctx.id(), kind }
}

/// `base.name` / `base[expr]` for a class element key (Batch PAH51).
fn class_key_expr(ctx: &mut Ctx, base: Expr, key: &PropertyKey<'_>) -> Option<Expr> {
    match key {
        PropertyKey::StaticIdentifier(id) => {
            Some(Expr::Member(Box::new(base), id.name.to_string()))
        }
        PropertyKey::StaticStringLiteral(s) => Some(Expr::Member(
            Box::new(base),
            encode_js_literal!(s.value.chars()),
        )),
        PropertyKey::StaticNumericLiteral(n) => {
            Some(Expr::Member(Box::new(base), format!("{}", n.value)))
        }
        PropertyKey::PrivateIdentifier(_) => {
            ctx.err("private class members unsupported in subset");
            None
        }
        PropertyKey::StaticBigIntLiteral(_) => {
            ctx.err("bigint class member key unsupported in subset");
            None
        }
        other => {
            let e = other.as_expression()?;
            let e = convert_expr(ctx, e)?;
            Some(Expr::Index(Box::new(base), Box::new(e)))
        }
    }
}

/// Hidden property name for private name `#x`, searched from the
/// innermost class scope outwards (Batch PAH52): private names are
/// lexically scoped, so a nested class can read an enclosing class's
/// private members while an inner `#x` shadows an outer one.
fn private_key(ctx: &Ctx, name: &str) -> Option<String> {
    for scope in ctx.private_stack.iter().rev() {
        if let Some((_, key)) = scope.iter().find(|(n, _)| n == name) {
            return Some(key.clone());
        }
    }
    None
}

fn private_key_or_err(ctx: &mut Ctx, name: &str) -> Option<String> {
    match private_key(ctx, name) {
        Some(k) => Some(k),
        None => {
            ctx.err(format!("private name #{name} outside class"));
            None
        }
    }
}

/// `Object.hasOwn(obj, key)`: the private brand test. Private storage is
/// an own hidden property on the receiver, so this also rejects objects
/// that merely inherit from a branded instance (Node's hard privacy).
fn has_own(obj: Expr, key: &str) -> Expr {
    Expr::Call(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("Object".to_string())),
            "hasOwn".to_string(),
        )),
        vec![obj, Expr::Str(key.to_string())],
    )
}

fn throw_type_error(ctx: &mut Ctx, msg: String) -> Stmt {
    synth_stmt(
        ctx,
        StmtKind::Throw(Expr::New(
            Box::new(Expr::Ident("TypeError".to_string())),
            vec![Expr::Str(msg)],
        )),
    )
}

/// Define a hidden non-enumerable private element (field, method or
/// static member) on `target`. Non-enumerable keeps private storage out
/// of `Object.keys`/JSON and out of the static-inheritance copy loop,
/// mirroring Node's invisible private slots.
fn define_hidden(ctx: &mut Ctx, target: Expr, key: &str, value: Expr) -> Stmt {
    let desc = Expr::ObjectLit(vec![
        ("value".to_string(), value),
        ("writable".to_string(), Expr::Bool(true)),
        ("enumerable".to_string(), Expr::Bool(false)),
        ("configurable".to_string(), Expr::Bool(true)),
    ]);
    synth_stmt(
        ctx,
        StmtKind::ExprStmt(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Object".to_string())),
                "defineProperty".to_string(),
            )),
            vec![target, Expr::Str(key.to_string()), desc],
        )),
    )
}

/// A function expression that always throws a TypeError with `msg`.
fn throwing_fn(ctx: &mut Ctx, msg: String, param: Option<String>) -> Expr {
    let body = vec![throw_type_error(ctx, msg)];
    Expr::FnExpr {
        params: param.into_iter().collect(),
        body,
        rest: None,
        defaults: Vec::new(),
        arrow: false,
        name: None,
        strict: true,
        source: None,
    }
}

/// Define or merge one hidden private accessor (`get #g` / `set #g`) on
/// `target`. A half accessor gets a throwing counterpart so reads and
/// writes fail like Node ("'#g' was defined without a getter/setter").
fn define_hidden_accessor(
    ctx: &mut Ctx,
    target: Expr,
    key: &str,
    value: Expr,
    is_get: bool,
    label: &str,
) -> Vec<Stmt> {
    let name = if label.starts_with('#') {
        label.to_string()
    } else {
        format!("#{label}")
    };
    let mut out = Vec::new();
    let seq = ctx.id();
    let desc = ctx.declare(&format!("__anagama_desc_{seq}"));
    // let d = Object.getOwnPropertyDescriptor(target, key) || {};
    out.push(synth_stmt(
        ctx,
        StmtKind::VarDecl {
            name: desc.clone(),
            ty: None,
            init: Expr::Logical {
                and: false,
                left: Box::new(Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident("Object".to_string())),
                        "getOwnPropertyDescriptor".to_string(),
                    )),
                    vec![target.clone(), Expr::Str(key.to_string())],
                )),
                right: Box::new(Expr::ObjectLit(Vec::new())),
            },
            is_var: false,
        },
    ));
    // A data descriptor cannot become an accessor while it keeps
    // value/writable (defineProperty would reject the mixed descriptor).
    for field in ["value", "writable"] {
        out.push(synth_stmt(
            ctx,
            StmtKind::ExprStmt(Expr::Delete(Box::new(Expr::Member(
                Box::new(Expr::Ident(desc.clone())),
                field.to_string(),
            )))),
        ));
    }
    let (own, other, other_msg) = if is_get {
        (
            "get",
            "set",
            format!("'{name}' was defined without a setter"),
        )
    } else {
        (
            "set",
            "get",
            format!("'{name}' was defined without a getter"),
        )
    };
    out.push(synth_stmt(
        ctx,
        StmtKind::Assign {
            target: Expr::Member(Box::new(Expr::Ident(desc.clone())), own.to_string()),
            value,
        },
    ));
    // if (typeof d.<other> !== "function") d.<other> = function () { throw ... };
    let missing = Expr::BinOp(
        BinOpKind::Ne,
        Box::new(Expr::Typeof(Box::new(Expr::Member(
            Box::new(Expr::Ident(desc.clone())),
            other.to_string(),
        )))),
        Box::new(Expr::Str("function".to_string())),
    );
    let param = if is_get { Some("v".to_string()) } else { None };
    let stub = throwing_fn(ctx, other_msg, param);
    let stub_assign = synth_stmt(
        ctx,
        StmtKind::Assign {
            target: Expr::Member(Box::new(Expr::Ident(desc.clone())), other.to_string()),
            value: stub,
        },
    );
    out.push(synth_stmt(
        ctx,
        StmtKind::If {
            cond: missing,
            then: vec![stub_assign],
            els: Vec::new(),
        },
    ));
    for (field, value) in [
        ("configurable", Expr::Bool(true)),
        ("enumerable", Expr::Bool(false)),
    ] {
        out.push(synth_stmt(
            ctx,
            StmtKind::Assign {
                target: Expr::Member(Box::new(Expr::Ident(desc.clone())), field.to_string()),
                value,
            },
        ));
    }
    out.push(synth_stmt(
        ctx,
        StmtKind::ExprStmt(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Object".to_string())),
                "defineProperty".to_string(),
            )),
            vec![target, Expr::Str(key.to_string()), Expr::Ident(desc)],
        )),
    ));
    out
}

/// A generated arrow IIFE `(params) => { body }` applied to `args`.
fn iife_arrow(_ctx: &mut Ctx, params: Vec<String>, body: Vec<Stmt>, args: Vec<Expr>) -> Expr {
    Expr::Call(
        Box::new(Expr::FnExpr {
            params,
            body,
            rest: None,
            defaults: Vec::new(),
            arrow: true,
            name: None,
            strict: true,
            source: None,
        }),
        args,
    )
}

/// `obj.#x` read with a brand check (Batch PAH52). `obj` is evaluated
/// once by the arrow IIFE; a receiver without the private slot throws a
/// TypeError, matching Node's hard privacy.
fn private_read(ctx: &mut Ctx, obj: Expr, key: &str, label: &str) -> Expr {
    let seq = ctx.id();
    ctx.push_scope();
    let recv = ctx.declare(&format!("__anagama_recv_{seq}"));
    let missing = Expr::UnaryNot(Box::new(has_own(Expr::Ident(recv.clone()), key)));
    let throw = throw_type_error(
        ctx,
        format!("Cannot read private member {label} from an object whose class did not declare it"),
    );
    let body = vec![
        synth_stmt(
            ctx,
            StmtKind::If {
                cond: missing,
                then: vec![throw],
                els: Vec::new(),
            },
        ),
        synth_stmt(
            ctx,
            StmtKind::Return(Some(Expr::Member(
                Box::new(Expr::Ident(recv.clone())),
                key.to_string(),
            ))),
        ),
    ];
    ctx.pop_scope();
    iife_arrow(ctx, vec![recv], body, vec![obj])
}

/// `obj.#x = value` (Batch PAH52). Node evaluates the right-hand side
/// before the brand check (PutValue), so both are IIFE arguments.
fn private_write(ctx: &mut Ctx, obj: Expr, value: Expr, key: &str, label: &str) -> Expr {
    let seq = ctx.id();
    ctx.push_scope();
    let recv = ctx.declare(&format!("__anagama_recv_{seq}"));
    let val = ctx.declare(&format!("__anagama_val_{seq}"));
    let missing = Expr::UnaryNot(Box::new(has_own(Expr::Ident(recv.clone()), key)));
    let throw = throw_type_error(
        ctx,
        format!("Cannot write private member {label} to an object whose class did not declare it"),
    );
    let body = vec![
        synth_stmt(
            ctx,
            StmtKind::If {
                cond: missing,
                then: vec![throw],
                els: Vec::new(),
            },
        ),
        synth_stmt(
            ctx,
            StmtKind::Assign {
                target: Expr::Member(Box::new(Expr::Ident(recv.clone())), key.to_string()),
                value: Expr::Ident(val.clone()),
            },
        ),
        synth_stmt(ctx, StmtKind::Return(Some(Expr::Ident(val.clone())))),
    ];
    ctx.pop_scope();
    iife_arrow(ctx, vec![recv, val], body, vec![obj, value])
}

/// Shared shape for compound assignment / update on a private field
/// (Batch PAH53): bind the receiver once, brand-check it, then run the
/// ordinary member operation on the hidden slot. The member operation
/// keeps Node's read-then-write order and its native operator
/// semantics (BigInt, getter/setter pairs).
fn private_op_shell<F>(ctx: &mut Ctx, obj: Expr, key: &str, label: &str, build: F) -> Option<Expr>
where
    F: FnOnce(&mut Ctx, Expr) -> Option<Expr>,
{
    let seq = ctx.id();
    ctx.push_scope();
    let recv = ctx.declare(&format!("__anagama_recv_{seq}"));
    let missing = Expr::UnaryNot(Box::new(has_own(Expr::Ident(recv.clone()), key)));
    let throw = throw_type_error(
        ctx,
        format!("Cannot read private member {label} from an object whose class did not declare it"),
    );
    let target = Expr::Member(Box::new(Expr::Ident(recv.clone())), key.to_string());
    let Some(op) = build(ctx, target) else {
        ctx.pop_scope();
        return None;
    };
    let body = vec![
        synth_stmt(
            ctx,
            StmtKind::If {
                cond: missing,
                then: vec![throw],
                els: Vec::new(),
            },
        ),
        synth_stmt(ctx, StmtKind::Return(Some(op))),
    ];
    ctx.pop_scope();
    Some(iife_arrow(ctx, vec![recv], body, vec![obj]))
}

fn compound_binop(op: AssignmentOperator) -> Option<BinOpKind> {
    Some(match op {
        AssignmentOperator::Addition => BinOpKind::Add,
        AssignmentOperator::Subtraction => BinOpKind::Sub,
        AssignmentOperator::Multiplication => BinOpKind::Mul,
        AssignmentOperator::Division => BinOpKind::Div,
        AssignmentOperator::Remainder => BinOpKind::Rem,
        AssignmentOperator::Exponential => BinOpKind::Pow,
        AssignmentOperator::ShiftLeft => BinOpKind::Shl,
        AssignmentOperator::ShiftRight => BinOpKind::Shr,
        AssignmentOperator::ShiftRightZeroFill => BinOpKind::UShr,
        AssignmentOperator::BitwiseOR => BinOpKind::BitOr,
        AssignmentOperator::BitwiseXOR => BinOpKind::BitXor,
        AssignmentOperator::BitwiseAnd => BinOpKind::BitAnd,
        _ => return None,
    })
}

fn logical_assign_op(op: AssignmentOperator) -> Option<LogAssignOp> {
    Some(match op {
        AssignmentOperator::LogicalAnd => LogAssignOp::And,
        AssignmentOperator::LogicalOr => LogAssignOp::Or,
        AssignmentOperator::LogicalNullish => LogAssignOp::Nullish,
        _ => return None,
    })
}

/// `this.#x op= rhs` / `this.#x &&= rhs` (Batch PAH53) as a value.
fn private_compound(
    ctx: &mut Ctx,
    m: &PrivateFieldExpression<'_>,
    operator: AssignmentOperator,
    right: &Expression<'_>,
) -> Option<Expr> {
    let key = private_key_or_err(ctx, m.field.name.as_str())?;
    let obj = convert_expr(ctx, &m.object)?;
    let label = m.field.name.to_string();
    private_op_shell(ctx, obj, &key, &label, |ctx, target| {
        let rhs = convert_expr(ctx, right)?;
        if let Some(op) = compound_binop(operator) {
            let combined = Expr::BinOp(op, Box::new(target.clone()), Box::new(rhs));
            Some(Expr::AssignVal(Box::new(target), Box::new(combined)))
        } else {
            let op = logical_assign_op(operator)?;
            Some(Expr::LogicalAssign {
                target: Box::new(target),
                op,
                value: Box::new(rhs),
            })
        }
    })
}

/// `this.#x++` / `--this.#x` (Batch PAH53) as a value.
fn private_update(
    ctx: &mut Ctx,
    m: &PrivateFieldExpression<'_>,
    delta: f64,
    prefix: bool,
) -> Option<Expr> {
    let key = private_key_or_err(ctx, m.field.name.as_str())?;
    let obj = convert_expr(ctx, &m.object)?;
    let label = m.field.name.to_string();
    private_op_shell(ctx, obj, &key, &label, |_ctx, target| match target {
        Expr::Member(o, f) => Some(Expr::IncDecMember {
            obj: o,
            key: MemberKey::Field(f),
            delta,
            prefix,
        }),
        _ => None,
    })
}

/// `#x in obj` (Batch PAH52): an own-slot test. Like the `in`
/// operator, a non-object right-hand side throws a TypeError (Node
/// rejects null, undefined and primitives).
fn private_has(ctx: &mut Ctx, obj: Expr, key: &str) -> Expr {
    let seq = ctx.id();
    ctx.push_scope();
    let recv = ctx.declare(&format!("__anagama_recv_{seq}"));
    let typeof_recv = Expr::Typeof(Box::new(Expr::Ident(recv.clone())));
    let is_obj = Expr::Logical {
        and: true,
        left: Box::new(Expr::BinOp(
            BinOpKind::Eq,
            Box::new(typeof_recv.clone()),
            Box::new(Expr::Str("object".to_string())),
        )),
        right: Box::new(Expr::BinOp(
            BinOpKind::Ne,
            Box::new(Expr::Ident(recv.clone())),
            Box::new(Expr::Ident("null".to_string())),
        )),
    };
    let is_fn = Expr::BinOp(
        BinOpKind::Eq,
        Box::new(typeof_recv),
        Box::new(Expr::Str("function".to_string())),
    );
    let valid = Expr::Logical {
        and: false,
        left: Box::new(is_obj),
        right: Box::new(is_fn),
    };
    let invalid = Expr::UnaryNot(Box::new(valid));
    let throw = throw_type_error(
        ctx,
        format!("Cannot use 'in' operator to search for '{key}'"),
    );
    let ret_has = synth_stmt(
        ctx,
        StmtKind::Return(Some(has_own(Expr::Ident(recv.clone()), key))),
    );
    let body = vec![
        synth_stmt(
            ctx,
            StmtKind::If {
                cond: invalid,
                then: vec![throw],
                els: Vec::new(),
            },
        ),
        ret_has,
    ];
    ctx.pop_scope();
    iife_arrow(ctx, vec![recv], body, vec![obj])
}

/// `obj.#m(args)` (Batch PAH52): brand check first (Node resolves the
/// callee before evaluating arguments), then call the stored function
/// with `obj` as receiver.
fn private_call(
    ctx: &mut Ctx,
    m: &PrivateFieldExpression<'_>,
    args: &[Argument<'_>],
) -> Option<Expr> {
    let key = private_key_or_err(ctx, m.field.name.as_str())?;
    let obj = convert_expr(ctx, &m.object)?;
    let label = m.field.name.to_string();
    let seq = ctx.id();
    ctx.push_scope();
    let recv = ctx.declare(&format!("__anagama_recv_{seq}"));
    let missing = Expr::UnaryNot(Box::new(has_own(Expr::Ident(recv.clone()), &key)));
    let throw = throw_type_error(
        ctx,
        format!("Cannot read private member {label} from an object whose class did not declare it"),
    );
    // Arguments convert inside the helper scope but after the check,
    // matching Node's callee-then-arguments evaluation order.
    let args = convert_call_args(ctx, args)?;
    let method = Expr::Member(Box::new(Expr::Ident(recv.clone())), key.to_string());
    let call = call_with_receiver(method, Expr::Ident(recv.clone()), args);
    let body = vec![
        synth_stmt(
            ctx,
            StmtKind::If {
                cond: missing,
                then: vec![throw],
                els: Vec::new(),
            },
        ),
        synth_stmt(ctx, StmtKind::Return(Some(call))),
    ];
    ctx.pop_scope();
    Some(iife_arrow(ctx, vec![recv], body, vec![obj]))
}

/// `method.call(receiver, args...)` (or `.apply(receiver, arr)` for a
/// lone spread), shared by `super.m()` and private method calls.
fn call_with_receiver(method: Expr, receiver: Expr, args: Vec<Expr>) -> Expr {
    let (name, all) = match spread_only(&args) {
        Some(arr) => ("apply", vec![receiver, arr]),
        None => {
            let mut all = vec![receiver];
            all.extend(args);
            ("call", all)
        }
    };
    Expr::Call(
        Box::new(Expr::Member(Box::new(method), name.to_string())),
        all,
    )
}

/// Name a converted function expression (Function.prototype.name).
fn name_fn(mut e: Expr, name: Option<String>) -> Expr {
    fn set_name(e: &mut Expr, n: &str) {
        match e {
            Expr::FnExpr { name: slot, .. } => *slot = Some(n.to_string()),
            Expr::GeneratorFnExpr(inner) | Expr::AsyncFnExpr(inner) => set_name(inner, n),
            _ => {}
        }
    }
    if let Some(n) = name {
        set_name(&mut e, &n);
    }
    e
}

/// Node's inferred name for a class element: the property key for a
/// method, `get k` / `set k` for an accessor. Computed keys are only
/// known at run time, so they stay unnamed here.
fn class_element_name(key: &PropertyKey<'_>, accessor: Option<bool>) -> Option<String> {
    let base = match key {
        PropertyKey::StaticIdentifier(id) => id.name.to_string(),
        PropertyKey::StaticStringLiteral(s) => encode_js_literal!(s.value.chars()),
        PropertyKey::StaticNumericLiteral(n) => format!("{}", n.value),
        PropertyKey::PrivateIdentifier(id) => format!("#{}", id.name),
        _ => static_prop_key_name(key)?,
    };
    Some(match accessor {
        Some(true) => format!("get {base}"),
        Some(false) => format!("set {base}"),
        None => base,
    })
}

/// Set a function's `name` from a runtime property key (Batch PAH57):
/// Node runs SetFunctionName when a computed-key class element is
/// installed, so the name only exists at run time. `accessor` adds the
/// `get `/`set ` prefix. The key is already a side-effect-free local.
fn define_fn_name(ctx: &mut Ctx, f: Expr, key: Expr, accessor: Option<bool>) -> Stmt {
    // SetFunctionName special-cases a Symbol key: the name is
    // `[description]` (or "" when the symbol has no description), not
    // String(key) ("Symbol(description)") - Batch PAH59.
    let desc = Expr::Member(Box::new(key.clone()), "description".to_string());
    let symbol_name = Expr::Ternary(
        Box::new(Expr::BinOp(
            BinOpKind::Eq,
            Box::new(Expr::Typeof(Box::new(key.clone()))),
            Box::new(Expr::Str("symbol".to_string())),
        )),
        Box::new(Expr::Ternary(
            Box::new(Expr::BinOp(
                BinOpKind::Eq,
                Box::new(desc.clone()),
                Box::new(Expr::Ident("undefined".to_string())),
            )),
            Box::new(Expr::Str(String::new())),
            Box::new(Expr::BinOp(
                BinOpKind::Add,
                Box::new(Expr::Str("[".to_string())),
                Box::new(Expr::BinOp(
                    BinOpKind::Add,
                    Box::new(desc),
                    Box::new(Expr::Str("]".to_string())),
                )),
            )),
        )),
        Box::new(Expr::Call(
            Box::new(Expr::Ident("String".to_string())),
            vec![key],
        )),
    );
    let name = match accessor {
        Some(true) => Expr::BinOp(
            BinOpKind::Add,
            Box::new(Expr::Str("get ".to_string())),
            Box::new(symbol_name),
        ),
        Some(false) => Expr::BinOp(
            BinOpKind::Add,
            Box::new(Expr::Str("set ".to_string())),
            Box::new(symbol_name),
        ),
        None => symbol_name,
    };
    synth_stmt(
        ctx,
        StmtKind::ExprStmt(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Object".to_string())),
                "defineProperty".to_string(),
            )),
            vec![
                f,
                Expr::Str("name".to_string()),
                Expr::ObjectLit(vec![
                    ("value".to_string(), name),
                    ("configurable".to_string(), Expr::Bool(true)),
                ]),
            ],
        )),
    )
}

/// One `get`/`set` accessor emitted as a descriptor merge (Batch
/// PAH52). There is no per-element class op, so the accessor is
/// installed with Object.defineProperty while keeping a paired
/// accessor already defined on the same key.
fn convert_class_accessor(
    ctx: &mut Ctx,
    base: Expr,
    key: &PropertyKey<'_>,
    f: &Function<'_>,
    span: oxc_span::Span,
    is_get: bool,
) -> Option<Vec<Stmt>> {
    let fn_name = class_element_name(key, Some(is_get));
    let mut out = Vec::new();
    // The key value is used twice (lookup + define); computed keys may
    // have effects, so bind them to a local first.
    let key = match key {
        PropertyKey::StaticIdentifier(id) => Expr::Str(id.name.to_string()),
        PropertyKey::StaticStringLiteral(s) => Expr::Str(encode_js_literal!(s.value.chars())),
        PropertyKey::StaticNumericLiteral(n) => Expr::Str(format!("{}", n.value)),
        PropertyKey::PrivateIdentifier(_) => {
            ctx.err("private accessors unsupported in subset");
            return None;
        }
        PropertyKey::StaticBigIntLiteral(_) => {
            ctx.err("bigint class member key unsupported in subset");
            return None;
        }
        other => {
            let e = convert_expr(ctx, other.as_expression()?)?;
            let seq = ctx.id();
            let tmp = ctx.declare(&format!("__anagama_key_{seq}"));
            out.push(synth_stmt(
                ctx,
                StmtKind::VarDecl {
                    name: tmp.clone(),
                    ty: None,
                    init: e,
                    is_var: false,
                },
            ));
            Expr::Ident(tmp)
        }
    };
    let raw = convert_class_method(ctx, f, span)?;
    let value = match fn_name {
        Some(n) => name_fn(raw, Some(n)),
        // Computed key: Node names the function from the key value.
        None => {
            let seq = ctx.id();
            let fname = ctx.declare(&format!("__anagama_fn_{seq}"));
            out.push(synth_stmt(
                ctx,
                StmtKind::VarDecl {
                    name: fname.clone(),
                    ty: None,
                    init: raw,
                    is_var: false,
                },
            ));
            out.push(define_fn_name(
                ctx,
                Expr::Ident(fname.clone()),
                key.clone(),
                Some(is_get),
            ));
            Expr::Ident(fname)
        }
    };
    let seq = ctx.id();
    let desc = ctx.declare(&format!("__anagama_desc_{seq}"));
    // let d = Object.getOwnPropertyDescriptor(base, key) || {};
    out.push(synth_stmt(
        ctx,
        StmtKind::VarDecl {
            name: desc.clone(),
            ty: None,
            init: Expr::Logical {
                and: false,
                left: Box::new(Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident("Object".to_string())),
                        "getOwnPropertyDescriptor".to_string(),
                    )),
                    vec![base.clone(), key.clone()],
                )),
                right: Box::new(Expr::ObjectLit(Vec::new())),
            },
            is_var: false,
        },
    ));
    // A data descriptor cannot become an accessor while it keeps
    // value/writable (defineProperty would reject the mixed descriptor).
    for field in ["value", "writable"] {
        out.push(synth_stmt(
            ctx,
            StmtKind::ExprStmt(Expr::Delete(Box::new(Expr::Member(
                Box::new(Expr::Ident(desc.clone())),
                field.to_string(),
            )))),
        ));
    }
    out.push(synth_stmt(
        ctx,
        StmtKind::Assign {
            target: Expr::Member(
                Box::new(Expr::Ident(desc.clone())),
                if is_get { "get" } else { "set" }.to_string(),
            ),
            value,
        },
    ));
    for (field, value) in [
        ("configurable", Expr::Bool(true)),
        ("enumerable", Expr::Bool(false)),
    ] {
        out.push(synth_stmt(
            ctx,
            StmtKind::Assign {
                target: Expr::Member(Box::new(Expr::Ident(desc.clone())), field.to_string()),
                value,
            },
        ));
    }
    out.push(synth_stmt(
        ctx,
        StmtKind::ExprStmt(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Object".to_string())),
                "defineProperty".to_string(),
            )),
            vec![base, key, Expr::Ident(desc)],
        )),
    ));
    Some(out)
}

/// `static { ... }` (Batch PAH52): the block body runs as a function
/// called with the constructor as `this`, giving Node's `this` (= the
/// class) and the block's own var scope.
fn convert_static_block(
    ctx: &mut Ctx,
    b: &StaticBlock<'_>,
    super_name: &Option<String>,
    class_name: &str,
) -> Option<Vec<Stmt>> {
    let outer_strict = ctx.strict;
    ctx.strict = true;
    ctx.push_scope();
    ctx.class_stack.push(ClassCtx {
        super_name: super_name.clone(),
        is_static: true,
        home_object: false,
    });
    predeclare_fn_decls(ctx, &b.body);
    let stmts: Vec<Stmt> = b.body.iter().filter_map(|s| convert_stmt(ctx, s)).collect();
    ctx.class_stack.pop();
    ctx.pop_scope();
    ctx.strict = outer_strict;
    let f = Expr::FnExpr {
        params: Vec::new(),
        body: stmts,
        rest: None,
        defaults: Vec::new(),
        arrow: false,
        name: None,
        strict: true,
        source: None,
    };
    Some(vec![synth_stmt(
        ctx,
        StmtKind::ExprStmt(Expr::Call(
            Box::new(Expr::Member(Box::new(f), "call".to_string())),
            vec![Expr::Ident(class_name.to_string())],
        )),
    )])
}

/// Wrap a static field initializer so `this` is the constructor, like
/// Node (a bare expression in the class IIFE would see the outer
/// `this`).
fn static_this_wrap(ctx: &mut Ctx, class_name: &str, value: Expr) -> Expr {
    let f = Expr::FnExpr {
        params: Vec::new(),
        body: vec![synth_stmt(ctx, StmtKind::Return(Some(value)))],
        rest: None,
        defaults: Vec::new(),
        arrow: false,
        name: None,
        strict: true,
        source: None,
    };
    Expr::Call(
        Box::new(Expr::Member(Box::new(f), "call".to_string())),
        vec![Expr::Ident(class_name.to_string())],
    )
}

/// The object `super` property access starts from (Batch PAH51):
/// `S.prototype` for instance elements, `S` itself for static ones.
fn super_base(ctx: &mut Ctx) -> Option<Expr> {
    let Some(cc) = ctx.class_stack.last() else {
        ctx.err("'super' outside a class body");
        return None;
    };
    let Some(sup) = cc.super_name.clone() else {
        ctx.err("'super' in a class without extends");
        return None;
    };
    if cc.home_object {
        return Some(Expr::Call(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("Object".to_string())),
                "getPrototypeOf".to_string(),
            )),
            vec![Expr::Ident(sup)],
        ));
    }
    Some(if cc.is_static {
        Expr::Ident(sup)
    } else {
        Expr::Member(Box::new(Expr::Ident(sup)), "prototype".to_string())
    })
}

/// `super.m` / `super[k]` (Batch PAH51/54): spec Get with the *current*
/// `this` as receiver, so a superclass accessor sees the derived
/// instance (Node: `class S extends W { m(){ return super.v } }` runs
/// W's getter with `this` = the S instance). A plain `S.prototype.m`
/// read would invoke the getter with the prototype as receiver.
fn super_member(ctx: &mut Ctx, name: Option<String>, index: Option<Expr>) -> Option<Expr> {
    let base = super_base(ctx)?;
    let key = match (name, index) {
        (Some(n), _) => Expr::Str(n),
        (None, Some(i)) => i,
        (None, None) => return Some(base),
    };
    Some(Expr::Call(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("Reflect".to_string())),
            "get".to_string(),
        )),
        vec![base, key, Expr::Ident("this".to_string())],
    ))
}

/// Arithmetic compound operators supported for `super.k op= v`.
fn super_assign_op(op: AssignmentOperator) -> Option<Option<BinOpKind>> {
    Some(match op {
        AssignmentOperator::Assign => None,
        AssignmentOperator::Addition => Some(BinOpKind::Add),
        AssignmentOperator::Subtraction => Some(BinOpKind::Sub),
        AssignmentOperator::Multiplication => Some(BinOpKind::Mul),
        AssignmentOperator::Division => Some(BinOpKind::Div),
        AssignmentOperator::Remainder => Some(BinOpKind::Rem),
        AssignmentOperator::Exponential => Some(BinOpKind::Pow),
        AssignmentOperator::ShiftLeft => Some(BinOpKind::Shl),
        AssignmentOperator::ShiftRight => Some(BinOpKind::Shr),
        AssignmentOperator::ShiftRightZeroFill => Some(BinOpKind::UShr),
        AssignmentOperator::BitwiseOR => Some(BinOpKind::BitOr),
        AssignmentOperator::BitwiseXOR => Some(BinOpKind::BitXor),
        AssignmentOperator::BitwiseAnd => Some(BinOpKind::BitAnd),
        _ => return None,
    })
}

/// `super.k = v` / `super[k] op= v` (Batch PAH54): spec [[Set]] on the
/// superclass base with `this` as receiver (Reflect.set), so a
/// superclass setter or an inherited writable data property behaves as
/// in Node instead of writing onto the superclass prototype. Key and
/// RHS evaluate once, key first; the expression value is the assigned
/// value, like an ordinary assignment.
fn super_set(
    ctx: &mut Ctx,
    name: Option<String>,
    index: Option<Expr>,
    op: Option<BinOpKind>,
    value: Expr,
) -> Option<Expr> {
    let base = super_base(ctx)?;
    let key = match (name, index) {
        (Some(n), _) => Expr::Str(n),
        (None, Some(i)) => i,
        (None, None) => {
            ctx.err("'super' without a member");
            return None;
        }
    };
    let k = Expr::Ident("__k".to_string());
    let v = Expr::Ident("__v".to_string());
    let set = Expr::Call(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("Reflect".to_string())),
            "set".to_string(),
        )),
        vec![
            base.clone(),
            k.clone(),
            v.clone(),
            Expr::Ident("this".to_string()),
        ],
    );
    let body = match op {
        None => Expr::Sequence(vec![set, v]),
        Some(op) => {
            let get = Expr::Call(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident("Reflect".to_string())),
                    "get".to_string(),
                )),
                vec![base, k, Expr::Ident("this".to_string())],
            );
            Expr::Sequence(vec![
                Expr::AssignVal(
                    Box::new(v.clone()),
                    Box::new(Expr::BinOp(op, Box::new(get), Box::new(v))),
                ),
                set,
                Expr::Ident("__v".to_string()),
            ])
        }
    };
    Some(Expr::Call(
        Box::new(Expr::FnExpr {
            params: vec!["__k".to_string(), "__v".to_string()],
            body: vec![synth_stmt(ctx, StmtKind::Return(Some(body)))],
            rest: None,
            defaults: Vec::new(),
            arrow: true,
            name: None,
            strict: ctx.strict,
            source: None,
        }),
        vec![key, value],
    ))
}

/// `Reflect.<method>(...)` (Batch PAH57).
fn reflect_call(method: &str, args: Vec<Expr>) -> Expr {
    Expr::Call(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("Reflect".to_string())),
            method.to_string(),
        )),
        args,
    )
}

/// `super.k ||= v` / `&&=` / `??=` (Batch PAH57): Get, then Set only
/// when the operator assigns - both with the current `this` as
/// receiver, so a superclass accessor sees the derived instance and a
/// short-circuited result never invokes the setter. The key evaluates
/// once and the RHS only in the assigning arm.
fn super_logical(
    ctx: &mut Ctx,
    name: Option<String>,
    index: Option<Expr>,
    op: LogAssignOp,
    right: &Expression<'_>,
) -> Option<Expr> {
    let base = super_base(ctx)?;
    let key = match (name, index) {
        (Some(n), _) => Expr::Str(n),
        (None, Some(i)) => i,
        (None, None) => {
            ctx.err("'super' without a member");
            return None;
        }
    };
    ctx.push_scope();
    let k = ctx.declare("__k");
    let old = ctx.declare("__o");
    let v = ctx.declare("__v");
    let this = || Expr::Ident("this".to_string());
    let get = reflect_call("get", vec![base.clone(), Expr::Ident(k.clone()), this()]);
    let set = reflect_call(
        "set",
        vec![base, Expr::Ident(k.clone()), Expr::Ident(v.clone()), this()],
    );
    let cond = match op {
        LogAssignOp::And => Expr::Ident(old.clone()),
        LogAssignOp::Or => Expr::UnaryNot(Box::new(Expr::Ident(old.clone()))),
        // `old == null` is exactly null/undefined (loose equality
        // never coerces an object or a primitive against null).
        LogAssignOp::Nullish => Expr::BinOp(
            BinOpKind::LooseEq,
            Box::new(Expr::Ident(old.clone())),
            Box::new(Expr::Ident("null".to_string())),
        ),
    };
    let Some(rhs) = convert_expr(ctx, right) else {
        ctx.pop_scope();
        return None;
    };
    let old_decl = synth_stmt(
        ctx,
        StmtKind::VarDecl {
            name: old.clone(),
            ty: None,
            init: get,
            is_var: false,
        },
    );
    let v_decl = synth_stmt(
        ctx,
        StmtKind::VarDecl {
            name: v.clone(),
            ty: None,
            init: rhs,
            is_var: false,
        },
    );
    let set_stmt = synth_stmt(ctx, StmtKind::ExprStmt(set));
    let ret_v = synth_stmt(ctx, StmtKind::Return(Some(Expr::Ident(v))));
    let assign_arm = synth_stmt(
        ctx,
        StmtKind::If {
            cond,
            then: vec![v_decl, set_stmt, ret_v],
            els: Vec::new(),
        },
    );
    let ret_old = synth_stmt(ctx, StmtKind::Return(Some(Expr::Ident(old))));
    // The RHS lives inside the IIFE, so an await in it would never be
    // reached by the enclosing function's async desugar. Desugar the
    // IIFE body here and await its resulting promise instead.
    let body = vec![old_decl, assign_arm, ret_old];
    let out = if body.iter().any(stmt_contains_await) {
        let stmts = async_desugar(ctx, "<super>", body)?;
        let arrow = Expr::FnExpr {
            params: vec![k],
            body: stmts,
            rest: None,
            defaults: vec![None],
            arrow: true,
            name: None,
            strict: ctx.strict,
            source: None,
        };
        Expr::Await(Box::new(Expr::Call(Box::new(arrow), vec![key])))
    } else {
        iife_arrow(ctx, vec![k], body, vec![key])
    };
    ctx.pop_scope();
    Some(out)
}

/// `super.k++` / `--super.k` (Batch PAH57): Get then Set with `this` as
/// receiver, yielding the old (postfix) or new (prefix) value. The
/// increment goes through a local so BigInt keeps its exact value.
fn super_update(
    ctx: &mut Ctx,
    name: Option<String>,
    index: Option<Expr>,
    delta: f64,
    prefix: bool,
) -> Option<Expr> {
    let base = super_base(ctx)?;
    let key = match (name, index) {
        (Some(n), _) => Expr::Str(n),
        (None, Some(i)) => i,
        (None, None) => {
            ctx.err("'super' without a member");
            return None;
        }
    };
    ctx.push_scope();
    let k = ctx.declare("__k");
    let old = ctx.declare("__o");
    let new = ctx.declare("__n");
    let this = || Expr::Ident("this".to_string());
    let get = reflect_call("get", vec![base.clone(), Expr::Ident(k.clone()), this()]);
    let set = reflect_call(
        "set",
        vec![
            base,
            Expr::Ident(k.clone()),
            Expr::Ident(new.clone()),
            this(),
        ],
    );
    let body = vec![
        synth_stmt(
            ctx,
            StmtKind::VarDecl {
                name: old.clone(),
                ty: None,
                init: get,
                is_var: false,
            },
        ),
        synth_stmt(
            ctx,
            StmtKind::VarDecl {
                name: new.clone(),
                ty: None,
                init: Expr::Ident(old.clone()),
                is_var: false,
            },
        ),
        synth_stmt(
            ctx,
            StmtKind::ExprStmt(Expr::IncDec {
                name: new.clone(),
                delta,
                prefix: true,
            }),
        ),
        synth_stmt(ctx, StmtKind::ExprStmt(set)),
        synth_stmt(
            ctx,
            StmtKind::Return(Some(if prefix {
                Expr::Ident(new)
            } else {
                Expr::Ident(old)
            })),
        ),
    ];
    ctx.pop_scope();
    Some(iife_arrow(ctx, vec![k], body, vec![key]))
}

/// `super.m(args)` / `super[k](args)` -> `meth.call(this, args...)`.
/// A lone spread argument lowers to `.apply(this, arg)` (D0 supports
/// apply but not spread in arbitrary member calls).
fn super_method_call(method: Expr, args: Vec<Expr>) -> Expr {
    let (callee_name, all) = match spread_only(&args) {
        Some(arr) => ("apply", vec![Expr::Ident("this".to_string()), arr]),
        None => {
            let mut all = vec![Expr::Ident("this".to_string())];
            all.extend(args);
            ("call", all)
        }
    };
    Expr::Call(
        Box::new(Expr::Member(Box::new(method), callee_name.to_string())),
        all,
    )
}

/// A lone `...expr` argument (the array for `.apply`).
fn spread_only(args: &[Expr]) -> Option<Expr> {
    match args {
        [Expr::Spread(e)] => Some((**e).clone()),
        _ => None,
    }
}

/// `super(args)` in a derived constructor -> `S.call(this, args...)`
/// (or `S.apply(this, arg)` for a lone spread).
fn super_ctor_call(ctx: &mut Ctx, args: Vec<Expr>) -> Option<Expr> {
    let Some(cc) = ctx.class_stack.last() else {
        ctx.err("'super' outside a class body");
        return None;
    };
    let Some(sup) = cc.super_name.clone() else {
        ctx.err("'super' in a class without extends");
        return None;
    };
    ctx.super_calls += 1;
    let (callee_name, all) = match spread_only(&args) {
        Some(arr) => ("apply", vec![Expr::Ident("this".to_string()), arr]),
        None => {
            let mut all = vec![Expr::Ident("this".to_string())];
            all.extend(args);
            ("call", all)
        }
    };
    let callee = Expr::Member(Box::new(Expr::Ident(sup.clone())), callee_name.to_string());
    // Re-arm the construction ticket for the superclass guard (Batch
    // PAH54): `super(...)` is a [[Construct]], so the superclass
    // constructor may run, but any later `A.call(this)` must not.
    let arm = Expr::AssignVal(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("this".to_string())),
            "__anagama_construct".to_string(),
        )),
        Box::new(Expr::Ident(sup)),
    );
    let clear_pending = Expr::AssignVal(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("this".to_string())),
            "__anagama_super_pending".to_string(),
        )),
        Box::new(Expr::Bool(false)),
    );
    Some(Expr::Sequence(vec![
        clear_pending,
        arm,
        Expr::Call(Box::new(callee), all),
        Expr::Ident("this".to_string()),
    ]))
}

/// Convert one class method body into a function expression (Batch
/// PAH51). Class bodies are always strict code.
fn convert_class_method(ctx: &mut Ctx, f: &Function<'_>, span: oxc_span::Span) -> Option<Expr> {
    if f.generator && f.r#async && ctx.async_lowering != AsyncLowering::KeepAwait {
        ctx.err("async generator class methods unsupported in subset");
        return None;
    }
    let outer_strict = ctx.strict;
    ctx.strict = true;
    ctx.push_scope();
    let (params, rest, defaults, prologue) = fn_param_names(ctx, &f.params)?;
    let mut body = prologue;
    body.extend(match &f.body {
        Some(b) => {
            predeclare_fn_decls(ctx, &b.statements);
            // A function body is a block scope: predeclare `let`/`const`
            // names too, so `typeof x` before `let x` keeps TDZ instead
            // of folding to "undefined" as an undeclared global.
            predeclare_var_decls(ctx, &b.statements);
            b.statements
                .iter()
                .filter_map(|s| convert_stmt(ctx, s))
                .collect()
        }
        None => Vec::new(),
    });
    let is_async = f.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
    if f.r#async && !is_async {
        body = async_desugar(ctx, "<method>", body)?;
    }
    ctx.pop_scope();
    ctx.strict = outer_strict;
    let source = ctx.span_text(span);
    let fe = Expr::FnExpr {
        params,
        body,
        rest,
        defaults,
        arrow: false,
        name: None,
        strict: true,
        source,
    };
    Some(if f.generator && is_async {
        Expr::AsyncFnExpr(Box::new(Expr::GeneratorFnExpr(Box::new(fe))))
    } else if f.generator {
        Expr::GeneratorFnExpr(Box::new(fe))
    } else if is_async {
        Expr::AsyncFnExpr(Box::new(fe))
    } else {
        fe
    })
}

/// Field initializers as `this.<key> = value;` statements in declaration
/// order (Batch PAH51); private fields store into their hidden slot with
/// a non-enumerable definition (Batch PAH52). Runs with the instance
/// class context active so `super.m()` in an initializer desugars.
fn convert_field_inits(ctx: &mut Ctx, fields: &[&PropertyDefinition<'_>]) -> Option<Vec<Stmt>> {
    let mut out = Vec::new();
    for p in fields {
        if !p.decorators.is_empty() {
            ctx.err("field decorators unsupported in subset");
            return None;
        }
        match &p.key {
            PropertyKey::PrivateIdentifier(id) => {
                let key = private_key_or_err(ctx, id.name.as_str())?;
                let value = match &p.value {
                    Some(e) => convert_expr(ctx, e)?,
                    None => Expr::Ident("undefined".to_string()),
                };
                out.push(define_hidden(
                    ctx,
                    Expr::Ident("this".to_string()),
                    &key,
                    value,
                ));
            }
            other => {
                let key_expr = object_key_expr(ctx, other)?;
                let value = match &p.value {
                    Some(e) => convert_expr(ctx, e)?,
                    None => Expr::Ident("undefined".to_string()),
                };
                // Public fields are defined as own data properties
                // (CreateDataProperty), not assigned: an inherited
                // setter must not intercept the field initializer.
                out.push(synth_stmt(
                    ctx,
                    StmtKind::ExprStmt(Expr::Call(
                        Box::new(Expr::Ident("__anagama_define__".to_string())),
                        vec![Expr::Ident("this".to_string()), key_expr, value],
                    )),
                ));
            }
        }
    }
    Some(out)
}

/// Install private instance methods on `this` (Batch PAH52). Node adds
/// them before field initializers run, so a field initializer can call
/// `this.#m()`.
fn private_method_inits(ctx: &mut Ctx, methods: &[&MethodDefinition<'_>]) -> Option<Vec<Stmt>> {
    let mut out = Vec::new();
    for m in methods {
        let PropertyKey::PrivateIdentifier(id) = &m.key else {
            continue;
        };
        if !m.decorators.is_empty() {
            ctx.err("method decorators unsupported in subset");
            return None;
        }
        let key = private_key_or_err(ctx, id.name.as_str())?;
        let accessor = match m.kind {
            MethodDefinitionKind::Get => Some(true),
            MethodDefinitionKind::Set => Some(false),
            _ => None,
        };
        let value = name_fn(
            convert_class_method(ctx, &m.value, m.span)?,
            class_element_name(&m.key, accessor),
        );
        match m.kind {
            MethodDefinitionKind::Method => out.push(define_hidden(
                ctx,
                Expr::Ident("this".to_string()),
                &key,
                value,
            )),
            MethodDefinitionKind::Get | MethodDefinitionKind::Set => {
                out.extend(define_hidden_accessor(
                    ctx,
                    Expr::Ident("this".to_string()),
                    &key,
                    value,
                    m.kind == MethodDefinitionKind::Get,
                    id.name.as_str(),
                ));
            }
            MethodDefinitionKind::Constructor => {
                ctx.err("private constructor unsupported in subset");
                return None;
            }
        }
    }
    Some(out)
}

/// Constructor function for a lowered class (Batch PAH51): the explicit
/// `constructor` when present, else the default (forwarding to `super`
/// when derived). Private method installation and field initializers run
/// at construction start for a base class and right after the
/// `super(...)` call for a derived one.
fn build_class_constructor(
    ctx: &mut Ctx,
    ctor: Option<&MethodDefinition<'_>>,
    fields: &[&PropertyDefinition<'_>],
    private_methods: &[&MethodDefinition<'_>],
    derived: bool,
    class_name: &str,
    class_span: oxc_span::Span,
) -> Option<Stmt> {
    let mut setup = private_method_inits(ctx, private_methods)?;
    setup.extend(convert_field_inits(ctx, fields)?);
    let (params, rest, defaults, mut stmts) = match ctor {
        Some(m) => {
            if !m.decorators.is_empty() {
                ctx.err("constructor decorators unsupported in subset");
                return None;
            }
            let f = &m.value;
            if f.generator || f.r#async {
                ctx.err("generator/async constructor unsupported in subset");
                return None;
            }
            ctx.push_scope();
            let (params, rest, defaults, prologue) = fn_param_names(ctx, &f.params)?;
            let mut stmts = prologue;
            let mut inserted = false;
            if let Some(b) = &f.body {
                predeclare_fn_decls(ctx, &b.statements);
                for s in &b.statements {
                    let before = ctx.super_calls;
                    if let Some(st) = convert_stmt(ctx, s) {
                        stmts.push(st);
                    }
                    if derived && !inserted && ctx.super_calls > before {
                        stmts.extend(setup.iter().cloned());
                        inserted = true;
                    }
                }
            }
            if derived && !inserted {
                // No statement-level super() found: keep the fields at
                // the end rather than before the (required) call.
                stmts.extend(setup.iter().cloned());
            }
            ctx.pop_scope();
            (params, rest, defaults, stmts)
        }
        None if derived => (
            vec!["args".to_string()],
            Some(0usize),
            vec![None],
            Vec::new(),
        ),
        None => (Vec::new(), None, Vec::new(), Vec::new()),
    };
    if derived && ctor.is_none() {
        let Some(cc) = ctx.class_stack.last() else {
            ctx.err("class context lost");
            return None;
        };
        let Some(sup) = cc.super_name.clone() else {
            ctx.err("'super' in a class without extends");
            return None;
        };
        let callee = Expr::Member(Box::new(Expr::Ident(sup.clone())), "apply".to_string());
        let call = Expr::Call(
            Box::new(callee),
            vec![
                Expr::Ident("this".to_string()),
                Expr::Ident("args".to_string()),
            ],
        );
        let arm = Expr::AssignVal(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("this".to_string())),
                "__anagama_construct".to_string(),
            )),
            Box::new(Expr::Ident(sup)),
        );
        let clear_pending = Expr::AssignVal(
            Box::new(Expr::Member(
                Box::new(Expr::Ident("this".to_string())),
                "__anagama_super_pending".to_string(),
            )),
            Box::new(Expr::Bool(false)),
        );
        stmts.push(synth_stmt(
            ctx,
            StmtKind::ExprStmt(Expr::Sequence(vec![clear_pending, arm, call])),
        ));
        stmts.extend(setup);
    } else if !derived {
        stmts.splice(0..0, setup);
    }
    // Class constructors throw when [[Call]]ed without `new`. There is
    // no new.target in D0, so the runtime tags the fresh instance with a
    // hidden marker for the duration of construction (Batch PAH53).
    // The marker holds the constructor itself and the guard *consumes*
    // it (Batch PAH54): a nested `A.call(this)` from another
    // constructor sees no matching ticket and throws like Node, while
    // the desugared `super(...)` re-arms it with the superclass just
    // before the call. `new`, Reflect.construct and `super(...)` keep
    // working; `A.call(existing)` does not.
    let constructing = Expr::Logical {
        and: true,
        left: Box::new(Expr::Ident("this".to_string())),
        right: Box::new(Expr::BinOp(
            BinOpKind::Eq,
            Box::new(Expr::Member(
                Box::new(Expr::Ident("this".to_string())),
                "__anagama_construct".to_string(),
            )),
            Box::new(Expr::Ident(class_name.to_string())),
        )),
    };
    let not_instance = Expr::UnaryNot(Box::new(constructing));
    let throw = synth_stmt(
        ctx,
        StmtKind::Throw(Expr::New(
            Box::new(Expr::Ident("TypeError".to_string())),
            vec![Expr::Str(format!(
                "Class constructor {class_name} cannot be invoked without 'new'"
            ))],
        )),
    );
    let guard = synth_stmt(
        ctx,
        StmtKind::If {
            cond: not_instance,
            then: vec![throw],
            els: Vec::new(),
        },
    );
    let consume = synth_stmt(
        ctx,
        StmtKind::Assign {
            target: Expr::Member(
                Box::new(Expr::Ident("this".to_string())),
                "__anagama_construct".to_string(),
            ),
            value: Expr::Bool(false),
        },
    );
    stmts.insert(0, consume);
    stmts.insert(0, guard);
    if derived {
        stmts.insert(
            2,
            synth_stmt(
                ctx,
                StmtKind::ExprStmt(Expr::AssignVal(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident("this".to_string())),
                        "__anagama_super_pending".to_string(),
                    )),
                    Box::new(Expr::Bool(true)),
                )),
            ),
        );
        let still_pending = Expr::Member(
            Box::new(Expr::Ident("this".to_string())),
            "__anagama_super_pending".to_string(),
        );
        let throw_missing_super = synth_stmt(
            ctx,
            StmtKind::Throw(Expr::New(
                Box::new(Expr::Ident("ReferenceError".to_string())),
                vec![Expr::Str(
                    "Must call super constructor in derived class before accessing 'this' or returning from derived constructor"
                        .to_string(),
                )],
            )),
        );
        let check_pending = synth_stmt(
            ctx,
            StmtKind::If {
                cond: still_pending,
                then: vec![throw_missing_super],
                els: Vec::new(),
            },
        );
        stmts.push(check_pending);
    }
    Some(synth_stmt(
        ctx,
        StmtKind::FnDecl {
            name: class_name.to_string(),
            params,
            body: stmts,
            rest,
            defaults,
            strict: true,
            generator: false,
            is_async: false,
            // The constructor's source slice is the whole class text:
            // Function.prototype.toString on a class prints the class,
            // not the constructor method.
            source: ctx.span_text(class_span),
        },
    ))
}

/// Desugar a class into an immediately-invoked arrow that defines the
/// constructor function, its prototype methods, static members and
/// field initialization, then returns the constructor (Batch PAH51).
/// `name` is the class binding used inside the class body. For a
/// declaration the name is already bound in the enclosing scope
/// (`declare_inner` false keeps the inner function's own name intact so
/// `A.name` stays "A"); a class expression binds its name only inside
/// the class body.
fn convert_class(
    ctx: &mut Ctx,
    class: &Class<'_>,
    name: &str,
    declare_inner: bool,
) -> Option<Expr> {
    // Scope and class context must unwind on every error path: a
    // leaked scope renames later bindings (see
    // failed_for_does_not_leak_scope).
    ctx.push_scope();
    let class_depth = ctx.class_stack.len();
    let private_depth = ctx.private_stack.len();
    let out = convert_class_inner(ctx, class, name, declare_inner);
    ctx.class_stack.truncate(class_depth);
    ctx.private_stack.truncate(private_depth);
    ctx.pop_scope();
    out
}

/// A `static` class element in source order: static fields and static
/// blocks interleave at class definition time (Batch PAH52).
enum StaticItem<'a> {
    Field(&'a PropertyDefinition<'a>),
    Block(&'a StaticBlock<'a>),
}

fn convert_class_inner(
    ctx: &mut Ctx,
    class: &Class<'_>,
    name: &str,
    declare_inner: bool,
) -> Option<Expr> {
    if !class.decorators.is_empty() {
        ctx.err("class decorators unsupported in subset");
        return None;
    }
    let inner = if declare_inner {
        ctx.declare(name)
    } else {
        name.to_string()
    };
    let mut body: Vec<Stmt> = Vec::new();
    let mut params: Vec<String> = Vec::new();
    let mut args: Vec<Expr> = Vec::new();
    // Heritage is evaluated once, before the class body runs. Passing it
    // as the IIFE argument keeps it in the enclosing scope: the class
    // name is in TDZ there (`class C extends C {}` throws
    // ReferenceError), whereas inside the IIFE the hoisted constructor
    // function would shadow it.
    let super_name = match &class.heritage {
        Some(h) => {
            let e = convert_expr(ctx, &h.expression)?;
            let seq = ctx.id();
            let local = ctx.declare(&format!("__anagama_super_{seq}"));
            params.push(local.clone());
            args.push(e);
            Some(local)
        }
        None => None,
    };
    let mut ctor: Option<&MethodDefinition<'_>> = None;
    let mut methods: Vec<&MethodDefinition<'_>> = Vec::new();
    let mut fields: Vec<&PropertyDefinition<'_>> = Vec::new();
    let mut static_items: Vec<StaticItem<'_>> = Vec::new();
    for el in &class.body.body {
        match el {
            ClassElement::MethodDefinition(m) => match m.kind {
                MethodDefinitionKind::Constructor => ctor = Some(m),
                _ => methods.push(m),
            },
            ClassElement::PropertyDefinition(p) => {
                if p.r#static {
                    static_items.push(StaticItem::Field(p));
                } else {
                    fields.push(p);
                }
            }
            ClassElement::StaticBlock(b) => static_items.push(StaticItem::Block(b)),
            ClassElement::AccessorProperty(_) => {
                ctx.err("class accessor properties unsupported in subset");
                return None;
            }
            ClassElement::TSIndexSignature(_) => {
                ctx.err("class index signature unsupported in subset");
                return None;
            }
        }
    }
    // Private names are in scope for the whole class body (including
    // computed keys and methods defined before the declaration).
    let mut private_names: Vec<String> = Vec::new();
    for el in &class.body.body {
        let key = match el {
            ClassElement::MethodDefinition(m) => Some(&m.key),
            ClassElement::PropertyDefinition(p) => Some(&p.key),
            _ => None,
        };
        if let Some(PropertyKey::PrivateIdentifier(id)) = key {
            let n = id.name.to_string();
            if !private_names.contains(&n) {
                private_names.push(n);
            }
        }
    }
    let class_seq = ctx.id();
    let private_scope: Vec<(String, String)> = private_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), format!("__anagama_priv_{class_seq}_{i}")))
        .collect();
    ctx.private_stack.push(private_scope);
    ctx.class_stack.push(ClassCtx {
        super_name: super_name.clone(),
        is_static: false,
        home_object: false,
    });
    let private_methods: Vec<&MethodDefinition<'_>> = methods
        .iter()
        .copied()
        .filter(|m| !m.r#static && matches!(&m.key, PropertyKey::PrivateIdentifier(_)))
        .collect();
    let ctor_stmt = build_class_constructor(
        ctx,
        ctor,
        &fields,
        &private_methods,
        super_name.is_some(),
        &inner,
        class.span,
    )?;
    ctx.class_stack.pop();
    body.push(ctor_stmt);
    if let Some(sup) = &super_name {
        // A.prototype = Object.create(S.prototype);
        // A.prototype.constructor = A;
        body.push(synth_stmt(
            ctx,
            StmtKind::Assign {
                target: Expr::Member(
                    Box::new(Expr::Ident(inner.clone())),
                    "prototype".to_string(),
                ),
                value: Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident("Object".to_string())),
                        "create".to_string(),
                    )),
                    vec![Expr::Ternary(
                        Box::new(Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(Expr::Ident(sup.clone())),
                            Box::new(Expr::Ident("null".to_string())),
                        )),
                        Box::new(Expr::Ident("null".to_string())),
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident(sup.clone())),
                            "prototype".to_string(),
                        )),
                    )],
                ),
            },
        ));
        body.push(synth_stmt(
            ctx,
            StmtKind::Assign {
                target: Expr::Member(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident(inner.clone())),
                        "prototype".to_string(),
                    )),
                    "constructor".to_string(),
                ),
                value: Expr::Ident(inner.clone()),
            },
        ));
        // The constructor's [[Prototype]] is the superclass constructor
        // (static inheritance / new.target chain).
        let set_proto_stmt = synth_stmt(
            ctx,
            StmtKind::ExprStmt(Expr::Call(
                Box::new(Expr::Member(
                    Box::new(Expr::Ident("Object".to_string())),
                    "setPrototypeOf".to_string(),
                )),
                vec![Expr::Ident(inner.clone()), Expr::Ident(sup.clone())],
            )),
        );
        body.push(synth_stmt(
            ctx,
            StmtKind::If {
                cond: Expr::BinOp(
                    BinOpKind::Ne,
                    Box::new(Expr::Ident(sup.clone())),
                    Box::new(Expr::Ident("null".to_string())),
                ),
                then: vec![set_proto_stmt],
                els: Vec::new(),
            },
        ));
        // Inherit static members by descriptor, not by enumerable
        // for-in (Batch PAH53): class static accessors/methods are
        // non-enumerable, so an enumerable copy loses them. Own names
        // and symbols are copied except the constructor's own
        // `prototype`/`name`/`length`, the class-source marker and
        // hidden private slots (private names do not inherit).
        for (list_fn, skip_own) in [
            ("getOwnPropertyNames", true),
            ("getOwnPropertySymbols", false),
        ] {
            let seq = ctx.id();
            let list = ctx.declare(&format!("__anagama_static_{list_fn}_{seq}"));
            let list_stmt = synth_stmt(
                ctx,
                StmtKind::VarDecl {
                    name: list.clone(),
                    ty: None,
                    init: Expr::Call(
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident("Object".to_string())),
                            list_fn.to_string(),
                        )),
                        vec![Expr::Ident(sup.clone())],
                    ),
                    is_var: false,
                },
            );
            body.push(synth_stmt(
                ctx,
                StmtKind::If {
                    cond: Expr::BinOp(
                        BinOpKind::Ne,
                        Box::new(Expr::Ident(sup.clone())),
                        Box::new(Expr::Ident("null".to_string())),
                    ),
                    then: vec![list_stmt],
                    els: Vec::new(),
                },
            ));
            let i = ctx.declare(&format!("__anagama_static_i_{seq}"));
            let k = ctx.declare(&format!("__anagama_static_key_{seq}"));
            let key = Expr::Ident(k.clone());
            let mut skip: Option<Expr> = None;
            if skip_own {
                for name in ["prototype", "name", "length", "__sym_class"] {
                    let cmp = Expr::BinOp(
                        BinOpKind::Eq,
                        Box::new(key.clone()),
                        Box::new(Expr::Str(name.to_string())),
                    );
                    skip = Some(match skip {
                        None => cmp,
                        Some(prev) => Expr::Logical {
                            and: false,
                            left: Box::new(prev),
                            right: Box::new(cmp),
                        },
                    });
                }
                let hidden = Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(key.clone()),
                        "startsWith".to_string(),
                    )),
                    vec![Expr::Str("__anagama_priv_".to_string())],
                );
                skip = Some(match skip {
                    None => hidden,
                    Some(prev) => Expr::Logical {
                        and: false,
                        left: Box::new(prev),
                        right: Box::new(hidden),
                    },
                });
            }
            let define = synth_stmt(
                ctx,
                StmtKind::ExprStmt(Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident("Object".to_string())),
                        "defineProperty".to_string(),
                    )),
                    vec![
                        Expr::Ident(inner.clone()),
                        Expr::Ident(k.clone()),
                        Expr::Call(
                            Box::new(Expr::Member(
                                Box::new(Expr::Ident("Object".to_string())),
                                "getOwnPropertyDescriptor".to_string(),
                            )),
                            vec![Expr::Ident(sup.clone()), Expr::Ident(k.clone())],
                        ),
                    ],
                )),
            );
            let guarded = synth_stmt(
                ctx,
                StmtKind::If {
                    cond: match skip {
                        Some(s) => Expr::UnaryNot(Box::new(s)),
                        None => Expr::Bool(true),
                    },
                    then: vec![define],
                    els: Vec::new(),
                },
            );
            let init = synth_stmt(
                ctx,
                StmtKind::VarDecl {
                    name: i.clone(),
                    ty: None,
                    init: Expr::Num(0.0),
                    is_var: false,
                },
            );
            let update = synth_stmt(
                ctx,
                StmtKind::ExprStmt(Expr::IncDec {
                    name: i.clone(),
                    delta: 1.0,
                    prefix: false,
                }),
            );
            let key_decl = synth_stmt(
                ctx,
                StmtKind::VarDecl {
                    name: k.clone(),
                    ty: None,
                    init: Expr::Index(
                        Box::new(Expr::Ident(list.clone())),
                        Box::new(Expr::Ident(i.clone())),
                    ),
                    is_var: false,
                },
            );
            let for_stmt = synth_stmt(
                ctx,
                StmtKind::For {
                    init: Box::new(init),
                    cond: Expr::BinOp(
                        BinOpKind::Lt,
                        Box::new(Expr::Ident(i)),
                        Box::new(Expr::Member(
                            Box::new(Expr::Ident(list)),
                            "length".to_string(),
                        )),
                    ),
                    update: Box::new(update),
                    body: vec![key_decl, guarded],
                },
            );
            body.push(synth_stmt(
                ctx,
                StmtKind::If {
                    cond: Expr::BinOp(
                        BinOpKind::Ne,
                        Box::new(Expr::Ident(sup.clone())),
                        Box::new(Expr::Ident("null".to_string())),
                    ),
                    then: vec![for_stmt],
                    els: Vec::new(),
                },
            ));
        }
    }
    for m in &methods {
        let base = if m.r#static {
            Expr::Ident(inner.clone())
        } else {
            Expr::Member(
                Box::new(Expr::Ident(inner.clone())),
                "prototype".to_string(),
            )
        };
        ctx.class_stack.push(ClassCtx {
            super_name: super_name.clone(),
            is_static: m.r#static,
            home_object: false,
        });
        let stmts: Option<Vec<Stmt>> = match &m.key {
            PropertyKey::PrivateIdentifier(id) => {
                if m.r#static {
                    let key = private_key_or_err(ctx, id.name.as_str())?;
                    let accessor = match m.kind {
                        MethodDefinitionKind::Get => Some(true),
                        MethodDefinitionKind::Set => Some(false),
                        _ => None,
                    };
                    let value = name_fn(
                        convert_class_method(ctx, &m.value, m.span)?,
                        class_element_name(&m.key, accessor),
                    );
                    Some(match m.kind {
                        MethodDefinitionKind::Method => {
                            vec![define_hidden(ctx, Expr::Ident(inner.clone()), &key, value)]
                        }
                        MethodDefinitionKind::Get | MethodDefinitionKind::Set => {
                            define_hidden_accessor(
                                ctx,
                                Expr::Ident(inner.clone()),
                                &key,
                                value,
                                m.kind == MethodDefinitionKind::Get,
                                id.name.as_str(),
                            )
                        }
                        MethodDefinitionKind::Constructor => {
                            ctx.err("private constructor unsupported in subset");
                            return None;
                        }
                    })
                } else {
                    // Installed per instance by the constructor.
                    Some(Vec::new())
                }
            }
            key => match m.kind {
                MethodDefinitionKind::Get | MethodDefinitionKind::Set => convert_class_accessor(
                    ctx,
                    base,
                    key,
                    &m.value,
                    m.span,
                    m.kind == MethodDefinitionKind::Get,
                ),
                _ => match class_element_name(key, None) {
                    Some(name) => class_key_expr(ctx, base, key).and_then(|target| {
                        convert_class_method(ctx, &m.value, m.span).map(|value| {
                            let value = name_fn(value, Some(name));
                            vec![synth_stmt(ctx, StmtKind::Assign { target, value })]
                        })
                    }),
                    None => match key.as_expression() {
                        // Computed key: bind it once, install the
                        // method, then apply Node's runtime
                        // SetFunctionName to the installed function.
                        Some(ke) => {
                            let key_expr = convert_expr(ctx, ke)?;
                            let seq = ctx.id();
                            let ktmp = ctx.declare(&format!("__anagama_key_{seq}"));
                            let ftmp = ctx.declare(&format!("__anagama_fn_{seq}"));
                            let value = convert_class_method(ctx, &m.value, m.span)?;
                            Some(vec![
                                synth_stmt(
                                    ctx,
                                    StmtKind::VarDecl {
                                        name: ktmp.clone(),
                                        ty: None,
                                        init: key_expr,
                                        is_var: false,
                                    },
                                ),
                                synth_stmt(
                                    ctx,
                                    StmtKind::VarDecl {
                                        name: ftmp.clone(),
                                        ty: None,
                                        init: value,
                                        is_var: false,
                                    },
                                ),
                                synth_stmt(
                                    ctx,
                                    StmtKind::ExprStmt(Expr::Call(
                                        Box::new(Expr::Member(
                                            Box::new(Expr::Ident("Object".to_string())),
                                            "defineProperty".to_string(),
                                        )),
                                        vec![
                                            base,
                                            Expr::Ident(ktmp.clone()),
                                            Expr::ObjectLit(vec![
                                                ("value".to_string(), Expr::Ident(ftmp.clone())),
                                                ("writable".to_string(), Expr::Bool(true)),
                                                ("enumerable".to_string(), Expr::Bool(false)),
                                                ("configurable".to_string(), Expr::Bool(true)),
                                            ]),
                                        ],
                                    )),
                                ),
                                define_fn_name(ctx, Expr::Ident(ftmp), Expr::Ident(ktmp), None),
                            ])
                        }
                        // BigInt keys are rejected explicitly.
                        None => class_key_expr(ctx, base, key).and_then(|target| {
                            convert_class_method(ctx, &m.value, m.span).map(|value| {
                                vec![synth_stmt(ctx, StmtKind::Assign { target, value })]
                            })
                        }),
                    },
                },
            },
        };
        ctx.class_stack.pop();
        body.extend(stmts?);
    }
    for item in &static_items {
        match item {
            StaticItem::Field(p) => {
                if !p.decorators.is_empty() {
                    ctx.err("field decorators unsupported in subset");
                    return None;
                }
                ctx.class_stack.push(ClassCtx {
                    super_name: super_name.clone(),
                    is_static: true,
                    home_object: false,
                });
                let value = match &p.value {
                    Some(e) => convert_expr(ctx, e)?,
                    None => Expr::Ident("undefined".to_string()),
                };
                let value = static_this_wrap(ctx, &inner, value);
                let out = match &p.key {
                    PropertyKey::PrivateIdentifier(id) => private_key_or_err(ctx, id.name.as_str())
                        .map(|key| define_hidden(ctx, Expr::Ident(inner.clone()), &key, value)),
                    key => class_key_expr(ctx, Expr::Ident(inner.clone()), key).map(|target| {
                        let key_expr = match &target {
                            Expr::Member(_, name) => Expr::Str(name.clone()),
                            Expr::Index(_, idx) => (**idx).clone(),
                            _ => Expr::Str(String::new()),
                        };
                        let desc = Expr::ObjectLit(vec![
                            ("value".to_string(), value),
                            ("writable".to_string(), Expr::Bool(true)),
                            ("enumerable".to_string(), Expr::Bool(true)),
                            ("configurable".to_string(), Expr::Bool(true)),
                        ]);
                        let call = Expr::Call(
                            Box::new(Expr::Member(
                                Box::new(Expr::Ident("Object".to_string())),
                                "defineProperty".to_string(),
                            )),
                            vec![Expr::Ident(inner.clone()), key_expr, desc],
                        );
                        synth_stmt(ctx, StmtKind::ExprStmt(call))
                    }),
                };
                ctx.class_stack.pop();
                body.push(out?);
            }
            StaticItem::Block(b) => {
                body.extend(convert_static_block(ctx, b, &super_name, &inner)?);
            }
        }
    }
    // Hidden class-constructor brand (symbol-namespace field, never a
    // JS string key): Function.prototype.toString renders it as
    // `class Name {}`, mirroring Node's source text for classes. Set
    // last so the inherited-static copy loop cannot overwrite it.
    body.push(synth_stmt(
        ctx,
        StmtKind::Assign {
            target: Expr::Member(
                Box::new(Expr::Ident(inner.clone())),
                "__sym_class".to_string(),
            ),
            value: Expr::Str(inner.clone()),
        },
    ));
    body.push(synth_stmt(
        ctx,
        StmtKind::Return(Some(Expr::Ident(inner.clone()))),
    ));
    let out = Expr::Call(
        Box::new(Expr::FnExpr {
            params,
            body,
            rest: None,
            defaults: Vec::new(),
            arrow: true,
            name: None,
            strict: ctx.strict,
            source: None,
        }),
        args,
    );
    Some(out)
}

fn convert_class_decl(ctx: &mut Ctx, class: &Class<'_>) -> Option<Stmt> {
    let name = match &class.id {
        Some(id) => id.name.to_string(),
        None => {
            ctx.err("class declaration without a name");
            return None;
        }
    };
    // Bind the class name before converting the body: heritage is
    // evaluated in the enclosing scope, where this binding is in TDZ
    // (`class C extends C {}` throws instead of reading an outer C or
    // the hoisted inner constructor).
    let binding = ctx.declare(&name);
    let init = convert_class(ctx, class, &name, false)?;
    Some(synth_stmt(
        ctx,
        StmtKind::VarDecl {
            name: binding,
            ty: None,
            init,
            is_var: false,
        },
    ))
}

fn assignment_inferred_name(left: &AssignmentTarget<'_>) -> Option<String> {
    match left {
        AssignmentTarget::AssignmentTargetIdentifier(id) => Some(id.name.to_string()),
        AssignmentTarget::StaticMemberExpression(m) => Some(m.property.name.to_string()),
        AssignmentTarget::ComputedMemberExpression(m) => match &m.expression {
            Expression::StringLiteral(s) => Some(encode_js_literal!(s.value.chars())),
            Expression::NumericLiteral(n) => Some(format!("{}", n.value)),
            _ => None,
        },
        _ => None,
    }
}

fn convert_class_expr(ctx: &mut Ctx, class: &Class<'_>) -> Option<Expr> {
    convert_class_expr_inferred(ctx, class, None)
}

/// Class expression conversion with Node's inferred name (Batch PAH59):
/// an anonymous class takes the enclosing binding or property key when
/// there is one (`var C = class {}` -> "C") and "" otherwise
/// (`(class {}).name` -> ""). The `__class_N` name stays internal to the
/// class body for self-reference; the public `name` is set explicitly.
fn convert_class_expr_inferred(
    ctx: &mut Ctx,
    class: &Class<'_>,
    inferred: Option<&str>,
) -> Option<Expr> {
    let name = match &class.id {
        Some(id) => return convert_class(ctx, class, id.name.as_str(), true),
        None => format!("__class_{}", ctx.id()),
    };
    let expr = convert_class(ctx, class, &name, true)?;
    let has_static_name_field = class.body.body.iter().any(|el| {
        let ClassElement::PropertyDefinition(p) = el else {
            return false;
        };
        p.r#static
            && match &p.key {
                PropertyKey::StaticIdentifier(id) => id.name == "name",
                PropertyKey::StaticStringLiteral(s) => s.value == "name",
                _ => false,
            }
    });
    if has_static_name_field {
        return Some(expr);
    }
    Some(Expr::Call(
        Box::new(Expr::Member(
            Box::new(Expr::Ident("Object".to_string())),
            "defineProperty".to_string(),
        )),
        vec![
            expr,
            Expr::Str("name".to_string()),
            Expr::ObjectLit(vec![
                (
                    "value".to_string(),
                    Expr::Str(inferred.unwrap_or("").to_string()),
                ),
                ("configurable".to_string(), Expr::Bool(true)),
            ]),
        ],
    ))
}

/// Max converter nesting depth (expressions and statements).
/// Release main-thread overflow measured between 2000-3000 for
/// left-deep binop chains (Batch DY); 512 keeps every embedding
/// (incl. small test threads) safely clear. Deeper inputs Err
/// explicitly instead of aborting.
const MAX_NESTING_DEPTH: usize = 512;

fn convert_stmt(ctx: &mut Ctx, s: &Statement<'_>) -> Option<Stmt> {
    if ctx.depth >= MAX_NESTING_DEPTH {
        ctx.err("statement nested too deeply (max 512)");
        return None;
    }
    ctx.depth += 1;
    let out = convert_stmt_inner(ctx, s);
    ctx.depth -= 1;
    out
}

fn convert_stmt_inner(ctx: &mut Ctx, s: &Statement<'_>) -> Option<Stmt> {
    let id = ctx.id();
    let loc = ctx.loc_of(s.span());
    ctx.source_spans.statements.push((id, loc));
    let kind = match s {
        Statement::BlockStatement(b) => StmtKind::Block(convert_block(ctx, b)),
        Statement::WithStatement(w) => {
            if ctx.strict {
                ctx.err("with statement is not allowed in strict mode");
                return None;
            }
            let obj = convert_expr(ctx, &w.object)?;
            let uid = ctx.id();
            let obj_local = format!("__with_obj_{uid}");
            ctx.with_stack.push((obj_local.clone(), ctx.scopes.len()));
            let body = stmt_as_block(ctx, &w.body);
            ctx.with_stack.pop();
            StmtKind::With {
                obj,
                name: obj_local,
                body,
            }
        }
        Statement::ExpressionStatement(e) => {
            if let Expression::AssignmentExpression(a) = &e.expression {
                if is_super_target(&a.left) {
                    let v = convert_super_assignment(ctx, a)?;
                    return Some(Stmt {
                        id,
                        kind: StmtKind::ExprStmt(v),
                    });
                }
                // Anonymous class RHS with `=` takes the target name
                // (Batch PAH59), same as the expression path.
                let inferred: Option<String> = if a.operator == AssignmentOperator::Assign {
                    assignment_inferred_name(&a.left)
                } else {
                    None
                };
                let target = match &a.left {
                    AssignmentTarget::AssignmentTargetIdentifier(id) => {
                        ctx.resolve_ident(&id.name, false)
                    }
                    AssignmentTarget::StaticMemberExpression(m) => Expr::Member(
                        Box::new(convert_expr(ctx, &m.object)?),
                        m.property.name.to_string(),
                    ),
                    AssignmentTarget::ComputedMemberExpression(m) => Expr::Index(
                        Box::new(convert_expr(ctx, &m.object)?),
                        Box::new(convert_expr(ctx, &m.expression)?),
                    ),
                    AssignmentTarget::PrivateFieldExpression(m) => {
                        // `this.#x = v;` / compound as a statement
                        // (Batch PAH52/53).
                        let write = if a.operator == AssignmentOperator::Assign {
                            let key = private_key_or_err(ctx, m.field.name.as_str())?;
                            let obj = convert_expr(ctx, &m.object)?;
                            let value = convert_expr(ctx, &a.right)?;
                            private_write(ctx, obj, value, &key, &m.field.name)
                        } else {
                            private_compound(ctx, m, a.operator, &a.right)?
                        };
                        return Some(Stmt {
                            id,
                            kind: StmtKind::ExprStmt(write),
                        });
                    }
                    other => {
                        ctx.err(format!("unsupported assignment target {other:?}"));
                        return None;
                    }
                };
                // Single-eval temps for member targets: obj/index
                // expressions evaluate once into temporaries.
                let (pre_stmts, target) = match &target {
                    // Batch FR: `module.exports = v` keeps its
                    // target intact (no temp desugar) so dyn
                    // lowering can route it to the exports slot;
                    // shadowing is decided in dyn lowering via
                    // the frame's declared set.
                    Expr::Member(obj, f)
                        if f == "exports" && matches!(&**obj, Expr::Ident(m) if m == "module") =>
                    {
                        (Vec::new(), target.clone())
                    }
                    Expr::Member(obj, f) => {
                        let tmp = format!("__tmp_obj_{}", ctx.id());
                        (
                            vec![Stmt {
                                id: ctx.id(),
                                kind: StmtKind::VarDecl {
                                    is_var: false,
                                    name: tmp.clone(),
                                    ty: None,
                                    init: (**obj).clone(),
                                },
                            }],
                            Expr::Member(Box::new(Expr::Ident(tmp)), f.clone()),
                        )
                    }
                    Expr::Index(obj, idx) => {
                        let tmp_o = format!("__tmp_obj_{}", ctx.id());
                        // A literal index is pure: keep it inline so
                        // consumers can still see the constant (sealed
                        // non-canonical index checks, Batch PAH6).
                        let idx_expr = match &**idx {
                            Expr::Num(_) | Expr::Str(_) | Expr::Bool(_) => (**idx).clone(),
                            _ => {
                                let tmp_i = format!("__tmp_idx_{}", ctx.id());
                                // (pre-stmt below uses tmp_i)
                                Expr::Ident(tmp_i)
                            }
                        };
                        let mut pre = vec![Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                is_var: false,
                                name: tmp_o.clone(),
                                ty: None,
                                init: (**obj).clone(),
                            },
                        }];
                        if let Expr::Ident(n) = &idx_expr
                            && n.starts_with("__tmp_idx_")
                        {
                            pre.push(Stmt {
                                id: ctx.id(),
                                kind: StmtKind::VarDecl {
                                    is_var: false,
                                    name: n.clone(),
                                    ty: None,
                                    init: (**idx).clone(),
                                },
                            });
                        }
                        (
                            pre,
                            Expr::Index(Box::new(Expr::Ident(tmp_o)), Box::new(idx_expr)),
                        )
                    }
                    _ => (Vec::new(), target.clone()),
                };
                let value = match (&a.right, &inferred) {
                    (Expression::ClassExpression(c), Some(n)) if c.id.is_none() => {
                        convert_class_expr_inferred(ctx, c, Some(n))?
                    }
                    _ => convert_expr(ctx, &a.right)?,
                };
                // Logical assignments desugar to a conditional assign.
                let logical_cond = match a.operator {
                    AssignmentOperator::LogicalAnd => Some(target.clone()),
                    AssignmentOperator::LogicalOr => Some(Expr::UnaryNot(Box::new(target.clone()))),
                    AssignmentOperator::LogicalNullish => Some(Expr::Ternary(
                        Box::new(Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(target.clone()),
                            Box::new(Expr::Ident("null".to_string())),
                        )),
                        Box::new(Expr::Bool(true)),
                        Box::new(Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(target.clone()),
                            Box::new(Expr::Ident("undefined".to_string())),
                        )),
                    )),
                    _ => None,
                };
                if let Some(cond) = logical_cond {
                    let if_stmt = Stmt {
                        id,
                        kind: StmtKind::If {
                            cond,
                            then: vec![Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Assign { target, value },
                            }],
                            els: Vec::new(),
                        },
                    };
                    return Some(if pre_stmts.is_empty() {
                        if_stmt
                    } else {
                        let mut block = pre_stmts;
                        block.push(if_stmt);
                        Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Block(block),
                        }
                    });
                }
                let op = match a.operator {
                    AssignmentOperator::Assign => None,
                    AssignmentOperator::Addition => Some(BinOpKind::Add),
                    AssignmentOperator::Subtraction => Some(BinOpKind::Sub),
                    AssignmentOperator::Multiplication => Some(BinOpKind::Mul),
                    AssignmentOperator::Division => Some(BinOpKind::Div),
                    AssignmentOperator::Remainder => Some(BinOpKind::Rem),
                    AssignmentOperator::Exponential => Some(BinOpKind::Pow),
                    AssignmentOperator::ShiftLeft => Some(BinOpKind::Shl),
                    AssignmentOperator::ShiftRight => Some(BinOpKind::Shr),
                    AssignmentOperator::ShiftRightZeroFill => Some(BinOpKind::UShr),
                    AssignmentOperator::BitwiseOR => Some(BinOpKind::BitOr),
                    AssignmentOperator::BitwiseXOR => Some(BinOpKind::BitXor),
                    AssignmentOperator::BitwiseAnd => Some(BinOpKind::BitAnd),
                    _ => {
                        ctx.err("unsupported compound assignment in M1 subset");
                        return None;
                    }
                };
                let value = match op {
                    None => value,
                    Some(op) => Expr::BinOp(op, Box::new(target.clone()), Box::new(value)),
                };
                let assign_stmt = Stmt {
                    id,
                    kind: StmtKind::Assign { target, value },
                };
                return Some(if pre_stmts.is_empty() {
                    assign_stmt
                } else {
                    let mut block = pre_stmts;
                    block.push(assign_stmt);
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Block(block),
                    }
                });
            }
            StmtKind::ExprStmt(convert_expr(ctx, &e.expression)?)
        }
        Statement::VariableDeclaration(v) => {
            // Declarations with destructuring patterns desugar to a temp
            // plus binding statements; simple declarators keep the direct
            // VarDecl path. Multiple declarators become a block in order.
            let is_var = v.kind == VariableDeclarationKind::Var;
            let mut stmts: Vec<Stmt> = Vec::new();
            for d in v.declarations.iter() {
                match &d.id {
                    BindingPattern::BindingIdentifier(mi) => {
                        let orig_name = mi.name.to_string();
                        let ty = d
                            .type_annotation
                            .as_ref()
                            .map(|a| convert_ty(ctx, &a.type_annotation));
                        // Declare BEFORE converting the initializer: a
                        // shadowed name in the init resolves to the new
                        // binding (TDZ slot, as before).
                        let name = ctx.declare(&orig_name);
                        if is_var {
                            ctx.mark_var(&name);
                        }
                        // An anonymous class initializer takes the binding's
                        // source name as its inferred `name` (Node: `var C =
                        // class {}` gives C.name === "C") - Batch PAH59.
                        let init = match &d.init {
                            Some(Expression::ClassExpression(c)) if c.id.is_none() => {
                                convert_class_expr_inferred(ctx, c, Some(&orig_name))?
                            }
                            Some(e) => convert_expr(ctx, e)?,
                            None => Expr::Ident("undefined".to_string()),
                        };
                        if is_var && let Some(target) = ctx.with_lookup(&orig_name, false) {
                            if d.init.is_some() {
                                stmts.push(Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Assign {
                                        target,
                                        value: init,
                                    },
                                });
                            }
                            continue;
                        }
                        stmts.push(Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                name,
                                ty,
                                init,
                                is_var,
                            },
                        });
                    }
                    pat => {
                        predeclare_binding_pattern(ctx, pat);
                        if is_var {
                            let mut names = Vec::new();
                            binding_pattern_names(ctx, pat, &mut names);
                            for n in &names {
                                ctx.mark_var(n);
                            }
                        }
                        let init_expr = match &d.init {
                            Some(e) => convert_expr(ctx, e)?,
                            None => Expr::Ident("undefined".to_string()),
                        };
                        stmts.extend(desugar_binding_pattern(ctx, pat, init_expr, is_var)?);
                    }
                }
            }
            if stmts.len() == 1 {
                stmts.pop().unwrap().kind
            } else {
                StmtKind::Block(stmts)
            }
        }
        Statement::ReturnStatement(r) => {
            let v = match &r.argument {
                Some(e) => Some(convert_expr(ctx, e)?),
                None => None,
            };
            StmtKind::Return(v)
        }
        Statement::IfStatement(ifst) => StmtKind::If {
            cond: convert_expr(ctx, &ifst.test)?,
            then: stmt_as_block(ctx, &ifst.consequent),
            els: match &ifst.alternate {
                Some(a) => stmt_as_block(ctx, a),
                None => Vec::new(),
            },
        },
        Statement::WhileStatement(w) => StmtKind::While {
            cond: convert_expr(ctx, &w.test)?,
            body: stmt_as_block(ctx, &w.body),
        },
        Statement::ForStatement(forst) => {
            ctx.push_scope();
            let r: Option<StmtKind> = (|| {
                let init_s = match &forst.init {
                    Some(ForStatementInit::VariableDeclaration(v)) => {
                        // Batch FT: multiple declarators (block of
                        // VarDecls); missing initializer = undefined.
                        let mut decl_stmts: Vec<Stmt> = Vec::new();
                        let is_var = v.kind == VariableDeclarationKind::Var;
                        for d in v.declarations.iter() {
                            match &d.id {
                                BindingPattern::BindingIdentifier(mi) => {
                                    let ty = d
                                        .type_annotation
                                        .as_ref()
                                        .map(|a| convert_ty(ctx, &a.type_annotation));
                                    let name = ctx.declare(&mi.name);
                                    let init_e = match &d.init {
                                        Some(e) => convert_expr(ctx, e)?,
                                        None => Expr::Ident("undefined".to_string()),
                                    };
                                    decl_stmts.push(Stmt {
                                        id: ctx.id(),
                                        kind: StmtKind::VarDecl {
                                            name,
                                            ty,
                                            init: init_e,
                                            is_var,
                                        },
                                    });
                                }
                                pat => {
                                    predeclare_binding_pattern(ctx, pat);
                                    if is_var {
                                        let mut names = Vec::new();
                                        binding_pattern_names(ctx, pat, &mut names);
                                        for n in &names {
                                            ctx.mark_var(n);
                                        }
                                    }
                                    let init_e = match &d.init {
                                        Some(e) => convert_expr(ctx, e)?,
                                        None => Expr::Ident("undefined".to_string()),
                                    };
                                    decl_stmts
                                        .extend(desugar_binding_pattern(ctx, pat, init_e, is_var)?);
                                }
                            }
                        }
                        if decl_stmts.len() == 1 {
                            decl_stmts.pop().unwrap()
                        } else {
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Block(decl_stmts),
                            }
                        }
                    }
                    Some(other) => {
                        // Batch FT: expression for-init (`for (t = 0; ...)`)
                        match other.as_expression() {
                            Some(e) => {
                                let e = convert_expr(ctx, e)?;
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::ExprStmt(e),
                                }
                            }
                            None => {
                                ctx.err(format!("unsupported for-init {other:?}"));
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Block(vec![]),
                                }
                            }
                        }
                    }
                    None => Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Block(vec![]),
                    },
                };
                let update_s = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::ExprStmt(match &forst.update {
                        Some(e) => convert_expr(ctx, e)?,
                        None => Expr::Num(0.0),
                    }),
                };
                let cond_e = match &forst.test {
                    Some(e) => convert_expr(ctx, e)?,
                    None => Expr::Bool(true),
                };
                let body_s = stmt_as_block(ctx, &forst.body);
                Some(StmtKind::For {
                    init: Box::new(init_s),
                    cond: cond_e,
                    update: Box::new(update_s),
                    body: body_s,
                })
            })();
            ctx.pop_scope();
            r?
        }
        Statement::ForOfStatement(f) => {
            if f.r#await && ctx.async_lowering != AsyncLowering::KeepAwait {
                // Async frames are D0 only: other tiers keep the error.
                ctx.err("for-await-of unsupported in subset (async frames are D0 only)");
                return None;
            }
            let for_await = f.r#await;
            if ctx.for_of == ForOfLowering::IndexLoop {
                return convert_for_of_index(ctx, f).map(|kind| Stmt { id, kind });
            }
            if ctx.for_of == ForOfLowering::NativeProtocol {
                return convert_for_of_native(ctx, f).map(|kind| Stmt { id, kind });
            }
            // Desugar to the iterator protocol (PAH51):
            //   for (const v of coll) body
            //     => {
            //          let $iter = coll[Symbol.iterator]();
            //          let $done = false;
            //          try {
            //            while (true) {
            //              const $step = $iter.next();
            //              if ($step.done) { $done = true; break; }
            //              const v = $step.value; body
            //            }
            //          } finally {
            //            if (!$done) {
            //              const $ret = $iter.return;
            //              if (typeof $ret === "function") $ret.call($iter);
            //            }
            //          }
            //        }
            // The finally closes the iterator on `break`, `return` and
            // throw (Node calls `iterator.return()` there). A binding
            // pattern binds the item to a temp first, then reuses the
            // declaration destructuring desugar.
            let coll_expr = convert_expr(ctx, &f.right)?;
            ctx.push_scope();
            let r: Option<StmtKind> = (|| {
                // A for-of head is either a binding declaration
                // (declares per-iteration names) or an assignment target
                // (`for (key of iter.keys())` assigns the existing name).
                let assign_target = for_of_assignment_target(ctx, &f.left)?;
                let pattern: Option<&BindingPattern<'_>> = match &f.left {
                    ForStatementLeft::VariableDeclaration(v) => Some(&v.declarations.first()?.id),
                    _ => None,
                };
                // `var` head: one function-scoped binding (shared capture);
                // `let`/`const`: per-iteration binding.
                let head_is_var = matches!(
                    &f.left,
                    ForStatementLeft::VariableDeclaration(v)
                        if v.kind == VariableDeclarationKind::Var
                );
                let ident_name = match pattern {
                    Some(BindingPattern::BindingIdentifier(mi)) => Some(ctx.declare(&mi.name)),
                    _ => None,
                };
                let uid = ctx.id();
                let coll_name = format!("__forof_coll_{uid}");
                let iter_name = format!("__forof_iter_{uid}");
                let step_name = format!("__forof_step_{uid}");
                let done_name = format!("__forof_done_{uid}");
                let ret_name = format!("__forof_ret_{uid}");
                let sync_name = format!("__forof_sync_{uid}");
                let am_name = format!("__forof_am_{uid}");
                let sm_name = format!("__forof_sm_{uid}");
                let res_name = format!("__forof_res_{uid}");
                let item_expr = Expr::Member(
                    Box::new(Expr::Ident(step_name.clone())),
                    "value".to_string(),
                );
                // AsyncFromSyncIterator awaits a sync iterable's value;
                // a native async iterator's yielded value is passed
                // through without a second await (no extra microtask).
                let item_expr = if for_await {
                    Expr::Ternary(
                        Box::new(Expr::Ident(sync_name.clone())),
                        Box::new(Expr::Await(Box::new(item_expr.clone()))),
                        Box::new(item_expr),
                    )
                } else {
                    item_expr
                };
                let mut body: Vec<Stmt> = Vec::new();
                let item_name = match (ident_name, assign_target) {
                    (Some(name), _) => {
                        let bound = name.clone();
                        body.push(Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                is_var: head_is_var,
                                name,
                                ty: None,
                                init: item_expr,
                            },
                        });
                        bound
                    }
                    (None, Some(target)) => {
                        body.push(Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Assign {
                                target,
                                value: item_expr,
                            },
                        });
                        String::new()
                    }
                    (None, None) => {
                        let item_name = format!("__forof_item_{uid}");
                        body.push(Stmt {
                            id: ctx.id(),
                            kind: StmtKind::VarDecl {
                                is_var: false,
                                name: item_name.clone(),
                                ty: None,
                                init: item_expr,
                            },
                        });
                        item_name
                    }
                };
                if let Some(pattern) = pattern
                    && !matches!(pattern, BindingPattern::BindingIdentifier(_))
                {
                    body.extend(desugar_binding_pattern(
                        ctx,
                        pattern,
                        Expr::Ident(item_name),
                        head_is_var,
                    )?);
                }
                body.extend(stmt_as_block(ctx, &f.body));
                let next_call = Expr::Call(
                    Box::new(Expr::Member(
                        Box::new(Expr::Ident(iter_name.clone())),
                        "next".to_string(),
                    )),
                    vec![],
                );
                let step_next = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: step_name.clone(),
                        ty: None,
                        init: if for_await {
                            Expr::Await(Box::new(next_call))
                        } else {
                            next_call
                        },
                    },
                };
                let step_obj_check = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::Logical {
                            and: false,
                            left: Box::new(Expr::BinOp(
                                BinOpKind::Eq,
                                Box::new(Expr::Ident(step_name.clone())),
                                Box::new(Expr::Ident("null".to_string())),
                            )),
                            right: Box::new(Expr::Logical {
                                and: true,
                                left: Box::new(Expr::BinOp(
                                    BinOpKind::Ne,
                                    Box::new(Expr::Typeof(Box::new(Expr::Ident(
                                        step_name.clone(),
                                    )))),
                                    Box::new(Expr::Str("object".to_string())),
                                )),
                                right: Box::new(Expr::BinOp(
                                    BinOpKind::Ne,
                                    Box::new(Expr::Typeof(Box::new(Expr::Ident(
                                        step_name.clone(),
                                    )))),
                                    Box::new(Expr::Str("function".to_string())),
                                )),
                            }),
                        },
                        then: vec![Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Throw(Expr::New(
                                Box::new(Expr::Ident(ctx.resolve("TypeError"))),
                                vec![Expr::Str("iterator result is not an object".to_string())],
                            )),
                        }],
                        els: vec![],
                    },
                };
                let mut done_then = vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Block(vec![
                        Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Assign {
                                target: Expr::Ident(done_name.clone()),
                                value: Expr::Bool(true),
                            },
                        },
                        Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Break,
                        },
                    ]),
                }];
                if for_await {
                    // AsyncFromSyncIterator awaits the value even on a done
                    // result, costing the same microtask as a yielded step.
                    done_then.insert(
                        0,
                        Stmt {
                            id: ctx.id(),
                            kind: StmtKind::If {
                                cond: Expr::Ident(sync_name.clone()),
                                then: vec![Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::ExprStmt(Expr::Await(Box::new(Expr::Member(
                                        Box::new(Expr::Ident(step_name.clone())),
                                        "value".to_string(),
                                    )))),
                                }],
                                els: vec![],
                            },
                        },
                    );
                }
                let done_check = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::Member(
                            Box::new(Expr::Ident(step_name.clone())),
                            "done".to_string(),
                        ),
                        then: done_then,
                        els: vec![],
                    },
                };
                let mut loop_body = if for_await {
                    vec![step_next, step_obj_check, done_check]
                } else {
                    vec![step_next, done_check]
                };
                loop_body.extend(body);
                let loop_stmt = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::While {
                        cond: Expr::Bool(true),
                        body: loop_body,
                    },
                };
                let nonobj_check = |name: &str| Expr::Logical {
                    and: false,
                    left: Box::new(Expr::BinOp(
                        BinOpKind::Eq,
                        Box::new(Expr::Ident(name.to_string())),
                        Box::new(Expr::Ident("null".to_string())),
                    )),
                    right: Box::new(Expr::Logical {
                        and: true,
                        left: Box::new(Expr::BinOp(
                            BinOpKind::Ne,
                            Box::new(Expr::Typeof(Box::new(Expr::Ident(name.to_string())))),
                            Box::new(Expr::Str("object".to_string())),
                        )),
                        right: Box::new(Expr::BinOp(
                            BinOpKind::Ne,
                            Box::new(Expr::Typeof(Box::new(Expr::Ident(name.to_string())))),
                            Box::new(Expr::Str("function".to_string())),
                        )),
                    }),
                };
                let close_iter = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::If {
                        cond: Expr::UnaryNot(Box::new(Expr::Ident(done_name.clone()))),
                        then: vec![
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::VarDecl {
                                    is_var: false,
                                    name: ret_name.clone(),
                                    ty: None,
                                    init: Expr::Member(
                                        Box::new(Expr::Ident(iter_name.clone())),
                                        "return".to_string(),
                                    ),
                                },
                            },
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::If {
                                    cond: Expr::BinOp(
                                        BinOpKind::Eq,
                                        Box::new(Expr::Typeof(Box::new(Expr::Ident(
                                            ret_name.clone(),
                                        )))),
                                        Box::new(Expr::Str("function".to_string())),
                                    ),
                                    then: if for_await {
                                        vec![
                                            Stmt {
                                                id: ctx.id(),
                                                kind: StmtKind::VarDecl {
                                                    is_var: false,
                                                    name: res_name.clone(),
                                                    ty: None,
                                                    init: Expr::Await(Box::new(Expr::Call(
                                                        Box::new(Expr::Member(
                                                            Box::new(Expr::Ident(ret_name.clone())),
                                                            "call".to_string(),
                                                        )),
                                                        vec![Expr::Ident(iter_name.clone())],
                                                    ))),
                                                },
                                            },
                                            Stmt {
                                                id: ctx.id(),
                                                kind: StmtKind::If {
                                                    cond: nonobj_check(&res_name),
                                                    then: vec![Stmt {
                                                        id: ctx.id(),
                                                        kind: StmtKind::Throw(Expr::New(
                                                            Box::new(Expr::Ident(
                                                                ctx.resolve("TypeError"),
                                                            )),
                                                            vec![Expr::Str(
                                                                "iterator result is not an \
                                                                 object"
                                                                    .to_string(),
                                                            )],
                                                        )),
                                                    }],
                                                    els: vec![],
                                                },
                                            },
                                        ]
                                    } else {
                                        vec![Stmt {
                                            id: ctx.id(),
                                            kind: StmtKind::ExprStmt(Expr::Call(
                                                Box::new(Expr::Member(
                                                    Box::new(Expr::Ident(ret_name.clone())),
                                                    "call".to_string(),
                                                )),
                                                vec![Expr::Ident(iter_name.clone())],
                                            )),
                                        }]
                                    },
                                    els: vec![],
                                },
                            },
                        ],
                        els: vec![],
                    },
                };
                let mut async_iter_stmts: Vec<Stmt> = Vec::new();
                let iter_init = if for_await {
                    // GetMethod(@@asyncIterator), then @@iterator: a missing
                    // (null/undefined) async iterator falls back to the sync
                    // protocol, a non-callable one is a TypeError.
                    let sym = |n: &str| {
                        Expr::Member(Box::new(Expr::Ident(ctx.resolve("Symbol"))), n.to_string())
                    };
                    let type_err = ctx.resolve("TypeError");
                    let coll = Expr::Ident(coll_name.clone());
                    let get_async =
                        Expr::Index(Box::new(coll.clone()), Box::new(sym("asyncIterator")));
                    let get_sync = Expr::Index(Box::new(coll.clone()), Box::new(sym("iterator")));
                    let throw_type = |id: u32, msg: &str| Stmt {
                        id,
                        kind: StmtKind::Throw(Expr::New(
                            Box::new(Expr::Ident(type_err.clone())),
                            vec![Expr::Str(msg.to_string())],
                        )),
                    };
                    async_iter_stmts.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            is_var: false,
                            name: am_name.clone(),
                            ty: None,
                            init: get_async,
                        },
                    });
                    async_iter_stmts.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::Logical {
                                and: false,
                                left: Box::new(Expr::BinOp(
                                    BinOpKind::Eq,
                                    Box::new(Expr::Ident(am_name.clone())),
                                    Box::new(Expr::Ident("undefined".to_string())),
                                )),
                                right: Box::new(Expr::BinOp(
                                    BinOpKind::Eq,
                                    Box::new(Expr::Ident(am_name.clone())),
                                    Box::new(Expr::Ident("null".to_string())),
                                )),
                            },
                            then: vec![
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::VarDecl {
                                        is_var: false,
                                        name: sm_name.clone(),
                                        ty: None,
                                        init: get_sync,
                                    },
                                },
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::If {
                                        cond: Expr::BinOp(
                                            BinOpKind::Ne,
                                            Box::new(Expr::Typeof(Box::new(Expr::Ident(
                                                sm_name.clone(),
                                            )))),
                                            Box::new(Expr::Str("function".to_string())),
                                        ),
                                        then: vec![throw_type(ctx.id(), "value is not iterable")],
                                        els: vec![],
                                    },
                                },
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Assign {
                                        target: Expr::Ident(iter_name.clone()),
                                        value: Expr::Call(
                                            Box::new(Expr::Member(
                                                Box::new(Expr::Ident(sm_name.clone())),
                                                "call".to_string(),
                                            )),
                                            vec![coll.clone()],
                                        ),
                                    },
                                },
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Assign {
                                        target: Expr::Ident(sync_name.clone()),
                                        value: Expr::Bool(true),
                                    },
                                },
                            ],
                            els: vec![
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::If {
                                        cond: Expr::BinOp(
                                            BinOpKind::Ne,
                                            Box::new(Expr::Typeof(Box::new(Expr::Ident(
                                                am_name.clone(),
                                            )))),
                                            Box::new(Expr::Str("function".to_string())),
                                        ),
                                        then: vec![throw_type(
                                            ctx.id(),
                                            "Symbol.asyncIterator is not a function",
                                        )],
                                        els: vec![],
                                    },
                                },
                                Stmt {
                                    id: ctx.id(),
                                    kind: StmtKind::Assign {
                                        target: Expr::Ident(iter_name.clone()),
                                        value: Expr::Call(
                                            Box::new(Expr::Member(
                                                Box::new(Expr::Ident(am_name.clone())),
                                                "call".to_string(),
                                            )),
                                            vec![coll.clone()],
                                        ),
                                    },
                                },
                            ],
                        },
                    });
                    Expr::Ident("undefined".to_string())
                } else {
                    Expr::Call(
                        Box::new(Expr::Index(
                            Box::new(coll_expr.clone()),
                            Box::new(Expr::Member(
                                Box::new(Expr::Ident(ctx.resolve("Symbol"))),
                                "iterator".to_string(),
                            )),
                        )),
                        vec![],
                    )
                };
                let coll_decl = if for_await {
                    Some(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            is_var: false,
                            name: coll_name,
                            ty: None,
                            init: coll_expr.clone(),
                        },
                    })
                } else {
                    None
                };
                let mut block: Vec<Stmt> = Vec::new();
                block.extend(coll_decl);
                block.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: iter_name.clone(),
                        ty: None,
                        init: iter_init,
                    },
                });
                if for_await {
                    block.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            is_var: false,
                            name: sync_name.clone(),
                            ty: None,
                            init: Expr::Bool(false),
                        },
                    });
                    block.extend(async_iter_stmts);
                }
                block.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: done_name.clone(),
                        ty: None,
                        init: Expr::Bool(false),
                    },
                });
                block.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::TryFinally {
                        body: vec![loop_stmt],
                        finalizer: vec![close_iter],
                    },
                });
                Some(StmtKind::Block(block))
            })();
            ctx.pop_scope();
            r?
        }
        Statement::ForInStatement(f) => {
            ctx.push_scope();
            let r: Option<StmtKind> = (|| {
                let mut pattern: Option<&BindingPattern<'_>> = None;
                let name = match &f.left {
                    ForStatementLeft::VariableDeclaration(v) => {
                        let d = v.declarations.first()?;
                        match &d.id {
                            BindingPattern::BindingIdentifier(mi) => ctx.declare(&mi.name),
                            pat => {
                                // Bind the key to a temp, then destructure
                                // it at the top of the body.
                                let uid = ctx.id();
                                let tmp = ctx.declare(&format!("__forin_key_{uid}"));
                                pattern = Some(pat);
                                tmp
                            }
                        }
                    }
                    ForStatementLeft::AssignmentTargetIdentifier(id) => ctx.resolve(&id.name),
                    _ => {
                        ctx.err("unsupported for-in left");
                        return None;
                    }
                };
                let coll_e = convert_expr(ctx, &f.right)?;
                let head_is_var = match &f.left {
                    ForStatementLeft::VariableDeclaration(v) => {
                        v.kind == VariableDeclarationKind::Var
                    }
                    // Existing binding assigned each iteration:
                    // no per-iteration binding.
                    _ => true,
                };
                let mut body_s: Vec<Stmt> = Vec::new();
                if let Some(pat) = pattern {
                    body_s.extend(desugar_binding_pattern(
                        ctx,
                        pat,
                        Expr::Ident(name.clone()),
                        head_is_var,
                    )?);
                }
                body_s.extend(stmt_as_block(ctx, &f.body));
                Some(StmtKind::ForIn {
                    name,
                    is_var: head_is_var,
                    coll: Box::new(coll_e),
                    body: body_s,
                })
            })();
            ctx.pop_scope();
            r?
        }
        Statement::ThrowStatement(th) => StmtKind::Throw(convert_expr(ctx, &th.argument)?),
        Statement::TryStatement(tr) => {
            let try_block = convert_block(ctx, &tr.block);
            // `var` is function-scoped: names declared in the try body stay
            // visible to catch/finally and after the statement. The sealed
            // env is flat, so expose them before converting the handlers.
            for n in var_decl_names(&try_block) {
                ctx.ensure_visible(&n);
            }
            let catch_stmt = match &tr.handler {
                Some(h) => {
                    ctx.push_scope();
                    let param = match h.param.as_ref().map(|cp| &cp.pattern) {
                        Some(BindingPattern::BindingIdentifier(id)) => Some(ctx.declare(&id.name)),
                        Some(_) => {
                            ctx.err("unsupported catch binding pattern");
                            ctx.pop_scope();
                            return None;
                        }
                        None => None,
                    };
                    let catch_body = convert_block(ctx, &h.body);
                    let catch_vars = var_decl_names(&catch_body);
                    ctx.pop_scope();
                    for n in catch_vars {
                        ctx.ensure_visible(&n);
                    }
                    Some(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::TryCatch {
                            body: try_block.clone(),
                            param,
                            catch_body,
                        },
                    })
                }
                None => None,
            };
            match tr.finalizer.as_ref() {
                Some(fb) => {
                    let body = match catch_stmt {
                        Some(st) => vec![st],
                        None => try_block,
                    };
                    let finalizer = convert_block(ctx, fb);
                    for n in var_decl_names(&finalizer) {
                        ctx.ensure_visible(&n);
                    }
                    StmtKind::TryFinally { body, finalizer }
                }
                None => match catch_stmt {
                    Some(st) => st.kind,
                    None => {
                        ctx.err("try without catch or finally");
                        return None;
                    }
                },
            }
        }
        Statement::EmptyStatement(_) => StmtKind::Block(vec![]),
        Statement::DebuggerStatement(_) => StmtKind::Block(vec![]),
        Statement::DoWhileStatement(dw) => {
            // Desugar to a guarded first iteration:
            //   let $first = true;
            //   while ($first || cond) { $first = false; body }
            // `continue` jumps to the while condition test, which after
            // the first iteration re-tests `cond` exactly like do-while;
            // `break` exits the loop. The body is converted once so
            // breaks/continues bind to this loop.
            let body = stmt_as_block(ctx, &dw.body);
            let cond = convert_expr(ctx, &dw.test)?;
            let first_name = format!("__dowhile_first_{}", ctx.id());
            let mut loop_body = vec![Stmt {
                id: ctx.id(),
                kind: StmtKind::Assign {
                    target: Expr::Ident(first_name.clone()),
                    value: Expr::Bool(false),
                },
            }];
            loop_body.extend(body);
            StmtKind::Block(vec![
                Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: first_name.clone(),
                        ty: None,
                        init: Expr::Bool(true),
                    },
                },
                Stmt {
                    id: ctx.id(),
                    kind: StmtKind::While {
                        cond: Expr::Logical {
                            and: false,
                            left: Box::new(Expr::Ident(first_name)),
                            right: Box::new(cond),
                        },
                        body: loop_body,
                    },
                },
            ])
        }
        Statement::SwitchStatement(sw) => {
            // Desugar to a temp discriminant + if/else === chain
            // with fallthrough suffixes (Batch FT): suffix[i] is
            // case i's body (truncated at top-level break/return/
            // throw) ++ suffix[i+1] when it falls through. Chain
            // order: tests in source order, default last as else.
            let disc_name = format!("__switch_disc_{}", ctx.id());
            // Batch HV: flag for breaks nested in if/block/try
            // inside case bodies (direct top-level breaks still
            // truncate via switch_suffix).
            let brk_name = format!("__switch_brk_{}", ctx.id());
            let disc_expr = convert_expr(ctx, &sw.discriminant)?;
            // Convert bodies + tests in source order.
            let mut bodies: Vec<Vec<Stmt>> = Vec::new();
            let mut tests: Vec<Option<Expr>> = Vec::new();
            for case in sw.cases.iter() {
                let body: Vec<Stmt> = case
                    .consequent
                    .iter()
                    .filter_map(|s| convert_stmt(ctx, s))
                    .collect();
                bodies.push(body);
                tests.push(match &case.test {
                    Some(te) => Some(convert_expr(ctx, te)?),
                    None => None,
                });
            }
            if tests.iter().filter(|t| t.is_none()).count() > 1 {
                ctx.err("switch with multiple defaults unsupported");
                return None;
            }
            // Compute suffixes in reverse.
            let n = bodies.len();
            let mut suffixes: Vec<Vec<Stmt>> = vec![Vec::new(); n];
            let mut next_suffix: Vec<Stmt> = Vec::new();
            for i in (0..n).rev() {
                let (trunc, falls) = switch_suffix(&bodies[i]);
                let mut suf = xform_flag_list(ctx, trunc, &brk_name, None);
                if falls && !next_suffix.is_empty() {
                    suf.push(Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond: Expr::UnaryNot(Box::new(Expr::Ident(brk_name.clone()))),
                            then: next_suffix.clone(),
                            els: Vec::new(),
                        },
                    });
                }
                next_suffix = suf.clone();
                suffixes[i] = suf;
            }
            // Chain: default suffix as final else, then tests reversed.
            let mut els: Vec<Stmt> = Vec::new();
            for i in 0..n {
                if tests[i].is_none() {
                    els = suffixes[i].clone();
                }
            }
            for i in (0..n).rev() {
                if let Some(test_expr) = &tests[i] {
                    let cond = Expr::BinOp(
                        BinOpKind::Eq,
                        Box::new(Expr::Ident(disc_name.clone())),
                        Box::new(test_expr.clone()),
                    );
                    els = vec![Stmt {
                        id: ctx.id(),
                        kind: StmtKind::If {
                            cond,
                            then: suffixes[i].clone(),
                            els,
                        },
                    }];
                }
            }
            StmtKind::Block(vec![
                Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: disc_name,
                        ty: None,
                        init: disc_expr,
                    },
                },
                flag_init_stmt(ctx, &brk_name),
                Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Block(els),
                },
            ])
        }
        Statement::FunctionDeclaration(f) => {
            // Nested function declaration -> StmtKind::FnDecl
            // (hoisted to block entry by D0 lowering).
            let name = match &f.id {
                Some(id) => id.name.to_string(),
                None => {
                    ctx.err("anonymous nested function declaration unsupported");
                    return None;
                }
            };
            if f.generator && f.r#async && ctx.async_lowering != AsyncLowering::KeepAwait {
                ctx.err("async generator function declarations unsupported in subset");
                return None;
            }
            let name = ctx.declare(&name);
            let outer_strict = ctx.strict;
            let strict = outer_strict
                || f.body
                    .as_ref()
                    .map(|b| has_use_strict(&b.directives))
                    .unwrap_or(false);
            ctx.strict = strict;
            ctx.push_scope();
            ctx.record_fn_loc(&name, f.span);
            ctx.push_fn_ctx(&name);
            let (mut params, mut rest, mut defaults, prologue) = fn_param_names(ctx, &f.params)?;
            let this_name = if ctx.for_of == ForOfLowering::NativeProtocol {
                let raw = format!("__this_{}", ctx.id());
                let name = ctx.declare(&raw);
                params.insert(0, name.clone());
                defaults.insert(0, None);
                if let Some(r) = rest.as_mut() {
                    *r += 1;
                }
                Some(name)
            } else {
                None
            };
            let mut body = prologue;
            body.extend(match &f.body {
                Some(b) => b
                    .statements
                    .iter()
                    .filter_map(|s| convert_stmt(ctx, s))
                    .collect(),
                None => Vec::new(),
            });
            ctx.pop_fn_ctx();
            let is_async = f.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
            if f.r#async && !is_async {
                body = async_desugar(ctx, &name, body)?;
            }
            if let Some(this_name) = &this_name {
                for s in body.iter_mut() {
                    rewrite_this_stmt(s, this_name);
                }
                for d in defaults.iter_mut().flatten() {
                    rewrite_this_expr(d, this_name);
                }
            }
            ctx.pop_scope();
            ctx.strict = outer_strict;
            let source = ctx.span_text(f.span);
            StmtKind::FnDecl {
                name,
                params,
                body,
                rest,
                defaults,
                strict,
                generator: f.generator,
                is_async,
                source,
            }
        }
        Statement::LabeledStatement(l) => {
            let label = l.label.name.to_string();
            let body = convert_stmt(ctx, &l.body)?;
            // A `for-of` desugars to a block holding try/finally around a
            // while loop; the label must stay on that loop (a labeled
            // block would make `continue outer` illegal). Other statement
            // forms keep the plain labeled wrapper.
            if matches!(
                l.body,
                Statement::ForOfStatement(_) | Statement::DoWhileStatement(_)
            ) {
                let body = label_inner_loop(ctx, body, &label);
                StmtKind::Block(vec![body])
            } else {
                StmtKind::Labeled {
                    label,
                    body: Box::new(body),
                }
            }
        }
        Statement::ClassDeclaration(c) => {
            // Class desugar runs in the enclosing scope (the lowered
            // `let` binding is block-scoped like the class binding).
            return convert_class_decl(ctx, c);
        }
        Statement::BreakStatement(b) => match &b.label {
            Some(l) => StmtKind::LabeledBreak(l.name.to_string()),
            None => StmtKind::Break,
        },
        Statement::ContinueStatement(c) => match &c.label {
            Some(l) => StmtKind::LabeledContinue(l.name.to_string()),
            None => StmtKind::Continue,
        },
        other => {
            ctx.err(format!("unsupported statement at span {:?}", other.span()));
            return None;
        }
    };
    Some(Stmt { id, kind })
}

/// Convert a non-declaration `for-of` head (`for (key of iter)`) into
/// its assignment target expression. Returns `Ok(None)` when the head is
/// a variable declaration and an explicit Err for unsupported shapes.
fn for_of_assignment_target(ctx: &mut Ctx, left: &ForStatementLeft<'_>) -> Option<Option<Expr>> {
    match left {
        ForStatementLeft::VariableDeclaration(_) => Some(None),
        ForStatementLeft::AssignmentTargetIdentifier(id) => {
            Some(Some(Expr::Ident(ctx.resolve(&id.name))))
        }
        ForStatementLeft::StaticMemberExpression(m) => Some(Some(Expr::Member(
            Box::new(convert_expr(ctx, &m.object)?),
            m.property.name.to_string(),
        ))),
        ForStatementLeft::ComputedMemberExpression(m) => Some(Some(Expr::Index(
            Box::new(convert_expr(ctx, &m.object)?),
            Box::new(convert_expr(ctx, &m.expression)?),
        ))),
        _ => {
            ctx.err("unsupported for-of left (only a binding declaration or assignment target)");
            None
        }
    }
}

/// Legacy `for-of` desugar to an index loop (PAH51: kept for the
/// D1/LIR subset, which cannot lower the iterator protocol yet).
fn convert_for_of_index(ctx: &mut Ctx, f: &ForOfStatement<'_>) -> Option<StmtKind> {
    // Desugar to an index loop over a temp collection local:
    // for (const v of coll) body
    //   => for (let $coll = coll, $idx = 0; $idx < $coll.length; $idx++)
    //        { const v = $coll[$idx]; body }
    // A binding pattern binds the item to a temp first, then
    // reuses the declaration destructuring desugar:
    //   for (const [k, v] of pairs)
    //     => ... { const $item = $coll[$idx];
    //              const $tmp = $item; const k = $tmp[0]; ... }
    let coll_expr = convert_expr(ctx, &f.right)?;
    ctx.push_scope();
    let r: Option<StmtKind> = (|| {
        let assign_target = for_of_assignment_target(ctx, &f.left)?;
        let pattern: Option<&BindingPattern<'_>> = match &f.left {
            ForStatementLeft::VariableDeclaration(v) => Some(&v.declarations.first()?.id),
            _ => None,
        };
        // `var` head: one function-scoped binding (shared capture);
        // `let`/`const`: per-iteration binding.
        let head_is_var = matches!(
            &f.left,
            ForStatementLeft::VariableDeclaration(v)
                if v.kind == VariableDeclarationKind::Var
        );
        let ident_name = match pattern {
            Some(BindingPattern::BindingIdentifier(mi)) => Some(ctx.declare(&mi.name)),
            _ => None,
        };
        let uid = ctx.id();
        let idx_name = format!("__forof_idx_{uid}");
        let coll_name = format!("__forof_coll_{uid}");
        let item_expr = Expr::Index(
            Box::new(Expr::Ident(coll_name.clone())),
            Box::new(Expr::Ident(idx_name.clone())),
        );
        let mut body: Vec<Stmt> = Vec::new();
        let item_name = match (ident_name, assign_target) {
            (Some(name), _) => {
                let bound = name.clone();
                body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: head_is_var,
                        name,
                        ty: None,
                        init: item_expr,
                    },
                });
                bound
            }
            (None, Some(target)) => {
                body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Assign {
                        target,
                        value: item_expr,
                    },
                });
                String::new()
            }
            (None, None) => {
                let item_name = format!("__forof_item_{uid}");
                body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: item_name.clone(),
                        ty: None,
                        init: item_expr,
                    },
                });
                item_name
            }
        };
        // D9: `.length` counts UTF-16 code units while string indexing
        // is scalar (char) based, so an astral string iterates past its
        // last char. Out-of-range indexing yields "" on T0/RefVm/Clif
        // and "undefined" on D1; skip those iterations. The typeof
        // test leaves arrays (which may legitimately hold either
        // string) untouched.
        body.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: Expr::Logical {
                    and: true,
                    left: Box::new(Expr::BinOp(
                        BinOpKind::Eq,
                        Box::new(Expr::Typeof(Box::new(Expr::Ident(coll_name.clone())))),
                        Box::new(Expr::Str("string".to_string())),
                    )),
                    right: Box::new(Expr::Logical {
                        and: false,
                        left: Box::new(Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(Expr::BinOp(
                                BinOpKind::Add,
                                Box::new(Expr::Ident(item_name.clone())),
                                Box::new(Expr::Str(String::new())),
                            )),
                            Box::new(Expr::Str(String::new())),
                        )),
                        right: Box::new(Expr::BinOp(
                            BinOpKind::Eq,
                            Box::new(Expr::BinOp(
                                BinOpKind::Add,
                                Box::new(Expr::Ident(item_name.clone())),
                                Box::new(Expr::Str(String::new())),
                            )),
                            Box::new(Expr::Str("undefined".to_string())),
                        )),
                    }),
                },
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Continue,
                }],
                els: vec![],
            },
        });
        // D9: for-of over a string iterates code points: a trailing low
        // surrogate unit is skipped when the previous unit was its high
        // half. Standalone low surrogates still iterate. The code-unit
        // checks coerce the item through string concatenation so tiers
        // with non-string element types lower the branch.
        let char_code_at = |x: Expr| -> Expr {
            Expr::Call(
                Box::new(Expr::Member(Box::new(x), "charCodeAt".to_string())),
                vec![Expr::Num(0.0)],
            )
        };
        let item_code = char_code_at(Expr::BinOp(
            BinOpKind::Add,
            Box::new(Expr::Str(String::new())),
            Box::new(Expr::Ident(item_name.clone())),
        ));
        let prev_code = char_code_at(Expr::BinOp(
            BinOpKind::Add,
            Box::new(Expr::Str(String::new())),
            Box::new(Expr::Index(
                Box::new(Expr::Ident(coll_name.clone())),
                Box::new(Expr::BinOp(
                    BinOpKind::Sub,
                    Box::new(Expr::Ident(idx_name.clone())),
                    Box::new(Expr::Num(1.0)),
                )),
            )),
        ));
        let low_half = Expr::Logical {
            and: true,
            left: Box::new(Expr::BinOp(
                BinOpKind::Ge,
                Box::new(item_code.clone()),
                Box::new(Expr::Num(0xDC00 as f64)),
            )),
            right: Box::new(Expr::BinOp(
                BinOpKind::Le,
                Box::new(item_code),
                Box::new(Expr::Num(0xDFFF as f64)),
            )),
        };
        let high_half = Expr::Logical {
            and: true,
            left: Box::new(Expr::BinOp(
                BinOpKind::Ge,
                Box::new(prev_code.clone()),
                Box::new(Expr::Num(0xD800 as f64)),
            )),
            right: Box::new(Expr::BinOp(
                BinOpKind::Le,
                Box::new(prev_code),
                Box::new(Expr::Num(0xDBFF as f64)),
            )),
        };
        let pair_skip = Expr::Logical {
            and: true,
            left: Box::new(Expr::Logical {
                and: true,
                left: Box::new(Expr::BinOp(
                    BinOpKind::Eq,
                    Box::new(Expr::Typeof(Box::new(Expr::Ident(coll_name.clone())))),
                    Box::new(Expr::Str("string".to_string())),
                )),
                right: Box::new(Expr::Logical {
                    and: true,
                    left: Box::new(Expr::BinOp(
                        BinOpKind::Gt,
                        Box::new(Expr::Ident(idx_name.clone())),
                        Box::new(Expr::Num(0.0)),
                    )),
                    right: Box::new(low_half),
                }),
            }),
            right: Box::new(high_half),
        };
        body.push(Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: pair_skip,
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Continue,
                }],
                els: vec![],
            },
        });
        if let Some(pattern) = pattern
            && !matches!(pattern, BindingPattern::BindingIdentifier(_))
        {
            body.extend(desugar_binding_pattern(
                ctx,
                pattern,
                Expr::Ident(item_name),
                head_is_var,
            )?);
        }
        body.extend(stmt_as_block(ctx, &f.body));
        Some(StmtKind::For {
            init: Box::new(Stmt {
                id: ctx.id(),
                kind: StmtKind::Block(vec![
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            is_var: false,
                            name: coll_name.clone(),
                            ty: None,
                            init: coll_expr,
                        },
                    },
                    Stmt {
                        id: ctx.id(),
                        kind: StmtKind::VarDecl {
                            is_var: false,
                            name: idx_name.clone(),
                            ty: None,
                            init: Expr::Num(0.0),
                        },
                    },
                ]),
            }),
            cond: Expr::BinOp(
                BinOpKind::Lt,
                Box::new(Expr::Ident(idx_name.clone())),
                Box::new(Expr::Member(
                    Box::new(Expr::Ident(coll_name.clone())),
                    "length".to_string(),
                )),
            ),
            update: Box::new(Stmt {
                id: ctx.id(),
                kind: StmtKind::ExprStmt(Expr::IncDec {
                    name: idx_name,
                    delta: 1.0,
                    prefix: false,
                }),
            }),
            body,
        })
    })();
    ctx.pop_scope();
    r
}

/// T0-native `for-of` desugar (PAH52/PAH53). The sealed TIR tier has no
/// general Symbol/method-call surface, so the iterator is driven by
/// dedicated ops the T0 interpreter implements (`__t0_iter_init`/`step`/
/// `value`/`close`). For built-in iterables (array/string) this is the
/// protocol with the same observable order: `step` advances and reports
/// `done`, `value` reads the current item, and `close` runs after the
/// loop (break and fallthrough both reach it). PAH53 also admits user
/// iterator objects: `@@iterator` is the internal `__sym_iterator`
/// field, `next`/`return` are function-valued fields, and `close` calls
/// `return` only on abrupt exit. The close rides in a `finally`, so
/// `return` and `throw` out of the body close the iterator too
/// (IteratorClose on every abrupt completion).
fn convert_for_of_native(ctx: &mut Ctx, f: &ForOfStatement<'_>) -> Option<StmtKind> {
    let coll_expr = convert_expr(ctx, &f.right)?;
    ctx.push_scope();
    let r: Option<StmtKind> = (|| {
        let assign_target = for_of_assignment_target(ctx, &f.left)?;
        let pattern: Option<&BindingPattern<'_>> = match &f.left {
            ForStatementLeft::VariableDeclaration(v) => Some(&v.declarations.first()?.id),
            _ => None,
        };
        let head_is_var = matches!(
            &f.left,
            ForStatementLeft::VariableDeclaration(v)
                if v.kind == VariableDeclarationKind::Var
        );
        let ident_name = match pattern {
            Some(BindingPattern::BindingIdentifier(mi)) => Some(ctx.declare(&mi.name)),
            _ => None,
        };
        let uid = ctx.id();
        let iter_name = format!("__forof_iter_{uid}");
        let call =
            |name: &str, args: Vec<Expr>| Expr::Call(Box::new(Expr::Ident(name.to_string())), args);
        let item_expr = call("__t0_iter_value", vec![Expr::Ident(iter_name.clone())]);
        let mut body: Vec<Stmt> = Vec::new();
        let item_name = match (ident_name, assign_target) {
            (Some(name), _) => {
                let bound = name.clone();
                body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: head_is_var,
                        name,
                        ty: None,
                        init: item_expr,
                    },
                });
                bound
            }
            (None, Some(target)) => {
                body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Assign {
                        target,
                        value: item_expr,
                    },
                });
                String::new()
            }
            (None, None) => {
                let item_name = format!("__forof_item_{uid}");
                body.push(Stmt {
                    id: ctx.id(),
                    kind: StmtKind::VarDecl {
                        is_var: false,
                        name: item_name.clone(),
                        ty: None,
                        init: item_expr,
                    },
                });
                item_name
            }
        };
        if let Some(pattern) = pattern
            && !matches!(pattern, BindingPattern::BindingIdentifier(_))
        {
            body.extend(desugar_binding_pattern(
                ctx,
                pattern,
                Expr::Ident(item_name),
                head_is_var,
            )?);
        }
        // PAH54: a `return` out of the body would skip the post-loop close
        // (the sealed tier has no try/finally). Rewrite each return to close
        // first; IterClose is idempotent (done is latched), so ordering with
        // nested loops stays inner-close then outer-close.
        let mut user_body = stmt_as_block(ctx, &f.body);
        close_on_return(ctx, &mut user_body, &iter_name);
        body.extend(user_body);
        let mut loop_body = vec![Stmt {
            id: ctx.id(),
            kind: StmtKind::If {
                cond: call("__t0_iter_step", vec![Expr::Ident(iter_name.clone())]),
                then: vec![Stmt {
                    id: ctx.id(),
                    kind: StmtKind::Break,
                }],
                els: vec![],
            },
        }];
        loop_body.extend(body);
        Some(StmtKind::Block(vec![
            Stmt {
                id: ctx.id(),
                kind: StmtKind::VarDecl {
                    is_var: false,
                    name: iter_name.clone(),
                    ty: None,
                    init: call("__t0_iter_init", vec![coll_expr]),
                },
            },
            // The close is a finalizer, so it runs on normal exit, break,
            // return and throw alike (IteratorClose on abrupt exit).
            Stmt {
                id: ctx.id(),
                kind: StmtKind::TryFinally {
                    body: vec![Stmt {
                        id: ctx.id(),
                        kind: StmtKind::While {
                            cond: Expr::Bool(true),
                            body: loop_body,
                        },
                    }],
                    finalizer: vec![Stmt {
                        id: ctx.id(),
                        kind: StmtKind::ExprStmt(call(
                            "__t0_iter_close",
                            vec![Expr::Ident(iter_name)],
                        )),
                    }],
                },
            },
        ]))
    })();
    ctx.pop_scope();
    r
}

/// PAH54: prepend `__t0_iter_close(iter)` to every `return` in a for-of body
/// (recursively, but not into nested function bodies, whose returns belong to
/// that function). The loop close is now a finally as well; pre-closing keeps
/// IteratorClose observable before the return value is evaluated, and
/// IterClose is idempotent (done is latched) so the finalizer does not repeat
/// the `return()` call.
fn close_on_return(ctx: &mut Ctx, stmts: &mut [Stmt], iter: &str) {
    for s in stmts.iter_mut() {
        match &mut s.kind {
            StmtKind::Return(_) => {
                let inner = std::mem::replace(&mut s.kind, StmtKind::Block(Vec::new()));
                let close = Stmt {
                    id: ctx.id(),
                    kind: StmtKind::ExprStmt(Expr::Call(
                        Box::new(Expr::Ident("__t0_iter_close".to_string())),
                        vec![Expr::Ident(iter.to_string())],
                    )),
                };
                s.kind = StmtKind::Block(vec![
                    close,
                    Stmt {
                        id: ctx.id(),
                        kind: inner,
                    },
                ]);
            }
            StmtKind::If { then, els, .. } => {
                close_on_return(ctx, then, iter);
                close_on_return(ctx, els, iter);
            }
            StmtKind::While { body, .. } => close_on_return(ctx, body, iter),
            StmtKind::For { body, .. } => close_on_return(ctx, body, iter),
            StmtKind::ForIn { body, .. } => close_on_return(ctx, body, iter),
            StmtKind::Block(ss) => close_on_return(ctx, ss, iter),
            StmtKind::Labeled { body, .. } => {
                close_on_return(ctx, std::slice::from_mut(body.as_mut()), iter)
            }
            StmtKind::TryCatch {
                body, catch_body, ..
            } => {
                close_on_return(ctx, body, iter);
                close_on_return(ctx, catch_body, iter);
            }
            StmtKind::TryFinally { body, finalizer } => {
                close_on_return(ctx, body, iter);
                close_on_return(ctx, finalizer, iter);
            }
            _ => {}
        }
    }
}

fn binop_kind(op: BinaryOperator) -> Option<BinOpKind> {
    Some(match op {
        BinaryOperator::Addition => BinOpKind::Add,
        BinaryOperator::Subtraction => BinOpKind::Sub,
        BinaryOperator::Multiplication => BinOpKind::Mul,
        BinaryOperator::Division => BinOpKind::Div,
        BinaryOperator::Remainder => BinOpKind::Rem,
        BinaryOperator::BitwiseOR => BinOpKind::BitOr,
        BinaryOperator::BitwiseAnd => BinOpKind::BitAnd,
        BinaryOperator::BitwiseXOR => BinOpKind::BitXor,
        BinaryOperator::ShiftLeft => BinOpKind::Shl,
        BinaryOperator::ShiftRight => BinOpKind::Shr,
        BinaryOperator::ShiftRightZeroFill => BinOpKind::UShr,
        BinaryOperator::StrictEquality => BinOpKind::Eq,
        BinaryOperator::StrictInequality => BinOpKind::Ne,
        BinaryOperator::LessThan => BinOpKind::Lt,
        BinaryOperator::LessEqualThan => BinOpKind::Le,
        BinaryOperator::GreaterThan => BinOpKind::Gt,
        BinaryOperator::GreaterEqualThan => BinOpKind::Ge,
        BinaryOperator::Exponential => BinOpKind::Pow,
        BinaryOperator::Instanceof => BinOpKind::Instanceof,
        BinaryOperator::In => BinOpKind::In,
        BinaryOperator::Equality => BinOpKind::LooseEq,
        BinaryOperator::Inequality => BinOpKind::LooseNe,
    })
}

fn template_quasis(ctx: &mut Ctx, t: &TemplateLiteral<'_>) -> Option<Vec<String>> {
    let mut quasi = |el: &TemplateElement<'_>| -> Option<String> {
        match &el.value.cooked {
            Some(c) => Some(encode_js_literal!(c.chars())),
            None => {
                ctx.err("template literal with invalid escape unsupported");
                None
            }
        }
    };
    let mut out = Vec::new();
    for el in t.quasis.iter() {
        out.push(quasi(el)?);
    }
    Some(out)
}

fn convert_template(ctx: &mut Ctx, t: &TemplateLiteral<'_>) -> Option<Expr> {
    // Desugar to a Str-concat chain: `a${x}b${y}c` =>
    // "a" + x + "b" + y + "c" (D0 coerces via ToString
    // semantics in Add; D1 via NUM_TO_STR mixed concat;
    // sealed tier Errs on Str+non-Str, as before).
    let quasis = template_quasis(ctx, t)?;
    let mut acc = Expr::Str(quasis.first().cloned().unwrap_or_default());
    for (i, sub) in t.expressions.iter().enumerate() {
        let v = convert_expr(ctx, sub)?;
        // Batch PAH: substitutions coerce with the STRING hint
        // (JS template semantics), unlike the surrounding Add chain.
        let v = Expr::TemplateString(Box::new(v));
        acc = Expr::BinOp(BinOpKind::Add, Box::new(acc), Box::new(v));
        let tail = quasis.get(i + 1).cloned().unwrap_or_default();
        if !tail.is_empty() {
            acc = Expr::BinOp(BinOpKind::Add, Box::new(acc), Box::new(Expr::Str(tail)));
        }
    }
    Some(acc)
}

/// Object-literal key as a value expression (Batch PAH53): static keys
/// become their JS property-key string (numeric keys stay numeric and
/// coerce at the index write), computed keys convert their expression.
/// Whether source text contains `super` as a standalone identifier.
fn contains_super_word(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        if &bytes[i..i + 5] == b"super" {
            let before_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b'$');
            let after_ok = i + 5 == bytes.len()
                || !(bytes[i + 5].is_ascii_alphanumeric()
                    || bytes[i + 5] == b'_'
                    || bytes[i + 5] == b'$');
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Static key name when the object-literal field path can represent it
/// (identifier/string keys; numeric and computed keys desugar already).
fn static_prop_key_name(key: &PropertyKey<'_>) -> Option<String> {
    match key {
        PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
        PropertyKey::StaticStringLiteral(s) => Some(encode_js_literal!(s.value.chars())),
        _ => match key.as_expression() {
            Some(Expression::StringLiteral(s)) => Some(encode_js_literal!(s.value.chars())),
            Some(Expression::NumericLiteral(n)) => Some(format!("{}", n.value)),
            _ => None,
        },
    }
}

fn object_key_expr(ctx: &mut Ctx, key: &PropertyKey<'_>) -> Option<Expr> {
    if let Some(k) = t0_symbol_iterator_key(ctx, key) {
        return Some(Expr::Str(k));
    }
    match key {
        PropertyKey::StaticIdentifier(id) => Some(Expr::Str(id.name.to_string())),
        PropertyKey::StaticStringLiteral(s) => Some(Expr::Str(encode_js_literal!(s.value.chars()))),
        PropertyKey::StaticNumericLiteral(n) => Some(Expr::Num(n.value)),
        _ => match key.as_expression() {
            Some(e) => convert_expr(ctx, e),
            None => {
                ctx.err("unsupported object literal key");
                None
            }
        },
    }
}

/// Convert an object-literal method/get/set function to a function
/// expression (Batch HT/PAH53). Non-arrow so `this` binds at call sites.
fn convert_method_fn(ctx: &mut Ctx, f: &Function<'_>, span: oxc_span::Span) -> Option<Expr> {
    if f.generator && f.r#async && ctx.async_lowering != AsyncLowering::KeepAwait {
        ctx.err("async generator method in object literal unsupported");
        return None;
    }
    let outer_strict = ctx.strict;
    let strict = outer_strict
        || f.body
            .as_ref()
            .map(|b| has_use_strict(&b.directives))
            .unwrap_or(false);
    ctx.strict = strict;
    ctx.push_scope();
    let (params, rest, defaults, prologue) = fn_param_names(ctx, &f.params)?;
    let mut body = prologue;
    body.extend(match &f.body {
        Some(b) => {
            predeclare_fn_decls(ctx, &b.statements);
            // A function body is a block scope: predeclare `let`/`const`
            // names too, so `typeof x` before `let x` keeps TDZ instead
            // of folding to "undefined" as an undeclared global.
            predeclare_var_decls(ctx, &b.statements);
            b.statements
                .iter()
                .filter_map(|s| convert_stmt(ctx, s))
                .collect()
        }
        None => Vec::new(),
    });
    let is_async = f.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
    if f.r#async && !is_async {
        body = async_desugar(ctx, "<method>", body)?;
    }
    ctx.pop_scope();
    ctx.strict = outer_strict;
    let fe = Expr::FnExpr {
        params,
        body,
        rest,
        defaults,
        arrow: false,
        name: None,
        strict,
        source: ctx.span_text(span),
    };
    Some(if f.generator && is_async {
        Expr::AsyncFnExpr(Box::new(Expr::GeneratorFnExpr(Box::new(fe))))
    } else if f.generator {
        Expr::GeneratorFnExpr(Box::new(fe))
    } else if is_async {
        Expr::AsyncFnExpr(Box::new(fe))
    } else {
        fe
    })
}

/// PAH54: hoist an object-literal method (or non-arrow function-expression
/// value) into a top-level T0 function and return a reference to it. The
/// sealed TIR tier has no function-value expression, but it does represent
/// a top-level function used as a value (`FnRef`), so this keeps the method
/// callable through an object field.
///
/// Every ordinary method (and function-expression value) carries `this` as
/// a leading `__this` parameter: syntax rewrites `this` in the body to that
/// parameter and `this_ty` gives it the literal's static shape, while a
/// member call (`o.m()`) passes the receiver and a detached call passes
/// undefined. The same parameter is how T0 drives the iterator protocol.
fn hoist_object_method(
    ctx: &mut Ctx,
    _key: &str,
    f: &Function<'_>,
    span: oxc_span::Span,
    this_ty: Option<TyExpr>,
) -> Option<Expr> {
    if f.generator {
        ctx.err("generator method in object literal unsupported");
        return None;
    }
    let outer_strict = ctx.strict;
    let strict = outer_strict
        || f.body
            .as_ref()
            .map(|b| has_use_strict(&b.directives))
            .unwrap_or(false);
    ctx.strict = strict;
    ctx.push_scope();
    let (mut params, mut rest, mut defaults, prologue) = convert_formal_params(ctx, &f.params)?;
    let bind_this = this_ty.is_some();
    let this_name = if bind_this {
        let raw = format!("__this_{}", ctx.id());
        let name = ctx.declare(&raw);
        params.insert(0, (name.clone(), this_ty));
        defaults.insert(0, None);
        if let Some(r) = rest.as_mut() {
            *r += 1;
        }
        Some(name)
    } else {
        None
    };
    let mut body = prologue;
    body.extend(match &f.body {
        Some(b) => {
            predeclare_fn_decls(ctx, &b.statements);
            // A function body is a block scope: predeclare `let`/`const`
            // names too, so `typeof x` before `let x` keeps TDZ instead
            // of folding to "undefined" as an undeclared global.
            predeclare_var_decls(ctx, &b.statements);
            b.statements
                .iter()
                .filter_map(|s| convert_stmt(ctx, s))
                .collect()
        }
        None => Vec::new(),
    });
    let is_async = f.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
    if f.r#async && !is_async {
        body = async_desugar(ctx, "<method>", body)?;
    }
    if let Some(name) = &this_name {
        for s in body.iter_mut() {
            rewrite_this_stmt(s, name);
        }
    }
    ctx.pop_scope();
    ctx.strict = outer_strict;
    let name = format!("__anagama_method_{}", ctx.id());
    let ret = f
        .return_type
        .as_ref()
        .map(|a| convert_ty(ctx, &a.type_annotation));
    let node_id = ctx.id();
    let source = ctx.span_text(span);
    ctx.hoisted.push(FunctionDecl {
        node_id,
        name: name.clone(),
        params,
        rest,
        defaults,
        ret,
        body,
        exported: false,
        strict,
        generator: false,
        is_async,
        source,
    });
    Some(Expr::Ident(name))
}

/// Replace `this` with `name` in a converted method body. Arrow functions
/// keep the enclosing `this`; ordinary nested functions have their own and
/// are left alone (their bodies are not entered).
fn rewrite_this_stmt(s: &mut Stmt, name: &str) {
    match &mut s.kind {
        StmtKind::VarDecl { init, .. } => rewrite_this_expr(init, name),
        StmtKind::Assign { target, value } => {
            rewrite_this_expr(target, name);
            rewrite_this_expr(value, name);
        }
        StmtKind::ExprStmt(e) | StmtKind::Throw(e) => rewrite_this_expr(e, name),
        StmtKind::Return(Some(e)) => rewrite_this_expr(e, name),
        StmtKind::If { cond, then, els } => {
            rewrite_this_expr(cond, name);
            for x in then.iter_mut().chain(els.iter_mut()) {
                rewrite_this_stmt(x, name);
            }
        }
        StmtKind::While { cond, body } => {
            rewrite_this_expr(cond, name);
            for x in body.iter_mut() {
                rewrite_this_stmt(x, name);
            }
        }
        StmtKind::For {
            init,
            cond,
            update,
            body,
        } => {
            rewrite_this_stmt(init, name);
            rewrite_this_expr(cond, name);
            rewrite_this_stmt(update, name);
            for x in body.iter_mut() {
                rewrite_this_stmt(x, name);
            }
        }
        StmtKind::ForIn { coll, body, .. } => {
            rewrite_this_expr(coll, name);
            for x in body.iter_mut() {
                rewrite_this_stmt(x, name);
            }
        }
        StmtKind::Block(ss) => {
            for x in ss.iter_mut() {
                rewrite_this_stmt(x, name);
            }
        }
        StmtKind::Labeled { body, .. } => rewrite_this_stmt(body, name),
        StmtKind::TryCatch {
            body, catch_body, ..
        } => {
            for x in body.iter_mut().chain(catch_body.iter_mut()) {
                rewrite_this_stmt(x, name);
            }
        }
        StmtKind::TryFinally { body, finalizer } => {
            for x in body.iter_mut().chain(finalizer.iter_mut()) {
                rewrite_this_stmt(x, name);
            }
        }
        _ => {}
    }
}

fn rewrite_this_expr(e: &mut Expr, name: &str) {
    match e {
        Expr::Ident(n) if n == "this" => *n = name.to_string(),
        Expr::FnExpr {
            arrow,
            body,
            defaults,
            ..
        } => {
            if *arrow {
                for s in body.iter_mut() {
                    rewrite_this_stmt(s, name);
                }
            }
            for d in defaults.iter_mut().flatten() {
                rewrite_this_expr(d, name);
            }
        }
        Expr::BinOp(_, a, b) => {
            rewrite_this_expr(a, name);
            rewrite_this_expr(b, name);
        }
        Expr::UnaryNeg(x)
        | Expr::UnaryPlus(x)
        | Expr::UnaryNot(x)
        | Expr::UnaryBitNot(x)
        | Expr::Typeof(x)
        | Expr::TemplateString(x)
        | Expr::Delete(x)
        | Expr::Spread(x)
        | Expr::Await(x) => rewrite_this_expr(x, name),
        Expr::IncDecMember { obj, key, .. } => {
            rewrite_this_expr(obj, name);
            if let MemberKey::Index(i) = key {
                rewrite_this_expr(i, name);
            }
        }
        Expr::Call(c, args) | Expr::New(c, args) => {
            rewrite_this_expr(c, name);
            for a in args.iter_mut() {
                rewrite_this_expr(a, name);
            }
        }
        Expr::AssignVal(t, v) => {
            rewrite_this_expr(t, name);
            rewrite_this_expr(v, name);
        }
        Expr::Sequence(es) | Expr::ArrayLit(es) => {
            for x in es.iter_mut() {
                rewrite_this_expr(x, name);
            }
        }
        Expr::LogicalAssign { target, value, .. } => {
            rewrite_this_expr(target, name);
            rewrite_this_expr(value, name);
        }
        Expr::Member(o, _) => rewrite_this_expr(o, name),
        Expr::Index(o, i) => {
            rewrite_this_expr(o, name);
            rewrite_this_expr(i, name);
        }
        Expr::ObjectLit(fs) => {
            for (_, v) in fs.iter_mut() {
                rewrite_this_expr(v, name);
            }
        }
        Expr::TypeCast(x, _) => rewrite_this_expr(x, name),
        Expr::Ternary(a, b, c) => {
            rewrite_this_expr(a, name);
            rewrite_this_expr(b, name);
            rewrite_this_expr(c, name);
        }
        Expr::Logical { left, right, .. } | Expr::Nullish { left, right } => {
            rewrite_this_expr(left, name);
            rewrite_this_expr(right, name);
        }
        Expr::OptionalChain { base, steps } => {
            rewrite_this_expr(base, name);
            for st in steps.iter_mut() {
                match st {
                    ChainStep::Field { .. } => {}
                    ChainStep::Index { index, .. } => rewrite_this_expr(index, name),
                    ChainStep::Call { args, .. } => {
                        for a in args.iter_mut() {
                            rewrite_this_expr(a, name);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Static shape of an object literal as seen by the sealed tier, for typing
/// a hoisted method's `this`. Only simple value forms are mirrored exactly;
/// everything else is `any` (an untyped read is reported by the sealed tier
/// rather than silently mis-typed). Field order matches the literal so
/// offsets line up even when a nested type differs.
fn object_literal_shape_ty(ctx: &mut Ctx, props: &[ObjectPropertyKind<'_>]) -> TyExpr {
    let mut fields: Vec<(String, TyExpr)> = Vec::new();
    for p in props {
        match p {
            ObjectPropertyKind::ObjectProperty(prop) => {
                let key = match &prop.key {
                    PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                    PropertyKey::StaticStringLiteral(s) => {
                        Some(encode_js_literal!(s.value.chars()))
                    }
                    k => t0_symbol_iterator_key(ctx, k),
                };
                if let Some(k) = key
                    && !fields.iter().any(|(n, _)| n == &k)
                {
                    fields.push((k, expression_shape_ty(&prop.value)));
                }
            }
            ObjectPropertyKind::MethodProperty(prop) => {
                let key = match &prop.key {
                    PropertyKey::StaticIdentifier(id) => Some(id.name.to_string()),
                    PropertyKey::StaticStringLiteral(s) => {
                        Some(encode_js_literal!(s.value.chars()))
                    }
                    k => t0_symbol_iterator_key(ctx, k),
                };
                if let Some(k) = key
                    && !fields.iter().any(|(n, _)| n == &k)
                {
                    fields.push((k, TyExpr::Any));
                }
            }
            ObjectPropertyKind::SpreadProperty(_) => {}
        }
    }
    TyExpr::Obj(fields)
}

fn expression_shape_ty(e: &Expression<'_>) -> TyExpr {
    match e {
        Expression::NumericLiteral(_) => TyExpr::Num,
        Expression::StringLiteral(_) => TyExpr::Str,
        Expression::BooleanLiteral(_) => TyExpr::Bool,
        Expression::ObjectExpression(o) => oxc_object_shape(o),
        Expression::ArrayExpression(a) => {
            let first = a.elements.first().map(|el| match el {
                ArrayExpressionElement::NumericLiteral(_) => TyExpr::Num,
                ArrayExpressionElement::StringLiteral(_) => TyExpr::Str,
                ArrayExpressionElement::BooleanLiteral(_) => TyExpr::Bool,
                ArrayExpressionElement::ObjectExpression(o) => oxc_object_shape(o),
                _ => TyExpr::Any,
            });
            TyExpr::Arr(Box::new(first.unwrap_or(TyExpr::Any)))
        }
        _ => TyExpr::Any,
    }
}

fn oxc_object_shape(o: &ObjectExpression<'_>) -> TyExpr {
    let mut fields: Vec<(String, TyExpr)> = Vec::new();
    for p in &o.properties {
        let (k, t) = match p {
            ObjectPropertyKind::ObjectProperty(p) => {
                let k = match &p.key {
                    PropertyKey::StaticIdentifier(id) => id.name.to_string(),
                    PropertyKey::StaticStringLiteral(s) => {
                        encode_js_literal!(s.value.chars())
                    }
                    _ => continue,
                };
                (k, expression_shape_ty(&p.value))
            }
            ObjectPropertyKind::MethodProperty(p) => {
                let k = match &p.key {
                    PropertyKey::StaticIdentifier(id) => id.name.to_string(),
                    PropertyKey::StaticStringLiteral(s) => {
                        encode_js_literal!(s.value.chars())
                    }
                    _ => continue,
                };
                (k, TyExpr::Any)
            }
            ObjectPropertyKind::SpreadProperty(_) => continue,
        };
        if !fields.iter().any(|(n, _)| n == &k) {
            fields.push((k, t));
        }
    }
    TyExpr::Obj(fields)
}

/// PAH53: T0 has no Symbol value surface, but `Symbol.iterator` is the
/// one well-known symbol the native for-of protocol needs. In T0 mode it
/// is represented as the internal shape field `__sym_iterator` (the same
/// `__sym_` convention as class brands: never a JS string key, and
/// skipped by Object.keys). Other tiers keep real symbols.
fn t0_symbol_iterator_key(ctx: &Ctx, key: &PropertyKey<'_>) -> Option<String> {
    if ctx.for_of != ForOfLowering::NativeProtocol {
        return None;
    }
    if let PropertyKey::StaticMemberExpression(m) = key
        && m.property.name == "iterator"
        && matches!(&m.object, Expression::Identifier(id) if id.name == "Symbol")
    {
        return Some("__sym_iterator".to_string());
    }
    None
}

/// `super.k = v` / `super[k] op= v` as an expression (Batch PAH54).
fn convert_super_assignment(ctx: &mut Ctx, a: &AssignmentExpression<'_>) -> Option<Expr> {
    let (name, index) = match &a.left {
        AssignmentTarget::StaticMemberExpression(m) => (Some(m.property.name.to_string()), None),
        AssignmentTarget::ComputedMemberExpression(m) => {
            (None, Some(convert_expr(ctx, &m.expression)?))
        }
        _ => unreachable!("only called for super member targets"),
    };
    if let Some(op) = super_assign_op(a.operator) {
        let value = convert_expr(ctx, &a.right)?;
        return super_set(ctx, name, index, op, value);
    }
    if let Some(op) = logical_assign_op(a.operator) {
        return super_logical(ctx, name, index, op, &a.right);
    }
    ctx.err("unsupported assignment to 'super' member");
    None
}

/// Is this assignment target a `super` member expression?
fn is_super_target(t: &AssignmentTarget<'_>) -> bool {
    match t {
        AssignmentTarget::StaticMemberExpression(m) => matches!(m.object, Expression::Super(_)),
        AssignmentTarget::ComputedMemberExpression(m) => matches!(m.object, Expression::Super(_)),
        _ => false,
    }
}

pub(crate) fn convert_expr(ctx: &mut Ctx, e: &Expression<'_>) -> Option<Expr> {
    if ctx.depth >= MAX_NESTING_DEPTH {
        ctx.err("expression nested too deeply (max 512)");
        return None;
    }
    ctx.depth += 1;
    let out = convert_expr_inner(ctx, e);
    ctx.depth -= 1;
    out
}

fn convert_expr_inner(ctx: &mut Ctx, e: &Expression<'_>) -> Option<Expr> {
    match e {
        Expression::NumericLiteral(n) => Some(Expr::Num(n.value)),
        // BigInt literals carry their exact value; the decimal form
        // keeps every tier's parser free of radix/separator handling.
        Expression::BigIntLiteral(b) => Some(Expr::BigInt(b.value.to_string())),
        Expression::StringLiteral(s) => Some(Expr::Str(encode_js_literal!(s.value.chars()))),
        Expression::TemplateLiteral(t) => convert_template(ctx, t),
        Expression::TaggedTemplateExpression(tt) => {
            // Desugar: tag`a${x}b` => tag(TMPL(["a", "b"], ["a", "b"]), x)
            // where TMPL builds the template object (cooked array with a
            // `.raw` array property). Cooked is `undefined` for invalid
            // escapes; raw keeps the source text unprocessed. D0 executes
            // tag calls, D1/sealed reject array args.
            let tag = convert_expr(ctx, &tt.tag)?;
            let cooked: Vec<Expr> = tt
                .quasi
                .quasis
                .iter()
                .map(|el| match &el.value.cooked {
                    Some(c) => Expr::Str(encode_js_literal!(c.chars())),
                    None => Expr::Ident("undefined".to_string()),
                })
                .collect();
            let raw: Vec<Expr> = tt
                .quasi
                .quasis
                .iter()
                .map(|el| Expr::Str(encode_js_text(el.value.raw.as_str())))
                .collect();
            let template = Expr::Call(
                Box::new(Expr::Ident("__anagama_template_object__".to_string())),
                vec![Expr::ArrayLit(cooked), Expr::ArrayLit(raw)],
            );
            let mut args = vec![template];
            for sub in tt.quasi.expressions.iter() {
                args.push(convert_expr(ctx, sub)?);
            }
            Some(Expr::Call(Box::new(tag), args))
        }
        Expression::BooleanLiteral(b) => Some(Expr::Bool(b.value)),
        Expression::Identifier(id) => Some(ctx.resolve_ident(&id.name, true)),
        Expression::NullLiteral(_) => Some(Expr::Ident("null".to_string())),
        Expression::ThisExpression(_) => Some(Expr::Ident("this".to_string())),
        Expression::NewExpression(c) => {
            ctx.record_call_site(&c.callee, c.span);
            let callee = convert_expr(ctx, &c.callee)?;
            let args = convert_call_args(ctx, &c.arguments)?;
            Some(Expr::New(Box::new(callee), args))
        }
        Expression::SequenceExpression(s) => {
            let mut exprs = Vec::new();
            for e in s.expressions.iter() {
                exprs.push(convert_expr(ctx, e)?);
            }
            Some(Expr::Sequence(exprs))
        }
        Expression::RegExpLiteral(l) => {
            let f = l.regex.flags;
            let mut flags = String::new();
            if f.contains(oxc_ast::ast::RegExpFlags::G) {
                flags.push('g');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::I) {
                flags.push('i');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::M) {
                flags.push('m');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::S) {
                flags.push('s');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::U) {
                flags.push('u');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::Y) {
                flags.push('y');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::D) {
                flags.push('d');
            }
            if f.contains(oxc_ast::ast::RegExpFlags::V) {
                flags.push('v');
            }
            Some(Expr::RegExp {
                pattern: l.regex.pattern.text.to_string(),
                flags,
            })
        }
        Expression::BinaryExpression(b) => {
            let op = match binop_kind(b.operator) {
                Some(o) => o,
                None => {
                    ctx.err(format!("unsupported binary operator {:?}", b.operator));
                    return None;
                }
            };
            let l = convert_expr(ctx, &b.left)?;
            let r = convert_expr(ctx, &b.right)?;
            Some(Expr::BinOp(op, Box::new(l), Box::new(r)))
        }
        Expression::LogicalExpression(l) => match l.operator {
            LogicalOperator::And | LogicalOperator::Or => logical_chain(ctx, l),
            LogicalOperator::Coalesce => nullish_chain(ctx, l),
        },
        Expression::ChainExpression(c) => convert_chain_element(ctx, &c.expression),
        Expression::AwaitExpression(a) => {
            Some(Expr::Await(Box::new(convert_expr(ctx, &a.argument)?)))
        }
        Expression::YieldExpression(y) => {
            let argument = match &y.argument {
                Some(e) => Some(Box::new(convert_expr(ctx, e)?)),
                None => None,
            };
            Some(Expr::Yield {
                argument,
                delegate: y.delegate,
            })
        }
        Expression::UnaryExpression(u) => match u.operator {
            UnaryOperator::Delete => Some(Expr::Delete(Box::new(convert_expr(ctx, &u.argument)?))),
            UnaryOperator::Typeof => {
                // Batch GL: `typeof undeclared` is "undefined"
                // without throwing (feature-detect idiom in
                // universal libs). Declared-but-TDZ bindings go
                // through the normal load and Err. Known gap:
                // a later-declared function referenced only via
                // typeof in an earlier function reads "undefined".
                if let Expression::Identifier(id) = &u.argument {
                    let raw = id.name.as_str();
                    let builtins = [
                        "Number",
                        "BigInt",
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
                        "EvalError",
                        "AggregateError",
                        "TypeError",
                        "RangeError",
                        "SyntaxError",
                        "ReferenceError",
                        "URIError",
                        "process",
                        "Buffer",
                        "module",
                        "require",
                        "global",
                        "globalThis",
                        "Symbol",
                        "ArrayBuffer",
                        "Proxy",
                        "setTimeout",
                        "setImmediate",
                        "clearImmediate",
                        "clearTimeout",
                        "setInterval",
                        "clearInterval",
                        "Promise",
                        "Map",
                        "Set",
                        "WeakMap",
                        "WeakSet",
                        "WeakRef",
                        "Iterator",
                        "FinalizationRegistry",
                        "Function",
                        "Date",
                        "Reflect",
                        "Boolean",
                        "RegExp",
                        "queueMicrotask",
                        "crypto",
                        "structuredClone",
                        "Uint8Array",
                        "Int8Array",
                        "Uint8ClampedArray",
                        "Int16Array",
                        "Uint16Array",
                        "Int32Array",
                        "Uint32Array",
                        "Float32Array",
                        "Float64Array",
                        "escape",
                        "unescape",
                        "EventTarget",
                        "Event",
                        "NaN",
                        "Infinity",
                    ];
                    if !ctx.is_declared(raw) && ctx.with_lookup(raw, true).is_none() {
                        if ctx.fn_decls.iter().any(|f| f == raw) {
                            return Some(Expr::Str("function".to_string()));
                        }
                        // Batch PAH14: known pseudo-globals/builtins
                        // answer statically on every tier (bare
                        // JSON/console/eval have no Ident lowering;
                        // previously folded to "undefined" or a TDZ
                        // load). Declared names keep runtime TDZ
                        // semantics.
                        let known = match raw {
                            "module" | "Math" | "JSON" | "console" | "process" | "global"
                            | "globalThis" | "crypto" | "Reflect" => Some("object"),
                            "NaN" | "Infinity" => Some("number"),
                            // direct-call only, but typeof eval is
                            // "function" in JS (feature detection).
                            "eval" => Some("function"),
                            "undefined" => Some("undefined"),
                            n if builtins.contains(&n) => Some("function"),
                            _ => None,
                        };
                        if let Some(s) = known {
                            return Some(Expr::Str(s.to_string()));
                        }
                        // Unknown identifiers keep a dynamic typeof so
                        // global-object properties (globalThis.foo) and
                        // direct eval callers resolve at runtime.
                    }
                }
                Some(Expr::Typeof(Box::new(convert_expr(ctx, &u.argument)?)))
            }
            UnaryOperator::UnaryNegation => {
                Some(Expr::UnaryNeg(Box::new(convert_expr(ctx, &u.argument)?)))
            }
            UnaryOperator::UnaryPlus => {
                Some(Expr::UnaryPlus(Box::new(convert_expr(ctx, &u.argument)?)))
            }
            UnaryOperator::LogicalNot => {
                Some(Expr::UnaryNot(Box::new(convert_expr(ctx, &u.argument)?)))
            }
            // Batch LV kept `~x` as `x ^ -1` for Numbers; a real
            // unary node is needed because BigInt has no mixed-type
            // XOR with the Number literal -1 (`~1n` must be -2n).
            UnaryOperator::BitwiseNot => {
                Some(Expr::UnaryBitNot(Box::new(convert_expr(ctx, &u.argument)?)))
            }
            // Batch HH: `void expr` evaluates expr for effect and
            // yields undefined — the Sequence desugar carries both.
            UnaryOperator::Void => Some(Expr::Sequence(vec![
                convert_expr(ctx, &u.argument)?,
                Expr::Ident("undefined".to_string()),
            ])),
        },
        Expression::UpdateExpression(u) => {
            let delta = match u.operator {
                UpdateOperator::Increment => 1.0,
                UpdateOperator::Decrement => -1.0,
            };
            let prefix = u.prefix;
            match &u.argument {
                oxc_ast::ast::SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
                    if let Some(target) = ctx.with_lookup(&id.name, false) {
                        Some(Expr::WithUpdate {
                            target: Box::new(target),
                            delta,
                            prefix,
                        })
                    } else {
                        Some(Expr::IncDec {
                            name: ctx.resolve(&id.name),
                            delta,
                            prefix,
                        })
                    }
                }
                oxc_ast::ast::SimpleAssignmentTarget::StaticMemberExpression(m) => {
                    if matches!(m.object, Expression::Super(_)) {
                        return super_update(
                            ctx,
                            Some(m.property.name.to_string()),
                            None,
                            delta,
                            prefix,
                        );
                    }
                    let obj = convert_expr(ctx, &m.object)?;
                    Some(Expr::IncDecMember {
                        obj: Box::new(obj),
                        key: MemberKey::Field(m.property.name.to_string()),
                        delta,
                        prefix,
                    })
                }
                oxc_ast::ast::SimpleAssignmentTarget::ComputedMemberExpression(m) => {
                    if matches!(m.object, Expression::Super(_)) {
                        let idx = convert_expr(ctx, &m.expression)?;
                        return super_update(ctx, None, Some(idx), delta, prefix);
                    }
                    let obj = convert_expr(ctx, &m.object)?;
                    let idx = convert_expr(ctx, &m.expression)?;
                    Some(Expr::IncDecMember {
                        obj: Box::new(obj),
                        key: MemberKey::Index(Box::new(idx)),
                        delta,
                        prefix,
                    })
                }
                oxc_ast::ast::SimpleAssignmentTarget::PrivateFieldExpression(m) => {
                    private_update(ctx, m, delta, prefix)
                }
                _ => {
                    ctx.err("unsupported update target");
                    None
                }
            }
        }
        Expression::AssignmentExpression(a) => {
            if a.operator == AssignmentOperator::Assign
                && matches!(
                    a.left,
                    AssignmentTarget::ArrayAssignmentTarget(_)
                        | AssignmentTarget::ObjectAssignmentTarget(_)
                )
            {
                return convert_destructuring_assignment(ctx, a);
            }
            if is_super_target(&a.left) {
                return convert_super_assignment(ctx, a);
            }
            // An anonymous class assigned with `=` takes the target's
            // name (Node: `C = class {}` -> C.name === "C") - Batch
            // PAH59. Only statically known target names are inferred.
            let inferred: Option<String> = if a.operator == AssignmentOperator::Assign {
                assignment_inferred_name(&a.left)
            } else {
                None
            };
            let target = match &a.left {
                AssignmentTarget::AssignmentTargetIdentifier(id) => {
                    ctx.resolve_ident(&id.name, false)
                }
                AssignmentTarget::StaticMemberExpression(m) => Expr::Member(
                    Box::new(convert_expr(ctx, &m.object)?),
                    m.property.name.to_string(),
                ),
                AssignmentTarget::ComputedMemberExpression(m) => Expr::Index(
                    Box::new(convert_expr(ctx, &m.object)?),
                    Box::new(convert_expr(ctx, &m.expression)?),
                ),
                AssignmentTarget::PrivateFieldExpression(m) => {
                    // Plain assignment: Node evaluates the RHS before
                    // the brand check (PutValue), so both go through
                    // the helper IIFE. Compound assignment reads the
                    // field before the RHS (Batch PAH53).
                    if a.operator == AssignmentOperator::Assign {
                        let key = private_key_or_err(ctx, m.field.name.as_str())?;
                        let obj = convert_expr(ctx, &m.object)?;
                        let value = convert_expr(ctx, &a.right)?;
                        return Some(private_write(ctx, obj, value, &key, &m.field.name));
                    }
                    return private_compound(ctx, m, a.operator, &a.right);
                }
                other => {
                    ctx.err(format!("unsupported assignment target {other:?}"));
                    return None;
                }
            };
            let value = match (&a.right, &inferred) {
                (Expression::ClassExpression(c), Some(n)) if c.id.is_none() => {
                    convert_class_expr_inferred(ctx, c, Some(n))?
                }
                _ => convert_expr(ctx, &a.right)?,
            };
            let assign = |ctx: &mut Ctx, target: Expr, value: Expr| {
                let _ = ctx;
                Expr::AssignVal(Box::new(target), Box::new(value))
            };
            match a.operator {
                AssignmentOperator::Assign => Some(assign(ctx, target, value)),
                AssignmentOperator::Addition
                | AssignmentOperator::Subtraction
                | AssignmentOperator::Multiplication
                | AssignmentOperator::Division
                | AssignmentOperator::Remainder
                | AssignmentOperator::Exponential
                | AssignmentOperator::ShiftLeft
                | AssignmentOperator::ShiftRight
                | AssignmentOperator::ShiftRightZeroFill
                | AssignmentOperator::BitwiseOR
                | AssignmentOperator::BitwiseXOR
                | AssignmentOperator::BitwiseAnd => {
                    let op = match a.operator {
                        AssignmentOperator::Addition => BinOpKind::Add,
                        AssignmentOperator::Subtraction => BinOpKind::Sub,
                        AssignmentOperator::Multiplication => BinOpKind::Mul,
                        AssignmentOperator::Division => BinOpKind::Div,
                        AssignmentOperator::Remainder => BinOpKind::Rem,
                        AssignmentOperator::Exponential => BinOpKind::Pow,
                        AssignmentOperator::ShiftLeft => BinOpKind::Shl,
                        AssignmentOperator::ShiftRight => BinOpKind::Shr,
                        AssignmentOperator::ShiftRightZeroFill => BinOpKind::UShr,
                        AssignmentOperator::BitwiseOR => BinOpKind::BitOr,
                        AssignmentOperator::BitwiseXOR => BinOpKind::BitXor,
                        _ => BinOpKind::BitAnd,
                    };
                    let combined = Expr::BinOp(op, Box::new(target.clone()), Box::new(value));
                    Some(assign(ctx, target, combined))
                }
                AssignmentOperator::LogicalAnd => Some(Expr::LogicalAssign {
                    target: Box::new(target),
                    op: LogAssignOp::And,
                    value: Box::new(value),
                }),
                AssignmentOperator::LogicalOr => Some(Expr::LogicalAssign {
                    target: Box::new(target),
                    op: LogAssignOp::Or,
                    value: Box::new(value),
                }),
                AssignmentOperator::LogicalNullish => Some(Expr::LogicalAssign {
                    target: Box::new(target),
                    op: LogAssignOp::Nullish,
                    value: Box::new(value),
                }),
            }
        }
        Expression::CallExpression(c) => {
            ctx.record_call_site(&c.callee, c.span);
            // `super(...)` / `super.m(...)` desugar through the class
            // context into ordinary calls (Batch PAH51).
            match &c.callee {
                Expression::Super(_) => {
                    let args = convert_call_args(ctx, &c.arguments)?;
                    return super_ctor_call(ctx, args);
                }
                Expression::StaticMemberExpression(m)
                    if matches!(m.object, Expression::Super(_)) =>
                {
                    let method = super_member(ctx, Some(m.property.name.to_string()), None)?;
                    let args = convert_call_args(ctx, &c.arguments)?;
                    return Some(super_method_call(method, args));
                }
                Expression::ComputedMemberExpression(m)
                    if matches!(m.object, Expression::Super(_)) =>
                {
                    let key = convert_expr(ctx, &m.expression)?;
                    let method = super_member(ctx, None, Some(key))?;
                    let args = convert_call_args(ctx, &c.arguments)?;
                    return Some(super_method_call(method, args));
                }
                Expression::PrivateFieldExpression(m) => {
                    return private_call(ctx, m, &c.arguments);
                }
                _ => {}
            }
            // A live ESM import called as a function has an
            // undefined `this` (module code is strict); a member read
            // on the namespace would otherwise bind the namespace as
            // receiver. Use a sequence expression so the call lowers
            // as a plain value call.
            let callee = if let Expression::Identifier(id) = &c.callee {
                let unique = ctx.resolve(&id.name);
                match ctx.live_import(&unique) {
                    Some((tmp, Some(f))) => Expr::Sequence(vec![
                        Expr::Num(0.0),
                        Expr::Member(Box::new(Expr::Ident(tmp)), f),
                    ]),
                    Some((tmp, None)) => Expr::Ident(tmp),
                    None => convert_expr(ctx, &c.callee)?,
                }
            } else {
                convert_expr(ctx, &c.callee)?
            };
            let args = convert_call_args(ctx, &c.arguments)?;
            Some(Expr::Call(Box::new(callee), args))
        }
        Expression::StaticMemberExpression(m) => {
            if matches!(m.object, Expression::Super(_)) {
                return super_member(ctx, Some(m.property.name.to_string()), None);
            }
            let obj = convert_expr(ctx, &m.object)?;
            Some(Expr::Member(Box::new(obj), m.property.name.to_string()))
        }
        Expression::ComputedMemberExpression(m) => {
            if matches!(m.object, Expression::Super(_)) {
                let idx = convert_expr(ctx, &m.expression)?;
                return super_member(ctx, None, Some(idx));
            }
            let obj = convert_expr(ctx, &m.object)?;
            if ctx.for_of == ForOfLowering::NativeProtocol
                && let Expression::StaticMemberExpression(mm) = &m.expression
                && mm.property.name == "iterator"
                && matches!(&mm.object, Expression::Identifier(id) if id.name == "Symbol")
            {
                return Some(Expr::Member(Box::new(obj), "__sym_iterator".to_string()));
            }
            let idx = convert_expr(ctx, &m.expression)?;
            Some(Expr::Index(Box::new(obj), Box::new(idx)))
        }
        Expression::PrivateFieldExpression(m) => {
            // `obj.#x` read (Batch PAH52); calls/assignments are
            // intercepted by their own arms above.
            let key = private_key_or_err(ctx, m.field.name.as_str())?;
            let obj = convert_expr(ctx, &m.object)?;
            Some(private_read(ctx, obj, &key, &m.field.name))
        }
        Expression::PrivateInExpression(p) => {
            // `#x in obj` (Batch PAH52): own-slot test, no throw.
            let key = private_key_or_err(ctx, p.left.name.as_str())?;
            let obj = convert_expr(ctx, &p.right)?;
            Some(private_has(ctx, obj, &key))
        }
        Expression::ObjectExpression(o) => {
            // Batch PAH13/PAH53: object literals with spread, computed
            // keys or numeric keys desugar (D0) to
            //   ((t) => (t = {}, Object.assign(t, ...), t[k] = v, t))({})
            // which keeps key/value evaluation order, duplicate-key
            // last-wins and property insertion order. Static data
            // properties, methods and get/set pairs are all supported;
            // get/set pairs merge only for static keys (a computed key's
            // value is not known at conversion time - recorded subset).
            // Sealed/D1 tiers reject the FnExpr/AssignVal desugar cleanly.
            // A duplicated static data key also desugars: the plain field
            // path stores both positions and reads the first, while JS
            // keeps the last value at the first insertion position. Mixed
            // accessor/data keys and `__proto__: value` also desugar: the
            // steps define own properties (CreateDataProperty semantics)
            // and set the prototype instead of assigning.
            let mut has_proto_literal = false;
            let has_dup_data_key = {
                let mut data: Vec<String> = Vec::new();
                let mut accessor: Vec<String> = Vec::new();
                for p in &o.properties {
                    match p {
                        ObjectPropertyKind::ObjectProperty(prop) => {
                            if let Some(k) = static_prop_key_name(&prop.key) {
                                if k == "__proto__" && !prop.shorthand {
                                    has_proto_literal = true;
                                }
                                data.push(k);
                            }
                        }
                        ObjectPropertyKind::MethodProperty(prop) => {
                            if let Some(k) = static_prop_key_name(&prop.key) {
                                if matches!(
                                    prop.kind,
                                    oxc_ast::ast::ObjectMethodKind::Get
                                        | oxc_ast::ast::ObjectMethodKind::Set
                                ) {
                                    accessor.push(k);
                                } else {
                                    data.push(k);
                                }
                            }
                        }
                        ObjectPropertyKind::SpreadProperty(_) => {}
                    }
                }
                data.iter().enumerate().any(|(i, k)| data[..i].contains(k))
                    || data.iter().any(|k| accessor.contains(k))
            };
            let has_method_super = o.properties.iter().any(|p| match p {
                ObjectPropertyKind::MethodProperty(prop) => ctx
                    .span_text(prop.span)
                    .map(|t| contains_super_word(&t))
                    .unwrap_or(false),
                _ => false,
            });
            let needs_desugar = has_dup_data_key
                || has_proto_literal
                || has_method_super
                || o.properties.iter().any(|p| match p {
                    ObjectPropertyKind::SpreadProperty(_) => true,
                    ObjectPropertyKind::ObjectProperty(prop) => {
                        static_prop_key_name(&prop.key).is_none()
                            && t0_symbol_iterator_key(ctx, &prop.key).is_none()
                    }
                    ObjectPropertyKind::MethodProperty(prop) => {
                        static_prop_key_name(&prop.key).is_none()
                            && t0_symbol_iterator_key(ctx, &prop.key).is_none()
                    }
                });
            if needs_desugar {
                ctx.push_scope();
                let raw = format!("__obj_{}", ctx.id());
                let tmp = ctx.declare(&raw);
                let mut steps: Vec<Expr> = vec![Expr::AssignVal(
                    Box::new(Expr::Ident(tmp.clone())),
                    Box::new(Expr::ObjectLit(Vec::new())),
                )];
                for p in &o.properties {
                    match p {
                        ObjectPropertyKind::SpreadProperty(sp) => {
                            let src = convert_expr(ctx, &sp.argument)?;
                            steps.push(Expr::Call(
                                Box::new(Expr::Member(
                                    Box::new(Expr::Ident("Object".to_string())),
                                    "assign".to_string(),
                                )),
                                vec![Expr::Ident(tmp.clone()), src],
                            ));
                        }
                        ObjectPropertyKind::ObjectProperty(prop) => {
                            let key = object_key_expr(ctx, &prop.key)?;
                            let v = match (&prop.value, class_element_name(&prop.key, None)) {
                                (Expression::ClassExpression(c), Some(name)) if c.id.is_none() => {
                                    convert_class_expr_inferred(ctx, c, Some(&name))?
                                }
                                _ => convert_expr(ctx, &prop.value)?,
                            };
                            let is_proto_literal = !prop.shorthand
                                && matches!(
                                    &prop.key,
                                    PropertyKey::StaticIdentifier(id) if id.name == "__proto__"
                                );
                            let helper = if is_proto_literal {
                                "__anagama_proto__"
                            } else {
                                "__anagama_define__"
                            };
                            let args = if is_proto_literal {
                                vec![Expr::Ident(tmp.clone()), v]
                            } else {
                                vec![Expr::Ident(tmp.clone()), key, v]
                            };
                            steps.push(Expr::Call(Box::new(Expr::Ident(helper.to_string())), args));
                        }
                        ObjectPropertyKind::MethodProperty(prop) => {
                            let key = object_key_expr(ctx, &prop.key)?;
                            ctx.class_stack.push(ClassCtx {
                                super_name: Some(tmp.clone()),
                                is_static: false,
                                home_object: true,
                            });
                            let maybe_fn = convert_method_fn(ctx, &prop.value, prop.span);
                            ctx.class_stack.pop();
                            let Some(fn_expr) = maybe_fn else {
                                ctx.pop_scope();
                                return None;
                            };
                            let is_get = prop.kind == oxc_ast::ast::ObjectMethodKind::Get;
                            let fn_expr = name_fn(
                                fn_expr,
                                class_element_name(
                                    &prop.key,
                                    if prop.kind == oxc_ast::ast::ObjectMethodKind::Set {
                                        Some(false)
                                    } else if is_get {
                                        Some(true)
                                    } else {
                                        None
                                    },
                                ),
                            );
                            let is_accessor =
                                is_get || prop.kind == oxc_ast::ast::ObjectMethodKind::Set;
                            let val = if is_accessor {
                                let undef = Expr::Ident("undefined".to_string());
                                let (g, s) = if is_get {
                                    (fn_expr, undef)
                                } else {
                                    (undef, fn_expr)
                                };
                                let tag = format!("__anagama_accessor_{}", ctx.id());
                                Expr::Call(Box::new(Expr::Ident(tag)), vec![g, s])
                            } else {
                                fn_expr
                            };
                            steps.push(Expr::Call(
                                Box::new(Expr::Ident("__anagama_define__".to_string())),
                                vec![Expr::Ident(tmp.clone()), key, val],
                            ));
                        }
                    }
                }
                // Yield the accumulated object (the last step may
                // be an assignment whose value is not the target).
                steps.push(Expr::Ident(tmp.clone()));
                ctx.pop_scope();
                return Some(Expr::Call(
                    Box::new(Expr::FnExpr {
                        params: vec![tmp],
                        body: vec![Stmt {
                            id: ctx.id(),
                            kind: StmtKind::Return(Some(Expr::Sequence(steps))),
                        }],
                        rest: None,
                        defaults: Vec::new(),
                        arrow: true,
                        name: None,
                        strict: ctx.strict,
                        source: None,
                    }),
                    vec![Expr::ObjectLit(Vec::new())],
                ));
            }
            let mut fields = Vec::new();
            // Batch HY: accessor (get/set) field positions for
            // merging get+set pairs into one tagged field.
            let mut accessor_idx: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for p in &o.properties {
                match p {
                    ObjectPropertyKind::ObjectProperty(prop) => {
                        let key = match static_prop_key_name(&prop.key) {
                            Some(k) => k,
                            None => match t0_symbol_iterator_key(ctx, &prop.key) {
                                Some(k) => k,
                                None => {
                                    ctx.err("unsupported object literal key");
                                    return None;
                                }
                            },
                        };
                        if accessor_idx.contains_key(&key) {
                            ctx.err("mixed accessor/data property unsupported");
                            return None;
                        }
                        // PAH54: T0 hoists a function-expression value so the
                        // sealed tier can represent it as a function reference.
                        if ctx.for_of == ForOfLowering::NativeProtocol
                            && let Expression::FunctionExpression(func) = &prop.value
                        {
                            let this_ty = Some(object_literal_shape_ty(ctx, &o.properties));
                            let e = hoist_object_method(ctx, &key, func, prop.span, this_ty)?;
                            fields.push((key, e));
                            continue;
                        }
                        let v = match &prop.value {
                            Expression::ClassExpression(c) if c.id.is_none() => {
                                convert_class_expr_inferred(ctx, c, Some(&key))?
                            }
                            _ => convert_expr(ctx, &prop.value)?,
                        };
                        fields.push((key, v));
                    }
                    ObjectPropertyKind::SpreadProperty(_) => {
                        ctx.err("spread in object literal unsupported");
                        return None;
                    }
                    // Batch HT/HY: method shorthand `m() { ... }`
                    // converts like a function expression
                    // (non-arrow, so `this` binds at call sites);
                    // get/set pairs merge into one tagged accessor
                    // field (runtime: `__anagama_accessor_` builtin).
                    ObjectPropertyKind::MethodProperty(prop) => {
                        let acc_kind = prop.kind;
                        let key = match static_prop_key_name(&prop.key) {
                            Some(k) => k,
                            None => match t0_symbol_iterator_key(ctx, &prop.key) {
                                Some(k) => k,
                                None => {
                                    ctx.err("unsupported object literal method key");
                                    return None;
                                }
                            },
                        };
                        // PAH54: T0 has no function-value expression in the
                        // sealed tier, so a plain method is hoisted to a
                        // top-level function; protocol methods get `this`.
                        if ctx.for_of == ForOfLowering::NativeProtocol
                            && acc_kind == oxc_ast::ast::ObjectMethodKind::Method
                        {
                            let this_ty = Some(object_literal_shape_ty(ctx, &o.properties));
                            let e =
                                hoist_object_method(ctx, &key, &prop.value, prop.span, this_ty)?;
                            fields.push((key, e));
                            continue;
                        }
                        let accessor_hint = match acc_kind {
                            oxc_ast::ast::ObjectMethodKind::Get => Some(true),
                            oxc_ast::ast::ObjectMethodKind::Set => Some(false),
                            _ => None,
                        };
                        let fn_expr = name_fn(
                            convert_method_fn(ctx, &prop.value, prop.span)?,
                            class_element_name(&prop.key, accessor_hint),
                        );
                        match acc_kind {
                            oxc_ast::ast::ObjectMethodKind::Method => {
                                fields.push((key, fn_expr));
                            }
                            oxc_ast::ast::ObjectMethodKind::Get
                            | oxc_ast::ast::ObjectMethodKind::Set => {
                                let is_get = acc_kind == oxc_ast::ast::ObjectMethodKind::Get;
                                if let Some(&idx) = accessor_idx.get(&key) {
                                    if let Expr::Call(_, args) = &mut fields[idx].1 {
                                        args[if is_get { 0 } else { 1 }] = fn_expr;
                                    }
                                } else {
                                    if fields.iter().any(|(k, _)| k == &key) {
                                        ctx.err("mixed accessor/data property unsupported");
                                        return None;
                                    }
                                    accessor_idx.insert(key.clone(), fields.len());
                                    let tag = format!("__anagama_accessor_{}", ctx.id());
                                    let undef = Expr::Ident("undefined".to_string());
                                    let (get_e, set_e) = if is_get {
                                        (fn_expr, undef)
                                    } else {
                                        (undef, fn_expr)
                                    };
                                    fields.push((
                                        key,
                                        Expr::Call(Box::new(Expr::Ident(tag)), vec![get_e, set_e]),
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            Some(Expr::ObjectLit(fields))
        }
        Expression::ArrayExpression(a) => {
            // Static spreads inline; dynamic spreads desugar to
            // ArrayLit.concat chains (D0 ArrCall concat semantics).
            let mut acc: Option<Expr> = None;
            let mut seg: Vec<Expr> = Vec::new();
            for el in &a.elements {
                if let ArrayExpressionElement::SpreadElement(s) = el {
                    let inner = convert_expr(ctx, &s.argument)?;
                    match inner {
                        Expr::ArrayLit(elems) => seg.extend(elems),
                        dyn_e => {
                            let base = acc
                                .take()
                                .unwrap_or_else(|| Expr::ArrayLit(std::mem::take(&mut seg)));
                            let seg_arr = Expr::ArrayLit(std::mem::take(&mut seg));
                            acc = Some(Expr::Call(
                                Box::new(Expr::Member(Box::new(base), "concat".to_string())),
                                vec![
                                    Expr::Call(
                                        Box::new(Expr::Ident("__anagama_iter_array__".to_string())),
                                        vec![dyn_e],
                                    ),
                                    seg_arr,
                                ],
                            ));
                        }
                    }
                } else {
                    seg.push(convert_array_element(ctx, el)?);
                }
            }
            match acc {
                None => Some(Expr::ArrayLit(seg)),
                Some(base) => {
                    if seg.is_empty() {
                        Some(base)
                    } else {
                        Some(Expr::Call(
                            Box::new(Expr::Member(Box::new(base), "concat".to_string())),
                            vec![Expr::ArrayLit(seg)],
                        ))
                    }
                }
            }
        }
        Expression::TSAsExpression(a) => {
            let inner = convert_expr(ctx, &a.expression)?;
            Some(Expr::TypeCast(
                Box::new(inner),
                convert_ty(ctx, &a.type_annotation),
            ))
        }
        Expression::TSSatisfiesExpression(a) => convert_expr(ctx, &a.expression),
        Expression::ConditionalExpression(c) => Some(Expr::Ternary(
            Box::new(convert_expr(ctx, &c.test)?),
            Box::new(convert_expr(ctx, &c.consequent)?),
            Box::new(convert_expr(ctx, &c.alternate)?),
        )),
        Expression::FunctionExpression(f) => {
            if f.generator && f.r#async && ctx.async_lowering != AsyncLowering::KeepAwait {
                ctx.err("async generator function expressions unsupported in subset");
                return None;
            }
            let outer_strict = ctx.strict;
            let strict = outer_strict
                || f.body
                    .as_ref()
                    .map(|b| has_use_strict(&b.directives))
                    .unwrap_or(false);
            ctx.strict = strict;
            ctx.push_scope();
            // Named function expression: the name is a binding
            // visible only inside the body (immutable, initialized
            // to the function itself). Declare it in the pushed
            // scope so body references resolve to it instead of
            // leaking to an undeclared global (TDZ at recursion).
            let self_name = f.id.as_ref().map(|id| ctx.declare(&id.name));
            if let Some(n) = &self_name {
                ctx.record_fn_loc(n, f.span);
                ctx.push_fn_ctx(n);
            }
            let (mut params, mut rest, mut defaults, prologue) = fn_param_names(ctx, &f.params)?;
            let this_name = if ctx.for_of == ForOfLowering::NativeProtocol {
                let raw = format!("__this_{}", ctx.id());
                let name = ctx.declare(&raw);
                params.insert(0, name.clone());
                defaults.insert(0, None);
                if let Some(r) = rest.as_mut() {
                    *r += 1;
                }
                Some(name)
            } else {
                None
            };
            let mut body = prologue;
            body.extend(match &f.body {
                Some(b) => {
                    predeclare_fn_decls(ctx, &b.statements);
                    b.statements
                        .iter()
                        .filter_map(|s| convert_stmt(ctx, s))
                        .collect()
                }
                None => Vec::new(),
            });
            if self_name.is_some() {
                ctx.pop_fn_ctx();
            }
            let is_async = f.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
            if f.r#async && !is_async {
                body = async_desugar(ctx, "<fn-expr>", body)?;
            }
            if let Some(this_name) = &this_name {
                for s in body.iter_mut() {
                    rewrite_this_stmt(s, this_name);
                }
                for d in defaults.iter_mut().flatten() {
                    rewrite_this_expr(d, this_name);
                }
            }
            ctx.pop_scope();
            ctx.strict = outer_strict;
            let source = ctx.span_text(f.span);
            let fn_expr = Expr::FnExpr {
                params,
                body,
                rest,
                defaults,
                arrow: false,
                name: None,
                strict,
                source,
            };
            let fn_expr = if f.generator && is_async {
                Expr::AsyncFnExpr(Box::new(Expr::GeneratorFnExpr(Box::new(fn_expr))))
            } else if f.generator {
                Expr::GeneratorFnExpr(Box::new(fn_expr))
            } else if is_async {
                Expr::AsyncFnExpr(Box::new(fn_expr))
            } else {
                fn_expr
            };
            // Bind the self name: (() => { let n = <fn>; return n; })()
            // The arrow's local is cell-captured by the function, so
            // recursive calls see the initialized value.
            Some(match self_name {
                Some(n) => Expr::Call(
                    Box::new(Expr::FnExpr {
                        params: Vec::new(),
                        body: vec![
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::VarDecl {
                                    name: n.clone(),
                                    ty: None,
                                    init: fn_expr,
                                    is_var: false,
                                },
                            },
                            Stmt {
                                id: ctx.id(),
                                kind: StmtKind::Return(Some(Expr::Ident(n))),
                            },
                        ],
                        rest: None,
                        defaults: Vec::new(),
                        arrow: true,
                        name: None,
                        strict: ctx.strict,
                        source: None,
                    }),
                    Vec::new(),
                ),
                None => fn_expr,
            })
        }
        Expression::ArrowFunctionExpression(a) => {
            let outer_strict = ctx.strict;
            let strict = outer_strict
                || match &a.body {
                    ArrowFunctionBody::FunctionBody(b) => has_use_strict(&b.directives),
                    _ => false,
                };
            ctx.strict = strict;
            ctx.push_scope();
            let (params, rest, defaults, prologue) = fn_param_names(ctx, &a.params)?;
            let mut body = prologue;
            body.extend(match &a.body {
                ArrowFunctionBody::FunctionBody(b) => {
                    predeclare_fn_decls(ctx, &b.statements);
                    b.statements
                        .iter()
                        .filter_map(|s| convert_stmt(ctx, s))
                        .collect()
                }
                concise => match convert_concise(ctx, concise) {
                    Some(e) => vec![Stmt {
                        id: ctx.id(),
                        kind: StmtKind::Return(Some(e)),
                    }],
                    None => Vec::new(),
                },
            });
            let is_async = a.r#async && ctx.async_lowering == AsyncLowering::KeepAwait;
            if a.r#async && !is_async {
                body = async_desugar(ctx, "<arrow>", body)?;
            }
            ctx.pop_scope();
            ctx.strict = outer_strict;
            let source = ctx.span_text(a.span);
            let e = Expr::FnExpr {
                params,
                body,
                rest,
                defaults,
                arrow: true,
                name: None,
                strict,
                source,
            };
            Some(if is_async {
                Expr::AsyncFnExpr(Box::new(e))
            } else {
                e
            })
        }
        Expression::ParenthesizedExpression(p) => convert_expr(ctx, &p.expression),
        Expression::ClassExpression(c) => convert_class_expr(ctx, c),
        Expression::Super(_) => {
            // Only `super(...)`, `super.m` and `super[k]` are valid;
            // those are handled by the call/member arms above.
            ctx.err("unexpected 'super' in subset");
            None
        }
        Expression::ImportExpression(ie) => {
            // Dynamic `import(src)` desugars to a runtime helper call
            // (D0 implements it as a promise over the require substrate).
            // Import attributes / deferred phases are outside the subset.
            if ie.options.is_some() {
                ctx.err("import() options are unsupported in the subset");
                return None;
            }
            if ie.phase.is_some() {
                ctx.err("import() phases are unsupported in the subset");
                return None;
            }
            let src = convert_expr(ctx, &ie.source)?;
            Some(Expr::Call(
                Box::new(Expr::Ident("__anagama_dynamic_import__".to_string())),
                vec![src],
            ))
        }
        Expression::ImportMeta(_) => match ctx.module_path.clone() {
            Some(path) => Some(Expr::Call(
                Box::new(Expr::Ident("__anagama_import_meta__".to_string())),
                vec![Expr::Str(path)],
            )),
            None => {
                ctx.err("D0: import.meta requires a module path");
                None
            }
        },
        Expression::NewTarget(_) => Some(Expr::Ident("__anagama_new_target__".to_string())),
        other => {
            ctx.err(format!("unsupported expression at span {:?}", other.span()));
            None
        }
    }
}

fn convert_call_args(ctx: &mut Ctx, args: &[Argument<'_>]) -> Option<Vec<Expr>> {
    let mut out = Vec::new();
    for a in args {
        match a {
            Argument::SpreadElement(s) => {
                // Static spread f(...[1, 2]) expands inline; dynamic
                // spreads become Expr::Spread (runtime CallSpread).
                match convert_expr(ctx, &s.argument)? {
                    Expr::ArrayLit(elems) => out.extend(elems),
                    other => out.push(Expr::Spread(Box::new(other))),
                }
            }
            other => out.push(convert_expr(ctx, other.as_expression()?)?),
        }
    }
    Some(out)
}

pub(crate) fn convert_array_element(
    ctx: &mut Ctx,
    el: &ArrayExpressionElement<'_>,
) -> Option<Expr> {
    // Batch AY: delegate to convert_expr (see convert_argument).
    match el {
        ArrayExpressionElement::SpreadElement(_) => {
            ctx.err("spread in array literal unsupported");
            None
        }
        ArrayExpressionElement::Elision(_) => Some(Expr::Hole),
        other => match other.as_expression() {
            Some(e) => convert_expr(ctx, e),
            None => {
                ctx.err("unsupported array element");
                None
            }
        },
    }
}

fn param_default_assign_stmt(ctx: &mut Ctx, slot: &str, init: Expr) -> Stmt {
    let cond = Expr::BinOp(
        BinOpKind::Eq,
        Box::new(Expr::Ident(slot.to_string())),
        Box::new(Expr::Ident("undefined".to_string())),
    );
    let id = ctx.id();
    let assign_id = ctx.id();
    Stmt {
        id,
        kind: StmtKind::If {
            cond,
            then: vec![Stmt {
                id: assign_id,
                kind: StmtKind::Assign {
                    target: Expr::Ident(slot.to_string()),
                    value: init,
                },
            }],
            els: Vec::new(),
        },
    }
}

fn param_tdz_throw_stmt(ctx: &mut Ctx, slot: &str) -> Stmt {
    let cond = Expr::BinOp(
        BinOpKind::Eq,
        Box::new(Expr::Ident(slot.to_string())),
        Box::new(Expr::Ident("undefined".to_string())),
    );
    let ty = ctx.resolve("ReferenceError");
    let id = ctx.id();
    let throw_id = ctx.id();
    Stmt {
        id,
        kind: StmtKind::If {
            cond,
            then: vec![Stmt {
                id: throw_id,
                kind: StmtKind::Throw(Expr::New(
                    Box::new(Expr::Ident(ty)),
                    vec![Expr::Str(
                        "Cannot access parameter before initialization".to_string(),
                    )],
                )),
            }],
            els: Vec::new(),
        },
    }
}

type ConvertedFormalParams = (
    Vec<(String, Option<TyExpr>)>,
    Option<usize>,
    Vec<Option<Expr>>,
    Vec<Stmt>,
);
type ParamNames = (Vec<String>, Option<usize>, Vec<Option<Expr>>, Vec<Stmt>);

/// Convert formal parameters, desugaring binding patterns. Parameter
/// initialization runs left to right: parameters before the first
/// pattern keep their defaults in the lowered default prologue, while
/// defaults and pattern destructuring from the first pattern onward are
/// emitted as body prologue statements so later defaults see earlier
/// destructured bindings (Node's evaluation order and TDZ).
pub(crate) fn convert_formal_params(
    ctx: &mut Ctx,
    params: &FormalParameters<'_>,
) -> Option<ConvertedFormalParams> {
    for p in &params.items {
        predeclare_binding_pattern(ctx, &p.pattern);
    }
    if let Some(r) = &params.rest {
        predeclare_binding_pattern(ctx, &r.rest.argument);
    }
    let mut bound_sets: Vec<Vec<String>> = Vec::new();
    for p in &params.items {
        let mut set = Vec::new();
        binding_pattern_names(ctx, &p.pattern, &mut set);
        bound_sets.push(set);
    }
    let first_pattern = params
        .items
        .iter()
        .position(|p| !matches!(&p.pattern, BindingPattern::BindingIdentifier(_)));
    let mut names: Vec<(String, Option<TyExpr>)> = Vec::new();
    let mut defaults: Vec<Option<Expr>> = Vec::new();
    let mut prologue: Vec<Stmt> = Vec::new();
    for (i, p) in params.items.iter().enumerate() {
        let ty = p
            .type_annotation
            .as_ref()
            .map(|a| convert_ty(ctx, &a.type_annotation));
        // A TS optional parameter also accepts `undefined` at runtime
        // (omitted argument); reflect that in the declared type so T0's
        // dynamic truthiness/call paths see the union.
        let ty = match (p.optional, ty) {
            (true, Some(t)) => Some(TyExpr::Union(vec![t, TyExpr::Named("undefined".into())])),
            (_, ty) => ty,
        };
        let slot = match &p.pattern {
            BindingPattern::BindingIdentifier(id) => ctx.resolve(&id.name),
            _ => {
                let uid = ctx.id();
                ctx.declare(&format!("__param_{uid}"))
            }
        };
        let dflt = match &p.initializer {
            Some(e) => convert_expr(ctx, e),
            None => None,
        };
        let after_pattern = first_pattern.map(|fp| i >= fp).unwrap_or(false);
        if !after_pattern {
            defaults.push(dflt);
        } else {
            defaults.push(None);
            let later_names: Vec<String> = bound_sets[i..].iter().flatten().cloned().collect();
            if let Some(init) = dflt {
                if expr_mentions_any(&init, &later_names) {
                    prologue.push(param_tdz_throw_stmt(ctx, &slot));
                } else {
                    prologue.push(param_default_assign_stmt(ctx, &slot, init));
                }
            }
            if !matches!(&p.pattern, BindingPattern::BindingIdentifier(_)) {
                let tdz_after: Vec<String> =
                    bound_sets[i + 1..].iter().flatten().cloned().collect();
                let saved = std::mem::replace(&mut ctx.destr_tdz, tdz_after);
                let res =
                    desugar_binding_pattern(ctx, &p.pattern, Expr::Ident(slot.clone()), false);
                ctx.destr_tdz = saved;
                prologue.extend(res?);
            }
        }
        names.push((slot, ty));
    }
    let mut rest = None;
    if let Some(r) = &params.rest {
        let slot = match &r.rest.argument {
            BindingPattern::BindingIdentifier(id) => ctx.resolve(&id.name),
            _ => {
                ctx.err("unsupported rest parameter pattern");
                "exparam".into()
            }
        };
        let ty = r
            .type_annotation
            .as_ref()
            .map(|a| convert_ty(ctx, &a.type_annotation));
        rest = Some(names.len());
        names.push((slot, ty));
        defaults.push(None);
    }
    Some((names, rest, defaults, prologue))
}

pub(crate) fn fn_param_names(ctx: &mut Ctx, params: &FormalParameters<'_>) -> Option<ParamNames> {
    let (names, rest, defaults, prologue) = convert_formal_params(ctx, params)?;
    Some((
        names.into_iter().map(|(n, _)| n).collect(),
        rest,
        defaults,
        prologue,
    ))
}

pub(crate) fn convert_concise(ctx: &mut Ctx, body: &ArrowFunctionBody<'_>) -> Option<Expr> {
    // Batch HT: delegate every concise form to the general
    // expression converter (templates, arrays, unary, new, ...);
    // block bodies are handled by the caller and yield None here.
    match body.as_expression() {
        Some(e) => convert_expr(ctx, e),
        None => None,
    }
}

/// `&&`/`||` chain conversion, folded from the RIGHT.
///
/// Both operators are associative on values, so a flattened chain
/// `x1 op x2 op ...` folds right-associatively into `Expr::Logical`
/// nodes: `x1 op (x2 op (...))`. This keeps the converted tree LINEAR
/// (the old ternary desugar duplicated the left operand at every level:
/// grapheme-splitter's long `cp === a || cp === b || ...` chains took
/// 63 s to load) and every operand appears exactly ONCE, so `f() || 2`
/// calls f once.
fn nullish_chain(ctx: &mut Ctx, l: &LogicalExpression<'_>) -> Option<Expr> {
    fn flatten<'a>(e: &'a Expression<'a>, out: &mut Vec<&'a Expression<'a>>) {
        if let Expression::LogicalExpression(inner) = e
            && inner.operator == LogicalOperator::Coalesce
        {
            flatten(&inner.left, out);
            flatten(&inner.right, out);
        } else {
            out.push(e);
        }
    }
    let mut operands: Vec<&Expression> = Vec::new();
    flatten(&l.left, &mut operands);
    flatten(&l.right, &mut operands);
    let mut converted = Vec::with_capacity(operands.len());
    for e in operands {
        converted.push(convert_expr(ctx, e)?);
    }
    let mut acc = converted.pop()?;
    while let Some(x) = converted.pop() {
        acc = Expr::Nullish {
            left: Box::new(x),
            right: Box::new(acc),
        };
    }
    Some(acc)
}

/// Convert the outer node of an oxc `ChainExpression` into our
/// optional-chain form, folding the nested member/call links into a
/// base plus an ordered step list.
fn convert_chain_element(ctx: &mut Ctx, el: &ChainElement<'_>) -> Option<Expr> {
    let (base, steps) = match el {
        ChainElement::CallExpression(c) => chain_parts_call(ctx, c)?,
        ChainElement::StaticMemberExpression(m) => chain_parts_static(ctx, m)?,
        ChainElement::ComputedMemberExpression(m) => chain_parts_computed(ctx, m)?,
        ChainElement::PrivateFieldExpression(_) => {
            ctx.err("optional private field access unsupported");
            return None;
        }
        ChainElement::TSNonNullExpression(_) => {
            ctx.err("optional chain with non-null assertion unsupported");
            return None;
        }
    };
    Some(Expr::OptionalChain {
        base: Box::new(base),
        steps,
    })
}

fn chain_parts_expr(ctx: &mut Ctx, e: &Expression<'_>) -> Option<(Expr, Vec<ChainStep>)> {
    match e {
        Expression::StaticMemberExpression(m) => chain_parts_static(ctx, m),
        Expression::ComputedMemberExpression(m) => chain_parts_computed(ctx, m),
        Expression::CallExpression(c) => chain_parts_call(ctx, c),
        Expression::PrivateFieldExpression(_) => {
            ctx.err("optional chain over private field unsupported");
            None
        }
        other => Some((convert_expr(ctx, other)?, Vec::new())),
    }
}

fn chain_parts_static<'a>(
    ctx: &mut Ctx,
    m: &'a StaticMemberExpression<'a>,
) -> Option<(Expr, Vec<ChainStep>)> {
    let (base, mut steps) = chain_parts_expr(ctx, &m.object)?;
    steps.push(ChainStep::Field {
        name: m.property.name.to_string(),
        optional: m.optional,
        keep_recv: false,
    });
    Some((base, steps))
}

fn chain_parts_computed<'a>(
    ctx: &mut Ctx,
    m: &'a ComputedMemberExpression<'a>,
) -> Option<(Expr, Vec<ChainStep>)> {
    let (base, mut steps) = chain_parts_expr(ctx, &m.object)?;
    let idx = convert_expr(ctx, &m.expression)?;
    steps.push(ChainStep::Index {
        index: Box::new(idx),
        optional: m.optional,
        keep_recv: false,
    });
    Some((base, steps))
}

fn chain_parts_call<'a>(
    ctx: &mut Ctx,
    c: &'a CallExpression<'a>,
) -> Option<(Expr, Vec<ChainStep>)> {
    let has_recv = matches!(
        &c.callee,
        Expression::StaticMemberExpression(_)
            | Expression::ComputedMemberExpression(_)
            | Expression::PrivateFieldExpression(_)
    );
    let (base, mut steps) = chain_parts_expr(ctx, &c.callee)?;
    if has_recv
        && let Some(ChainStep::Field { keep_recv, .. } | ChainStep::Index { keep_recv, .. }) =
            steps.last_mut()
    {
        *keep_recv = true;
    }
    let args = convert_call_args(ctx, &c.arguments)?;
    steps.push(ChainStep::Call {
        args,
        optional: c.optional,
        has_recv,
    });
    Some((base, steps))
}

fn logical_chain(ctx: &mut Ctx, l: &LogicalExpression<'_>) -> Option<Expr> {
    fn flatten<'a>(e: &'a Expression<'a>, op: LogicalOperator, out: &mut Vec<&'a Expression<'a>>) {
        if let Expression::LogicalExpression(inner) = e
            && inner.operator == op
        {
            flatten(&inner.left, op, out);
            flatten(&inner.right, op, out);
        } else {
            out.push(e);
        }
    }
    let op = l.operator;
    let mut operands: Vec<&Expression> = Vec::new();
    flatten(&l.left, op, &mut operands);
    flatten(&l.right, op, &mut operands);
    let mut converted = Vec::with_capacity(operands.len());
    for e in operands {
        converted.push(convert_expr(ctx, e)?);
    }
    let mut acc = converted.pop()?;
    while let Some(x) = converted.pop() {
        acc = Expr::Logical {
            and: op == LogicalOperator::And,
            left: Box::new(x),
            right: Box::new(acc),
        };
    }
    Some(acc)
}

/// Statement-level assignment detection lives here: `x = e`, `o.f = e`, `a[i] = e`, `x++`
/// in expression-statement position are rewritten by callers via `as_assign`.
pub fn as_assign(_expr: &Expr) -> Option<(Expr, Expr)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn for_in_parses_to_forin_stmt() {
        // for-in parses to StmtKind::ForIn (D0 desugars it to an index
        // loop with IntToStr keys; sealed TIR rejects it explicitly).
        let out = parse_source(
            "export function f(): number { const a: number[] = [1, 2]; let s = 0; for (const k in a) { s = s + 1; } return s; }\n",
        );
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let f = out.module.function("f").unwrap();
        assert!(
            f.body
                .iter()
                .any(|s| matches!(s.kind, StmtKind::ForIn { .. })),
            "expected a ForIn statement"
        );
        // for-of and do-while desugar cleanly with no errors.
        let out = parse_source(
            "export function f(): number { const a: number[] = [1, 2]; let s = 0; for (const v of a) { s = s + v; } let i = 0; do { i = i + 1; } while (i < 2); return s + i; }\n",
        );
        assert!(out.errors.is_empty(), "{:?}", out.errors);
    }

    #[test]
    fn cjs_named_exports_detects_static_forms() {
        assert_eq!(
            cjs_named_exports("exports.a = 1; exports.b = 2;"),
            vec!["a", "b"]
        );
        assert_eq!(cjs_named_exports("module.exports.c = 3;"), vec!["c"]);
        assert_eq!(
            cjs_named_exports("exports['str'] = 1; exports[42] = 2;"),
            vec!["str"]
        );
        // Object shorthand at the start; a key: value property stops it.
        assert_eq!(
            cjs_named_exports("module.exports = { x, y, m() {}, z: 1, w };"),
            vec!["x", "y", "m"]
        );
        assert!(cjs_named_exports("module.exports = { z: 1 };").is_empty());
        // Patterns in strings, comments and regexes do not count.
        assert!(
            cjs_named_exports(
                "const s = 'exports.fake = 1';\n// exports.nope = 2;\n/* module.exports = { no } */\nconst r = /exports.re = 1/;\n"
            )
            .is_empty()
        );
        // A later real assignment is still found after skipped literals.
        assert_eq!(
            cjs_named_exports("const s = 'exports.fake'; exports.real = 1;"),
            vec!["real"]
        );
    }

    #[test]
    fn cjs_named_exports_scans_template_substitutions_and_lexer_quirks() {
        // `${...}` is code, not template text.
        assert_eq!(
            cjs_named_exports("const s = `x${exports.inner = 1}y`;"),
            vec!["inner"]
        );
        // Nested template substitutions keep scanning after their `}`.
        assert_eq!(
            cjs_named_exports("const s = `${`${exports.deep = 1}`}`; exports.after = 2;"),
            vec!["deep", "after"]
        );
        // Plain template text and escapes stay inert.
        assert!(cjs_named_exports("const s = `exports.nope ${1}`;").is_empty());
        // cjs-module-lexer's method-prefix behavior.
        assert_eq!(
            cjs_named_exports("module.exports = { async m() {} };"),
            vec!["async"]
        );
        assert_eq!(
            cjs_named_exports("module.exports = { set x(v) {} };"),
            vec!["set"]
        );
        assert!(cjs_named_exports("module.exports = { get x() {} };").is_empty());
        // Object.defineProperty on either exports receiver.
        assert_eq!(
            cjs_named_exports(
                "Object.defineProperty(exports, \"dp\", { value: 1 }); Object.defineProperty(module.exports, 'dq', { value: 2 });"
            ),
            vec!["dp", "dq"]
        );
    }

    #[test]
    fn default_export_merges_with_named() {
        // Both exports keep their identity: the default becomes the
        // `default` property instead of replacing the surface.
        let out = parse_source("export const x = 1;\nexport default 42;\n");
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert!(out.module.has_default_export);
        assert!(out.module.default_export_named);
        // Default-only still replaces the surface (require sees the value).
        let out = parse_source("export default 42;\n");
        assert!(out.module.has_default_export);
        assert!(!out.module.default_export_named);
        // Type-only companions are erased, not value exports.
        let out = parse_source("export type T = number;\nexport default 42;\n");
        assert!(!out.module.default_export_named);
    }

    #[test]
    fn deep_nesting_errs_not_aborts() {
        // 5000-term left-deep binop chain: converter depth guard
        // Errs explicitly (pre-guard this aborted the process
        // with a native stack overflow, Batch DY).
        // 32 MiB thread: the guard depth (~512) times the oxc
        // recursion below it is close to the 8 MiB libtest default
        // (pre-existing overflow); an explicit stack keeps the
        // assertion about the guard, not the environment limit.
        let h = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(deep_nesting_body)
            .unwrap();
        h.join().unwrap();
    }

    fn deep_nesting_body() {
        let n = 5000;
        let src = format!(
            "export function f(): number {{ return {}; }}\n",
            "1+".repeat(n) + "1"
        );
        let out = parse_source(&src);
        assert!(
            out.errors.iter().any(|e| e.contains("nested too deeply")),
            "expected depth Err, got: {:?} ({} errors)",
            &out.errors[..out.errors.len().min(2)],
            out.errors.len()
        );
        // Moderate nesting still converts cleanly.
        let src = format!(
            "export function f(): number {{ return {}; }}\n",
            "1+".repeat(100) + "1"
        );
        let out = parse_source(&src);
        assert!(
            out.errors
                .iter()
                .all(|e| e.contains("ADR-30") || e.is_empty()),
            "100-deep should convert: {:?}",
            out.errors
        );
    }

    #[test]
    fn try_finally_converts() {
        let out = parse_source("function f() { try { return 1; } finally { } }\n");
        assert!(
            out.errors
                .iter()
                .all(|e| e.contains("ADR-30") || e.is_empty()),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn async_try_finally_with_await_converts() {
        // PAH54: await inside try/finally is segmented (the finalizer
        // runs on normal and abrupt completion); it is no longer an
        // explicit "unsupported" error, and an async for-of keeps the
        // iterator-protocol desugar (IteratorClose) instead of the
        // index loop.
        let out = parse_source(
            "async function f(): Promise<void> { try { await 0; } finally { await 1; } }\n",
        );
        assert!(
            !out.errors
                .iter()
                .any(|e| e.contains("try/finally") || e.contains("control flow")),
            "{:?}",
            out.errors
        );
        let out = parse_source(
            "async function f(): Promise<void> { for (const x of [1]) { await x; } }\n",
        );
        assert!(
            !out.errors.iter().any(|e| e.contains("unsupported")),
            "{:?}",
            out.errors
        );
        let f = out.module.function("f").unwrap();
        assert!(
            format!("{:?}", f.body).contains("iterator"),
            "async for-of must keep the iterator protocol: {:?}",
            f.body
        );
    }

    #[test]
    fn async_declarations_and_class_methods_convert() {
        // Async function declarations (module-level and nested) and
        // async class methods reuse the same segment desugar as async
        // arrows/expressions: the converted body ends in a promise.
        for src in [
            "async function f(x: number): Promise<number> { return x + 1; }\n",
            "function outer(): void { async function inner(x: number): Promise<number> { return x + 1; } }\n",
            "class A { async m(): Promise<number> { return 2; } }\n",
            "class A { async m(x: number): Promise<number> { const y = await x; return y + 1; } }\n",
        ] {
            let out = parse_source(src);
            assert!(
                out.errors
                    .iter()
                    .all(|e| e.contains("ADR-30") || e.is_empty()),
                "{src:?} -> {:?}",
                out.errors
            );
        }
        let out = parse_source("async function f(x: number): Promise<number> { return x + 1; }\n");
        let f = out.module.function("f").unwrap();
        assert!(
            format!("{:?}", f.body).contains("Promise"),
            "async declaration body must be a promise chain: {:?}",
            f.body
        );
    }

    #[test]
    fn async_await_in_loop_conditions_branches_forin_and_labels_convert() {
        // PAH58: awaits in loop conditions, ternary/logical branches,
        // awaited for-in and labeled jumps in awaited loops are all
        // segmented instead of rejected.
        for src in [
            "async function f(){ let i=0; while (await Promise.resolve(i<2)) { i++ } return i }\n",
            "async function g(){ return (await Promise.resolve(1)) ? \"a\" : \"b\" }\n",
            "async function h(){ const o={a:1}; for (const k in o) { await 0; } return \"done\" }\n",
            "async function l(){ outer: for (;;) { await 0; break outer; } return 1 }\n",
            "async function m(){ let n=0; for (; await Promise.resolve(n<2); ) { n++ } return n }\n",
            "async function p(){ let x=0; return x || await Promise.resolve(\"y\") }\n",
        ] {
            let out = parse_source(src);
            assert!(
                out.errors
                    .iter()
                    .all(|e| e.contains("ADR-30") || e.is_empty()),
                "{src:?} -> {:?}",
                out.errors
            );
        }
    }

    #[test]
    fn async_labeled_jumps_from_nested_loops_convert() {
        // A labeled break/continue that targets an awaited outer loop
        // from inside (possibly several) nested loops lowers to the
        // outer loop's flags plus break propagation, not an "unknown
        // label" at D0.
        for src in [
            "async function f(){ let n=0; outer: while(n<3){ n++; for(let i=0;i<3;i++){ if(i===1) continue outer; } await 0; } return n; }\n",
            "async function f(){ let n=0; outer: while(n<3){ n++; for(let i=0;i<3;i++){ for(let j=0;j<3;j++){ if(i===1&&j===1) continue outer; } } await 0; } return n; }\n",
            "async function f(){ let i0=0; outer: for(let i=0;i<3;i++){ i0=i; for(let j=0;j<3;j++){ if(j===1) continue outer; } await 0; } return i0; }\n",
            "async function f(){ let n=0; outer: while(n<5){ n++; for(let i=0;i<3;i++){ for(let j=0;j<3;j++){ if(i===1&&j===1) break outer; } } await 0; } return n; }\n",
            "async function f(){ const o={a:1,b:2}; let s=\"\"; outer: for(const k in o){ for(const q in o){ if(q===k) continue outer; } s+=k; await 0; } return s; }\n",
            "async function f(){ let n=0; outer: while(n<3){ n++; for(let i=0;i<2;i++){ await 0; if(i===1) continue outer; } } return n; }\n",
        ] {
            let out = parse_source(src);
            assert!(
                out.errors
                    .iter()
                    .all(|e| e.contains("ADR-30") || e.is_empty()),
                "{src:?} -> {:?}",
                out.errors
            );
            let dbg = format!("{:?}", out.module);
            assert!(
                !dbg.contains("LabeledContinue(\"outer\")")
                    && !dbg.contains("LabeledBreak(\"outer\")"),
                "outer labeled jumps must be rewritten: {src:?}"
            );
        }
    }

    #[test]
    fn with_statement_converts_in_sloppy_mode() {
        let out = parse_source("const o = {a: 3};\nwith (o) { console.log(a); }\n");
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        assert!(format!("{:?}", out.module).contains("With"));
    }

    #[test]
    fn generator_async_are_explicit_errors() {
        // Generator flags must never be silently ignored. Plain
        // generators now convert (PAH57); async generators stay an
        // explicit error because async desugaring and suspension
        // would have to compose.
        for src in [
            "export async function* f(): number { yield 1; }\n",
            "export function f(): number { const g = async function* () { yield 1; }; return 0; }\n",
        ] {
            let out = parse_source(src);
            assert!(
                out.errors
                    .iter()
                    .any(|e| e.contains("generator") || e.contains("async")),
                "{src:?} -> {:?}",
                out.errors
            );
        }
        // Plain generator declarations and expressions convert and
        // carry the generator marker.
        let out = parse_source("export function* f(): number { yield 1; }\n");
        assert!(
            !out.errors.iter().any(|e| e.contains("generator")),
            "{:?}",
            out.errors
        );
        assert!(out.module.function("f").unwrap().generator);
        // Nested declarations parse cleanly (FnDecl conversion).
        let out = parse_source(
            "export function f(): number { function g(): number { return 1; } return g(); }\n",
        );
        assert!(
            out.errors
                .iter()
                .all(|e| e.contains("ADR-30") || e.is_empty()),
            "{:?}",
            out.errors
        );
        let f = out.module.function("f").unwrap();
        assert!(
            f.body
                .iter()
                .any(|s| matches!(s.kind, StmtKind::FnDecl { .. }))
        );
    }

    #[test]
    fn class_generator_methods_convert() {
        // PAH58: `*m()` class methods (instance, static, private) wrap
        // their function expression in the generator marker; async
        // generators stay an explicit error.
        let out = parse_source(
            "class A { *g(): number { yield 1; } static *s(): number { yield 2; } }\n",
        );
        assert!(
            !out.errors.iter().any(|e| e.contains("generator")),
            "{:?}",
            out.errors
        );
        let out = parse_source("class A { async *g(): number { yield 1; } }\n");
        assert!(
            out.errors.iter().any(|e| e.contains("async generator")),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn failed_for_does_not_leak_scope() {
        // A For whose init fails to convert must not leak its scope:
        // a later use of the loop variable name resolves to the
        // outer binding, not the loop's (renamed) one. Class
        // expressions convert since Batch PAH51, so the failing init
        // here is a class element the subset still rejects (an
        // `accessor` property, Batch PAH52).
        let out = parse_source(
            "export function f(): number { let y: number = 1; for (let y = class { accessor g = 1 }; false;) {} return y; }\n",
        );
        assert!(!out.errors.is_empty(), "expected conversion errors");
        let f = out.module.function("f").unwrap();
        let ret = f.body.last().expect("return stmt");
        match &ret.kind {
            StmtKind::Return(Some(Expr::Ident(n))) => {
                assert_eq!(n, "y", "leaked scope renamed outer y: {n}");
            }
            other => panic!("expected return ident, got {other:?}"),
        }
    }

    #[test]
    fn for_init_without_initializer_is_undefined() {
        // Batch FT: `for (let i;;)` initializes to undefined
        // (JS semantics) instead of erroring.
        let out = parse_source("export function f(): number { for (let i;;) {} return 0; }\n");
        assert!(
            !out.errors.iter().any(|e| e.contains("without initializer")),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn var_without_initializer_multi_declarator() {
        // Batch FT: `var t, f = 2;` — t is undefined, f is 2.
        let out = parse_source("export function f(): number { var t, g = 2; return g; }\n");
        assert!(out.errors.is_empty(), "{:?}", out.errors);
    }

    #[test]
    fn member_postinc_converts() {
        // Member PostInc (a.length++, o.n++, a[i]++) converts to
        // PostIncMember (Batch CJ); no unsupported-target error.
        let out = parse_source(
            "export function f(): number { const a: number[] = [1]; a.length++; return a.length; }\n",
        );
        assert!(
            !out.errors
                .iter()
                .any(|e| e.contains("unsupported update target")),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn instanceof_converts() {
        // Batch FP: instanceof converts at the syntax layer; the
        // sealed tier rejects it explicitly and D0 executes it
        // (pinned in anagama-lower-dyn / test262 D0_CASES).
        let out = parse_source(
            "export function f(): boolean { const o = {}; return o instanceof Object; }\n",
        );
        assert!(
            !out.errors.iter().any(|e| e.contains("unsupported")),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn new_string_boxed_unsupported() {
        // `new String(...)` converts as a generic NewExpression
        // (Batch CB constructors); String is not a user constructor
        // in D0, so it Errs at runtime (pinned in anagama-lower-dyn).
        // The conversion itself must not error.
        let out = parse_source(
            "export function f(): number { const s = new String(\"x\"); return 0; }\n",
        );
        assert!(
            !out.errors.iter().any(|e| e.contains("unsupported")),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn export_list_converts() {
        // Batch BK originally pinned `export {}` lists as explicit
        // errors; Batch FW folds them into module.exports
        // assignments (no silent name registration gaps).
        let out = parse_source("function f(): number { return 1; }\nexport { f };\n");
        assert!(
            !out.errors.iter().any(|e| e.contains("export {}")),
            "{:?}",
            out.errors
        );
    }

    #[test]
    fn await_yield_are_explicit_errors() {
        // Yield and bare await (outside async) must surface as
        // errors, never silently convert. Async-context await
        // converts since Batch GS/GW.
        for src in [
            "export function f(): number { yield 1; }\n",
            "export function f(): number { return g(await 1); }\n",
        ] {
            let out = parse_source(src);
            assert!(!out.errors.is_empty(), "{src:?} produced no error");
        }
    }

    #[test]
    fn parses_and_hashes() {
        let src = "export function fib(n: number): number { if (n < 2) { return n; } return fib(n-1); }\n";
        let out = parse_source(src);
        assert!(out.errors.is_empty(), "{:?}", out.errors);
        let m = &out.module;
        assert_eq!(m.function("fib").unwrap().node_id, 0);
        let h1 = m.interface_hash();
        let src2 = "export function fib(n: number): number { return 42; }\n";
        let h2 = parse_source(src2).module.interface_hash();
        assert_eq!(h1, h2, "body edit must not change ADR-30 hash");
        let src3 = "export function fib(n: string): number { return 42; }\n";
        assert_ne!(h2, parse_source(src3).module.interface_hash());
    }

    #[test]
    fn strict_flag_tracks_directives_and_inheritance() {
        let out =
            parse_source("function f() { return 1; }\nfunction g() { 'use strict'; return 1; }\n");
        assert!(!out.module.strict);
        assert!(!out.module.function("f").unwrap().strict);
        assert!(out.module.function("g").unwrap().strict);

        // Module-level directive makes every function strict.
        let out = parse_source("'use strict';\nfunction f() { return 1; }\n");
        assert!(out.module.strict);
        assert!(out.module.function("f").unwrap().strict);
    }

    #[test]
    fn esm_module_syntax_is_strict_by_default() {
        // Node treats files with ESM syntax as modules, and modules are
        // strict even without a directive. oxc resolves the source type
        // from module syntax; the strict flag must inherit into
        // functions.
        let out = parse_source("export const x = 1;\nfunction f() { return 1; }\n");
        assert!(out.module.strict);
        assert!(out.module.function("f").unwrap().strict);

        let out = parse_source("import './x';\nfunction f() { return 1; }\n");
        assert!(out.module.strict);
        assert!(out.module.function("f").unwrap().strict);

        // `export {}` alone is enough to mark a module.
        assert!(parse_source("export {};\n").module.strict);

        // CommonJS-style scripts stay sloppy unless directed.
        let out = parse_source("var x = 1;\nfunction f() { return 1; }\n");
        assert!(!out.module.strict);
        assert!(!out.module.function("f").unwrap().strict);

        // A file loaded as ESM is a module even without module syntax.
        let out = parse_source_with_path(
            "function f() { return 1; }\n",
            std::path::Path::new("plain.mjs"),
        );
        assert!(out.module.strict);
        assert!(out.module.function("f").unwrap().strict);
        let out = parse_source_with_path(
            "function f() { return 1; }\n",
            std::path::Path::new("plain.js"),
        );
        assert!(!out.module.strict);
    }

    #[test]
    fn package_type_decides_path_module_kind() {
        let root =
            std::env::temp_dir().join(format!("anagama-syntax-esmtype-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("pkg/sub")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::write(root.join("package.json"), r#"{"type":"module"}"#).unwrap();
        let plain = "function f() { return this; }\n";

        // Walk-up from a nested file finds the package type.
        let out = parse_source_with_path(plain, &root.join("pkg/a.js"));
        assert!(out.module.strict, ".js under type:module is ESM");
        assert!(out.module.function("f").unwrap().strict);

        // Explicit extensions override the package type.
        let out = parse_source_with_path(plain, &root.join("pkg/b.cjs"));
        assert!(!out.module.strict, ".cjs stays a sloppy script");
        let out = parse_source_with_path(plain, &root.join("pkg/c.mjs"));
        assert!(out.module.strict, ".mjs stays a module");

        // Nearest package.json wins: a nested commonjs package.
        std::fs::write(root.join("pkg/sub/package.json"), r#"{"type":"commonjs"}"#).unwrap();
        let out = parse_source_with_path(plain, &root.join("pkg/sub/d.js"));
        assert!(!out.module.strict, "nested type:commonjs wins");

        // A nearest package.json without "type" stops the walk.
        std::fs::write(root.join("other/package.json"), r#"{"name":"other"}"#).unwrap();
        let out = parse_source_with_path(plain, &root.join("other/e.js"));
        assert!(
            !out.module.strict,
            "nearest package.json without type => CJS"
        );

        // Host-backed callers pass the kind explicitly.
        let out = parse_source_with_module_kind(
            plain,
            PathModuleKind::Module,
            ForOfLowering::IteratorProtocol,
        );
        assert!(out.module.strict);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tagged_template_keeps_raw_and_invalid_cooked() {
        // Tagged templates keep raw source segments and turn invalid
        // escapes into cooked `undefined` (never a conversion error).
        let out = parse_source(
            "function t(s) { return s.raw[0]; }\nconst x = t`a\\nb${1}c`;\nconst y = t`\\unicode`;\n",
        );
        let hard: Vec<_> = out
            .errors
            .iter()
            .filter(|e| !e.contains("ADR-30"))
            .collect();
        assert!(hard.is_empty(), "{hard:?}");
        let dbg = format!("{:?}", out.module);
        assert!(dbg.contains("__anagama_template_object__"), "{dbg}");
        // `\unicode` has cooked None, emitted as the `undefined` ident.
        assert!(dbg.contains("undefined"), "{dbg}");
    }

    struct SyntaxFuzzRng(u64);

    impl SyntaxFuzzRng {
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
    }

    #[test]
    fn fuzz_parser_structured_constructs_never_panics() {
        const SNIPPETS: &[&str] = &[
            "const x = /a(?:b|c)*?[\\u{1F600}-\\u{1F64F}]/giu;",
            "const r = /(?<name>a+)\\k<name>/; r.test(\"aa\");",
            "const s = `a${1 + 2}${`nested${3}`}b`;",
            "const t = String.raw`a\\nb\\u{41}`;",
            "function f({a = 1, ...rest} = {}) { return a; }",
            "const [a, , b = 2, ...r] = [1, 2, 3, 4];",
            "class A extends Object { static k = 1; #p = 2; get x() { return this.#p; } }",
            "async function g() { await Promise.resolve(1); return 2; }",
            "function* g() { yield* [1, 2, 3]; }",
            "try { throw new Error(\"x\"); } catch ({message}) { message; } finally {}",
            "import {x as y} from \"./m.mjs\"; export {y}; export default 1;",
            "const o = {[k]: 1, ...other, m() {}, get g() { return 1; }};",
            "label: for (let i = 0; i < 3; i++) { switch (i) { case 0: continue label; default: break label; } }",
            "const f = (a, ...r) => a?.b ?? r.length;",
            "try { null.x; } catch (e) { e?.message; }",
            "const n = 0x1_0000 + 1e-3 + 10n;",
            "export * from \"./a.mjs\";",
            "const re = /[/\\]]/v;",
        ];
        const CHARS: &[char] = &[
            '{', '}', '(', ')', '[', ']', '`', '\\', '/', '$', '#', '?', '=', ';', ',', '.', ':',
            '@', '*', '+', '-', '<', '>', '!', ' ', '\n', '\0', '\u{feff}', 'é', '💥', '0', 'a',
            'u', 'x',
        ];
        for seed in 0..900u64 {
            let mut rng = SyntaxFuzzRng::new(seed ^ 0x05FA_7A7E);
            let mut src = String::new();
            for _ in 0..1 + rng.below(4) {
                src.push_str(SNIPPETS[rng.below(SNIPPETS.len() as u32) as usize]);
                src.push('\n');
            }
            if rng.below(2) == 0 {
                let mut chars: Vec<char> = src.chars().collect();
                for _ in 0..1 + rng.below(5) {
                    match rng.below(3) {
                        0 => {
                            let at = rng.below(chars.len() as u32 + 1) as usize;
                            chars.insert(at, CHARS[rng.below(CHARS.len() as u32) as usize]);
                        }
                        1 if !chars.is_empty() => {
                            let at = rng.below(chars.len() as u32) as usize;
                            chars.remove(at);
                        }
                        _ if !chars.is_empty() => {
                            let at = rng.below(chars.len() as u32) as usize;
                            chars[at] = CHARS[rng.below(CHARS.len() as u32) as usize];
                        }
                        _ => {}
                    }
                }
                src = chars.into_iter().collect();
            }
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = parse_source(&src);
                let _ = parse_source_keep_await(&src);
                let _ = parse_source_with_module_kind(
                    &src,
                    PathModuleKind::Module,
                    ForOfLowering::IteratorProtocol,
                );
                let _ = parse_source_with_path(&src, std::path::Path::new("fuzz.mjs"));
            }));
            assert!(
                run.is_ok(),
                "seed {seed}: syntax parser panicked on input {src:?}"
            );
        }
    }

    #[test]
    fn fuzz_parser_deep_nesting_is_bounded() {
        for (label, src) in [
            (
                "parens",
                format!("{}1{}", "(".repeat(4000), ")".repeat(4000)),
            ),
            (
                "arrays",
                format!("{}1{}", "[".repeat(4000), "]".repeat(4000)),
            ),
            (
                "objects",
                format!("{}1{}", "({a:".repeat(2000), "})".repeat(2000)),
            ),
            ("unary", format!("{}1", "!".repeat(4000))),
            (
                "destructure",
                format!("const {}x{} = [];", "[".repeat(2000), "]".repeat(2000)),
            ),
            ("ternary", format!("1{}", "?1:1".repeat(1000))),
            ("typeof", format!("{}x", "typeof ".repeat(1000))),
        ] {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let out = parse_source(&src);
                let out2 = parse_source_keep_await(&src);
                (out, out2)
            }));
            let (out, out2) =
                run.unwrap_or_else(|_| panic!("{label}: deep nesting parser panicked"));
            assert!(
                out.errors.iter().any(|e| e.contains("nested too deeply")),
                "{label}: expected a bounded-depth parse error, got {:?}",
                out.errors
            );
            assert!(
                out2.errors.iter().any(|e| e.contains("nested too deeply")),
                "{label}: expected a bounded-depth parse error (await), got {:?}",
                out2.errors
            );
        }
        // Reasonable nesting still parses.
        let ok = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert!(parse_source(&ok).errors.is_empty());
    }
}
